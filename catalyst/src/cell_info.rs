//! Cell-image info section (SYNTHOS-086 slice (c2b)).
//!
//! The ENTRY ABI between kernel IMAGES: the old (authority) kernel
//! must learn the new image's AP entry address before it can
//! re-SIPI a rotated core into a staged, patched kernel image.
//! The struct lives in a dedicated `.cell_info` ELF section that
//! linker.ld pins at a FIXED page-aligned virtual address
//! (CELL_INFO_VADDR); polymer-link carries it as its own poly
//! section (see tools/polymer-link elf_parser.rs), so the old
//! kernel can find it in the staged image bytes by parsing the
//! section table (loader/cell_image.rs).
//!
//! Image-ABI rules (mirroring shared_region.rs):
//! - the vaddr is STABLE across builds (a patched image must not
//!   move it);
//! - the struct layout is STABLE across images (checked by magic;
//!   extend at the END only, bump nothing else).
//!
//! The section exists in BOTH builds (normal + gen2): the normal
//! build's copy is inert (nothing reads it at runtime — the old
//! kernel only reads the copy inside a STAGED image, which is
//! always a gen2 build), but keeping it unconditional means both
//! builds link identically modulo the feature-gated serial marker.

/// Fixed virtual address of the .cell_info section. See
/// linker.ld for the placement argument (below 1GB for the
/// bootloader's PD0 mapping, above USER_MAX_VADDR, clear of the
/// kernel image and the PT pool).
pub const CELL_INFO_VADDR: u64 = 0x3F00_0000;

/// Magic for the cell-info struct (hex-leet "CELLINFO"-flavored;
/// the design note's "0xCE11_1NF0..." is not valid hex — the N is
/// replaced with a 1).
pub const CELL_INFO_MAGIC: u64 = 0xCE11_11F0_5A17_E2C0;

/// The kernel image's legal virtual span (bounds sanity for the
/// staging loader; the exact bound is informational — the section
/// table is authoritative). NOTE: the staging loader must use
/// these CONSTANTS, not the running kernel's CELL_INFO static —
/// in the normal (script-less) build .cell_info is an orphan
/// section sharing its page with .rodata, and the bootloader's
/// shared-page union keeps the first mapping's bytes, so the
/// static's runtime copy can be zeros there. Only the STAGED
/// poly's .cell_info bytes are ever consumed (parsed from the
/// image, not from memory).
pub const KERNEL_MIN_VADDR: u64 = 0x20_0000;
pub const KERNEL_MAX_VADDR: u64 = 0x60_0000;

/// The message a kernel image leaves for the OLD kernel that
/// rotates a cell onto it. MUST stay layout-stable across images.
#[repr(C)]
pub struct CellInfo {
    pub magic: u64,
    /// Virtual address of this image's `ap_entry` (the trampoline
    /// jumps here after switching into the staged CR3). Stored as
    /// a fn pointer (fn-item -> integer casts are not const-eval;
    /// the field is still exactly 8 bytes, and the staging loader
    /// reads it as a u64 from the section bytes).
    pub ap_entry: extern "C" fn() -> !,
    /// Bounds of this image's mapped sections (see the constants
    /// above; duplicated here for out-of-band diagnostics).
    pub kernel_min_vaddr: u64,
    pub kernel_max_vaddr: u64,
}

/// The kernel's own cell-info record. `#[used]` + KEEP in the
/// linker script keep it in the ELF through section GC.
#[used]
#[link_section = ".cell_info"]
pub static CELL_INFO: CellInfo = CellInfo {
    magic: CELL_INFO_MAGIC,
    ap_entry: crate::smp::ap_entry,
    // The kernel image's legal virtual span: base 0x200000 (see
    // linker.ld / the bootloader's section mapping) up to the PT
    // pool at 6MB. The current image is far smaller; the bound is
    // the documented limit, not the observed size.
    kernel_min_vaddr: KERNEL_MIN_VADDR,
    kernel_max_vaddr: KERNEL_MAX_VADDR,
};

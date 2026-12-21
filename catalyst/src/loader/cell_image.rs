//! Runtime cell-image loader (SYNTHOS-086 slice (c2b)).
//!
//! Stages a SIGNED .poly KERNEL IMAGE for a patched cell rotation:
//! copies the bytes from a user pointer, verifies the ML-DSA-44
//! signature (fail-closed — a kernel image MUST be signed; this is
//! the "same verified, signed bootloader path" story: the
//! replacement cell boots through admission, never around it),
//! parses the sections, copies them onto frames allocated from
//! CELL 1's memory grant (089), and builds the image's own PML4.
//! The staged state is stashed globally; the rotation sequence
//! (rotation.rs) points the trampoline's CR3/entry slots at it
//! before the re-SIPI.
//!
//! Address-space design of the staged PML4 (PHYS_MEM_OFFSET == 0,
//! so the kernel's own layout is identity):
//!
//!   PML4[0] -> PDPT (entries 0..4) -> 4 PDs
//!     - ALL physical memory 0..4GB identity-mapped with 2MB pages
//!       (QEMU runs with -m 1G; entries above RAM are present but
//!       never touched; the APIC MMIO at 0xFEE00000 is covered but
//!       only ever accessed via the dedicated 0xFD000 mapping).
//!     - the staged image's sections mapped at their link vaddrs
//!       with 4KB pages onto the grant block (overriding identity
//!       where they overlap — the old image's physical kernel
//!       frames must NOT be visible at the new image's code vaddrs).
//!     - the APIC page at 0xFD000 -> the local APIC's physical
//!       frame (MMIO flags), mirroring the boot mapping the old
//!       image's APs use (interrupts::init).
//!     - a guard page at 0xFF000, mirroring the bootloader's
//!       low-memory split (stack-overflow trips a fault, not
//!       silent corruption).
//!   PML4[1..511]: EMPTY. The old kernel copies UEFI runtime
//!     mappings here; the staged image's AP path makes no UEFI
//!     runtime-service calls, and the physical memory window at
//!     PML4[256] is unused (PHYS_MEM_OFFSET == 0 — phys_to_virt is
//!     the identity map). Recorded as an honest gap: if a future
//!     image needs runtime services or the window, the staging
//!     builder must copy those entries.
//!
//! Frame accounting (all frames come from ONE contiguous block
//! allocated from cell 1's grant): the image sections, the page
//! tables, everything. One block means the rotation handoff can
//! carry a single (base, frames) reservation that the replacement
//! image marks used in its fresh grant allocator (memory::
//! install_grant_from_handoff) — otherwise the replacement's
//! first allocations would land on its own running image.
//!
//! Honest gaps (this slice):
//! - a failed staging LEAKS partially-allocated frames (the block
//!   is freed on the parse/verify paths before allocation, but a
//!   failure after the block allocation leaves it allocated; the
//!   old image keeps running — nothing fatal, just lost grant
//!   space until the migration protocol (c3) owns cross-cell free).
//! - the staging syscall is NOT authority-gated: any process may
//!   stage and request a rotation (the patched image itself must
//!   be signed, but the TRIGGER is not capability-checked). The
//!   rotation supervisor is new TCB (research doc) — gating the
//!   trigger is admission-control (slice (d)) follow-up.

use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use polymer_format::{SectionTableEntry, SectionType};

use crate::cell_info::CELL_INFO_MAGIC;
use crate::cell_info::CELL_INFO_VADDR;
use catalyst_verified::PAGE_SIZE;

/// Maximum staged-image size. The kernel poly is ~600KB today;
/// 8MB leaves margin without inviting a grant-exhausting stage.
const MAX_IMAGE_BYTES: usize = 8 * 1024 * 1024;

/// Staged state (kernel statics — the OLD image's; consumed by
/// the rotation sequence before the re-SIPI).
static STAGED: AtomicBool = AtomicBool::new(false);
static STAGED_PML4: AtomicU64 = AtomicU64::new(0);
static STAGED_AP_ENTRY: AtomicU64 = AtomicU64::new(0);
/// The grant block holding the staged image (sections + page
/// tables). Written into the rotation handoff so the replacement
/// image's fresh grant allocator never hands out its own image.
static IMAGE_BLOCK_BASE: AtomicU64 = AtomicU64::new(0);
static IMAGE_BLOCK_FRAMES: AtomicU64 = AtomicU64::new(0);

/// Is a patched image staged (awaiting the next rotation)?
pub fn staged() -> bool {
    STAGED.load(Ordering::Acquire)
}

/// The staged image's grant-block reservation (base, frames) —
/// zero frames when nothing is staged.
pub fn image_block() -> (u64, u64) {
    (
        IMAGE_BLOCK_BASE.load(Ordering::Acquire),
        IMAGE_BLOCK_FRAMES.load(Ordering::Acquire),
    )
}

/// Consume the staged image for a rotation: returns (pml4_phys,
/// ap_entry_vaddr) and clears the staged flag (one-shot — a
/// second rotation must stage again; multi-rotation generation
/// counting is the c3 follow-up).
pub fn take_staged() -> Option<(u64, u64)> {
    if !STAGED.swap(false, Ordering::AcqRel) {
        return None;
    }
    // Block reservation stays recorded for the handoff; the image
    // is live the moment the re-SIPI fires.
    Some((
        STAGED_PML4.load(Ordering::Acquire),
        STAGED_AP_ENTRY.load(Ordering::Acquire),
    ))
}

/// SYNTHOS-086 slice (e)-rollback: drop the staged image's
/// grant-block RESERVATION RECORD after a rollback abandons the
/// image (so the rotation handoff written by the next
/// reset_cell_for_rotation does not tell the restored image to
/// reserve a block it must skip). The block itself stays marked
/// used in the LIVE allocator (abandoned, never freed — the
/// cross-cell-free honest gap, unchanged).
pub fn forget_image_block() {
    IMAGE_BLOCK_BASE.store(0, Ordering::Release);
    IMAGE_BLOCK_FRAMES.store(0, Ordering::Release);
}

/// Staging failure reasons (serial evidence + syscall error).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StageError {
    InvalidArgument,
    TooLarge,
    OutOfMemory,
    NotSigned,
    BadSignature,
    BadImage,
}

impl StageError {
    pub fn as_str(&self) -> &'static str {
        match self {
            StageError::InvalidArgument => "invalid argument",
            StageError::TooLarge => "image too large",
            StageError::OutOfMemory => "out of memory (cell 1 grant)",
            StageError::NotSigned => "kernel image not signed (fail-closed)",
            StageError::BadSignature => "signature verification failed",
            StageError::BadImage => "malformed image (parse/sections/entry)",
        }
    }
}

// ============================================================================
// Page-table entry encoding (raw; the staged tables are NOT the
// current CR3, so the x86_64 crate's mapper over the active tables
// does not apply — we write entries directly through the identity
// map, exactly like the bootloader does).
// ============================================================================

const P: u64 = 1; // Present
const W: u64 = 1 << 1; // Writable
const PWT: u64 = 1 << 3; // Write-Through
const PCD: u64 = 1 << 4; // Cache Disable
const A: u64 = 1 << 5; // Accessed
const D: u64 = 1 << 6; // Dirty
const HUGE: u64 = 1 << 7; // PS bit on a PD entry
const NX: u64 = 1 << 63; // No Execute

const ADDR_MASK: u64 = 0x000F_FFFF_FFFF_F000;

#[inline]
fn entry_addr(e: u64) -> usize {
    (e & ADDR_MASK) as usize
}

/// How far up (in bytes) the identity map reaches. 4GB covers all
/// of QEMU's RAM and the APIC; see the module doc for why the
/// empty entries above it are harmless.
const IDENTITY_END: u64 = 0x1_0000_0000;

/// The APIC's fixed kernel virtual page (mirrors
/// interrupts::init's mapping — every AP reaches its local APIC
/// here, and the staged image needs the same).
const APIC_VIRTUAL_BASE: u64 = 0xFD000;

/// Guard page inside the low 2MB split (mirrors the bootloader's
/// PD0[0] construction).
const GUARD_PAGE: u64 = 0xFF000;

/// Page-table frames budgeted for the staged image: PML4 + PDPT +
/// 4 PDs for the identity map, plus one PT per 2MB region the
/// image's sections touch (kernel span + .cell_info) plus margin.
const PT_FRAMES_BUDGET: usize = 32;

/// The staged-image builder: a bump allocator over the grant
/// block plus a raw page-table walker.
struct ImageBuilder {
    /// Block base (physical == virtual here; the identity map).
    block: usize,
    /// Total block size in pages.
    block_pages: usize,
    /// Sections occupy [0, section_pages); tables bump up from
    /// there. (Retained for documentation; the cursor is the
    /// operative bound.)
    #[allow(dead_code)]
    section_pages: usize,
    /// Next free table page (index), bumping UP from section_pages.
    table_cursor: usize,
    /// PML4 physical address.
    pml4: usize,
}

impl ImageBuilder {
    fn new(block: usize, block_pages: usize, section_pages: usize) -> Result<Self, StageError> {
        let mut b = ImageBuilder {
            block,
            block_pages,
            section_pages,
            table_cursor: section_pages,
            pml4: 0,
        };
        b.pml4 = b.alloc_table()?;
        Ok(b)
    }

    /// Allocate and zero one page-table frame from the block tail.
    fn alloc_table(&mut self) -> Result<usize, StageError> {
        if self.table_cursor >= self.block_pages {
            return Err(StageError::OutOfMemory);
        }
        let f = self.block + self.table_cursor * PAGE_SIZE;
        self.table_cursor += 1;
        unsafe { core::ptr::write_bytes(f as *mut u8, 0, PAGE_SIZE) };
        Ok(f)
    }

    fn table_ptr(phys: usize) -> *mut u64 {
        phys as *mut u64
    }

    /// Walk one level: return the child table's physical address,
    /// creating (and linking) a fresh table if the entry is empty.
    /// `level_flags` are the link flags for a fresh entry.
    fn ensure_child(
        &mut self,
        table: usize,
        index: usize,
        level_flags: u64,
    ) -> Result<usize, StageError> {
        let t = Self::table_ptr(table);
        let e = unsafe { core::ptr::read_volatile(t.add(index)) };
        if e & P != 0 {
            Ok(entry_addr(e))
        } else {
            let child = self.alloc_table()?;
            unsafe {
                core::ptr::write_volatile(
                    t.add(index),
                    child as u64 | level_flags,
                );
            }
            Ok(child)
        }
    }

    /// Map one 4KB page. Must run BEFORE the identity fill (a
    /// present 2MB entry would need splitting; sections and the
    /// APIC page are mapped first, the identity fill then leaves
    /// their PTs in place).
    fn map_4k(&mut self, vaddr: u64, phys: u64, flags: u64) -> Result<(), StageError> {
        let pml4e = ((vaddr >> 39) & 0x1FF) as usize;
        let pdpt = self.ensure_child(self.pml4, pml4e, P | W | A)?;
        let pdpte = ((vaddr >> 30) & 0x1FF) as usize;
        let pd = self.ensure_child(pdpt, pdpte, P | W | A)?;
        let pde = ((vaddr >> 21) & 0x1FF) as usize;
        // The identity fill has not run yet; a PD entry here can
        // only be a PT link we created.
        let pt = self.ensure_child(pd, pde, P | W | A)?;
        let pte = ((vaddr >> 12) & 0x1FF) as usize;
        unsafe {
            core::ptr::write_volatile(Self::table_ptr(pt).add(pte), (phys & ADDR_MASK) | flags);
        }
        Ok(())
    }

    /// Fill every empty entry of the 4 PDs with 2MB identity pages,
    /// then backfill identity 4KB pages into every PT the section
    /// mappings created (restoring full identity coverage inside
    /// the image's own 2MB regions). Keeps the guard page absent.
    fn fill_identity(&mut self) -> Result<(), StageError> {
        // All four PDs hang off PML4[0]'s PDPT (one PDPT covers
        // 512GB; 4GB needs PDPT[0..4]).
        let pdpt = self.ensure_child(self.pml4, 0, P | W | A)?;
        for pdpt_i in 0..(IDENTITY_END >> 30) as usize {
            let pd = self.ensure_child(pdpt, pdpt_i, P | W | A)?;
            let pdp = Self::table_ptr(pd);
            for pde in 0..512 {
                let e = unsafe { core::ptr::read_volatile(pdp.add(pde)) };
                if e & P != 0 {
                    continue; // section PT (or APIC PT) already here
                }
                let base = (pdpt_i as u64) << 30 | (pde as u64) << 21;
                unsafe {
                    core::ptr::write_volatile(pdp.add(pde), base | P | W | A | D | HUGE);
                }
            }
        }
        // Backfill identity into the section PTs: walk the four
        // PDs again; non-huge present entries point at PTs.
        for pdpt_i in 0..(IDENTITY_END >> 30) as usize {
            let pd = self.ensure_child(pdpt, pdpt_i, P | W | A)?;
            let pdp = Self::table_ptr(pd);
            for pde in 0..512 {
                let e = unsafe { core::ptr::read_volatile(pdp.add(pde)) };
                if e & P == 0 || e & HUGE != 0 {
                    continue;
                }
                let pt = entry_addr(e);
                let ptp = Self::table_ptr(pt);
                let pt_base = (pdpt_i as u64) << 30 | (pde as u64) << 21;
                for pte in 0..512 {
                    let pe = unsafe { core::ptr::read_volatile(ptp.add(pte)) };
                    if pe & P != 0 {
                        continue;
                    }
                    let vaddr = pt_base | (pte as u64) << 12;
                    if vaddr == GUARD_PAGE {
                        continue; // guard page stays absent
                    }
                    unsafe {
                        core::ptr::write_volatile(
                            ptp.add(pte),
                            vaddr | P | W | A | D,
                        );
                    }
                }
            }
        }
        Ok(())
    }
}

/// One mapped section of the staged image.
#[derive(Clone, Copy)]
struct StagedSection {
    vaddr: u64,
    size: usize,
    /// Flags for its PTEs.
    flags: u64,
    /// True for BSS (zero-filled; the poly carries only the size).
    is_bss: bool,
}

fn section_flags(entry: &SectionTableEntry) -> Option<(u64, bool)> {
    match SectionType::from_u32(entry.section_type) {
        Some(SectionType::Code) => Some((P | A, false)),
        Some(SectionType::RoData) => Some((P | A | NX, false)),
        Some(SectionType::Data) => Some((P | W | A | D | NX, false)),
        Some(SectionType::Bss) => Some((P | W | A | D | NX, true)),
        _ => None,
    }
}

/// Read the local APIC physical base from IA32_APIC_BASE
/// (bits 12..35, page-aligned).
fn apic_phys_base_read() -> u64 {
    let (eax, edx): (u32, u32);
    unsafe {
        core::arch::asm!(
            "rdmsr",
            in("ecx") 0x1Bu32,
            out("eax") eax,
            out("edx") edx,
            options(nomem, nostack, preserves_flags),
        );
    }
    ((eax as u64) | ((edx as u64) << 32)) & 0xFFFF_FFFF_F000
}

/// SYS_GET_INFO subcommand stage_cell_image (ptr, len): stage a
/// signed kernel image for the next cell rotation. See the module
/// doc for the full path. Runs in CELL 0 context on the BSP, in
/// the CALLER's process address space (every access below is
/// either the caller's user vaddr or an identity vaddr shared
/// into all process page tables — the same discipline as
/// sys_spawn_data's copy).
pub fn stage_image(data_ptr: u64, data_len: u64) -> Result<(), StageError> {
    if STAGED.load(Ordering::Acquire) {
        return Err(StageError::BadImage); // already staged (one-shot)
    }
    if data_ptr == 0 || data_len == 0 {
        return Err(StageError::InvalidArgument);
    }
    let len = data_len as usize;
    if len > MAX_IMAGE_BYTES {
        return Err(StageError::TooLarge);
    }
    const USER_SPACE_MAX: u64 = 0x0000_8000_0000_0000;
    if data_ptr.checked_add(data_len).map_or(true, |end| end >= USER_SPACE_MAX) {
        return Err(StageError::InvalidArgument);
    }

    // ------------------------------------------------------------------
    // 1. Copy the bytes out of the caller (sys_spawn_data pattern:
    //    fresh identity-reachable frames; the caller's buffer is
    //    only valid on the current CR3).
    // ------------------------------------------------------------------
    let num_pages = len.div_ceil(PAGE_SIZE);
    let buf_base = match crate::memory::allocate_contiguous_frames(num_pages) {
        Ok(a) => a.as_usize() as u64,
        Err(_) => return Err(StageError::OutOfMemory),
    };
    // Copy the image out of the caller (sys_spawn_data pattern:
    // the caller's buffer is only valid on the CURRENT CR3; the
    // fresh frames are identity-reachable from every process
    // address space).
    unsafe {
        core::ptr::copy_nonoverlapping(
            data_ptr as *const u8,
            buf_base as *mut u8,
            len,
        );
    }
    // On failure past this point the buffer is freed; the grant
    // block (once allocated) is NOT (recorded honest gap).
    let result = stage_from_copy(buf_base as *const u8, len);

    for i in 0..num_pages {
        let addr = catalyst_verified::PhysAddr::new(buf_base as usize + i * PAGE_SIZE);
        unsafe { crate::memory::free_frame(addr) };
    }
    result
}

fn stage_from_copy(buf: *const u8, len: usize) -> Result<(), StageError> {
    let reject = |e: StageError| -> Result<(), StageError> {
        crate::serial_println!("CELLIMAGE: REJECTED ({})", e.as_str());
        Err(e)
    };

    let data: &[u8] = unsafe { core::slice::from_raw_parts(buf, len) };


    // ------------------------------------------------------------------
    // 2. Admission: a kernel image MUST be signed, and the
    //    signature MUST verify (fail-closed since slice (d)).
    // ------------------------------------------------------------------
    if data.len() < polymer_format::HEADER_SIZE {
        return reject(StageError::BadImage);
    }
    let format_flags = u32::from_le_bytes([data[12], data[13], data[14], data[15]]);
    const FORMAT_FLAG_SIGNED: u32 = 0x1;
    if format_flags & FORMAT_FLAG_SIGNED == 0 {
        // The process loader treats unsigned as a policy matter;
        // a KERNEL image has no such latitude.
        return reject(StageError::NotSigned);
    }
    if let Err(_) = crate::loader::polymer::verify_kernel_image_signature(data) {
        return reject(StageError::BadSignature);
    }


    // ------------------------------------------------------------------
    // 3. Parse the sections; find .cell_info and the AP entry.
    // ------------------------------------------------------------------
    let binary = match crate::loader::polymer::ParsedBinary::parse(data) {
        Ok(b) => b,
        Err(_) => return reject(StageError::BadImage),
    };


    let mut cell_info_entry: Option<SectionTableEntry> = None;
    for i in 0..binary.section_count() {
        if let Some(s) = binary.section(i) {
            if s.virtual_addr == CELL_INFO_VADDR
                && SectionType::from_u32(s.section_type) == Some(SectionType::RoData)
            {
                cell_info_entry = Some(s);
            }
        }
    }
    let entry = match cell_info_entry {
        Some(e) => e,
        None => return reject(StageError::BadImage), // no .cell_info at the fixed vaddr
    };
    let info_bytes = match binary.section_data(&entry) {
        Some(b) if b.len() >= 24 => b,
        _ => return reject(StageError::BadImage),
    };
    let magic = u64::from_le_bytes([
        info_bytes[0], info_bytes[1], info_bytes[2], info_bytes[3],
        info_bytes[4], info_bytes[5], info_bytes[6], info_bytes[7],
    ]);
    if magic != CELL_INFO_MAGIC {
        return reject(StageError::BadImage);
    }
    let ap_entry = u64::from_le_bytes([
        info_bytes[8], info_bytes[9], info_bytes[10], info_bytes[11],
        info_bytes[12], info_bytes[13], info_bytes[14], info_bytes[15],
    ]);

    // ------------------------------------------------------------------
    // 4. Collect the mapped sections (page-aligned vaddrs — the
    //    catalyst linker script guarantees this; reject otherwise).
    // ------------------------------------------------------------------
    let mut sections: heapless_list::List<StagedSection> = heapless_list::List::new();
    let mut section_pages = 0usize;
    let mut mapped_count = 0u64;
    for i in 0..binary.section_count() {
        let s = match binary.section(i) {
            Some(s) => s,
            None => continue,
        };
        let (flags, is_bss) = match section_flags(&s) {
            Some(f) => f,
            None => continue, // Resource/Manifest/... — not mapped
        };
        if s.section_size == 0 {
            continue;
        }
        if s.virtual_addr & 0xFFF != 0 {
            return reject(StageError::BadImage); // unaligned section
        }
        if s.virtual_addr < crate::cell_info::KERNEL_MIN_VADDR
            || s.virtual_addr >= crate::cell_info::KERNEL_MAX_VADDR
        {
            // Sections must stay inside the documented kernel span.
            // (.cell_info itself is the one deliberate exception.)
            if s.virtual_addr != CELL_INFO_VADDR {
                return reject(StageError::BadImage);
            }
        }
        let size = s.section_size as usize;
        let pages = size.div_ceil(PAGE_SIZE);
        section_pages += pages;
        mapped_count += 1;
        if sections
            .push(StagedSection {
                vaddr: s.virtual_addr,
                size,
                flags,
                is_bss,
            })
            .is_err()
        {
            return reject(StageError::BadImage); // too many sections
        }
    }
    if section_pages == 0 {
        return reject(StageError::BadImage);
    }
    // The AP entry must land inside one of the mapped sections
    // (the trampoline jumps there with the staged CR3 loaded).
    let entry_inside = sections.iter().any(|s| {
        ap_entry >= s.vaddr && ap_entry < s.vaddr + s.size as u64
    });
    if !entry_inside {
        return reject(StageError::BadImage);
    }

    // ------------------------------------------------------------------
    // 5. Allocate the grant block (sections + page tables) from
    //    CELL 1's grant and zero it.
    // ------------------------------------------------------------------
    let block_pages = section_pages + PT_FRAMES_BUDGET;
    let block = match crate::memory::alloc_contiguous_for_cell(1, block_pages) {
        Some(a) => a.as_usize(),
        None => return reject(StageError::OutOfMemory),
    };
    unsafe {
        core::ptr::write_bytes(block as *mut u8, 0, block_pages * PAGE_SIZE);
    }

    // ------------------------------------------------------------------
    // 6. Copy each section's bytes to its block pages, then build
    //    the PML4.
    // ------------------------------------------------------------------
    let mut cursor = 0usize; // page index into the block
    let mut builder = match ImageBuilder::new(block, block_pages, section_pages) {
        Ok(b) => b,
        Err(e) => return reject(e),
    };

    // (Re-iterate the poly sections in the SAME order so the copy
    // source matches the StagedSection list.)
    let mut sec_iter = sections.iter();
    for i in 0..binary.section_count() {
        let s = match binary.section(i) {
            Some(s) => s,
            None => continue,
        };
        if section_flags(&s).is_none() || s.section_size == 0 {
            continue;
        }
        let st = match sec_iter.next() {
            Some(st) => st,
            None => break,
        };
        let pages = st.size.div_ceil(PAGE_SIZE);
        let src = if st.is_bss {
            // BSS: the poly carries only the size — nothing to copy.
            None
        } else {
            binary.section_data(&s)
        };
        for p in 0..pages {
            let vaddr = st.vaddr + (p * PAGE_SIZE) as u64;
            let frame = block + (cursor + p) * PAGE_SIZE;
            if let Some(src) = src {
                let off = p * PAGE_SIZE;
                let n = core::cmp::min(PAGE_SIZE, st.size.saturating_sub(off));
                if n > 0 {
                    unsafe {
                        core::ptr::copy_nonoverlapping(
                            src.as_ptr().add(off),
                            frame as *mut u8,
                            n,
                        );
                    }
                }
            }
            if let Err(e) = builder.map_4k(vaddr, frame as u64, st.flags) {
                return reject(e);
            }
        }
        cursor += pages;
    }

    // The APIC page (before the identity fill, so it gets a PT).
    let apic_phys = apic_phys_base_read();
    if let Err(e) = builder.map_4k(
        APIC_VIRTUAL_BASE,
        apic_phys,
        P | W | A | NX | PCD | PWT,
    ) {
        return reject(e);
    }

    // Identity fill (2MB pages + PT backfill + guard page).
    if let Err(e) = builder.fill_identity() {
        return reject(e);
    }

    // ------------------------------------------------------------------
    // 7. Stash + evidence.
    // ------------------------------------------------------------------
    STAGED_PML4.store(builder.pml4 as u64, Ordering::Release);
    STAGED_AP_ENTRY.store(ap_entry, Ordering::Release);
    IMAGE_BLOCK_BASE.store(block as u64, Ordering::Release);
    IMAGE_BLOCK_FRAMES.store(block_pages as u64, Ordering::Release);
    STAGED.store(true, Ordering::Release);

    crate::serial_println!(
        "CELLIMAGE: staged (pml4={:#x} entry={:#x} sections={})",
        builder.pml4 as u64,
        ap_entry,
        mapped_count
    );
    Ok(())
}

// A tiny fixed-capacity list (no heap in the kernel): the poly
// section count is bounded well below 32.
mod heapless_list {
    pub const MAX: usize = 32;

    pub struct List<T: Copy> {
        items: [Option<T>; MAX],
        len: usize,
    }

    impl<T: Copy> List<T> {
        pub fn new() -> Self {
            List {
                items: [const { None }; MAX],
                len: 0,
            }
        }

        pub fn push(&mut self, item: T) -> Result<(), ()> {
            if self.len >= MAX {
                return Err(());
            }
            self.items[self.len] = Some(item);
            self.len += 1;
            Ok(())
        }

        pub fn iter(&self) -> impl Iterator<Item = &T> {
            self.items[..self.len].iter().filter_map(|o| o.as_ref())
        }
    }
}

#[cfg(kani)]
mod verification {
    use super::*;

    /// The .cell_info vaddr must be page-aligned, above the user
    /// region, and below the bootloader's 1GB PD0 limit.
    #[kani::proof]
    fn verify_cell_info_vaddr_placement() {
        assert_eq!(CELL_INFO_VADDR % 4096, 0);
        assert!(CELL_INFO_VADDR > crate::paging::USER_MAX_VADDR);
        assert!(CELL_INFO_VADDR < 0x4000_0000);
        // Clear of the PT pool (6-16MB) and the kernel image span.
        assert!(CELL_INFO_VADDR >= 0x1000_0000);
    }

    /// The magic is a fixed 64-bit constant (an image ABI).
    #[kani::proof]
    fn verify_cell_info_magic_stable() {
        assert_eq!(CELL_INFO_MAGIC, 0xCE11_11F0_5A17_E2C0);
    }

    /// Page-count arithmetic: total block pages always cover the
    /// sections plus the PT budget, and the table bump allocator
    /// can never hand out section pages.
    #[kani::proof]
    fn verify_block_page_arithmetic() {
        let section_pages: usize = kani::any();
        kani::assume(section_pages > 0);
        kani::assume(section_pages <= 4096);
        let block_pages = section_pages + PT_FRAMES_BUDGET;
        assert!(block_pages > section_pages);
        // alloc_table's bound: cursor starts at section_pages and
        // grows; the first table frame is strictly above every
        // section frame.
        assert!(section_pages <= block_pages - 1);
    }
}

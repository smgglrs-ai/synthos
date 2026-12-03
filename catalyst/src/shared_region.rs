//! Inter-cell shared region (SYNTHOS-086 slice (c2a)).
//!
//! FIXED low physical memory, identity-mapped in EVERY address
//! space (inside the kernel span, strictly below the PT pool and
//! USER_MIN_VADDR — the same properties that make the 6-16MB PT
//! pool safe). This is the ONLY state shared between kernel
//! IMAGES: with a rotated cell running a PATCHED image (c2b/c2c),
//! the authority (old image) and the replacement (new image)
//! have no statics in common — everything they must share lives
//! here, at compile-time-stable addresses (an image ABI: a
//! patched image must not move these).
//!
//! Layout:
//!   0x500000  ROTATION HANDOFF BLOCK (one page) — written by the
//!             authority before the re-SIPI, read by the
//!             replacement image's early AP path: cell 1's grant
//!             descriptors (the new image's CELLS[1] allocator
//!             pointers are uninitialized — the BSP that ran
//!             memory::init belongs to the OLD image) and the
//!             channel-region pointer.
//!   0x501000  CELLPROTOCOL STATE (one page) — the channel caps,
//!             rings, and seq counters, plus the shared spinlock
//!             word. Today this lives in a kernel static — fine
//!             for same-image rotation (c1), WRONG across images
//!             (each image would lock its own mutex: no mutual
//!             exclusion, two copies of the rings).
//!   0x502000  HEARTBEAT SLOTS (one page) — per-cell heartbeat
//!             counters the non-authority cells publish from
//!             their timer tick and the authority's health
//!             monitor samples (the monitor cannot read the new
//!             image's statics).
//!
//! Safety argument (why fixed low memory is unused): the main
//! allocator's region starts at the bootloader's largest usable
//! region (~0x3BB00000 in practice) — its frame indices are
//! relative to that base, so 5-6MB is unreachable; the PT pool
//! starts at 6MB. The low-window reservation in memory::init
//! additionally marks [5MB, 6MB) used for exotic layouts where
//! the region base is low.
//!
//! The shared spinlock discipline mirrors the old
//! LockId::CellProtocol leaf rule: NEVER held while taking any
//! other lock (checked by review — the per-image lock-order
//! tracker cannot see a lock in shared memory; recorded honest
//! gap).

use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

/// Handoff block physical base.
pub const HANDOFF_PHYS: usize = 0x500_000;
/// CellProtocol shared state physical base.
pub const CHANNELS_PHYS: usize = 0x501_000;
/// Heartbeat slots physical base.
pub const HEARTBEAT_PHYS: usize = 0x502_000;
/// Region size (one page each).
pub const REGION_PAGES: usize = 3;

/// Magic + version of the handoff block (an image ABI).
pub const HANDOFF_MAGIC: u64 = 0x52544846_4e4f4631; // "RTHFNOF1"-ish
/// v2 (SYNTHOS-086 slice (c2b)): + image_block_base/frames — the
/// grant reservation holding the STAGED image the replacement is
/// about to run on (its fresh grant allocator must never hand out
/// its own code).
pub const HANDOFF_VERSION: u32 = 2;

/// The rotation handoff block — the authority's message to the
/// replacement image. MUST stay layout-stable across images
/// (checked by magic + version).
#[repr(C)]
pub struct RotationHandoff {
    pub magic: u64,
    pub version: u32,
    pub _pad0: u32,
    /// Cell 1's frame grant (absolute physical).
    pub frame_grant_base: u64,
    pub frame_grant_frames: u64,
    /// Cell 1's PT pool grant (absolute physical).
    pub pt_pool_base: u64,
    pub pt_pool_frames: u64,
    /// The shared CellProtocol state (absolute physical).
    pub channels_phys: u64,
    /// The heartbeat slots (absolute physical).
    pub heartbeat_phys: u64,
    /// Rotation generation (incremented per rotation).
    pub generation: u64,
    /// SYNTHOS-086 slice (c2b): the staged image's grant block
    /// (sections + page tables). Zero frames = same-image
    /// rotation (nothing to reserve).
    pub image_block_base: u64,
    pub image_block_frames: u64,
}

/// Zero and initialize the shared region (BSP, once, before any
/// cell touches it — before init_default_channels).
pub fn init() {
    for base in [HANDOFF_PHYS, CHANNELS_PHYS, HEARTBEAT_PHYS] {
        let v = crate::paging::phys_to_virt(base) as *mut u8;
        unsafe { core::ptr::write_bytes(v, 0, 4096) };
    }
    // Heartbeat slots: start at 0 (the monitor treats 0 as
    // "never seen" for a fresh boot — first increment = alive).
    crate::serial_println!(
        "SharedRegion: handoff={:#x} channels={:#x} heartbeat={:#x}",
        HANDOFF_PHYS, CHANNELS_PHYS, HEARTBEAT_PHYS
    );
}

fn handoff_ptr() -> &'static mut RotationHandoff {
    unsafe {
        &mut *(crate::paging::phys_to_virt(HANDOFF_PHYS) as *mut RotationHandoff)
    }
}

/// The authority writes the handoff before the re-SIPI: cell 1's
/// grant descriptors (so the replacement image can install its
/// CELLS[1] allocator pointers) + the shared-state pointers.
/// SYNTHOS-086 slice (c2b): also the staged image's grant block,
/// so the replacement's fresh allocator marks its own image used.
pub fn write_handoff(
    frame_grant_base: u64,
    frame_grant_frames: u64,
    pt_pool_base: u64,
    pt_pool_frames: u64,
    generation: u64,
    image_block_base: u64,
    image_block_frames: u64,
) {
    let h = handoff_ptr();
    h.magic = HANDOFF_MAGIC;
    h.version = HANDOFF_VERSION;
    h.frame_grant_base = frame_grant_base;
    h.frame_grant_frames = frame_grant_frames;
    h.pt_pool_base = pt_pool_base;
    h.pt_pool_frames = pt_pool_frames;
    h.channels_phys = CHANNELS_PHYS as u64;
    h.heartbeat_phys = HEARTBEAT_PHYS as u64;
    h.generation = generation;
    h.image_block_base = image_block_base;
    h.image_block_frames = image_block_frames;
    core::sync::atomic::fence(Ordering::SeqCst);
}

/// A cell's early AP path reads the handoff (None if absent —
/// the pre-rotation boot, where the BSP initialized everything).
pub fn read_handoff() -> Option<&'static RotationHandoff> {
    let h = handoff_ptr();
    if h.magic == HANDOFF_MAGIC && h.version == HANDOFF_VERSION {
        Some(h)
    } else {
        None
    }
}

/// The shared spinlock word (at the head of the channels page).
pub fn channels_lock() -> &'static AtomicU32 {
    unsafe {
        &*(crate::paging::phys_to_virt(CHANNELS_PHYS) as *const AtomicU32)
    }
}

/// The CellProtocol state that follows the lock word in the
/// channels page (its layout is defined by cell_protocol; the
/// region is one page — ample for caps + rings + seqs).
pub fn channels_state_ptr() -> *mut u8 {
    (crate::paging::phys_to_virt(CHANNELS_PHYS) + 64) as *mut u8
}

/// The heartbeat slot for a cell (lock-free atomics; the
/// publisher increments, the monitor samples).
pub fn heartbeat(cell_id: usize) -> &'static AtomicU64 {
    unsafe {
        &*(crate::paging::phys_to_virt(HEARTBEAT_PHYS + cell_id * 8)
            as *const AtomicU64)
    }
}

/// Acquire the shared protocol spinlock (bounded spin; leaf
/// discipline — never hold across another lock).
pub fn lock_channels() {
    let l = channels_lock();
    while l
        .compare_exchange(0, 1, Ordering::Acquire, Ordering::Relaxed)
        .is_err()
    {
        core::hint::spin_loop();
    }
}

/// Release the shared protocol spinlock.
pub fn unlock_channels() {
    channels_lock().store(0, Ordering::Release);
}

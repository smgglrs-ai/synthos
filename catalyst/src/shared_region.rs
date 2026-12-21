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
//!   0x503000  MIGRATION SLOT (one page) — SYNTHOS-086 slice
//!             (c3): the authority's snapshot of a process
//!             being migrated across a rotation (the record
//!             the replacement image's intake registers into
//!             ITS cell's scheduler). Same ABI discipline as
//!             the handoff: magic + version checked, consumed
//!             exactly once (magic cleared on read).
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
/// Migration slot physical base (SYNTHOS-086 slice (c3)).
pub const MIGRATION_PHYS: usize = 0x503_000;
/// Region size (one page each).
pub const REGION_PAGES: usize = 4;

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
    for base in [HANDOFF_PHYS, CHANNELS_PHYS, HEARTBEAT_PHYS, MIGRATION_PHYS] {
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

// ====================================================================
// SYNTHOS-086 slice (c3): the PROCESS MIGRATION record.
// ====================================================================

/// Magic + version of the migration slot (an image ABI — a
/// replacement image must keep the layout stable or bump the
/// version; checked at intake).
pub const MIGRATION_MAGIC: u64 = 0x4D494752_50524F31; // "MIGRPRO1"
pub const MIGRATION_VERSION: u32 = 1;

/// The migration record — the authority's snapshot of a process
/// detached from cell 0, consumed by the replacement image's
/// intake (migration::intake). MUST stay layout-stable across
/// images (checked by magic + version).
///
/// WHAT IS CARRIED (deliberate, per the slice design — "start
/// with a trivial process and NO state migration beyond it"):
///  - pid, cr3: identity + address space (hardware walks any
///    physical tables, so the SAME cr3 runs on any image — but
///    see migration::patch_kernel_mappings: the kernel-region
///    PML4 entries the OLD image cloned into this address space
///    point at the OLD image's frames and MUST be re-pointed at
///    the new image's before the process can take a syscall or
///    interrupt there);
///  - the full saved ProcessContext (captured on the syscall
///    path — rip/rsp/user regs, image-independent);
///  - stack/kernel-stack descriptors (physical, used via
///    identity — valid on any image);
///  - accounting + security scalars.
///
/// WHAT IS *NOT* CARRIED (honest gaps, by design this slice):
///  - manifest (a value with image-relative layout; the migrant
///    is unsigned/unrestricted — None);
///  - wait_events state (the migrant never uses SYS_WAIT_EVENTS;
///    the result_ptr would be a user pointer — safe — but the
///    source list is per-image layout);
///  - IPC messages queued TO the migrant on cell 0's IpcSystem
///    (the migrant receives nothing after migration in this
///    gauntlet; the queue-transfer protocol is the follow-up);
///  - console_pid routing (zeroed at intake — serial-only; the
///    console service lives on cell 0 and cross-cell IPC does
///    not exist yet);
///  - wake_tick (tick-count-relative to CELL 0's counter, which
///    the reset zeroes and the new image restarts — intake
///    inserts the process Runnable, losing at most one sleep
///    period);
///  - exit-path ownership: the process's page tables live in
///    CELL 0's PT pool and its data frames in cell 0's grant.
///    If the process EXITED on the new image, its exit path
///    would free table frames through the NEW image's pool
///    arithmetic (is_pt_pool_frame covers the whole 6-16MB
///    range — wrong pool — corruption). The migrant NEVER exits
///    in the gauntlet; the PT-tree rebuild in the target pool is
///    the recorded follow-up.
#[repr(C)]
pub struct MigrationRecord {
    pub magic: u64,
    pub version: u32,
    pub _pad0: u32,
    pub pid: u64,
    pub cr3: u64,
    /// The saved user context (see scheduler::ProcessContext —
    /// #[repr(C)], assembly-accessed, layout pinned by the
    /// offset Kani harnesses).
    pub context: crate::scheduler::ProcessContext,
    /// Virtual base of the user stack region (image-independent
    /// — the user mapping is untouched by the patch).
    pub stack_base: u64,
    /// Per-process kernel stack (physical, identity-used).
    pub kernel_stack_top: u64,
    pub kernel_stack_base: u64,
    /// SYS_MAP auto-allocation accounting.
    pub allocated_frames: u64,
    /// Mandatory security label (bitfield — carried; the label
    /// ARRAY is per-cell, the new image re-installs the value).
    pub security_label: u64,
}

fn migration_ptr() -> &'static mut MigrationRecord {
    unsafe {
        &mut *(crate::paging::phys_to_virt(MIGRATION_PHYS) as *mut MigrationRecord)
    }
}

/// The authority (cell 0) publishes a migration record. Callers
/// write the record field-by-field under publish/cancel; the
/// magic is set LAST so a partially-written slot never validates.
pub fn migration_publish() -> &'static mut MigrationRecord {
    let r = migration_ptr();
    r.magic = 0; // invalidate while writing
    r.version = MIGRATION_VERSION;
    r
}

/// Seal a published record (makes it valid for intake).
pub fn migration_seal(r: &mut MigrationRecord) {
    core::sync::atomic::fence(Ordering::SeqCst);
    r.magic = MIGRATION_MAGIC;
}

/// Cancel a published (unsealed or sealed) record — unused
/// today (a failed publish leaves magic=0: migration_publish
/// invalidates FIRST and only a sealed record validates), kept
/// for the rollback slice (e).
#[allow(dead_code)]
pub fn migration_cancel() {
    migration_ptr().magic = 0;
}

/// The replacement image's early AP path reads (and CONSUMES —
/// the magic is cleared, so a second boot of the same image
/// never double-registers) the migration record. None when no
/// process was migrated into this rotation.
pub fn migration_take() -> Option<&'static MigrationRecord> {
    let r = migration_ptr();
    if r.magic == MIGRATION_MAGIC && r.version == MIGRATION_VERSION {
        Some(r)
    } else {
        None
    }
}

/// SYNTHOS-086 slice (e)-rollback: PEEK the migration record
/// WITHOUT consuming it — the rotation sequence snapshots the
/// record into a kernel static BEFORE the re-SIPI (the shared
/// slot is consumed by the replacement image's intake; a rollback
/// must be able to re-attach the process from the COPY).
pub fn migration_peek() -> Option<&'static MigrationRecord> {
    let r = migration_ptr();
    if r.magic == MIGRATION_MAGIC && r.version == MIGRATION_VERSION {
        Some(r)
    } else {
        None
    }
}

/// Clear the slot (called by intake after copying the record
/// out — the slot holds no locks and must not survive the boot
/// that consumed it).
pub fn migration_consume() {
    core::sync::atomic::fence(Ordering::SeqCst);
    migration_ptr().magic = 0;
}

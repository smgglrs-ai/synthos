//! Per-cell kernel state (SYNTHOS-085 slice (a)).
//!
//! A CELL is a kernel instance plus a core set plus a physical
//! memory grant: the unit of isolation in the cell architecture.
//! Everything that a cell privately owns — its scheduler and
//! process tables, IPC/capability tables, ramfs, VMA table, and
//! its memory allocators — lives in [`Cell`], not in module-level
//! statics, so that slice (b) can instantiate several of them
//! over disjoint memory with zero further restructuring.
//!
//! Slice (a) semantics: exactly one cell (cell 0, the BSP cell),
//! created at compile time, identical in content to the former
//! module statics. [`current()`] routes to it unconditionally —
//! per-CPU -> cell lookup arrives with slice (b) core pinning.
//! All accessors here are `#[inline]` trivial indexing, so code
//!gen and lock ordering are unchanged from the static layout.

use catalyst_verified::ProcessId;
use crate::ipc::{IoCapTable, IpcSystem, MemCapTable, ServiceRegistry};
use crate::lock_order::TrackedMutex as Mutex;
use crate::memory::{
    AllocatorPtr, FixedAllocatorPtr, PT_POOL_BASE, PT_POOL_END,
};
use crate::ramfs::{FdTable, RamFs};
use crate::scheduler::{Scheduler, SecurityLabels};
use crate::vma::VmaTableInner;

use core::sync::atomic::{AtomicU16, AtomicU64, AtomicUsize};

/// Number of cells the static registry hosts. Slice (a): one.
/// Slice (b) raises this to the boot-time static topology.
pub const MAX_CELLS: usize = 1;

/// Page-table frames in the PT pool (share-count array size).
const PT_FRAMES: usize = (PT_POOL_END - PT_POOL_BASE) / 4096;

/// Per-cell kernel state. Field-for-field these were module-level
/// statics before slice (a); lock IDs (and therefore the verified
/// lock order) are unchanged.
pub struct Cell {
    // ---- scheduler.rs ----
    pub scheduler: Mutex<Scheduler>,
    /// Monotonic tick counter for this cell (~10 Hz LAPIC ticks).
    pub tick_count: AtomicU64,
    /// Security label array (boot-carved); raw parts kept as
    /// atomics so mutation through &Cell is sound (the pre-slice
    /// form was `static mut`).
    pub security_labels: SecurityLabels,

    // ---- ipc.rs ----
    pub ipc: Mutex<IpcSystem>,
    pub mem_cap_table: Mutex<MemCapTable>,
    pub io_cap_table: Mutex<IoCapTable>,
    pub service_registry: Mutex<ServiceRegistry>,
    pub policy_server_pid: Mutex<Option<ProcessId>>,

    // ---- ramfs.rs ----
    pub ramfs: Mutex<RamFs>,
    pub fd_table: Mutex<FdTable>,

    // ---- vma.rs ----
    pub vma_table: Mutex<VmaTableInner>,

    // ---- memory.rs ----
    pub frame_allocator: Mutex<Option<AllocatorPtr>>,
    /// Base address of the managed memory region (frame numbers
    /// are offsets from this base). Set once at boot, before SMP.
    pub frame_base_addr: AtomicUsize,
    pub pt_frame_allocator: Mutex<Option<FixedAllocatorPtr>>,
    pub pt_frame_base_addr: AtomicUsize,
    /// Diagnostics: total PT frames handed out.
    pub pt_alloc_count: AtomicUsize,
    /// Per-PT-frame share counts for the recycle-on-exit logic.
    pub share_counts: [AtomicU16; PT_FRAMES],
}

impl Cell {
    const fn new() -> Self {
        const AU16: AtomicU16 = AtomicU16::new(0);
        Cell {
            scheduler: Mutex::new(Scheduler::new(), crate::lock_order::LockId::Scheduler),
            tick_count: AtomicU64::new(0),
            security_labels: SecurityLabels::new(),
            ipc: Mutex::new(IpcSystem::new(), crate::lock_order::LockId::Ipc),
            mem_cap_table: Mutex::new(MemCapTable::new(), crate::lock_order::LockId::MemCapTable),
            io_cap_table: Mutex::new(IoCapTable::new(), crate::lock_order::LockId::IoCapTable),
            service_registry: Mutex::new(
                ServiceRegistry::new(),
                crate::lock_order::LockId::ServiceRegistry,
            ),
            policy_server_pid: Mutex::new(None, crate::lock_order::LockId::PolicyServerPid),
            ramfs: Mutex::new(RamFs::new(), crate::lock_order::LockId::Ramfs),
            fd_table: Mutex::new(FdTable::new(), crate::lock_order::LockId::FdTable),
            vma_table: Mutex::new(VmaTableInner::new(), crate::lock_order::LockId::VmaTable),
            frame_allocator: Mutex::new(None, crate::lock_order::LockId::FrameAllocator),
            frame_base_addr: AtomicUsize::new(0),
            pt_frame_allocator: Mutex::new(None, crate::lock_order::LockId::PtFrameAllocator),
            pt_frame_base_addr: AtomicUsize::new(0),
            pt_alloc_count: AtomicUsize::new(0),
            share_counts: [AU16; PT_FRAMES],
        }
    }
}

/// The static cell registry. Cells are created at boot (slice (a)
/// and (b): compile-time constant topology; dynamic creation is
/// permanently out of scope for provability — see the item).
static CELLS: [Cell; MAX_CELLS] = [Cell::new()];

/// The running cell.
///
/// Slice (a): always cell 0 — the BSP cell, identical to the
/// pre-slice single kernel. Kani harnesses and host tests also
/// land here. Slice (b): routed via the per-CPU cell map.
#[inline]
pub fn current() -> &'static Cell {
    &CELLS[0]
}

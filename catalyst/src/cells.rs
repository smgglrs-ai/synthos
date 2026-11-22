//! Per-cell kernel state (SYNTHOS-085).
//!
//! A CELL is a kernel instance plus a core set plus a physical
//! memory grant: the unit of isolation in the cell architecture.
//! Everything that a cell privately owns — its scheduler and
//! process tables, IPC/capability tables, ramfs, VMA table, and
//! its memory allocators — lives in [`Cell`], not in module-level
//! statics, so that cells instantiate over disjoint memory with
//! zero further restructuring.
//!
//! ## Static topology (slice (b))
//!
//! The CPU -> cell map is a compile-time constant: the BSP is
//! cell 0, every AP is cell 1. This is deliberately static —
//! dynamic cell creation is permanently out of scope for
//! provability (see the item). Slice (b) semantics with the
//! standard `-smp 2` boot: CPU 0 = cell 0 (all user processes,
//! devices, capability authority), CPU 1 = cell 1 (own scheduler,
//! own tables, own tick counter — runs nothing until slice (c)
//! gives it work, which is exactly the partitioning demo).
//!
//! Per-cell memory grants (slice (b)): the kernel-tables region
//! is split per cell — see `kernel_tables`. The frame allocator
//! and PT pool remain shared this slice (honest gap, item notes).

use crate::ipc::{IoCapTable, IpcSystem, MemCapTable, ServiceRegistry};
use crate::lock_order::TrackedMutex as Mutex;
use crate::memory::{AllocatorPtr, FixedAllocatorPtr, PT_POOL_BASE, PT_POOL_END};
use crate::ramfs::{FdTable, RamFs};
use crate::scheduler::{Scheduler, SecurityLabels};
use crate::vma::VmaTableInner;
use catalyst_verified::ProcessId;

use core::sync::atomic::{AtomicBool, AtomicU16, AtomicU64, AtomicUsize, Ordering};

/// Number of cells the static registry hosts. Slice (b): two —
/// the BSP cell and one AP cell. Raising this is a topology
/// constant change plus a region split, nothing structural.
pub const MAX_CELLS: usize = 2;

/// Static CPU -> cell topology (slice (b)): BSP = cell 0, APs =
/// cell 1. A compile-time constant map — the provability story
/// depends on it never changing at runtime.
#[inline]
pub const fn cell_of_cpu(cpu: usize) -> usize {
    if cpu == 0 { 0 } else { 1 }
}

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

/// The static cell registry. Cells are created at boot (compile-
/// time constant topology; dynamic creation is permanently out of
/// scope for provability — see the item).
static CELLS: [Cell; MAX_CELLS] = [Cell::new(), Cell::new()];

/// Per-cell "tables initialized" once-flags. Cell 0's tables are
/// carved by the BSP in `kernel_main`; a non-zero cell's tables
/// are carved lazily by its FIRST AP in `ensure_cell_tables`,
/// which the once-flag makes safe when a cell owns several CPUs.
static CELL_TABLES_READY: [AtomicBool; MAX_CELLS] = {
    const INIT: AtomicBool = AtomicBool::new(false);
    [INIT; MAX_CELLS]
};

/// The current cell's index.
///
/// Read from per-CPU data via the GS slot (set at CPU init from
/// the static topology). Kani harnesses and host tests run on the
/// BSP with no GS setup — pin cell 0 there, exactly like
/// `Scheduler::cpu()`'s pin.
#[inline]
pub fn id() -> usize {
    #[cfg(any(kani, test))]
    {
        0
    }

    #[cfg(not(any(kani, test)))]
    {
        crate::per_cpu::current_cell_id() as usize
    }
}

/// The running cell.
#[inline]
pub fn current() -> &'static Cell {
    &CELLS[id()]
}

/// The cell for a given (possibly not-yet-started) CPU.
#[inline]
pub fn for_cpu(cpu: usize) -> &'static Cell {
    &CELLS[cell_of_cpu(cpu)]
}

/// Mark a cell's tables as already initialized (cell 0: called by
/// the BSP after `kernel_main`'s subsystem init sequence).
pub fn mark_cell_tables_ready(cell_id: usize) {
    if cell_id < MAX_CELLS {
        CELL_TABLES_READY[cell_id].store(true, Ordering::Release);
    }
}

/// Carve a non-zero cell's tables on its first AP.
///
/// Runs the same subsystem initializers the BSP ran for cell 0 —
/// they all route through `cells::current()`, which on this AP is
/// the cell being initialized. Sizing note (honest gap): the
/// table limit is the SAME boot-derived process limit as cell 0's
/// (derived from total memory, not the cell's grant); cell 1's
/// kernel-tables sub-region clamps it if too small.
pub fn ensure_cell_tables(cell_id: usize) {
    if cell_id == 0 || cell_id >= MAX_CELLS {
        return; // cell 0 is initialized by the BSP boot sequence
    }

    // Once-flag: the first AP of this cell initializes; the rest
    // skip. compare_exchange makes the loser wait until the
    // winner finishes (tables must exist before any timer tick).
    while CELL_TABLES_READY[cell_id]
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        // Either another AP is mid-initialization (wait for it),
        // or it is already done (flag stays true — exit below).
        if CELL_TABLES_INIT_DONE[cell_id].load(Ordering::Acquire) {
            return;
        }
        core::hint::spin_loop();
    }
    CELL_TABLES_INIT_DONE[cell_id].store(true, Ordering::Release);

    log_info!("CELL ");
    crate::kprint::print_u64(cell_id as u64);
    log_info!(": initializing tables\n\r");

    // Same order as kernel_main's cell-0 sequence, restricted to
    // the per-cell subsystems. All of these route through
    // cells::current() == this cell on this AP.
    crate::vma::init();
    crate::ipc::init();
    crate::ramfs::init();
    crate::scheduler::init();

    log_info!("CELL ");
    crate::kprint::print_u64(cell_id as u64);
    log_info!(": ready\n\r");
}

/// Completion flag (distinct from the once-flag above: set only
/// after initialization finishes, so waiting APs don't run on
/// half-carved tables).
static CELL_TABLES_INIT_DONE: [AtomicBool; MAX_CELLS] = {
    const INIT: AtomicBool = AtomicBool::new(false);
    [INIT; MAX_CELLS]
};

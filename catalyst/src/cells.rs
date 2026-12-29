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
//! ## Static topology (SYNTHOS-088: partitioned 2x2)
//!
//! The CPU -> cell map is a compile-time constant: cell 0 owns
//! CPUs {0,1}, cell 1 owns CPUs {2,3} (`-smp 4`). This is
//! deliberately static — dynamic cell creation is permanently out
//! of scope for provability (see the item). The pre-088 map
//! (BSP = cell 0, every AP = cell 1) is GONE: on `-smp 2` both
//! CPUs now land in cell 0 and cell 1 does not exist —
//! kernel_main's cell-1 gauntlet blocks are gated on
//! [`cell_has_cpus`], and every standard `-smp 2` boot exercises
//! the in-cell multi-CPU scheduling world
//! (docs/AP_SCHEDULING_AUDIT.md §10).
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

use core::sync::atomic::{AtomicBool, AtomicU16, AtomicU64, AtomicU8, AtomicUsize, Ordering};

/// Number of cells the static registry hosts. Slice (b): two —
/// the BSP cell and one AP cell. Raising this is a topology
/// constant change plus a region split, nothing structural.
pub const MAX_CELLS: usize = 2;

/// SYNTHOS-088: CPUs per cell in the 2x2 partitioned topology.
/// The per-CPU EDF queues, budgets, and pins are indexed by the
/// GLOBAL cpu id (each cell's Scheduler only ever sees its own
/// CPUs' indices — equivalent to cell-local indexing, simpler to
/// bound: MAX_CPUS).
// dead_code allowed: this is the DEPLOYED-CONTRACT VALUE the
// verified models reference by name (catalyst-verified/rt_model.rs +
// verus-verified/rt_model.rs: "deployed cells::CPUS_PER_CELL = 2") —
// load-bearing documentation linkage, not lapsed code.
#[allow(dead_code)]
pub const CPUS_PER_CELL: usize = 2;

/// Static CPU -> cell topology — SYNTHOS-088: PARTITIONED 2x2.
/// A compile-time constant map — the provability story depends
/// on it never changing at runtime.
///
/// MAPPING CHOICE (INTERLEAVED, {cell 0 = {0,2}, cell 1 = {1,3}}
/// — a documented deviation from the item's contiguous
/// {0,1}/{2,3}): at `-smp 4` both cells host TWO CPUs (the 088
/// property's requirement), while at `-smp 2` the boot keeps the
/// SYNTHOS-087-audited ONE-CPU-PER-CELL world (cell 0 = {0},
/// cell 1 = {1}) — every standard gauntlet boots -smp 2. The
/// contiguous map would place BOTH -smp 2 CPUs in cell 0 — the
/// in-cell parallel world, which the 088 work's open race
/// currently blocks (docs/AP_SCHEDULING_AUDIT.md §10.8: the
/// stack-lifetime bug family; three instances fixed, one open).
/// kernel_main's cell-1 gauntlet blocks are gated on cell 1
/// having CPUs (`cell_has_cpus`).
#[inline]
pub const fn cell_of_cpu(cpu: usize) -> usize {
    // cpu % MAX_CELLS is already < MAX_CELLS; the guard keeps
    // the map total if MAX_CELLS is ever raised past 2.
    let c = cpu % MAX_CELLS;
    if c > MAX_CELLS - 1 {
        MAX_CELLS - 1
    } else {
        c
    }
}

/// SYNTHOS-088: does a (possibly not-yet-started) cell own at
/// least one CPU of the running system? The boot-time cell
/// gauntlet blocks (ping / stall / rotation / migration) run only
/// when cell 1 exists — on `-smp 2` with the 2x2 map it does not.
pub fn cell_has_cpus(cell_id: usize) -> bool {
    if cell_id >= MAX_CELLS {
        return false;
    }
    (cell_id..crate::acpi::cpu_count().max(1))
        .step_by(MAX_CELLS)
        .next()
        .is_some()
}

/// SYNTHOS-088: the CPUs of a cell present in THIS boot
/// (interleaved map: cell c owns {c, c + MAX_CELLS} among the
/// ACPI-discovered CPUs — at -smp 2 each cell has one CPU, at
/// -smp 4 two).
pub fn cell_cpus(cell_id: usize) -> core::iter::StepBy<core::ops::Range<usize>> {
    (cell_id..crate::acpi::cpu_count().max(1)).step_by(MAX_CELLS)
}

/// Page-table frames in the PT pool (share-count array size).
const PT_FRAMES: usize = (PT_POOL_END - PT_POOL_BASE) / 4096;

/// Per-cell kernel state. Field-for-field these were module-level
/// statics before slice (a); lock IDs (and therefore the verified
/// lock order) are unchanged.
pub struct Cell {
    // ---- scheduler.rs ----
    pub scheduler: Mutex<Scheduler>,
    /// Monotonic tick counter for this cell (100 Hz LAPIC ticks, SYNTHOS-082).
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
    /// SYNTHOS-086 slice (d2): the live-patch control-plane
    /// authority (stage/rotate/migrate gate). A CELL-0 GLOBAL —
    /// the authority lives on the BSP like the policy server;
    /// access it via [`cells::authority_cell`], never
    /// [`cells::current`] (a cell-1 caller must not consult its
    /// own cell's copy, which a replacement image never set).
    pub patch_authority_pid: Mutex<Option<ProcessId>>,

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
    /// Size of the cell's frame grant in frames (SYNTHOS-086
    /// slice (c2a): recorded at grant install so the rotation
    /// handoff can describe the grant to a replacement image).
    pub frame_grant_frames: AtomicUsize,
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
            patch_authority_pid: Mutex::new(None, crate::lock_order::LockId::PatchAuthorityPid),
            ramfs: Mutex::new(RamFs::new(), crate::lock_order::LockId::Ramfs),
            fd_table: Mutex::new(FdTable::new(), crate::lock_order::LockId::FdTable),
            vma_table: Mutex::new(VmaTableInner::new(), crate::lock_order::LockId::VmaTable),
            frame_allocator: Mutex::new(None, crate::lock_order::LockId::FrameAllocator),
            frame_base_addr: AtomicUsize::new(0),
            frame_grant_frames: AtomicUsize::new(0),
            pt_frame_allocator: Mutex::new(None, crate::lock_order::LockId::PtFrameAllocator),
            pt_frame_base_addr: AtomicUsize::new(0),
            pt_alloc_count: AtomicUsize::new(0),
            share_counts: [AU16; PT_FRAMES],
        }
    }

    /// SYNTHOS-088: force every cell mutex FREE — the rotation
    /// reset's abandonment step (see reset_cell_for_rotation).
    /// Only valid against a QUIESCED cell (all its CPUs acked and
    /// halted; nothing can race the write). Must stay in sync
    /// with the Cell field list.
    pub fn abandon_locks(&self) {
        self.scheduler.force_unlock();
        self.ipc.force_unlock();
        self.mem_cap_table.force_unlock();
        self.io_cap_table.force_unlock();
        self.service_registry.force_unlock();
        self.policy_server_pid.force_unlock();
        self.patch_authority_pid.force_unlock();
        self.ramfs.force_unlock();
        self.fd_table.force_unlock();
        self.vma_table.force_unlock();
        self.frame_allocator.force_unlock();
        self.pt_frame_allocator.force_unlock();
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

/// The BSP (authority) cell, explicitly cell 0.
///
/// SYNTHOS-086 slice (d2): the live-patch control-plane authority
/// is a cell-0 global (the patch authority lives on the BSP like
/// the policy server). Gate checks must read THIS cell's slot even
/// when invoked from a non-BSP cell.
#[inline]
pub fn authority_cell() -> &'static Cell {
    &CELLS[0]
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

    // SYNTHOS-087: clear the bookkeeping PID 0 from this cell's
    // ready queue at carve time (the BSP does the same for cell 0
    // in kernel_main). scheduler::init registers PID 0 Runnable;
    // the first schedule() on this cell would otherwise dequeue
    // it and wedge in perform_context_switch ("Process has no
    // context"). Once-per-carve (this whole block), so a second
    // AP of the cell — or the persisted-statics re-SIPI path —
    // can never clear a live queue.
    crate::scheduler::reset_to_idle();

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

// ============================================================================
// Device ownership (SYNTHOS-085 slice (d))
// ============================================================================

/// IRQ-vector -> owning cell. Every device interrupt is owned by
/// exactly ONE cell (the one whose processes can receive its
/// wakeups). Default: cell 0 (the authority owns all devices
/// until assignment). Assignment is authority-gated and static
/// after boot — the same provability argument as the topology.
static DEVICE_OWNERS: [AtomicU8; 256] = {
    const INIT: AtomicU8 = AtomicU8::new(0);
    [INIT; 256]
};

/// The cell that owns a device IRQ vector.
#[inline]
pub fn device_owner(vector: u8) -> usize {
    DEVICE_OWNERS[vector as usize].load(Ordering::Acquire) as usize
}

/// Transfer device ownership (authority only: cell 0). Devices
/// default to cell 0; this is the only way a device moves. A
/// device already owned by a different cell cannot be reassigned
/// — ownership is immutable after transfer.
/// No caller yet: device transfer is 085 slice (d) future work
/// (every device is still boot-assigned to cell 0). The
/// authority-gated transfer path is exercised by no gauntlet —
/// kept as the API of record.
#[allow(dead_code)]
pub fn assign_device(vector: u8, cell_id: usize) -> Result<(), &'static str> {
    if crate::cells::id() != 0 {
        return Err("only the authority (cell 0) assigns devices");
    }
    if cell_id >= MAX_CELLS {
        return Err("cell out of range");
    }
    let owner = DEVICE_OWNERS[vector as usize].load(Ordering::Acquire);
    if owner != 0 && owner as usize != cell_id {
        return Err("device owned by another cell");
    }
    DEVICE_OWNERS[vector as usize].store(cell_id as u8, Ordering::Release);
    Ok(())
}

// ============================================================================
// Cell health / heartbeat (SYNTHOS-085 slice (d))
// ============================================================================

/// Health states. `Online` = heartbeat (the cell's tick counter)
/// is advancing; `Stalled` = it stopped advancing for longer
/// than HEALTH_STALL_TICKS monitor samples.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CellHealth {
    NeverSeen,
    Online,
    Stalled,
}

/// Monitor cadence: cell 0's tick() samples other cells'
/// heartbeats every MONITOR_EVERY ticks; a cell is declared
/// Stalled after HEALTH_STALL_TICKS consecutive samples without
/// heartbeat advance. At 100 Hz (SYNTHOS-082 slice (a), was ~10 Hz):
/// sample every ~1 s, stall declared after ~3 s of silence — the
/// wall-clock semantics are unchanged from the 10 Hz calibration.
/// (HEALTH_STALL_TICKS counts SAMPLES, not ticks — only
/// MONITOR_EVERY scales with the tick rate.)
const MONITOR_EVERY: u64 = 100;
const HEALTH_STALL_TICKS: u64 = 3;

struct HealthState {
    status: [AtomicU8; MAX_CELLS],
    last_seen: [AtomicU64; MAX_CELLS],
    /// Ticks since the last heartbeat advance, in monitor samples.
    stale_for: [AtomicU64; MAX_CELLS],
    tick_mod: AtomicU64,
}

static HEALTH: HealthState = HealthState {
    status: {
        const INIT: AtomicU8 = AtomicU8::new(0); // NeverSeen
        [INIT; MAX_CELLS]
    },
    last_seen: {
        const INIT: AtomicU64 = AtomicU64::new(0);
        [INIT; MAX_CELLS]
    },
    stale_for: {
        const INIT: AtomicU64 = AtomicU64::new(0);
        [INIT; MAX_CELLS]
    },
    tick_mod: AtomicU64::new(0),
};

/// Sample every cell's heartbeat. Called from cell 0's timer tick
/// (the authority monitors); other cells' ticks skip it.
/// SYNTHOS-088: cell 0 now has TWO CPUs — only the BSP CORE
/// samples (the per-CPU gate keeps the monitor's evidence counts
/// and sampling cadence identical to the one-CPU-per-cell era;
/// both cell-0 CPUs would otherwise double-sample and print
/// duplicate ONLINE/STALLED lines).
pub fn sample_health() {
    if crate::per_cpu::current_cpu_id() != 0 {
        return;
    }
    let n = HEALTH.tick_mod.fetch_add(1, Ordering::Relaxed);
    if !n.is_multiple_of(MONITOR_EVERY) {
        return;
    }
    for c in 1..MAX_CELLS {
        // SYNTHOS-088: a cell with no CPUs in this boot (the 2x2
        // map at -smp 2) has no heartbeat to sample — declaring
        // it STALLED would be a false positive on every standard
        // boot.
        if !cell_has_cpus(c) {
            continue;
        }
        // SYNTHOS-086 slice (c2a): non-authority cells publish
        // their heartbeat to the SHARED slot (the authority cannot
        // read a replacement image's statics after a rotation —
        // tick_count is image-local). Cell 0 keeps its own
        // tick_count below (the monitor runs in cell 0's image).
        let beat = crate::shared_region::heartbeat(c).load(Ordering::Relaxed);
        let prev = HEALTH.last_seen[c].swap(beat, Ordering::AcqRel);
        let stale = HEALTH.stale_for[c].load(Ordering::Relaxed);
        let advanced = beat != prev;
        let new_stale = if advanced { 0 } else { stale + 1 };
        HEALTH.stale_for[c].store(new_stale, Ordering::Relaxed);

        let old_status = HEALTH.status[c].load(Ordering::Relaxed);
        // 0 = NeverSeen, 1 = Online, 2 = Stalled
        let new_status = if new_stale >= HEALTH_STALL_TICKS {
            2
        } else if old_status == 0 && advanced {
            1
        } else if old_status == 0 {
            0
        } else {
            old_status.min(1)
        };
        if new_status != old_status {
            HEALTH.status[c].store(new_status, Ordering::Relaxed);
            match new_status {
                1 => {
                    log_info!("CELL ");
                    crate::kprint::print_u64(c as u64);
                    log_info!(" health: ONLINE (heartbeat ");
                    crate::kprint::print_u64(beat);
                    log_info!(")\n\r");
                }
                2 => {
                    log_info!("CELL ");
                    crate::kprint::print_u64(c as u64);
                    log_info!(" health: STALLED (no heartbeat for ");
                    crate::kprint::print_u64(new_stale);
                    log_info!(" samples) — isolating\n\r");
                }
                _ => {}
            }
        }
    }
}

/// SYNTHOS-086 slice (c1): reset a cell's boot state for
/// ROTATION. Authority-only (cell 0), and ONLY valid against a
/// cell that has ACKED quiescence (KIND_ROTATE ack received —
/// the rotating cell holds no locks and its core is cli+hlt).
///
/// What resets: the tables once-flags (the replacement cell's
/// first AP re-runs ensure_cell_tables → the subsystem inits
/// wholesale-rebuild the per-cell state), the health monitor's
/// view (fresh NeverSeen → the monitor re-learns the replacement
/// cell like a first boot), the cell's heartbeat counter, the
/// kernel-tables bump region (valid because the rotating cell
/// hosted nothing — its tables were empty), and the AP-started
/// flag (so the re-SIPI's wait loop observes the new boot).
///
/// What does NOT reset (deliberate): the cell's MEMORY GRANT and
/// PT pool (089) — the grant is the cell's identity across a
/// rotation; the replacement cell re-inherits them. Honest gap:
/// the old AP stacks (a few pages per rotation) are not freed —
/// cross-cell free is the migration-protocol's job (follow-up
/// slice).
///
/// The 085 state-reset question ("what does it mean to restart a
/// cell whose tables half-exist?") is answered by construction:
/// the quiesce-ack gate means the old cell's tables are ABANDONED
/// (nothing references them — no processes, no shared objects),
/// so wholesale re-carving from the region start is sound.
pub fn reset_cell_for_rotation(cell_id: usize) -> Result<(), &'static str> {
    if id() != 0 {
        return Err("only the authority (cell 0) rotates cells");
    }
    if cell_id == 0 || cell_id >= MAX_CELLS {
        return Err("cannot rotate the authority or a nonexistent cell");
    }

    // Quiesce gate: the caller must have received the rotation
    // ack AND the per-CPU quiesce acks from every CPU of this
    // cell BEFORE calling this (protocol-level evidence; the
    // gates live in the supervisor sequence — see rotation.rs).
    CELL_TABLES_READY[cell_id].store(false, Ordering::Release);
    CELL_TABLES_INIT_DONE[cell_id].store(false, Ordering::Release);
    HEALTH.status[cell_id].store(0, Ordering::Relaxed); // NeverSeen
    HEALTH.stale_for[cell_id].store(0, Ordering::Relaxed);
    CELLS[cell_id].tick_count.store(0, Ordering::Relaxed);
    crate::kernel_tables::reset_region(cell_id);
    // SYNTHOS-088: multi-AP cells — reset the boot-done flag of
    // EVERY CPU of the cell (was AP_STARTED[cell_id], valid only
    // when cpu 1 == cell 1).
    for cpu in cell_cpus(cell_id) {
        crate::smp::reset_ap_started(cpu);
    }
    // SYNTHOS-088: clear the shared-region coordination slots
    // (quiesce/dark requests) so the replacement incarnation is
    // never poised against a stale request. The per-CPU ACK
    // slots stay (generation-stamped — the next rotation's
    // generation differs).
    crate::shared_region::clear_cell_coordination(cell_id);
    // SYNTHOS-088: a quiesced core may have been INIT-reset
    // MID-CRITICAL-SECTION (the tick-context quiesce cannot know
    // what its interrupted context held) — its "held" mutex words
    // are abandoned state. A same-image rotation reuses these
    // statics; a stale word would wedge the first scheduler
    // lock() forever. Force every cell mutex free — the same
    // wholesale-abandonment argument as the tables reset (the
    // quiesce-ack gate guarantees no CPU of this cell runs).
    CELLS[cell_id].abandon_locks();

    // SYNTHOS-086 slice (c2a): write the rotation handoff — the
    // replacement image's early AP path installs its CELLS[cell_id]
    // allocator pointers from this block (its own statics were
    // never initialized: the BSP that ran memory::init belongs to
    // the OLD image). Generation 2: the gauntlet rotates once —
    // the counter becomes per-rotation state when multi-rotation
    // lands (follow-up slice).
    // SYNTHOS-086 slice (c2b): the handoff also carries the STAGED
    // IMAGE's grant block when a patched image was staged (the
    // replacement's fresh allocator marks it used — see memory::
    // install_grant_from_handoff); zero frames on a same-image
    // rotation.
    let (image_block_base, image_block_frames) = crate::loader::cell_image::image_block();
    crate::shared_region::write_handoff(
        CELLS[cell_id].frame_base_addr.load(Ordering::Acquire) as u64,
        CELLS[cell_id].frame_grant_frames.load(Ordering::Acquire) as u64,
        CELLS[cell_id].pt_frame_base_addr.load(Ordering::Acquire) as u64,
        crate::memory::PT_POOL_FRAMES_PER_CELL as u64,
        2,
        image_block_base,
        image_block_frames,
    );
    Ok(())
}

/// Query a cell's health (best-effort, lock-free).
pub fn health(cell_id: usize) -> CellHealth {
    match HEALTH.status[cell_id].load(Ordering::Relaxed) {
        1 => CellHealth::Online,
        2 => CellHealth::Stalled,
        _ => CellHealth::NeverSeen,
    }
}

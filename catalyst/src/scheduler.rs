#![allow(dead_code)]
//! Process Scheduler
//!
//! Implements a round-robin scheduler with time quantum enforcement and
//! aging-based starvation prevention.
//!
//! Verified Properties (from formal/tla/Scheduler.tla):
//! - MutualExclusion: Only one process runs at a time
//! - StarvationFreedom: Every runnable process eventually executes
//! - QuantumEnforcement: No process exceeds its time quantum
//!
//! Priority inheritance (HIGH-13 audit finding): Not applicable — this
//! scheduler has no priority levels. All processes share equal priority
//! with round-robin fairness enforced by aging. Priority inheritance
//! becomes relevant if/when priority-based scheduling is added.

use catalyst_verified::{
    ProcessId, ProcessState, SchedulerDecision, TimeQuantum, VirtAddr, PAGE_SIZE,
};
use core::sync::atomic::{AtomicU8, AtomicUsize, Ordering};
use polymer_format::ProcessManifest;

/// SYNTHOS-080 slice (b): the process table, slot bitmap, and ready
/// queue are RUNTIME-LENGTH — sized at boot from the effective limit
/// (system_limits::max_processes) and carved once from the
/// kernel_tables region. The compile-time hard cap is gone; the
/// structural cap is the table region's capacity (see system_limits).
/// The cfg(kani) bound remains for the bounded harnesses.
#[cfg(not(kani))]
pub fn table_capacity() -> usize {
    crate::system_limits::max_processes()
}
#[cfg(kani)]
pub fn table_capacity() -> usize {
    4
}

/// Default time quantum (in ticks)
pub const DEFAULT_QUANTUM: TimeQuantum = 10;

const USER_STACK_BASE: u64 = 0x0000_7000_0000_0000;
// SYNTHOS-080 slice (b): 4MB per process (was 4GB — the sparse
// stride crossed 512GB PML4 boundaries past 128 processes; with
// runtime limits up to ~2000 the stride must fit one PML4 entry).
const STACK_REGION_SIZE: u64 = 0x40_0000;
const STACK_MAX_PAGES: usize = 256; // 1MB max stack (demand-paged)
const STACK_INITIAL_PAGES: usize = 4; // 16KB mapped eagerly, rest on demand

/// Process execution context
///
/// Stores minimal CPU state for context switching.
/// This structure is accessed by assembly code in context.rs.
#[derive(Debug, Clone, Copy)]
#[repr(C)]
pub struct ProcessContext {
    pub rip: u64,
    pub rsp: u64,
    pub rflags: u64,
    pub rax: u64,
    pub rbx: u64,
    pub rbp: u64,
    pub r12: u64,
    pub r13: u64,
    pub r14: u64,
    pub r15: u64,
    pub user_mode: bool,
    pub rdi: u64,
    pub rsi: u64,
    pub rdx: u64,
    pub r10: u64,
    pub r8: u64,
    pub r9: u64,
    // RCX and R11 are syscall-scratch per the syscall ABI, but a TIMER
    // preemption can interrupt arbitrary user code that holds live values
    // in them (SYNTHOS-078: silicon's _start stack-probe loop keeps its
    // bound in R11). They are saved/restored across preemption; contexts
    // captured on the syscall path leave them 0 (dead per ABI).
    pub rcx: u64,
    pub r11: u64,
}

impl ProcessContext {
    pub const fn new(entry_point: VirtAddr, stack_top: VirtAddr) -> Self {
        ProcessContext {
            rip: entry_point.as_usize() as u64,
            rsp: stack_top.as_usize() as u64,
            rflags: 0x202,
            rax: 0,
            rbx: 0,
            rbp: 0,
            r12: 0,
            r13: 0,
            r14: 0,
            r15: 0,
            user_mode: true,
            rdi: 0,
            rsi: 0,
            rdx: 0,
            r10: 0,
            r8: 0,
            r9: 0,
            rcx: 0,
            r11: 0,
        }
    }
}

/// Ticks before a waiting process gets priority boost
const AGING_THRESHOLD: usize = 50;

/// Maximum event sources per wait_events call
///
/// SYNTHOS-093 (cfg(kani) slim, 2026-12-25): the sources array is the
/// second-largest mass in ProcessEntry (160 of 1232 bytes). No Kani
/// harness reaches the wait_events syscall paths (wait_syscalls.rs
/// carries no harnesses; the count validation rejects anything above
/// this bound), so under Kani the model carries a bounded 2-source
/// instance through identical code. Host tests and the kernel keep 8.
#[cfg(not(kani))]
pub const MAX_WAIT_SOURCES: usize = 8;
#[cfg(kani)]
pub const MAX_WAIT_SOURCES: usize = 2;

/// An event source kind for wait_events
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum WaitEventKind {
    None = 0,
    Ipc = 1,
    Irq = 2,
}

/// Deterministic vs best-effort event selection
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum WaitMode {
    Deterministic = 0,
    BestEffort = 1,
}

/// A single event source with priority
#[derive(Debug, Clone, Copy)]
pub struct WaitEventSource {
    pub kind: WaitEventKind,
    pub priority: u8,
    pub param: u64,
}

impl WaitEventSource {
    pub const fn empty() -> Self {
        WaitEventSource {
            kind: WaitEventKind::None,
            priority: 0,
            param: 0,
        }
    }
}

/// Result of a fired event
#[derive(Debug, Clone, Copy)]
pub struct WaitEventResult {
    pub kind: WaitEventKind,
    pub param: u64,
}

/// Per-process wait_events state
#[derive(Debug, Clone, Copy)]
pub struct WaitEventsState {
    pub sources: [WaitEventSource; MAX_WAIT_SOURCES],
    pub source_count: u8,
    pub mode: WaitMode,
    pub fired: Option<WaitEventResult>,
    /// User-space pointer for the result (saved across context switch)
    pub result_ptr: u64,
}

impl WaitEventsState {
    pub const fn new() -> Self {
        WaitEventsState {
            sources: [WaitEventSource::empty(); MAX_WAIT_SOURCES],
            source_count: 0,
            mode: WaitMode::Deterministic,
            fired: None,
            result_ptr: 0,
        }
    }
}

/// Number of usable pages for per-process kernel stacks (192KB —
/// sized for ML-DSA-44 verify; SYNTHOS-086 slice (c2b) raised it
/// from 32 pages: the cell-image staging syscall nests the verify
/// chain (fips204 ~70KB of frames) under sys_get_info +
/// stage_from_copy, which overflowed 128KB and smashed the guard
/// canary mid-verify — the spawn path (sys_spawn_data ->
/// load_binary -> verify) was always ~10KB shallower and fit).
pub const KERNEL_STACK_PAGES: usize = 48;
/// Guard page below each kernel stack (canary-filled, detects overflow)
pub const KERNEL_STACK_GUARD_PAGES: usize = 1;
pub const KERNEL_STACK_TOTAL_PAGES: usize = KERNEL_STACK_PAGES + KERNEL_STACK_GUARD_PAGES;
pub const STACK_GUARD_CANARY: u64 = 0xDEAD_CAFE_DEAD_CAFE;

/// Process table entry
#[derive(Debug, Clone, Copy)]
struct ProcessEntry {
    pid: ProcessId,
    state: ProcessState,
    active: bool,
    /// Execution context (None = not started yet)
    context: Option<ProcessContext>,
    /// Virtual address of stack base (bottom, lowest address)
    /// Stack grows downward, so RSP starts at stack_base + PAGE_SIZE
    stack_base: Option<VirtAddr>,
    /// Physical address of process's page table root (CR3 value)
    /// Each process has its own page tables for memory isolation
    cr3: Option<u64>,
    /// Top of per-process kernel stack used for SYSCALL and TSS RSP0
    kernel_stack_top: Option<u64>,
    /// Physical address of first frame of per-process kernel stack
    kernel_stack_base: Option<u64>,
    /// Ticks spent waiting in the ready queue without being scheduled
    ticks_waiting: usize,
    /// Number of frames allocated via SYS_MAP auto-allocation
    allocated_frames: usize,
    /// Intent manifest from .poly binary (None = unrestricted)
    manifest: Option<ProcessManifest>,
    /// Held by PolicyServer pending approval (spawn-hold protocol)
    held_for_policy: bool,
    /// When non-zero, this process is waiting for a reply from a specific PID
    /// (set by SYS_CALL's send_and_block_for_reply). SYS_RECEIVE will only
    /// dequeue messages from this sender, re-queuing others.
    reply_from: u64,
    /// Mandatory security label — bitfield of security categories.
    /// IPC send checks: sender's categories ⊆ receiver's categories (no write-down).
    /// 0 = unclassified (default), bits represent security categories.
    security_label: u64,
    /// PID of the console service this process routes debug_print output to.
    /// 0 = serial-only (earlycon). Inherited by children at spawn.
    console_pid: u64,
    /// Active wait_events state (valid when waiting_on_events == true)
    wait_events: WaitEventsState,
    /// True when this process is blocked via SYS_WAIT_EVENTS
    waiting_on_events: bool,
    /// SYNTHOS-088: PID RESERVATION flag — allocate_pid installs a
    /// placeholder entry (active=true, reserved=true) so a
    /// CONCURRENT allocate_pid on the sibling CPU cannot hand the
    /// same PID to two spawns. The pre-088 allocate/register pair
    /// was two separate lock windows: both CPUs could allocate PID
    /// N, and the second register's `if active { return Ok(()) }`
    /// silently proceeded to OVERWRITE the first process's
    /// CR3/context/stack — two processes in one slot, executing
    /// under the wrong address space (the fourth in-cell race's
    /// root; see the audit §10.8).
    reserved: bool,
    /// Tick at which a sleeping process should wake (0 = not sleeping)
    wake_tick: u64,
    /// Hard-RT state (SYNTHOS-082): Some(..) iff admitted via
    /// sys_rt_admit. None = ordinary round-robin task.
    rt: Option<crate::rt::RtTask>,
    /// SYNTHOS-088: the OWNING CPU of this RT task (global cpu
    /// id; meaningful while rt.is_some()). Partitioned EDF:
    /// every enqueue routes to rt_queues[rt_cpu] and schedule()
    /// pops only its own queue — a pinned task NEVER migrates
    /// (migration is what breaks partitioned-EDF bounds).
    rt_cpu: u8,
    /// SYNTHOS-082: while Some(deadline), this RT task is demoted to
    /// round-robin (WCET overrun) until its current deadline rolls
    /// over, at which point it is re-released into the EDF queue.
    demoted_until_deadline: Option<u64>,
    /// SYNTHOS-083 slice (b): SPORADIC COOLDOWN — the earliest tick
    /// at which this process may be (re-)admitted as RT. Set by
    /// rt_release to the RELEASED JOB'S DEADLINE (== last release +
    /// period — the sporadic-release boundary, the aaf0cbb wake-path
    /// clamp extended to the release-and-readmit path): a fresh
    /// sys_rt_admit before that tick would hand the task a fresh
    /// budget + deadline FASTER THAN ITS PERIOD, letting a cycling
    /// task consume up to ~100% of EDF-priority CPU regardless of
    /// its admitted share (the 082 sleep(0)-escape family, via the
    /// syscall pair). 0 = no constraint (fresh processes; the
    /// tick counter starts at 0).
    rt_sporadic_until: u64,
    /// SYNTHOS-092: PHYSICAL address of this process's FPU/SIMD
    /// save area (one identity-mapped frame, seeded with the
    /// canonical init state at allocation). None only for inactive
    /// slots: spawn fails closed when the frame allocator is
    /// exhausted, and the switch funnel treats a missing area on a
    /// live process as an invariant violation (loud degrade).
    xsave_area: Option<u64>,
}

impl ProcessEntry {
    const fn new() -> Self {
        ProcessEntry {
            pid: ProcessId::new(0),
            state: ProcessState::Blocked,
            active: false,
            reserved: false,
            context: None,
            stack_base: None,
            cr3: None,
            kernel_stack_top: None,
            kernel_stack_base: None,
            ticks_waiting: 0,
            allocated_frames: 0,
            manifest: None,
            held_for_policy: false,
            reply_from: 0,
            security_label: 0,
            console_pid: 0,
            wait_events: WaitEventsState::new(),
            waiting_on_events: false,
            wake_tick: 0,
            rt: None,
            rt_cpu: 0,
            demoted_until_deadline: None,
            rt_sporadic_until: 0,
            xsave_area: None,
        }
    }
}

/// Ready queue (ring buffer, no_std compatible)
/// Matches TLA+ ready_queue variable
struct ReadyQueue {
    processes: &'static mut [Option<ProcessId>],
    head: usize, // Next to dequeue
    tail: usize, // Next to enqueue
    count: usize,
}

impl ReadyQueue {
    const fn new() -> Self {
        ReadyQueue {
            processes: &mut [],
            head: 0,
            tail: 0,
            count: 0,
        }
    }

    /// Test/Kani constructor with backing storage — ReadyQueue::new()
    /// has an empty slice (runtime-length tables, SYNTHOS-080 slice
    /// (b)); the identity-mapped region does not exist outside the
    /// booted kernel.
    #[cfg(any(test, kani))]
    fn with_capacity(limit: usize) -> Self {
        let mut q = ReadyQueue::new();
        q.processes = crate::kernel_tables::alloc_slice(limit).expect("test queue allocation");
        q
    }

    fn capacity(&self) -> usize {
        self.processes.len()
    }

    fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// Reset the queue, KEEPING the boot-allocated slice
    /// (SYNTHOS-080 slice (b): ReadyQueue::new() has an empty slice —
    /// replacing the queue wholesale would orphan the allocation).
    fn clear(&mut self) {
        for slot in self.processes.iter_mut() {
            *slot = None;
        }
        self.head = 0;
        self.tail = 0;
        self.count = 0;
    }

    fn is_full(&self) -> bool {
        self.count == self.capacity()
    }

    /// Enqueue a process (add to tail)
    fn enqueue(&mut self, pid: ProcessId) -> Result<(), ()> {
        if self.is_full() {
            return Err(());
        }

        self.processes[self.tail] = Some(pid);
        self.tail = (self.tail + 1) % self.capacity();
        self.count += 1;
        Ok(())
    }

    /// Dequeue a process (remove from head)
    fn dequeue(&mut self) -> Option<ProcessId> {
        if self.is_empty() {
            return None;
        }

        let pid = self.processes[self.head].take();
        self.head = (self.head + 1) % self.capacity();
        self.count -= 1;
        pid
    }

    /// Remove a specific process from the queue (for blocking a Runnable process)
    fn remove(&mut self, pid: ProcessId) -> bool {
        for i in 0..self.count {
            let idx = (self.head + i) % self.capacity();
            if self.processes[idx] == Some(pid) {
                self.processes[idx] = None;
                // Compact: shift remaining entries
                for j in i..self.count - 1 {
                    let from = (self.head + j + 1) % self.capacity();
                    let to = (self.head + j) % self.capacity();
                    self.processes[to] = self.processes[from];
                    self.processes[from] = None;
                }
                self.count -= 1;
                self.tail = (self.head + self.count) % self.capacity();
                return true;
            }
        }
        false
    }

    /// Check if a process is in the queue
    #[allow(dead_code)]
    fn contains(&self, pid: ProcessId) -> bool {
        for i in 0..self.count {
            let idx = (self.head + i) % self.capacity();
            if let Some(p) = self.processes[idx] {
                if p == pid {
                    return true;
                }
            }
        }
        false
    }
}

/// Pure decision core of tick()'s quantum bookkeeping: a saturating
/// decrement of the calling CPU's remaining quantum.
///
/// SYNTHOS-080 verification backlog (2026-11-20 re-scope): extracted
/// per the verify_pml4_share_count_protocol precedent (memory.rs) —
/// tick() iterates the whole runtime-length process table twice
/// (wake + aging loops, ~700-byte ProcessEntry each), which CBMC
/// cannot symex within 90min/16G; the quantum properties
/// (stops-at-zero, no-underflow) live entirely in this one-line
/// predicate. Scheduler::tick delegates here — the end-to-end
/// delegation is anchored by the passing single-tick harness
/// verify_tick_decrements_quantum, and the concrete multi-tick
/// exhaustion scenarios are host unit tests (tests::test_tick_...).
#[inline]
const fn tick_quantum_step(has_current: bool, quantum: TimeQuantum) -> TimeQuantum {
    if has_current && quantum > 0 {
        quantum - 1
    } else {
        quantum
    }
}

/// Scheduler state
/// Matches TLA+ specification variables (extended for SMP)
pub struct Scheduler {
    /// Process-slot bitmap (replaces the fixed 256-slot TypedPool —
    /// SYNTHOS-080 slice (b): the verified TypedPool's MAX_SLOTS=256
    /// was a second silent cap; the bitmap is runtime-length).
    slot_used: &'static mut [bool],
    processes: &'static mut [ProcessEntry],
    ready_queue: ReadyQueue,
    /// SYNTHOS-088: PARTITIONED per-CPU EDF run queues, indexed
    /// by GLOBAL cpu id (each cell's Scheduler only ever sees its
    /// own CPUs' indices — equivalent to cell-local indexing).
    /// Strictly above ready_queue in the schedule path: RT tasks
    /// run whenever ready on their OWNing CPU; round-robin only
    /// when that CPU's EDF queue is empty. schedule() pops ONLY
    /// the calling CPU's queue — the partitioned-EDF premise (no
    /// work stealing, no migration). The pre-088 single per-cell
    /// queue was global-EDF-within-cell, REJECTED (Dhall effect)
    /// once a cell has more than one scheduling CPU.
    rt_queues: [crate::rt::EdfQueue; crate::acpi::MAX_CPUS],
    /// SYNTHOS-088: per-CPU utilization budgets of admitted RT
    /// tasks, Q32.32 fixed point. Admission is first-fit across
    /// the cell's CPUs (never admits inadmissible load on ANY
    /// one CPU; first-fit availability loss is the recorded
    /// honest gap).
    rt_utilization_fp: [u64; crate::acpi::MAX_CPUS],
    /// SYNTHOS-088: per-CPU admitted-RT counts (plain stack
    /// state — concretely tracked by CBMC, the 082 guard pattern
    /// generalized to arrays). The has_rt fast-path guard makes
    /// every RT branch dead when no RT tasks exist anywhere in
    /// the cell.
    rt_admitted_count: [usize; crate::acpi::MAX_CPUS],
    per_cpu_current: [Option<ProcessId>; crate::acpi::MAX_CPUS],
    per_cpu_quantum: [TimeQuantum; crate::acpi::MAX_CPUS],
    quantum: TimeQuantum,
}

/// SYNTHOS-088: const array of fresh EDF queues (EdfQueue is not
/// Copy — a const fn beats a repeat expression). The literal
/// arity pins acpi::MAX_CPUS = 4 (a change there fails this
/// compile, by design: the per-CPU arrays are topology-coupled).
const fn rt_queues_new() -> [crate::rt::EdfQueue; crate::acpi::MAX_CPUS] {
    [
        crate::rt::EdfQueue::new(),
        crate::rt::EdfQueue::new(),
        crate::rt::EdfQueue::new(),
        crate::rt::EdfQueue::new(),
    ]
}

impl Scheduler {
    pub const fn new() -> Self {
        Scheduler {
            slot_used: &mut [],
            processes: &mut [],
            ready_queue: ReadyQueue::new(),
            rt_queues: rt_queues_new(),
            rt_utilization_fp: [0; crate::acpi::MAX_CPUS],
            rt_admitted_count: [0; crate::acpi::MAX_CPUS],
            per_cpu_current: [None; crate::acpi::MAX_CPUS],
            per_cpu_quantum: [0; crate::acpi::MAX_CPUS],
            quantum: DEFAULT_QUANTUM,
        }
    }

    /// Boot allocation of the runtime-length tables. Called once from
    /// init(); the slices are immutable in length afterwards.
    fn alloc_tables(&mut self, limit: usize) -> Result<(), &'static str> {
        let processes: &'static mut [ProcessEntry] =
            crate::kernel_tables::alloc_slice(limit).ok_or("process table region exhausted")?;
        let slot_used: &'static mut [bool] =
            crate::kernel_tables::alloc_slice(limit).ok_or("process table region exhausted")?;
        let queue: &'static mut [Option<ProcessId>] =
            crate::kernel_tables::alloc_slice(limit).ok_or("process table region exhausted")?;
        // SYNTHOS-082/088: one EDF slot PER PROCESS SLOT, PER CPU
        // (a partitioned queue per CPU; an RT task occupies its
        // table entry and at most one slot of exactly ONE
        // queue). 4x the 082 reservation — bounded by the
        // process limit (4 * limit * 16 bytes).
        let mut i = 0;
        while i < self.rt_queues.len() {
            let rt_queue: &'static mut [Option<crate::rt::RtReady>] =
                crate::kernel_tables::alloc_slice(limit).ok_or("process table region exhausted")?;
            self.rt_queues[i].attach(rt_queue);
            i += 1;
        }
        self.processes = processes;
        self.slot_used = slot_used;
        self.ready_queue.processes = queue;
        Ok(())
    }

    /// Test/Kani constructor with a small capacity (the identity-mapped
    /// table region does not exist outside the booted kernel).
    #[cfg(any(test, kani))]
    pub fn with_capacity(limit: usize) -> Self {
        let mut s = Scheduler::new();
        s.alloc_tables(limit).expect("test table allocation");
        s
    }

    /// The real cpu() reads the per-CPU GS slot via inline asm, which
    /// Kani cannot execute (symbolic value → OOB) and host tests cannot
    /// execute (no per-CPU GS setup → segfault). Kani harnesses and host
    /// tests both run on the BSP; pin CPU 0 there. Both already assume it
    /// (harnesses index per_cpu_current[0] directly).
    #[cfg(any(kani, test))]
    fn cpu() -> usize {
        0
    }

    #[cfg(not(any(kani, test)))]
    fn cpu() -> usize {
        crate::per_cpu::current_cpu_id() as usize
    }

    fn find_process(&mut self, pid: ProcessId) -> Option<&mut ProcessEntry> {
        let idx = pid.as_u64() as usize;
        if idx >= self.processes.len() {
            return None;
        }
        if self.slot_used[idx] && self.processes[idx].active {
            Some(&mut self.processes[idx])
        } else {
            None
        }
    }

    pub fn clear_all_processes(&mut self) {
        for i in 0..self.processes.len() {
            if self.processes[i].active {
                self.slot_used[i] = false;
                self.processes[i].active = false;
            }
        }
        self.ready_queue.clear();
        // SYNTHOS-082/088: RT state resets with the tables —
        // every per-CPU queue and budget.
        let mut i = 0;
        while i < self.rt_queues.len() {
            self.rt_queues[i].clear();
            self.rt_utilization_fp[i] = 0;
            self.rt_admitted_count[i] = 0;
            i += 1;
        }
        self.per_cpu_current = [None; crate::acpi::MAX_CPUS];
        self.per_cpu_quantum = [0; crate::acpi::MAX_CPUS];
    }

    pub fn register_process(&mut self, pid: ProcessId, cr3: u64) -> Result<(), &'static str> {
        let idx = pid.as_u64() as usize;
        if idx >= self.processes.len() {
            return Err("PID out of range");
        }
        // SYNTHOS-080: also enforce the effective boot-derived limit
        // (defense in depth — allocate_pid is the primary gate).
        if idx >= crate::system_limits::max_processes() {
            return Err("Process limit reached");
        }
        if self.slot_used[idx] && self.processes[idx].active {
            return Ok(());
        }
        // SYNTHOS-080 slice (b): start from a FRESH entry — the slot's
        // previous occupant may have left stale wait_events/wake state
        // that nothing else clears (the old static tables got clean
        // state for free at boot; PID reuse did not).
        self.processes[idx] = ProcessEntry::new();
        self.slot_used[idx] = true;
        self.processes[idx].pid = pid;
        self.processes[idx].state = ProcessState::Runnable;
        self.processes[idx].active = true;
        self.processes[idx].cr3 = Some(cr3);

        self.ready_queue
            .enqueue(pid)
            .map_err(|_| "Ready queue full")?;

        Ok(())
    }

    pub fn register_process_held(&mut self, pid: ProcessId, cr3: u64) -> Result<(), &'static str> {
        let idx = pid.as_u64() as usize;
        if idx >= self.processes.len() {
            return Err("PID out of range");
        }
        // SYNTHOS-080: also enforce the effective boot-derived limit
        // (defense in depth — allocate_pid is the primary gate).
        if idx >= crate::system_limits::max_processes() {
            return Err("Process limit reached");
        }
        if self.slot_used[idx] && self.processes[idx].active {
            return Ok(());
        }
        // SYNTHOS-080 slice (b): fresh entry (stale wait_events hazard)
        self.processes[idx] = ProcessEntry::new();
        self.slot_used[idx] = true;
        self.processes[idx].pid = pid;
        self.processes[idx].state = ProcessState::Blocked;
        self.processes[idx].active = true;
        self.processes[idx].cr3 = Some(cr3);
        self.processes[idx].held_for_policy = true;
        Ok(())
    }

    /// Schedule next process for the calling CPU.
    ///
    /// SYNTHOS-082: the EDF queue is strictly above round-robin —
    /// an admitted RT task that is ready always runs before any
    /// non-RT task; round-robin (with its aging) only runs when no
    /// RT task is ready.
    pub fn schedule(&mut self) -> SchedulerDecision {
        let cpu = Self::cpu();
        if self.per_cpu_current[cpu].is_some() {
            return SchedulerDecision::Continue;
        }

        // SYNTHOS-088: PARTITIONED EDF — pop ONLY the calling
        // CPU's queue (a pinned RT task never runs elsewhere; no
        // work stealing, no migration).
        if let Some(ready) = self.rt_queues[cpu].pop_earliest() {
            if let Some(entry) = self.find_process(ready.pid) {
                entry.state = ProcessState::Running;
                entry.ticks_waiting = 0;
                self.per_cpu_current[cpu] = Some(ready.pid);
                // RT tasks are not quantum-limited (their budget is
                // the wcet demotion check in tick()); the quantum is
                // reset for the eventual demotion fallback.
                self.per_cpu_quantum[cpu] = self.quantum;

                return SchedulerDecision::SwitchTo(ready.pid);
            }
            // Stale entry (process died while queued): dropped here;
            // fall through to the round-robin pick in this same call.
        }

        if let Some(next_pid) = self.ready_queue.dequeue() {
            if let Some(entry) = self.find_process(next_pid) {
                entry.state = ProcessState::Running;
                entry.ticks_waiting = 0;
                self.per_cpu_current[cpu] = Some(next_pid);
                self.per_cpu_quantum[cpu] = self.quantum;

                return SchedulerDecision::SwitchTo(next_pid);
            }
        }

        SchedulerDecision::Idle
    }

    /// SYNTHOS-088: the cell's DESIGNATED TICKER — its lowest
    /// CPU per the static map. Only the designated ticker drives
    /// the cell's SHARED tick work (time advance, heartbeat,
    /// sleep wakes, demotion rollover, aging, IRQ-wakeup drain):
    /// single-writer by construction. With two CPUs in one cell,
    /// letting every core tick the shared state turned the wake
    /// loop into a second scheduler-side requeue source racing
    /// the preempt/yield path (root-caused via bisection: gating
    /// the sibling's SCHEDULING did not fix the boot; gating its
    /// TIMER did — the 088 in-cell race's last open instance).
    /// Per-CPU work (the calling CPU's quantum, its RT budget
    /// accounting) still runs on every core's own tick.
    fn is_designated_ticker(&self) -> bool {
        let cpu = Self::cpu();
        let cell_id = crate::cells::cell_of_cpu(cpu);
        (0..crate::acpi::MAX_CPUS).any(|c| crate::cells::cell_of_cpu(c) == cell_id) && {
            // the cell's LOWEST cpu id is the ticker
            let base = (0..crate::acpi::MAX_CPUS)
                .find(|c| crate::cells::cell_of_cpu(*c) == cell_id)
                .unwrap_or(0);
            cpu == base
        }
    }

    /// Tick: decrement calling CPU's quantum, wake sleeping processes, age waiting.
    pub fn tick(&mut self) {
        let cpu = Self::cpu();
        // SYNTHOS-088: the shared tick work is the designated
        // ticker's job (see is_designated_ticker). Non-tickers
        // only advance their own quantum/RT accounting below.
        let shared = self.is_designated_ticker();
        let now = if shared {
            cell().tick_count.fetch_add(1, Ordering::Relaxed) + 1
        } else {
            cell().tick_count.load(Ordering::Relaxed)
        };
        // SYNTHOS-086 slice (c2a): non-authority cells publish
        // their heartbeat to the shared slot — the authority's
        // monitor cannot read a replacement image's statics after
        // a rotation, so the beat must cross images via fixed
        // physical memory (see cells::sample_health).
        // SYNTHOS-088: the designated ticker publishes (once per
        // cell tick — a sibling publishing too would double-count
        // the beat and skew the health monitor's stall window).
        if shared && crate::cells::id() != 0 {
            crate::shared_region::heartbeat(crate::cells::id()).fetch_add(1, Ordering::Relaxed);
        }
        // SYNTHOS-082/088: hoisted RT fast-path guard (plain stack
        // state — concretely trackable; see rt_admitted_count).
        // With no admitted RT tasks on ANY of the cell's CPUs,
        // every RT branch below is dead code.
        let has_rt = self.rt_admitted_count.iter().any(|&c| c > 0);

        self.per_cpu_quantum[cpu] = tick_quantum_step(
            self.per_cpu_current[cpu].is_some(),
            self.per_cpu_quantum[cpu],
        );

        // SYNTHOS-082: RT budget accounting for the current task.
        // The declared wcet is enforced (not trusted): overrun
        // demotes the task to round-robin for the rest of the
        // period, preserving the deadline guarantee for the honest
        // tasks. Exactly-at-wcet does NOT demote.
        //
        // Demotion does NOT clear per_cpu_current here — the
        // interrupted task's context is only saved in the preemption
        // path (timer_interrupt_inner -> update_context ->
        // yield_current). Clearing current in tick() would orphan a
        // task that keeps executing on the CPU. Instead: mark it
        // demoted and zero the quantum; should_yield() then returns
        // true (demoted current follows round-robin rules) and the
        // standard preemption path performs the context save and
        // requeues the task into round-robin via yield_current().
        if has_rt {
            if let Some(current_pid) = self.per_cpu_current[cpu] {
                let idx = current_pid.as_u64() as usize;
                if idx < self.processes.len() && self.processes[idx].active {
                    if let Some(rt) = self.processes[idx].rt.as_mut() {
                        let already_demoted = self.processes[idx].demoted_until_deadline.is_some();
                        rt.budget_used = rt.budget_used.saturating_add(1);
                        // SYNTHOS-083: the demotion boundary uses
                        // the class-normalized effective wcet
                        // (== the declared wcet on uniform
                        // hardware — identical behavior).
                        if !already_demoted && crate::rt::should_demote(rt.budget_used, rt.wcet_eff)
                        {
                            rt.overruns = rt.overruns.saturating_add(1);
                            // Demoted for the rest of this period: the RT
                            // state stays (utilization still reserved) but
                            // the task competes in round-robin until its
                            // deadline rolls over.
                            self.processes[idx].demoted_until_deadline = Some(rt.deadline);
                            self.per_cpu_quantum[cpu] = 0;
                        }
                    }
                }
            }
        }

        // Wake sleeping processes whose deadline has passed.
        // Queue inserts use direct disjoint-field access (a method
        // call on self would conflict with the processes borrow).
        // SYNTHOS-088: designated-ticker only (shared state).
        if shared {
            for entry in self.processes.iter_mut() {
                if entry.active
                    && entry.state == ProcessState::Blocked
                    && entry.wake_tick > 0
                    && entry.wake_tick <= now
                {
                    entry.wake_tick = 0;
                    entry.state = ProcessState::Runnable;
                    // SYNTHOS-082: waking an RT task starts a NEW job only
                    // at/after the deadline (job boundary — see the
                    // sleep(0)-escape note in release_rt_job); an early
                    // wake RESUMES the current job (deadline/budget
                    // preserved, demotion held until rollover).
                    let rt_ready = has_rt
                        && match entry.rt.as_mut() {
                            Some(rt) => {
                                if now >= rt.deadline {
                                    rt.deadline = now + rt.period;
                                    rt.budget_used = 0;
                                    entry.demoted_until_deadline = None;
                                }
                                true
                            }
                            None => false,
                        };
                    let pid = entry.pid;
                    let demoted = entry.demoted_until_deadline.is_some();
                    if rt_ready && !demoted {
                        let deadline = entry.rt.as_ref().unwrap().deadline;
                        // SYNTHOS-088: route to the OWNING CPU's queue —
                        // a wake fired by this CPU's tick must land in
                        // the queue the owner's schedule() drains (all
                        // under the cell's scheduler lock).
                        let owner = entry.rt_cpu as usize % crate::acpi::MAX_CPUS;
                        let _ = self.rt_queues[owner].insert(crate::rt::RtReady { pid, deadline });
                    } else {
                        let _ = self.ready_queue.enqueue(pid);
                    }
                }
            }
        }
        // SYNTHOS-082: demotion rollover — a demoted RT task is
        // re-released into the EDF queue when its period deadline
        // passes (fresh deadline, budget reset, demotion lifted).
        // Skipped entirely when no RT tasks exist (fast path).
        // SYNTHOS-088: designated-ticker only (shared state).
        if shared && has_rt {
            for i in 0..self.processes.len() {
                let re_release = match self.processes[i].demoted_until_deadline {
                    Some(d) if now >= d => true,
                    _ => false,
                };
                if !re_release {
                    continue;
                }
                let pid = self.processes[i].pid;
                let was_runnable = self.processes[i].state == ProcessState::Runnable;
                if let Some(rt) = self.processes[i].rt.as_mut() {
                    rt.deadline = now + rt.period;
                    rt.budget_used = 0;
                }
                self.processes[i].demoted_until_deadline = None;
                if was_runnable && !self.per_cpu_current.contains(&Some(pid)) {
                    self.ready_queue.remove(pid);
                    let _ = self.enqueue_ready_or_edf(pid);
                }
            }
        }

        // Age all runnable processes waiting in the ready queue
        // (hoisted: current_is_rt reads self.processes, which the
        // loop borrows mutably). SYNTHOS-088: designated-ticker
        // only (shared state).
        let cur_is_rt = self.current_is_rt(cpu);
        if shared {
            for entry in self.processes.iter_mut() {
                if entry.active && entry.state == ProcessState::Runnable {
                    let running_on_any = self.per_cpu_current.contains(&Some(entry.pid));
                    if !running_on_any {
                        entry.ticks_waiting = entry.ticks_waiting.saturating_add(1);
                        // SYNTHOS-082: the aging boost may not preempt an
                        // RT current — the EDF deadline order (and only
                        // the demotion invariant) governs RT preemption.
                        if entry.ticks_waiting >= AGING_THRESHOLD
                            && self.per_cpu_quantum[cpu] > 1
                            && !cur_is_rt
                        {
                            self.per_cpu_quantum[cpu] = 0;
                        }
                    }
                }
            }
        }
        // Drain IRQ wakeup flags for processes blocked on wait_events.
        // SYNTHOS-088: designated-ticker only (shared state).
        if shared {
            self.drain_irq_wakeups();
        }
    }

    /// Enqueue a runnable process into the right queue: the EDF queue
    /// if it is a currently-RT (and not demoted) task, else the
    /// round-robin ready queue.
    fn enqueue_ready_or_edf(&mut self, pid: ProcessId) -> Result<(), ()> {
        if self.rt_admitted_count.iter().all(|&c| c == 0) {
            return self.ready_queue.enqueue(pid);
        }
        let idx = pid.as_u64() as usize;
        let use_edf = idx < self.processes.len()
            && self.processes[idx].active
            && self.processes[idx].rt.is_some()
            && self.processes[idx].demoted_until_deadline.is_none();
        if use_edf {
            let deadline = self.processes[idx].rt.as_ref().unwrap().deadline;
            // SYNTHOS-088: the OWNER's queue, not the caller's.
            let owner = self.processes[idx].rt_cpu as usize % crate::acpi::MAX_CPUS;
            self.rt_queues[owner].insert(crate::rt::RtReady { pid, deadline })
        } else {
            self.ready_queue.enqueue(pid)
        }
    }

    /// SYNTHOS-082: fresh job release for an RT task (new absolute
    /// deadline one period out, budget reset, demotion lifted).
    /// No-op for non-RT tasks.
    fn release_rt_job(&mut self, pid: ProcessId) {
        if self.rt_admitted_count.iter().all(|&c| c == 0) {
            return;
        }
        let now = cell().tick_count.load(Ordering::Relaxed);
        let idx = pid.as_u64() as usize;
        if idx >= self.processes.len() || !self.processes[idx].active {
            return;
        }
        // SYNTHOS-082 slice (c) finding: fresh release ONLY at/after
        // the current deadline (job boundary). An early unblock
        // (IPC reply, sleep(0)) RESUMES the current job — deadline
        // and budget preserved, demotion not lifted. Unconditional
        // fresh-release let a lying task sleep(0)-cycle past its
        // demotion, consuming up to (wcet+1)/(wcet+2) CPU.
        if let Some(rt) = self.processes[idx].rt.as_mut() {
            if now >= rt.deadline {
                rt.deadline = now + rt.period;
                rt.budget_used = 0;
                self.processes[idx].demoted_until_deadline = None;
            }
        }
    }

    /// Is the given CPU currently running a live (undemoted) RT task?
    /// A demoted RT task competes as round-robin.
    fn current_is_rt(&self, cpu: usize) -> bool {
        if self.rt_admitted_count.iter().all(|&c| c == 0) {
            return false;
        }
        if let Some(pid) = self.per_cpu_current[cpu] {
            let idx = pid.as_u64() as usize;
            idx < self.processes.len()
                && self.processes[idx].active
                && self.processes[idx].rt.is_some()
                && self.processes[idx].demoted_until_deadline.is_none()
        } else {
            false
        }
    }

    /// Absolute deadline of the current job on this CPU, if RT.
    fn current_rt_deadline(&self, cpu: usize) -> Option<u64> {
        if self.rt_admitted_count.iter().all(|&c| c == 0) {
            return None;
        }
        let pid = self.per_cpu_current[cpu]?;
        let idx = pid.as_u64() as usize;
        if idx < self.processes.len() && self.processes[idx].active {
            self.processes[idx].rt.as_ref().map(|rt| rt.deadline)
        } else {
            None
        }
    }

    /// Yield: calling CPU voluntarily gives up its current process.
    pub fn yield_current(&mut self) {
        let cpu = Self::cpu();
        if let Some(current_pid) = self.per_cpu_current[cpu] {
            if let Some(entry) = self.find_process(current_pid) {
                entry.state = ProcessState::Runnable;
            }
            // SYNTHOS-082: an RT task that yields mid-job keeps its
            // current deadline (yielding must never extend a
            // deadline — EDF correctness requires it). A demoted task
            // goes to round-robin like any non-RT task. The
            // rt_admitted_count guard is the concrete fast path (and
            // keeps CBMC out of the EDF branch when no RT tasks
            // exist — nondeterministic table reads otherwise make
            // rt_queue.count symbolic and OOM the solver).
            let is_rt_undemoted = self.rt_admitted_count.iter().any(|&c| c > 0) && {
                let idx = current_pid.as_u64() as usize;
                idx < self.processes.len()
                    && self.processes[idx].rt.is_some()
                    && self.processes[idx].demoted_until_deadline.is_none()
            };
            if is_rt_undemoted {
                let idx2 = current_pid.as_u64() as usize;
                let deadline = self.processes[idx2].rt.as_ref().unwrap().deadline;
                // SYNTHOS-088: the owner's queue (== this CPU for a
                // normally-pinned task; the admit-while-running-
                // elsewhere transient re-roots on next yield).
                let owner = self.processes[idx2].rt_cpu as usize % crate::acpi::MAX_CPUS;
                let _ = self.rt_queues[owner].insert(crate::rt::RtReady {
                    pid: current_pid,
                    deadline,
                });
            } else {
                let _ = self.ready_queue.enqueue(current_pid);
            }
            self.per_cpu_current[cpu] = None;
            self.per_cpu_quantum[cpu] = 0;
        }
    }

    /// Block a process (must be running on the calling CPU).
    pub fn block(&mut self, pid: ProcessId) -> Result<(), &'static str> {
        let cpu = Self::cpu();
        if self.per_cpu_current[cpu] != Some(pid) {
            return Err("Process is not current");
        }

        let idx = pid.as_u64() as usize;
        if idx >= self.processes.len() || !self.processes[idx].active {
            return Err("Process not found");
        }

        if self.processes[idx].state != ProcessState::Running {
            return Err("Process is not running");
        }

        self.processes[idx].state = ProcessState::Blocked;
        self.per_cpu_current[cpu] = None;
        self.per_cpu_quantum[cpu] = 0;

        Ok(())
    }

    /// Unblock a process (make it runnable)
    /// Implements TLA+ Unblock(p) action
    pub fn unblock(&mut self, pid: ProcessId) -> Result<(), &'static str> {
        if let Some(entry) = self.find_process(pid) {
            if !entry.state.is_blocked() {
                return Err("Process is not blocked");
            }

            entry.state = ProcessState::Runnable;
            // SYNTHOS-082: unblocking an RT task is a new job
            // release (fresh deadline, budget reset).
            self.release_rt_job(pid);
            self.enqueue_ready_or_edf(pid)
                .map_err(|_| "Ready queue full")?;

            log_trace!("unblocked PID ");
            #[cfg(feature = "trace-log")]
            crate::kprint::print_u64(pid.as_u64());
            log_trace!("\n\r");
            Ok(())
        } else {
            Err("Process not found")
        }
    }

    /// Unblock a process waiting on wait_events, if the event kind matches.
    /// Sets the fired result so the re-entering syscall knows what woke it.
    pub fn unblock_for_event(
        &mut self,
        pid: ProcessId,
        kind: WaitEventKind,
        param: u64,
    ) -> Result<(), &'static str> {
        if let Some(entry) = self.find_process(pid) {
            if !entry.state.is_blocked() {
                return Ok(());
            }

            // SYNTHOS-088 RECOVERY: a HELD-for-policy process
            // stays blocked — a message delivered before the
            // PolicyServer's approval must NOT run it (the
            // spawn-hold protocol's whole point). The message
            // stays queued; the policy's resume (INFO_RESUME_
            // PROCESS) performs the unblock. Previously the
            // !waiting_on_events branch below force-unblocked a
            // held process on ANY send (the rt_gauntlet parent's
            // config send ran the workers before approval and
            // made the policy's resume fail "not blocked").
            if entry.held_for_policy {
                return Ok(());
            }

            if !entry.waiting_on_events {
                entry.state = ProcessState::Runnable;
                self.release_rt_job(pid);
                self.enqueue_ready_or_edf(pid)
                    .map_err(|_| "Ready queue full")?;
                return Ok(());
            }

            // Check if this event kind is in the wait list
            let matched = entry.wait_events.sources[..entry.wait_events.source_count as usize]
                .iter()
                .any(|s| match (s.kind, kind) {
                    (WaitEventKind::Ipc, WaitEventKind::Ipc) => true,
                    (WaitEventKind::Irq, WaitEventKind::Irq) => s.param == param,
                    _ => false,
                });

            if !matched {
                return Ok(());
            }

            entry.wait_events.fired = Some(WaitEventResult { kind, param });
            entry.waiting_on_events = false;
            entry.state = ProcessState::Runnable;
            self.release_rt_job(pid);
            self.enqueue_ready_or_edf(pid)
                .map_err(|_| "Ready queue full")?;
            Ok(())
        } else {
            Err("Process not found")
        }
    }

    /// Drain IRQ wakeup flags — called from tick() which already holds the lock.
    fn drain_irq_wakeups(&mut self) {
        // SYNTHOS-085 slice (d): IRQ forwards are drained only by
        // the cell that OWNS the device (per the device-ownership
        // table). A non-owner draining would swap-clear
        // wakeup_pending flags belonging to the owner's processes
        // and drop the wakeups (unblock_for_event on this cell's
        // tables finds no such PID).
        for fwd in crate::interrupts::irq_forwards_iter() {
            if crate::cells::device_owner(
                fwd.vector.load(core::sync::atomic::Ordering::Relaxed) as u8
            ) != crate::cells::id()
            {
                continue; // not ours: leave the pending flag for the owner
            }
            if fwd
                .wakeup_pending
                .swap(false, core::sync::atomic::Ordering::AcqRel)
            {
                let pid = ProcessId::new(fwd.pid.load(core::sync::atomic::Ordering::Relaxed));
                let vector = fwd.vector.load(core::sync::atomic::Ordering::Relaxed);
                let _ = self.unblock_for_event(pid, WaitEventKind::Irq, vector as u64);
            }
        }
    }

    /// Get current running process on the calling CPU.
    pub fn current(&self) -> Option<ProcessId> {
        self.per_cpu_current[Self::cpu()]
    }

    /// Get remaining quantum for calling CPU.
    pub fn quantum_remaining(&self) -> TimeQuantum {
        self.per_cpu_quantum[Self::cpu()]
    }

    /// Check if calling CPU should call schedule().
    pub fn should_schedule(&self) -> bool {
        let cpu = Self::cpu();
        self.per_cpu_current[cpu].is_none()
            && (!self.ready_queue.is_empty() || !self.rt_queues[cpu].is_empty())
    }

    /// Check if calling CPU's current process should yield.
    ///
    /// SYNTHOS-082 preemption rules:
    /// - RT current: yields only to a ready RT task with a strictly
    ///   earlier deadline (EDF order). Round-robin aging may NOT
    ///   preempt an RT task.
    /// - Non-RT (or demoted) current: yields on quantum expiry or
    ///   whenever any RT task is ready (EDF strictly above RR).
    pub fn should_yield(&self) -> bool {
        let cpu = Self::cpu();
        if self.per_cpu_current[cpu].is_none() {
            return false;
        }
        if self.current_is_rt(cpu) {
            match (
                self.rt_queues[cpu].peek_earliest(),
                self.current_rt_deadline(cpu),
            ) {
                (Some(earliest), Some(cur_deadline)) => earliest.deadline < cur_deadline,
                _ => false,
            }
        } else {
            // SYNTHOS-088: partitioned — only THIS CPU's ready RT
            // load preempts round-robin (another CPU's EDF queue
            // is none of this CPU's business).
            self.per_cpu_quantum[cpu] == 0 || !self.rt_queues[cpu].is_empty()
        }
    }

    /// SYNTHOS-082/088/083: admit a process as hard real-time,
    /// PINNED to one CPU of this cell.
    ///
    /// The admission control IS the deadline guarantee:
    /// PARTITIONED first-fit across the cell's per-CPU budgets —
    /// candidates are [explicit `pin`] or [the caller's CPU,
    /// then the cell's other CPUs]; the first budget that keeps
    /// that CPU's U <= U_MAX wins and the task is PINNED there
    /// (`rt_cpu`; every wake/unblock routes to the owner's
    /// queue; NO migration — migration is what breaks
    /// partitioned-EDF bounds).
    ///
    /// SYNTHOS-083 slice (a) — SPEED-NORMALIZED, CLASS-SCOPED:
    /// the declared `wcet` is at the FASTEST class's reference
    /// speed; a candidate CPU admits only if the task's
    /// CLASS-NORMALIZED utilization (see rt::admission_accepts_
    /// class, which uses topology::capacity_of(c)) fits that
    /// CPU's remaining budget. `class_mask` is the
    /// capability-style CPU-set constraint (bit b = class b
    /// allowed; 0 = any class): a candidate whose class is not
    /// allowed is never tried, and an explicit pin to a
    /// disallowed class is rejected outright. PIN-TO-CLASS: the
    /// task NEVER migrates between speed classes (topology.rs
    /// module doc) — the stored `wcet_eff` is fixed at admit
    /// time against the owning CPU's boot-constant capacity.
    ///
    /// SYNTHOS-083 slice (b) — THE MIGRATION DECISION (pin-to-class,
    /// confirmed): "migration" between speed classes is EQUIVALENT
    /// to release + a new admission with a constrained mask — the
    /// class-aware first-fit over the new mask IS the class-level
    /// load balancer, run at admission time. The user-space
    /// sequence `sys_rt_release(); sys_rt_admit(..., new_mask)` is
    /// therefore the deployed release-and-readmit policy,
    /// self-service (see rt_release's boundary note); no kernel
    /// migration API is added (the mask IS the migration policy,
    /// decided up-front — a task wanting spillover requests both
    /// classes at admit).
    ///
    /// Honest gap (088): first-fit can REJECT an admissible set
    /// (bin packing); it never admits inadmissible load on any
    /// one CPU. Rejections: unknown process, already RT, the
    /// sporadic cooldown (slice (b) — re-admission before the
    /// released job's deadline), invalid parameters (period/wcet
    /// zero, wcet > period), pin outside the caller's cell, pin
    /// to a disallowed class, or no allowed budget in the cell
    /// fits.
    pub fn rt_admit(
        &mut self,
        pid: ProcessId,
        period: u64,
        wcet: u64,
        pin: u8,
        class_mask: u64,
    ) -> Result<(), &'static str> {
        let idx = pid.as_u64() as usize;
        if idx >= self.processes.len() || !self.processes[idx].active {
            return Err("Process not found");
        }
        if self.processes[idx].rt.is_some() {
            return Err("Process is already RT");
        }
        // SYNTHOS-083 slice (b): the SPORADIC COOLDOWN — a task that
        // released its RT status may not be re-admitted before the
        // released job's deadline (last release + period). Without
        // this clamp the sys_rt_release/sys_rt_admit pair would hand
        // a cycling task fresh budgets + deadlines faster than its
        // period, breaking the sporadic discipline the utilization
        // test assumes (the 082 sleep(0)-escape family — the wake
        // path was clamped in aaf0cbb, this closes the syscall
        // path). Refusal is availability-only (fail-closed,
        // ERR_OUT_OF_RESOURCES at the syscall layer — "no admission
        // NOW, retry after the boundary", the 086 patch-window
        // precedent) and bounds a re-admitting liar to its declared
        // (wcet+1)/period per period — the 082 demotion cost model.
        let now = cell().tick_count.load(Ordering::Relaxed);
        if now < self.processes[idx].rt_sporadic_until {
            return Err("RT sporadic cooldown");
        }
        if period == 0 || wcet == 0 {
            return Err("Invalid RT parameters");
        }
        if wcet > period {
            return Err("WCET exceeds period");
        }

        // Candidate CPUs, cell-local (the Scheduler instance is
        // the caller's cell's — a pin in another cell would
        // route the task to a queue this instance never drains).
        let cpu = Self::cpu();
        let cell_id = crate::cells::cell_of_cpu(cpu);
        let online = crate::acpi::cpu_count();
        let mut candidates = [usize::MAX; crate::acpi::MAX_CPUS];
        let mut n_cand = 0usize;
        if pin != crate::rt::RT_PIN_AUTO {
            let p = pin as usize;
            // SYNTHOS-086 slice (e) BUG FOUND by the RT rotation
            // probe: the pin's CELL check alone is unsound — the
            // static topology map (cell_of_cpu) is smp-count
            // independent, so at -smp 2 an explicit pin to CPU 2
            // (cell 0 on the 2x2 map but NOT ONLINE) was ACCEPTED
            // and the task STRANDED on a queue no CPU drains
            // (observed: a probe worker silent forever in its
            // sleep-wake loop). An offline CPU's queue must never
            // receive a pinned task.
            if p >= online {
                return Err("Pin to a CPU that is not online");
            }
            if p >= crate::acpi::MAX_CPUS || crate::cells::cell_of_cpu(p) != cell_id {
                return Err("Pin outside the caller's cell");
            }
            // SYNTHOS-083: the class constraint applies to an
            // explicit pin too — a pinned admit onto a disallowed
            // class would defeat the capability mask.
            if !crate::topology::class_allowed(class_mask, crate::topology::class_of(p)) {
                return Err("Pin to a disallowed speed class");
            }
            candidates[n_cand] = p;
            n_cand += 1;
        } else {
            // First-fit from the caller (locality), then the
            // cell's remaining CPUs. Offline CPUs are skipped
            // (the stranding hazard above applies to first-fit
            // too — a budget-forced fit onto an offline CPU's
            // queue would strand the task identically).
            // SYNTHOS-083: so are CPUs whose speed class is
            // EXCLUDED by the caller's class mask — the
            // class-aware first-fit never even tries them.
            candidates[n_cand] = cpu;
            n_cand += 1;
            for c in 0..crate::acpi::MAX_CPUS {
                if c < online && c != cpu && crate::cells::cell_of_cpu(c) == cell_id {
                    candidates[n_cand] = c;
                    n_cand += 1;
                }
            }
        }

        // The pure class-aware first-fit decision over the
        // candidate budgets (each tested against ITS OWN class's
        // capacity — the normalization is per candidate).
        let mut chosen: Option<usize> = None;
        for i in 0..n_cand {
            let c = candidates[i];
            if !crate::topology::class_allowed(class_mask, crate::topology::class_of(c)) {
                continue;
            }
            let cap = crate::topology::capacity_of(c);
            if crate::rt::admission_accepts_class(self.rt_utilization_fp[c], wcet, period, cap) {
                chosen = Some(c);
                break;
            }
        }
        let target = chosen.ok_or("Utilization budget exhausted")?;
        let wcet_eff = crate::rt::wcet_effective(wcet, crate::topology::capacity_of(target))
            .ok_or("Utilization budget exhausted")?;
        let task_fp = crate::rt::task_utilization_fp(wcet_eff, period)
            .ok_or("Utilization budget exhausted")?;
        self.rt_utilization_fp[target] += task_fp;
        self.rt_admitted_count[target] += 1;

        // `now` was read at admission entry (under the scheduler
        // lock, so it is stable through this call — the tick ISR
        // takes the same lock).
        let task = crate::rt::RtTask::new_with_effective(period, wcet, wcet_eff, now + period);
        self.processes[idx].rt = Some(task);
        self.processes[idx].rt_cpu = target as u8;
        self.processes[idx].demoted_until_deadline = None;
        // The admission consumed the cooldown (a fresh sporadic
        // release begins; the next one is set at release time).
        self.processes[idx].rt_sporadic_until = 0;

        // If runnable and sitting in the round-robin queue, move it
        // to the OWNER's EDF queue (fresh job release).
        if self.processes[idx].state == ProcessState::Runnable
            && !self.per_cpu_current.contains(&Some(pid))
        {
            self.ready_queue.remove(pid);
            let _ = self.rt_queues[target].insert(crate::rt::RtReady {
                pid,
                deadline: task.deadline,
            });
        }
        Ok(())
    }

    /// SYNTHOS-088 Stage 4 (086 slice (e) interlock): release
    /// EVERY admitted RT task on this cell — the admission-aware
    /// rotation gate. A rotation stalls the cell's CPUs for a
    /// bounded window; no RT deadline guarantee may be
    /// outstanding across it (the demotion is the documented
    /// policy choice: refusing would force the operator to do
    /// the same by hand). Returns how many tasks were demoted.
    pub fn rt_release_all(&mut self) -> usize {
        if self.rt_admitted_count.iter().all(|&c| c == 0) {
            return 0; // fast path (concrete guard, CBMC-friendly)
        }
        let mut n = 0usize;
        for i in 0..self.processes.len() {
            if self.processes[i].active && self.processes[i].rt.is_some() {
                let pid = self.processes[i].pid;
                if self.rt_release(pid).is_ok() {
                    n += 1;
                }
            }
        }
        n
    }

    /// SYNTHOS-086 slice (e) (bounded-stall fold): release only
    /// the admitted RT tasks PINNED to `cpu` — the per-CPU half of
    /// the rotation gate. A rotation (or the staging that precedes
    /// it) stalls only the CALLER's cell-0 CPU for the window's
    /// duration (kernel-mode non-preemptability: the timer ISR's
    /// preempt path requires user mode, so the stalled CPU cannot
    /// dispatch user tasks even though its ticks keep firing);
    /// tasks pinned to a SIBLING cell-0 CPU keep their guarantees
    /// (their only interference is the non-preemptible shared
    /// sections, B_np « one tick — inside the 5% U_max margin).
    /// Mirrors rt_release_all's per-entry discipline; returns how
    /// many tasks were demoted.
    pub fn rt_release_cpu(&mut self, cpu: usize) -> usize {
        let owner = cpu % crate::acpi::MAX_CPUS;
        if self.rt_admitted_count.iter().all(|&c| c == 0) {
            return 0; // fast path (concrete guard, CBMC-friendly)
        }
        if self.rt_admitted_count[owner] == 0 {
            return 0; // nothing pinned here
        }
        let mut n = 0usize;
        for i in 0..self.processes.len() {
            if self.processes[i].active
                && self.processes[i].rt.is_some()
                && (self.processes[i].rt_cpu as usize % crate::acpi::MAX_CPUS) == owner
            {
                let pid = self.processes[i].pid;
                if self.rt_release(pid).is_ok() {
                    n += 1;
                }
            }
        }
        n
    }

    /// SYNTHOS-082: release a process's RT status (voluntary or on
    /// exit). Returns the utilization to the budget and moves the
    /// task back to round-robin.
    pub fn rt_release(&mut self, pid: ProcessId) -> Result<(), &'static str> {
        let idx = pid.as_u64() as usize;
        if idx >= self.processes.len() || !self.processes[idx].active {
            return Err("Process not found");
        }
        let task = match self.processes[idx].rt.take() {
            Some(t) => t,
            None => return Err("Process is not RT"),
        };
        // SYNTHOS-083 slice (b): the RELEASE-AND-READMIT BOUNDARY.
        // What the kernel promises across this transition: NOTHING —
        // the in-flight job's remaining guarantee is FORFEIT here
        // (explicitly, not at a job boundary: the forfeit window is
        // the task's own choice, bounded by its remaining budget,
        // and never touches other tasks' guarantees — the share is
        // returned atomically below). The task competes round-robin
        // until re-admission, which (a) re-runs the full class-aware
        // admission test against the new mask/pin, and (b) is
        // clamped by the SPORADIC COOLDOWN to the released job's
        // deadline — re-admission is a FRESH sporadic release
        // (deadline = now + period, budget reset; the 082
        // discipline), never a continuation.
        self.processes[idx].rt_sporadic_until = task.deadline;
        // SYNTHOS-088: return the share to the OWNING CPU's budget.
        let owner = self.processes[idx].rt_cpu as usize % crate::acpi::MAX_CPUS;
        self.processes[idx].demoted_until_deadline = None;
        self.rt_queues[owner].remove(pid);
        // Return the utilization: recompute this task's share and
        // subtract, saturating (the budget must never underflow into
        // a false-accept for later admissions).
        // SYNTHOS-083: the share is the CLASS-NORMALIZED one the
        // admit path charged (wcet_eff; == wcet on uniform
        // hardware — identical behavior).
        if let Some(task_fp) = crate::rt::task_utilization_fp(task.wcet_eff, task.period) {
            self.rt_utilization_fp[owner] = self.rt_utilization_fp[owner].saturating_sub(task_fp);
            self.rt_admitted_count[owner] = self.rt_admitted_count[owner].saturating_sub(1);
        }
        // If it was queued in EDF, re-enqueue into round-robin.
        if self.processes[idx].state == ProcessState::Runnable
            && !self.per_cpu_current.contains(&Some(pid))
            && !self.ready_queue.contains(pid)
        {
            let _ = self.ready_queue.enqueue(pid);
        }
        Ok(())
    }

    /// SYNTHOS-088: this CELL's total admitted RT utilization
    /// (Q32.32 fixed point) — the sum over the cell's per-CPU
    /// budgets (saturating: the sum can never exceed
    /// CPUs_PER_CELL * U_MAX).
    pub fn rt_utilization(&self) -> u64 {
        let cell_id = crate::cells::cell_of_cpu(Self::cpu());
        let mut total = 0u64;
        for c in 0..crate::acpi::MAX_CPUS {
            if crate::cells::cell_of_cpu(c) == cell_id {
                total = total.saturating_add(self.rt_utilization_fp[c]);
            }
        }
        total
    }
}

/// The per-cell state this module owns (SYNTHOS-085 slice (a)).
/// These were module-level statics (`SCHEDULER`, `TICK_COUNT`)
/// before the de-globalization; behavior and lock ordering are
/// unchanged — cell 0 is the former global instance.
#[inline]
fn cell() -> &'static crate::cells::Cell {
    crate::cells::current()
}

/// Per-CPU pending ticks — incremented when timer try_lock fails,
/// applied on next successful acquisition (OPP-2 fix).
#[allow(clippy::declare_interior_mutable_const)]
static PENDING_TICKS: [AtomicU8; crate::acpi::MAX_CPUS] = {
    const INIT: AtomicU8 = AtomicU8::new(0);
    [INIT; crate::acpi::MAX_CPUS]
};

/// Initialize scheduler
pub fn init() {
    log_info!("Scheduler: Initializing...\n\r");

    // Get current CR3 (kernel's page tables)
    let kernel_cr3: u64;
    unsafe {
        core::arch::asm!(
            "mov {}, cr3",
            out(reg) kernel_cr3,
            options(nostack, preserves_flags)
        );
    }

    // Initialize the runtime-length tables and register kernel
    // process (PID 0)
    init_security_labels(crate::system_limits::max_processes());
    let mut sched = cell().scheduler.lock();
    sched
        .alloc_tables(crate::system_limits::max_processes())
        .expect("scheduler: cannot allocate process tables");
    let _ = sched.register_process(ProcessId::new(0), kernel_cr3);
    drop(sched); // Explicit drop to ensure lock is released

    log_info!("Scheduler initialized\n\r");
}

/// Clear all processes and reset scheduler
/// Used to prepare for user process execution after tests
pub fn clear_all_processes() {
    cell().scheduler.lock().clear_all_processes()
}

/// Reset scheduler to idle state (no current process)
/// Used before starting user processes after tests
pub fn reset_to_idle() {
    let mut sched = cell().scheduler.lock();
    sched.per_cpu_current = [None; crate::acpi::MAX_CPUS];
    sched.per_cpu_quantum = [0; crate::acpi::MAX_CPUS];
    sched.ready_queue.clear();
}

/// Get ready queue count (for debugging)
pub fn get_ready_queue_count() -> usize {
    cell().scheduler.lock().ready_queue.count
}

/// Get quantum remaining (for debugging)
pub fn get_quantum_remaining() -> usize {
    cell().scheduler.lock().quantum_remaining()
}

/// Reclaim stale resources from a dead process that previously occupied this PID slot.
/// Called before register_process when reusing a PID. Safe because we're running
/// on the spawning process's kernel stack, not the dead process's.
pub fn reclaim_dead_slot(pid: ProcessId) {
    let idx = pid.as_u64() as usize;
    if idx >= table_capacity() {
        return;
    }

    // Claim the stale resources under the lock: null them in the entry
    // BEFORE freeing, so a concurrent reclaim of the same slot (two
    // CPUs racing allocate_pid -> register on the same dead PID) can
    // never double-free the same frames (SYNTHOS-080 slice (n): the
    // freed set is now the process's whole PT tree — a double free
    // would hand live tables to the next clone).
    let (old_cr3, old_kstack_base, old_stack_base, old_xsave_area) = {
        let mut sched = cell().scheduler.lock();
        let entry = &mut sched.processes[idx];

        // Only reclaim if the slot is inactive (dead process) with stale resources
        if !entry.active {
            let claimed = (
                entry.cr3,
                entry.kernel_stack_base,
                entry.stack_base,
                entry.xsave_area,
            );
            entry.cr3 = None;
            entry.kernel_stack_base = None;
            entry.kernel_stack_top = None;
            entry.stack_base = None;
            entry.xsave_area = None;
            claimed
        } else {
            return;
        }
    };

    // Free ALL user stack frames (initial + demand-paged) via the dead process's page tables
    if let (Some(sb), Some(process_cr3)) = (old_stack_base, old_cr3) {
        let stack_region_top = sb.as_usize() as u64 + (STACK_MAX_PAGES as u64 * PAGE_SIZE as u64);
        for i in 0..STACK_MAX_PAGES as u64 {
            let page_addr = stack_region_top - ((i + 1) * 4096);
            let vaddr = VirtAddr::new(page_addr as usize);
            if let Ok(phys) = unsafe { crate::paging::translate_addr_with_cr3(vaddr, process_cr3) }
            {
                unsafe {
                    crate::memory::free_frame(phys);
                }
            }
        }
    }

    // Free per-process kernel stack + guard page
    if let Some(kstack_base) = old_kstack_base {
        unsafe {
            crate::memory::free_contiguous_frames(
                catalyst_verified::PhysAddr::new(kstack_base as usize),
                KERNEL_STACK_TOTAL_PAGES,
            );
        }
    }

    // Free the per-process FPU/SIMD save area (SYNTHOS-092; same
    // lifecycle as the kernel stack above — claimed under the lock,
    // freed on the spawner's stack. Same pre-existing envelope as
    // the other reclaimed frames vs. the page-fault killer's
    // mark_dead -> context-switch window.)
    if let Some(xsave_area) = old_xsave_area {
        crate::fpu::free_area(xsave_area);
    }

    // Free the process's ENTIRE page-table tree (PML4, PDPT0, PD0,
    // MMIO/stack PDPTs, loader/split/demand-paged PTs — every
    // pool-range frame reachable from the PML4; SYNTHOS-080 slice (n)).
    // Safe here: reclaim runs on the spawning process's kernel stack
    // and CR3, and a Dead process is never scheduled again — no CPU
    // can still be executing on these tables (the tiny residual race
    // against the page-fault killer's mark_dead -> context-switch
    // window predates this slice and is unchanged by it).
    if let Some(process_cr3) = old_cr3 {
        unsafe {
            crate::paging::free_process_page_tables(process_cr3);
        }
    }
}

/// SYNTHOS-086 slice (e)-rollback: undo a spawn that failed AFTER
/// registration (binary load / user-stack allocation) — found by
/// the rollback gauntlet, where the primer RETRIES spawn_data
/// under load and every post-registration failure used to leak a
/// held-for-policy zombie entry plus its cloned PT-tree frames
/// (the PT pool drained, the scheduler wedged on a contextless
/// entry). The process NEVER RAN: no user context, no IPC state
/// worth keeping — mark it dead (clears held_for_policy, preserves
/// cr3) and reclaim the slot IMMEDIATELY (frees the whole PT tree
/// now rather than lazily on PID reuse — the slot may never be
/// reused).
pub fn abandon_failed_spawn(pid: ProcessId) {
    // The pool was init'd before the failure — return its backing
    // pages (the sys_exit discipline: pools are plain data here,
    // we run on the SPAWNER's stack, never the victim's).
    crate::process_pools::cleanup(pid);
    mark_dead(pid);
    reclaim_dead_slot(pid);
    crate::ipc::unregister_process(pid);
}

/// Register a process with its page table root (CR3)
pub fn register_process(pid: ProcessId, cr3: u64) -> Result<(), &'static str> {
    reclaim_dead_slot(pid);
    cell().scheduler.lock().register_process(pid, cr3)
}

/// Register a process in Blocked+held state (not added to ready queue).
/// Used by SYS_SPAWN when PolicyServer is active.
pub fn register_process_held(pid: ProcessId, cr3: u64) -> Result<(), &'static str> {
    reclaim_dead_slot(pid);
    cell().scheduler.lock().register_process_held(pid, cr3)
}

/// Schedule next process
pub fn schedule() -> SchedulerDecision {
    cell().scheduler.lock().schedule()
}

/// Tick (time passes)
pub fn tick() {
    cell().scheduler.lock().tick()
}

/// Try to drain IRQ wakeups from interrupt context.
/// Uses try_lock to avoid deadlocking if the scheduler lock is held.
pub fn try_drain_irq_wakeups() {
    if let Some(mut sched) = cell().scheduler.try_lock() {
        sched.drain_irq_wakeups();
    }
}

/// Current process yields
pub fn yield_current() {
    cell().scheduler.lock().yield_current()
}

/// Block a process
pub fn block(pid: ProcessId) -> Result<(), &'static str> {
    cell().scheduler.lock().block(pid)
}

/// Unblock a process
pub fn unblock(pid: ProcessId) -> Result<(), &'static str> {
    cell().scheduler.lock().unblock(pid)
}

/// Unblock a process with event-kind awareness (for wait_events support)
pub fn unblock_for_event(
    pid: ProcessId,
    kind: WaitEventKind,
    param: u64,
) -> Result<(), &'static str> {
    cell().scheduler.lock().unblock_for_event(pid, kind, param)
}

/// Get current running process
pub fn current() -> Option<ProcessId> {
    cell().scheduler.lock().current()
}

/// Get current running process without blocking.
/// Returns None if no process is running on this CPU.
///
/// Note: this SPINS on the scheduler lock (formerly try_lock — a failed
/// try in the page fault handler was fatal, see SYNTHOS-078). Safe from
/// interrupt context: handler paths call it before acquiring any other
/// lock, and scheduler critical sections never block.
pub fn try_current() -> Option<ProcessId> {
    cell().scheduler.lock().current()
}

/// Get remaining quantum
pub fn quantum_remaining() -> TimeQuantum {
    cell().scheduler.lock().quantum_remaining()
}

/// Check if scheduler should run
pub fn should_schedule() -> bool {
    cell().scheduler.lock().should_schedule()
}

/// Check if current should yield
pub fn should_yield() -> bool {
    cell().scheduler.lock().should_yield()
}

/// Get the monotonic tick count (100 Hz — SYNTHOS-082 slice (a))
pub fn get_tick_count() -> u64 {
    cell().tick_count.load(Ordering::Relaxed)
}

/// Check if there are runnable processes in either queue
/// (SYNTHOS-082: the EDF queue counts — a ready RT task always
/// means there is schedulable work).
pub fn has_ready_processes() -> bool {
    let sched = cell().scheduler.lock();
    // SYNTHOS-088: the calling CPU's EDF queue (a ready RT task
    // on a sibling CPU is that CPU's work).
    sched.ready_queue.count > 0 || !sched.rt_queues[Scheduler::cpu()].is_empty()
}

/// SYNTHOS-082/088/083: admit the current process as hard
/// real-time, partitioned-first-fit across the cell's CPUs (or
/// pinned — see rt::RT_PIN_AUTO), speed-normalized per the
/// candidate CPU's class. Rejected when no allowed per-CPU budget
/// in the cell would stay <= U_MAX. `class_mask` is the
/// capability-style speed-class constraint (bit b = class b
/// allowed; 0 = any class).
pub fn rt_admit(
    pid: ProcessId,
    period: u64,
    wcet: u64,
    pin: u8,
    class_mask: u64,
) -> Result<(), &'static str> {
    cell()
        .scheduler
        .lock()
        .rt_admit(pid, period, wcet, pin, class_mask)
}

/// SYNTHOS-082: release a process's RT status.
pub fn rt_release(pid: ProcessId) -> Result<(), &'static str> {
    cell().scheduler.lock().rt_release(pid)
}

/// SYNTHOS-082: total admitted RT utilization (Q32.32 fixed point).
pub fn rt_utilization() -> u64 {
    cell().scheduler.lock().rt_utilization()
}

/// Put the current process to sleep for the given number of ticks.
/// Blocks the process and sets a wake deadline. The process is automatically
/// unblocked in tick() when the deadline passes.
pub fn sleep_current(ticks: u64) {
    let mut sched = cell().scheduler.lock();
    let cpu = Scheduler::cpu();
    if let Some(pid) = sched.per_cpu_current[cpu] {
        let now = cell().tick_count.load(Ordering::Relaxed);
        if let Some(entry) = sched.find_process(pid) {
            entry.wake_tick = now + ticks;
            entry.state = ProcessState::Blocked;
        }
        sched.per_cpu_current[cpu] = None;
        sched.per_cpu_quantum[cpu] = 0;
    }
}

/// Get process resources for cleanup (stack_base, cr3, kernel_stack_top)
#[allow(clippy::type_complexity)]
pub fn get_process_resources(
    pid: ProcessId,
) -> Option<(Option<VirtAddr>, Option<u64>, Option<u64>, Option<u64>)> {
    let mut sched = cell().scheduler.lock();
    sched
        .find_process(pid)
        .map(|e| (e.stack_base, e.cr3, e.kernel_stack_top, e.kernel_stack_base))
}

/// Find the next available PID (not currently active)
///
/// SYNTHOS-080: bounded by the *effective* boot-derived process
/// limit, not the hard cap — PID allocation is the single admission
/// point for new processes.
pub fn allocate_pid() -> Option<ProcessId> {
    let sched = cell().scheduler.lock();
    let limit = crate::system_limits::max_processes();
    for i in 1..limit.max(2) {
        let pid = ProcessId::new(i as u64);
        let in_use = sched.processes.iter().any(|e| e.active && e.pid == pid);
        if !in_use {
            return Some(pid);
        }
    }
    None
}

/// Get the number of frames auto-allocated by a process via SYS_MAP
pub fn get_allocated_frame_count(pid: ProcessId) -> usize {
    let mut sched = cell().scheduler.lock();
    sched
        .find_process(pid)
        .map(|e| e.allocated_frames)
        .unwrap_or(0)
}

/// Increment the auto-allocated frame count for a process
pub fn increment_allocated_frame_count(pid: ProcessId) {
    let mut sched = cell().scheduler.lock();
    if let Some(entry) = sched.find_process(pid) {
        entry.allocated_frames += 1;
    }
}

/// Get kernel CR3 (PID 0's page tables, never freed)
pub fn get_kernel_cr3() -> u64 {
    cell().scheduler.lock().processes[0].cr3.unwrap_or(0)
}

/// Count active (non-dead) processes across all states
pub fn active_process_count() -> usize {
    let sched = cell().scheduler.lock();
    sched.processes.iter().filter(|e| e.active).count()
}

/// Mark a process as dead and clear its entry for reuse
/// Returns true when the only remaining work is PID 1 (init) and
/// blocked service processes. This means all "client" processes have
/// exited and the system is idle — ready for shutdown.
/// Returns true when all non-service, non-init processes have exited.
/// Services (processes that registered with the service registry) are
/// expected to run indefinitely — they don't count as "active work."
/// Returns true when all non-service, non-init processes are dead.
/// Blocked processes count as alive — they may resume when a reply arrives.
pub fn only_idle_remain() -> bool {
    // SYNTHOS-087 (lock-order audit, docs/AP_SCHEDULING_AUDIT.md
    // edge 4): this used to hold the SCHEDULER lock across the
    // service-registry probe — the kernel's only ASCENDING lock
    // pair (a966018), one register/unblock helper away from a
    // cross-CPU inversion against send's IPC -> SCHEDULER
    // nesting. Collect the next candidate under the scheduler
    // lock, release it, THEN probe the registry (lock-order is
    // the house style: reorder, never add a big lock). The
    // split is a shutdown heuristic, not an atomic decision —
    // the release/acquire window can only shift one exit
    // decision, never drop a resource.
    let mut idx = 0usize;
    loop {
        let next = {
            let sched = cell().scheduler.lock();
            let mut found = None;
            for i in idx..table_capacity().min(sched.processes.len()) {
                let e = &sched.processes[i];
                if !e.active {
                    continue;
                }
                if e.pid.as_u64() == 0 || e.pid.as_u64() == 1 {
                    continue;
                }
                if e.state == ProcessState::Dead {
                    continue;
                }
                found = Some((i + 1, e.pid));
                break;
            }
            found
        };
        match next {
            None => return true,
            Some((next_idx, pid)) => {
                if !crate::ipc::has_registered_service(pid) {
                    return false;
                }
                idx = next_idx;
            }
        }
    }
}

/// SYNTHOS-086 slice (c3): detach a process from THIS cell's
/// scheduler for migration across a rotation — the OPPOSITE of
/// the resource-freeing paths (mark_dead preserves descriptors
/// for reclaim_dead_slot's lazy free; migration NULLS them: the
/// frames are now OWNED BY THE NEW IMAGE and must never be
/// freed through this cell's pool arithmetic). Returns the
/// snapshot the authority publishes into the shared-region
/// migration slot.
///
/// Quiesce: a Running/Runnable process is forced Blocked (it
/// can never run on this cell again — the caller is the current
/// process on the BSP, and only the BSP schedules cell 0, so
/// "Running" here is bookkeeping residue, never a live CPU); a
/// Blocked process (e.g. mid-sleep, context already saved on
/// the syscall path) is the simple case. A process with no
/// saved context (never blocked) is rejected — there is nothing
/// image-independent to resume from.
///
/// HONEST GAPS (recorded in shared_region::MigrationRecord too):
///  - IPC messages queued to this process on this cell's
///    IpcSystem are NOT transferred;
///  - its service-registry registration stays on this cell
///    (lookups after migration resolve to a detached PID);
///  - exit-path ownership: see the record's doc — the PT-tree
///    rebuild in the target pool is the follow-up slice.
pub fn detach_for_migration(
    pid: ProcessId,
) -> Result<crate::shared_region::MigrationRecord, &'static str> {
    let mut sched = cell().scheduler.lock();
    let idx = pid.as_u64() as usize;
    if idx >= table_capacity() || !sched.processes[idx].active {
        return Err("Process not found");
    }

    // RT hygiene (mark_dead's discipline): a migrating RT task
    // returns its utilization — the budget must not leak across
    // the rotation. (The gauntlet's migrant is not RT.)
    let dead_task = sched.processes[idx]
        .rt
        .take()
        .map(|t| (t, sched.processes[idx].rt_cpu));
    if let Some((task, owner)) = dead_task {
        let owner = owner as usize % crate::acpi::MAX_CPUS;
        sched.rt_queues[owner].remove(pid);
        if let Some(task_fp) = crate::rt::task_utilization_fp(task.wcet_eff, task.period) {
            sched.rt_utilization_fp[owner] = sched.rt_utilization_fp[owner].saturating_sub(task_fp);
            sched.rt_admitted_count[owner] = sched.rt_admitted_count[owner].saturating_sub(1);
        }
    }

    // The migration-record tail follows (unchanged by SYNTHOS-083:
    // a migrating RT task returns its CLASS-NORMALIZED share —
    // see the wcet_eff note in the detach doc above).

    let (record, was_runnable) = {
        let entry = &mut sched.processes[idx];
        let context = entry
            .context
            .ok_or("Process has no saved context (never blocked)")?;
        let cr3 = entry.cr3.ok_or("Process has no CR3")?;
        let record = crate::shared_region::MigrationRecord {
            magic: 0, // the caller seals
            version: 0,
            _pad0: 0,
            pid: pid.as_u64(),
            cr3,
            context,
            stack_base: entry.stack_base.map(|v| v.as_usize() as u64).unwrap_or(0),
            kernel_stack_top: entry.kernel_stack_top.unwrap_or(0),
            kernel_stack_base: entry.kernel_stack_base.unwrap_or(0),
            allocated_frames: entry.allocated_frames as u64,
            security_label: entry.security_label,
            // SYNTHOS-092: the FPU/SIMD save area transfers with the
            // process (its content was saved at the blocking switch
            // — see update_context's freshness save; a 0 here means
            // a pre-092 source image, for which register_migrated
            // allocates a fresh init-state area).
            xsave_area: entry.xsave_area.unwrap_or(0),
        };
        (record, entry.state == ProcessState::Runnable)
    };

    // Detach, WITHOUT resource cleanup (the resources are the
    // new image's now — nulling the descriptors is what makes
    // reclaim_dead_slot on a reused PID a no-op for them).
    if was_runnable {
        sched.ready_queue.remove(pid);
    }
    let entry = &mut sched.processes[idx];
    entry.state = ProcessState::Blocked;
    entry.active = false;
    entry.context = None;
    entry.cr3 = None;
    entry.stack_base = None;
    entry.kernel_stack_top = None;
    entry.kernel_stack_base = None;
    // The xsave area travels with the record (nulling the
    // descriptor keeps reclaim_dead_slot on a reused PID a no-op
    // for it, exactly like the kernel stack above).
    entry.xsave_area = None;
    entry.manifest = None;
    entry.waiting_on_events = false;
    entry.wait_events = WaitEventsState::new();
    Ok(record)
}

/// SYNTHOS-086 slice (c3): the replacement image's intake —
/// register a migrated process into THIS cell's scheduler from
/// the shared-region record. Judgment call (documented): the
/// process is inserted RUNNABLE (wake_tick is cell-0-relative
/// and meaningless here; the migrant loses at most one sleep
/// period), on a FRESH ProcessEntry (the stale-wait_events
/// hazard register_process already guards against), with
/// console_pid zeroed (serial-only — the console service lives
/// on cell 0; cross-cell IPC does not exist yet).
pub fn register_migrated(rec: &crate::shared_region::MigrationRecord) -> Result<(), &'static str> {
    let pid = ProcessId::new(rec.pid);
    let idx = pid.as_u64() as usize;
    if idx == 0 || idx >= table_capacity() {
        return Err("PID out of range");
    }
    let mut sched = cell().scheduler.lock();
    if sched.slot_used[idx] && sched.processes[idx].active {
        return Err("PID slot occupied");
    }
    sched.processes[idx] = ProcessEntry::new();
    sched.slot_used[idx] = true;
    {
        let e = &mut sched.processes[idx];
        e.pid = pid;
        e.state = ProcessState::Runnable;
        e.active = true;
        e.cr3 = Some(rec.cr3);
        e.context = Some(rec.context);
        if rec.stack_base != 0 {
            e.stack_base = Some(VirtAddr::new(rec.stack_base as usize));
        }
        if rec.kernel_stack_top != 0 {
            e.kernel_stack_top = Some(rec.kernel_stack_top);
        }
        if rec.kernel_stack_base != 0 {
            e.kernel_stack_base = Some(rec.kernel_stack_base);
        }
        e.allocated_frames = rec.allocated_frames as usize;
        e.security_label = rec.security_label;
        // console_pid stays 0 (serial-only) — see the doc above.
        // SYNTHOS-092: the FPU/SIMD area rides the record; a zero
        // (pre-092 source image — version-gated out anyway) or an
        // exhausted allocator falls back to a FRESH init-state area
        // rather than letting the process run on the shared live
        // register file.
        e.xsave_area = if rec.xsave_area != 0 {
            Some(rec.xsave_area)
        } else {
            match crate::fpu::alloc_area() {
                Some(area) => Some(area),
                None => {
                    log_error!("FPU: migrated process area alloc FAILED\n\r");
                    return Err("FPU area allocation failed");
                }
            }
        };
    }
    sched
        .ready_queue
        .enqueue(pid)
        .map_err(|_| "Ready queue full")?;
    drop(sched);
    // The security-label ARRAY is per-cell; re-install the value
    // into THIS cell's array (check_ifc reads it lock-free).
    label_write(idx, rec.security_label);
    Ok(())
}

pub fn mark_dead(pid: ProcessId) {
    let mut sched = cell().scheduler.lock();
    // SYNTHOS-082: a dying RT task returns its utilization to
    // the budget and leaves the EDF queue — the admission
    // guarantee must not leak capacity to dead tasks. (Extracted
    // before the find_process borrow.)
    let dead_task = {
        let idx = pid.as_u64() as usize;
        if idx < sched.processes.len() && sched.processes[idx].active {
            let t = sched.processes[idx].rt.take();
            // SYNTHOS-088: capture the owner before the entry is
            // cleared (rt.take() ends the mutable borrow).
            match t {
                Some(t) => Some((t, sched.processes[idx].rt_cpu)),
                None => None,
            }
        } else {
            None
        }
    };
    if let Some((task, owner)) = dead_task {
        let owner = owner as usize % crate::acpi::MAX_CPUS;
        sched.rt_queues[owner].remove(pid);
        // SYNTHOS-083: the class-normalized share (wcet_eff).
        if let Some(task_fp) = crate::rt::task_utilization_fp(task.wcet_eff, task.period) {
            sched.rt_utilization_fp[owner] = sched.rt_utilization_fp[owner].saturating_sub(task_fp);
        }
        sched.rt_admitted_count[owner] = sched.rt_admitted_count[owner].saturating_sub(1);
    }
    if let Some(entry) = sched.find_process(pid) {
        entry.demoted_until_deadline = None;
        entry.state = ProcessState::Dead;
        entry.active = false;
        entry.context = None;
        // Preserve cr3, kernel_stack_base, kernel_stack_top, stack_base —
        // reclaimed lazily by reclaim_dead_slot when the PID is reused.
        entry.manifest = None;
        entry.held_for_policy = false;
        entry.reply_from = 0;
        entry.security_label = 0;
        entry.console_pid = 0;
        // SYNTHOS-080 slice (b): clear wait state — a stale fired event
        // on a reused PID caused a null result_ptr write (kernel panic)
        entry.waiting_on_events = false;
        entry.wait_events = WaitEventsState::new();
        // Clear the lock-free label array used by check_ifc
        label_write(pid.as_u64() as usize, 0);
    }
}

/// Check if a process is active
pub fn is_active(pid: ProcessId) -> bool {
    let sched = cell().scheduler.lock();
    let idx = pid.as_u64() as usize;
    idx < table_capacity() && sched.processes[idx].active
}

/// Store a manifest for a process
pub fn set_manifest(pid: ProcessId, manifest: ProcessManifest) {
    let mut sched = cell().scheduler.lock();
    if let Some(entry) = sched.find_process(pid) {
        entry.manifest = Some(manifest);
    }
}

/// Set a process's mandatory security label.
/// The label is a bitfield: each bit represents a security category.
/// IPC enforcement: sender.label & ~receiver.label == 0 (no write-down).
pub fn set_security_label(pid: ProcessId, label: u64) {
    label_write(pid.as_u64() as usize, label);
}

pub fn set_reply_from(pid: ProcessId, from: u64) {
    let mut sched = cell().scheduler.lock();
    let idx = pid.as_u64() as usize;
    if idx < table_capacity() && sched.processes[idx].active {
        sched.processes[idx].reply_from = from;
    }
}

pub fn get_reply_from(pid: ProcessId) -> u64 {
    let sched = cell().scheduler.lock();
    let idx = pid.as_u64() as usize;
    if idx < table_capacity() && sched.processes[idx].active {
        sched.processes[idx].reply_from
    } else {
        0
    }
}

pub fn get_process_state(pid: ProcessId) -> Option<ProcessState> {
    let sched = cell().scheduler.lock();
    let idx = pid.as_u64() as usize;
    if idx < table_capacity() && sched.processes[idx].active {
        Some(sched.processes[idx].state)
    } else {
        None
    }
}

pub fn get_security_label(pid: ProcessId) -> u64 {
    let idx = pid.as_u64() as usize;
    if let Some(l) = label_read(idx) {
        l
    } else {
        0
    }
}

pub fn set_console_pid(pid: ProcessId, console: u64) {
    let mut sched = cell().scheduler.lock();
    let idx = pid.as_u64() as usize;
    if idx < table_capacity() && sched.processes[idx].active {
        sched.processes[idx].console_pid = console;
    }
}

pub fn get_console_pid(pid: ProcessId) -> u64 {
    let sched = cell().scheduler.lock();
    let idx = pid.as_u64() as usize;
    if idx < table_capacity() && sched.processes[idx].active {
        sched.processes[idx].console_pid
    } else {
        0
    }
}

/// Check if information flow from sender to receiver is allowed.
/// Bell-LaPadula "no write-down": sender's categories must be
/// a subset of receiver's categories.
///
/// Lock-free: reads labels directly from the process table.
/// Safe because security_label is u64 (atomic read on x86-64)
/// and labels are only set at spawn time or by the PolicyServer.
/// Separate label storage — accessed lock-free from IPC hot path.
/// Labels are set by the PolicyServer (or at spawn) and read on every IPC send.
/// Using a separate array avoids taking the scheduler lock.
/// SYNTHOS-080 slice (b): runtime-length, allocated in init().
/// SYNTHOS-085 slice (a): per-cell; the raw parts are atomics so
/// mutation through &Cell is sound (pre-slice form: static mut).
pub(crate) struct SecurityLabels {
    ptr: AtomicUsize,
    len: AtomicUsize,
}

impl SecurityLabels {
    pub(crate) const fn new() -> Self {
        SecurityLabels {
            ptr: AtomicUsize::new(0),
            len: AtomicUsize::new(0),
        }
    }

    fn install(&self, labels: &mut [u64]) {
        self.ptr
            .store(labels.as_mut_ptr() as usize, Ordering::Release);
        self.len.store(labels.len(), Ordering::Release);
    }

    #[inline]
    fn read(&self, idx: usize) -> Option<u64> {
        let len = self.len.load(Ordering::Acquire);
        let ptr = self.ptr.load(Ordering::Acquire) as *const u64;
        if idx < len {
            // Safe: idx < len and the array is leaked (immortal)
            Some(unsafe { core::ptr::read_volatile(ptr.add(idx)) })
        } else {
            None
        }
    }

    #[inline]
    fn write(&self, idx: usize, val: u64) {
        let len = self.len.load(Ordering::Acquire);
        let ptr = self.ptr.load(Ordering::Acquire) as *mut u64;
        if idx < len {
            unsafe { core::ptr::write_volatile(ptr.add(idx), val) }
        }
    }
}

/// Initialize the security-label array (called from init()).
pub fn init_security_labels(limit: usize) {
    let labels: &'static mut [u64] =
        crate::kernel_tables::alloc_slice(limit).expect("security labels");
    cell().security_labels.install(labels);
}

#[inline]
fn label_read(idx: usize) -> Option<u64> {
    cell().security_labels.read(idx)
}

#[inline]
fn label_write(idx: usize, val: u64) {
    cell().security_labels.write(idx, val)
}

pub fn check_ifc(sender: ProcessId, receiver: ProcessId) -> bool {
    let s_idx = sender.as_u64() as usize;
    let r_idx = receiver.as_u64() as usize;
    let s_label = label_read(s_idx);
    let r_label = label_read(r_idx);
    match (s_label, r_label) {
        (Some(s), Some(r)) => (s & !r) == 0,
        _ => false,
    }
}

/// Get a process's manifest (None = unrestricted)
pub fn get_manifest(pid: ProcessId) -> Option<ProcessManifest> {
    let sched = cell().scheduler.lock();
    let idx = pid.as_u64() as usize;
    if idx < table_capacity() && sched.processes[idx].active {
        sched.processes[idx].manifest
    } else {
        None
    }
}

/// Set whether a process is held pending PolicyServer approval
pub fn set_held_for_policy(pid: ProcessId, held: bool) {
    let mut sched = cell().scheduler.lock();
    let idx = pid.as_u64() as usize;
    if idx < table_capacity() && sched.processes[idx].active {
        sched.processes[idx].held_for_policy = held;
    }
}

/// Check if a process is held pending PolicyServer approval
pub fn is_held_for_policy(pid: ProcessId) -> bool {
    let sched = cell().scheduler.lock();
    let idx = pid.as_u64() as usize;
    if idx < table_capacity() && sched.processes[idx].active {
        sched.processes[idx].held_for_policy
    } else {
        false
    }
}

/// Install wait_events state and block the process atomically.
/// Called from sys_wait_events when no event is immediately ready.
/// Caller must hold the context for re-entry (save registers before calling).
pub fn install_wait_and_block(pid: ProcessId, state: WaitEventsState) -> Result<(), &'static str> {
    let mut sched = cell().scheduler.lock();
    let idx = pid.as_u64() as usize;
    if idx >= table_capacity() || !sched.processes[idx].active {
        return Err("Process not found");
    }
    sched.processes[idx].wait_events = state;
    sched.processes[idx].waiting_on_events = true;
    sched.block(pid)
}

/// Get the fired event result and saved result_ptr for a process.
/// Clears the result after reading.
pub fn take_fired_event(pid: ProcessId) -> Option<(WaitEventResult, u64)> {
    let mut sched = cell().scheduler.lock();
    let idx = pid.as_u64() as usize;
    if idx < table_capacity() && sched.processes[idx].active {
        let result_ptr = sched.processes[idx].wait_events.result_ptr;
        sched.processes[idx]
            .wait_events
            .fired
            .take()
            .map(|r| (r, result_ptr))
    } else {
        None
    }
}

/// Resume all processes held for PolicyServer (graceful degradation on PolicyServer exit)
pub fn resume_all_held_for_policy() {
    let mut sched = cell().scheduler.lock();
    for i in 0..table_capacity() {
        if sched.processes[i].active && sched.processes[i].held_for_policy {
            sched.processes[i].held_for_policy = false;
            if sched.processes[i].state.is_blocked() {
                sched.processes[i].state = ProcessState::Runnable;
                let pid = sched.processes[i].pid;
                let _ = sched.ready_queue.enqueue(pid);
                log_info!("PolicyServer exit: resumed PID ");
                crate::kprint::print_u64(pid.as_u64());
                log_info!("\n\r");
            }
        }
    }
}

/// Update a process's saved context (for voluntary context switch)
pub fn update_context(pid: ProcessId, ctx: ProcessContext) {
    #[cfg(feature = "debug-log")]
    {
        crate::serial_println!(
            "[DBG]SAVECTX cpu={} pid={} rip={:#x} rsp={:#x}",
            crate::per_cpu::current_cpu_id(),
            pid.as_u64(),
            ctx.rip,
            ctx.rsp
        );
    }
    let mut sched = cell().scheduler.lock();
    // SYNTHOS-092: save the live FPU/SIMD register file into the
    // process's area ALONGSIDE the integer context — but only when
    // THIS CPU's fp_owner is the pid being saved (the process is
    // current here; another CPU's funnel owns its file otherwise).
    // Every block/preempt path funnels through here BEFORE the
    // process becomes requeueable, so the area stays current even
    // if this CPU idles before its next dispatch (the funnel-side
    // save below repeats this idempotently — deliberate
    // redundancy: the funnel save is the always-on discipline,
    // this one closes the block-then-idle / migrate-out window).
    let fp_area: Option<u64> = if crate::per_cpu::fp_owner() == pid.as_u64() {
        match sched.find_process(pid) {
            Some(entry) => entry.xsave_area,
            None => None,
        }
    } else {
        None
    };
    if let Some(entry) = sched.find_process(pid) {
        entry.context = Some(ctx);
    }
    drop(sched);
    if let Some(area) = fp_area {
        crate::fpu::save_owner_area(area);
    }
}

/// Check kernel stack guard canary for the current process.
/// Panics immediately if the canary is corrupted (stack overflow).
fn check_stack_guard_canary() {
    let mut sched = match cell().scheduler.try_lock() {
        Some(guard) => guard,
        None => return,
    };
    let cpu = crate::per_cpu::current_cpu_id() as usize;
    if cpu >= crate::acpi::MAX_CPUS {
        return;
    }
    let pid = match sched.per_cpu_current[cpu] {
        Some(pid) => pid,
        None => return,
    };
    if let Some(entry) = sched.find_process(pid) {
        if let Some(kstack_base) = entry.kernel_stack_base {
            let canary = unsafe { *(kstack_base as *const u64) };
            if canary != STACK_GUARD_CANARY {
                drop(sched);
                crate::serial_println!(
                    "KERNEL STACK OVERFLOW: PID {} guard canary corrupted at {:#x}",
                    pid.as_u64(),
                    kstack_base
                );
                panic!("kernel stack overflow");
            }
        }
    }
}

/// Timer interrupt entry point
///
/// Called by timer interrupt handler to advance scheduling.
/// Must be called with interrupts disabled (automatic in x86-interrupt context).
pub fn timer_interrupt(_int_frame: &x86_64::structures::idt::InterruptStackFrame) {
    // SYNTHOS-088: multi-AP cell coordination, BEFORE any lock —
    // a cell-wide quiesce/dark request published in the shared
    // region must reach a core that is running a process (it
    // never polls). The quiesce branch diverges (cli+hlt); the
    // dark branch spins until released (interrupts stay masked;
    // iret restores IF on the tick path).
    crate::smp::check_cell_coordination();
    check_stack_guard_canary();

    let cpu = crate::per_cpu::current_cpu_id() as usize;

    let mut sched = match cell().scheduler.try_lock() {
        Some(guard) => guard,
        None => {
            if cpu < crate::acpi::MAX_CPUS {
                let _ = PENDING_TICKS[cpu].try_update(Ordering::Relaxed, Ordering::Relaxed, |v| {
                    Some(v.saturating_add(1))
                });
            }
            return;
        }
    };

    // Apply this tick plus any previously skipped ticks
    let extra = if cpu < crate::acpi::MAX_CPUS {
        PENDING_TICKS[cpu].swap(0, Ordering::Relaxed)
    } else {
        0
    };
    for _ in 0..=extra {
        sched.tick();
    }

    drop(sched);

    // SYNTHOS-085 slice (d): the authority's tick monitors the
    // other cells' heartbeats (self-throttled; no-ops on APs).
    crate::cells::sample_health();
}

/// Perform context switch to a process
///
/// This function switches CPU execution from the old process to the new process.
/// It handles both:
/// - Resuming an existing process (has saved context)
/// - Starting a new process for the first time (no saved context)
///
/// # Arguments
/// * `old_pid` - Process to switch away from (None if no current process)
/// * `new_pid` - Process to switch to
///
/// # Safety
/// This function directly manipulates CPU registers and stack pointers.
/// It must ONLY be called:
/// - After scheduler.lock() has been released (to avoid deadlocks)
/// - With valid PIDs that exist in the process table
/// - With processes that have allocated stacks
///
/// # Context Switch Logic
/// 1. If old_pid is Some: Save current CPU state to old process's context
/// 2. Load new process's context
/// 3. If new process has context: Resume from saved state (switch_context)
/// 4. If new process has no context: Start for first time (start_process)
///
/// This function never returns normally - it transfers control to the new process.
/// Block-then-idle wait for block-then-schedule syscall paths.
///
/// SYNTHOS-080 bug (a) fix: when a syscall blocks the current process
/// and no other process is Runnable, the call sites used to return to
/// user mode (or hlt without re-checking). The process then kept
/// executing with per_cpu_current cleared — double-scheduled when the
/// timer wake enqueued it, its subsequent syscalls found current() ==
/// None (sleep no-oped, exit skipped cleanup), manifesting as blank-PID
/// "Process exited" lines and panic-handler fallthrough.
///
/// Correct behavior: enable interrupts and hlt; every timer tick wakes
/// this CPU (the handler's preempt path does not fire in kernel mode,
/// so WE must re-check), and once any process — typically the caller,
/// woken by the timer or an IPC reply — becomes Runnable, switch to
/// it. Never returns: the switch restores the target's saved context.
pub fn idle_wait_for_switch() -> ! {
    // SYNTHOS-088: PIVOT to this CPU's IDLE stack before the
    // first hlt. The pre-088 single-CPU design ran this loop on
    // the BLOCKED process's per-process kernel stack — sound
    // only because the CPU that blocked a process was the ONLY
    // one that could resume it. With TWO CPUs in one cell, the
    // sibling core can unblock and resume the process, whose
    // syscall entries re-enter the same per-process stack FROM
    // THE TOP and overwrite this CPU's in-flight frames
    // (observed on the 2x2 boot: instruction-fetch fault at a
    // .data address from a smashed return; the triple-fault
    // loop that reset the machine mid-boot). Pivoting abandons
    // the process stack BEFORE the process can be resumed: its
    // stack is exclusively the resuming CPU's from then on.
    // Residual honest gap (recorded): the handful of
    // instructions between block() and this pivot still run on
    // the process stack — a resumed process needs several
    // nested syscalls to reach that depth, so the window is
    // effectively closed by stack depth (a deferral flag in
    // schedule() is the follow-up if a gauntlet ever shows it).
    // The blocking syscalls call THIS (not schedule()) after
    // their block, keeping the on-stack tail to one call frame.
    let idle_top = crate::per_cpu::idle_stack_top();
    if idle_top != 0 {
        unsafe {
            core::arch::asm!(
                "mov rsp, {r}",
                "call {f}",
                r = in(reg) idle_top,
                f = sym idle_wait_inner,
                options(noreturn),
            );
        }
    }
    idle_wait_inner()
}

/// SYNTHOS-088 (the fourth in-cell race's decisive fix): the
/// TIMER-PREEMPT tail. Pivots to this CPU's IDLE stack BEFORE
/// requeueing the preempted process. The preempt path used to
/// run yield_current + schedule() on the PREEMPTED process's
/// kernel stack — after the yield requeued it, the SIBLING core
/// could dequeue and resume it, and the resumed process's
/// syscall/page-fault entries re-enter that stack FROM THE TOP,
/// overwriting the preempting CPU's in-flight frames (the
/// observed corruption: an all-zero register file, then a
/// mid-probe CPL0 execution and a kernel page fault). Pivoting
/// FIRST is a ZERO-WINDOW structure: the pivot happens while
/// the process is still CURRENT (untouchable by the sibling),
/// and afterwards NOTHING of this CPU's lives on the process
/// stack — the requeue, the dispatch, and the switch all run on
/// the idle stack.
pub fn preempt_to_idle() -> ! {
    // SYNTHOS-088: mark the idle tail MASKED for this entry (ISR
    // context; a nested timer mid-tail is the corruption vector —
    // see idle_wait_inner).
    crate::per_cpu::set_idle_tail_masked(true);
    #[cfg(feature = "debug-log")]
    {
        let c = match crate::scheduler::current() {
            Some(p) => p.as_u64(),
            None => 0,
        };
        crate::serial_println!(
            "[DBG]PREEMPT cpu={} pid={}",
            crate::per_cpu::current_cpu_id(),
            c
        );
    }
    // (the preempt SAVE itself goes through update_context — its
    // [DBG]SAVECTX line carries the rip/rsp)
    let idle_top = crate::per_cpu::idle_stack_top();
    if idle_top != 0 {
        unsafe {
            core::arch::asm!(
                "mov rsp, {r}",
                "call {f}",
                r = in(reg) idle_top,
                f = sym preempt_inner,
                options(noreturn),
            );
        }
    }
    preempt_inner()
}

/// The post-pivot preempt tail: requeue the preempted process
/// (its user context was saved by the caller BEFORE the pivot)
/// and enter the schedule-first idle loop.
fn preempt_inner() -> ! {
    yield_current();
    idle_wait_inner()
}

/// The idle loop body, entered on the CPU's OWN stack (see
/// idle_wait_for_switch's pivot).
fn idle_wait_inner() -> ! {
    // SYNTHOS-088: IF policy (see per_cpu::set_idle_tail_masked):
    // entered from the TIMER-PREEMPT path (ISR context), the loop
    // runs MASKED — a nested timer landing mid-tail was the
    // corruption vector (bisect-proven) — with IF re-enabled only
    // around the hlt. Entered from the BLOCK paths (IF on,
    // latency-critical), the original behavior (enabled
    // throughout) is kept: masking there cost a 100x
    // dispatch-latency regression.
    let preempt_entry = crate::per_cpu::take_idle_tail_masked();
    if !preempt_entry {
        x86_64::instructions::interrupts::enable();
    }
    loop {
        // SYNTHOS-088: SCHEDULE FIRST (was: hlt first) — the
        // blocking syscalls now enter here directly after their
        // block (the pivot in idle_wait_for_switch), so the
        // first dispatch must not wait a tick: a reply that
        // already arrived must be picked up immediately, or
        // every IPC round trip would pay a full 10 ms.
        // SYNTHOS-086 slice (c3): a NON-AUTHORITY cell that runs
        // processes (the rotated gen2 image, whose scheduling
        // gate is set) services the cell protocol from this idle
        // path — its ap_schedule_loop was abandoned at the first
        // context switch (perform_context_switch never returns),
        // so without this the post-rotation round trip would hang
        // once the migrated process blocks. Cell 0 never polls:
        // its round-trip waits consume CH_REPLIES and must not
        // race another consumer (poll_cell_commands enforces the
        // cell-0 exclusion itself).
        crate::smp::poll_cell_commands();
        let next = {
            let mut sched = cell().scheduler.lock();
            match sched.schedule() {
                SchedulerDecision::SwitchTo(next) => Some(next),
                _ => None,
            }
        }; // guard released before perform_context_switch takes the lock
        if let Some(next) = next {
            unsafe { perform_context_switch(None, next) }
        }
        if preempt_entry {
            x86_64::instructions::interrupts::enable();
            x86_64::instructions::hlt();
            x86_64::instructions::interrupts::disable();
        } else {
            x86_64::instructions::hlt();
        }
    }
}

pub unsafe fn perform_context_switch(old_pid: Option<ProcessId>, new_pid: ProcessId) -> ! {
    // SYNTHOS-092: capture the FPU register file's owner BEFORE
    // anything else — the switch below hands the file to new_pid
    // (see fpu::perform_fp_switch). Read from the GS slot, NOT
    // old_pid: the preempt and block paths pass None while the
    // outgoing process's live FP state is still in this CPU's
    // register file.
    let old_fp_owner = crate::per_cpu::fp_owner();

    // 089 line-atomicity: maintain this CPU's current-pid slot
    // (GS:[32]) — the ONE funnel every switch-in goes through. The
    // serial line slots are keyed by it, so a process preempted
    // mid-line resumes its own buffered fragments and never
    // concatenates with its preemptor's lines.
    crate::per_cpu::set_current_pid(new_pid.as_u64());

    let mut sched = cell().scheduler.lock();

    // SYNTHOS-092: the outgoing owner's area (None when the owner
    // is the kernel/boot state, the process died out from under
    // the slot, or its slot was reclaimed).
    let old_fp_area: Option<u64> = if old_fp_owner != 0 {
        match sched.find_process(ProcessId::new(old_fp_owner)) {
            Some(entry) => entry.xsave_area,
            None => None,
        }
    } else {
        None
    };

    // Get mutable references to old and new process contexts
    let old_context_ptr: *mut Option<ProcessContext> = if let Some(old) = old_pid {
        if let Some(old_entry) = sched.find_process(old) {
            &mut old_entry.context as *mut Option<ProcessContext>
        } else {
            core::ptr::null_mut()
        }
    } else {
        core::ptr::null_mut()
    };

    let (new_context, new_cr3, new_kernel_stack, new_fp_area): (
        ProcessContext,
        u64,
        Option<u64>,
        Option<u64>,
    ) = if let Some(new_entry) = sched.find_process(new_pid) {
        if let Some(ctx) = new_entry.context {
            let cr3 = new_entry.cr3.unwrap_or_else(|| {
                crate::print_str("ERROR: Process has no CR3!\n\r");
                loop {
                    core::hint::spin_loop();
                }
            });
            // Process has been scheduled before - resume from saved state
            (ctx, cr3, new_entry.kernel_stack_top, new_entry.xsave_area)
        } else {
            // Process has never been scheduled - this shouldn't happen
            // because allocate_user_stack sets the initial context
            crate::print_str("ERROR: Process has no context!\n\r");
            loop {
                core::hint::spin_loop();
            }
        }
    } else {
        crate::print_str("ERROR: Process not found in context switch!\n\r");
        loop {
            core::hint::spin_loop();
        }
    };

    // Release scheduler lock before context switch
    drop(sched);

    // SYNTHOS-088 DEBUG (diagnostics for the in-cell race hunt —
    // debug-log builds only).
    #[cfg(feature = "debug-log")]
    {
        crate::serial_println!(
            "[DBG]CTXSW cpu={} pid={} cr3={:#x} rip={:#x} um={} rsp={:#x}",
            crate::per_cpu::current_cpu_id(),
            new_pid.as_u64(),
            new_cr3,
            new_context.rip,
            new_context.user_mode,
            new_context.rsp
        );
    }

    #[cfg(feature = "trace-log")]
    {
        crate::kprint::print_str("CTX_SWITCH: CR3=");
        crate::kprint::print_hex(new_cr3);
        crate::kprint::print_str(" RIP=");
        crate::kprint::print_hex(new_context.rip);
        crate::kprint::print_str("\n\r");
    }

    // Load the new process's page tables
    unsafe {
        core::arch::asm!(
            "mov cr3, {}",
            in(reg) new_cr3,
            options(nostack, preserves_flags)
        );
    }

    // Switch to the new process's per-process kernel stack
    if let Some(kstack) = new_kernel_stack {
        crate::syscall::set_syscall_stack_top(kstack);
        crate::syscall::tss::set_kernel_stack(x86_64::VirtAddr::new(kstack));
    }

    // SYNTHOS-092: the FPU/SIMD handover — save the outgoing
    // owner's live register file into its area, restore the
    // incoming process's state, and name the new owner. Runs LAST
    // before the naked dispatch asm: nothing between here and the
    // iretq/jmp touches the FP register file (the kernel target
    // disables all FP/SIMD codegen — see fpu.rs).
    crate::fpu::perform_fp_switch(old_fp_owner, old_fp_area, new_pid.as_u64(), new_fp_area);

    // Perform the context switch (never returns)
    if new_context.user_mode {
        if old_context_ptr.is_null() {
            crate::context::start_process(&new_context)
        } else {
            // Save old kernel context, then IRETQ to new user context
            crate::context::resume_to_user(old_context_ptr, &new_context)
        }
    } else if old_context_ptr.is_null() {
        crate::context::start_process(&new_context)
    } else {
        crate::context::switch_context(old_context_ptr, &new_context)
    }
}

/// Save current process context and schedule next process
///
/// This is the main entry point for preemptive multitasking.
/// Called by the timer interrupt handler.
///
/// # Safety
/// Must only be called from interrupt context with interrupts disabled.
pub unsafe fn preempt_current(int_frame: &x86_64::structures::idt::InterruptStackFrame) -> ! {
    let old_pid = current();

    // Save the preempted process's context from the interrupt frame.
    // We cannot rely on resume_to_user's kernel context save — it saves a
    // return address after a -> ! call (unreachable code). Instead, save
    // the user context directly from the timer interrupt stack frame.
    let from_user = (int_frame.code_segment.0 & 3) == 3;
    if let Some(pid) = old_pid {
        if from_user {
            let mut ctx = ProcessContext::new(
                catalyst_verified::VirtAddr::new(int_frame.instruction_pointer.as_u64() as usize),
                catalyst_verified::VirtAddr::new(int_frame.stack_pointer.as_u64() as usize),
            );
            // NOTE (SYNTHOS-078): this path cannot recover the user's RCX/R11
            // from the interrupt frame alone — the caller must pass the full
            // saved-register set (see timer_interrupt_inner) or user state
            // holding live values in those registers will be corrupted.
            ctx.rflags = int_frame.cpu_flags.bits();
            ctx.user_mode = true;
            update_context(pid, ctx);
        }
    }

    // Mark current as yielded if quantum expired
    if should_yield() {
        yield_current();
    }

    // Schedule next process — pass None as old_pid since we already saved context
    match schedule() {
        SchedulerDecision::SwitchTo(new_pid) => perform_context_switch(None, new_pid),
        SchedulerDecision::Continue => {
            // No context switch needed - should not happen in preempt
            crate::print_str("ERROR: preempt_current with Continue decision!\n\r");
            loop {
                core::hint::spin_loop();
            }
        }
        SchedulerDecision::Idle => {
            // No runnable processes - halt until next interrupt
            log_info!("Scheduler: Idle (no runnable processes)\n\r");
            loop {
                x86_64::instructions::hlt();
            }
        }
    }
}

/// Allocate a user stack for a process
///
/// Allocates a 4KB stack page and maps it to a virtual address.
/// Stack base is calculated as: USER_STACK_BASE - (pid * STACK_REGION_SIZE)
///
/// # Arguments
/// * `pid` - Process ID to allocate stack for
/// * `entry_point` - Program entry point address
///
/// # Returns
/// Ok(()) on success, Err with error message on failure
///
/// # Stack Layout
/// Each process gets:
/// - 4KB stack (1 page)
/// - Virtual address: 0x0000_7000_0000_0000 - (pid * 4GB)
/// - Stack grows downward (RSP decreases)
/// - RSP initialized to stack_top (stack_base + PAGE_SIZE)
pub fn allocate_user_stack(pid: ProcessId, entry_point: VirtAddr) -> Result<(), &'static str> {
    use crate::{memory, paging};
    use x86_64::structures::paging::{Page, PageTableFlags, PhysFrame, Size4KiB};

    let pid_val = pid.as_u64();
    if pid_val == 0 || pid_val >= table_capacity() as u64 {
        return Err("Invalid PID for user stack");
    }

    let stack_base_addr = USER_STACK_BASE - (pid_val * STACK_REGION_SIZE);
    let stack_base = VirtAddr::new(stack_base_addr as usize);

    let flags =
        PageTableFlags::PRESENT | PageTableFlags::WRITABLE | PageTableFlags::USER_ACCESSIBLE;

    // Get process's CR3 so we can map stack into its page tables
    let mut sched = cell().scheduler.lock();
    let process_cr3 = if let Some(entry) = sched.find_process(pid) {
        entry.cr3.ok_or("Process has no CR3")?
    } else {
        return Err("Process not found");
    };
    drop(sched); // Release lock before CR3 switch

    // Save current CR3 (kernel's)
    let kernel_cr3: u64;
    unsafe {
        core::arch::asm!(
            "mov {}, cr3",
            out(reg) kernel_cr3,
            options(nostack, preserves_flags)
        );
    }

    // Switch to process's CR3 to map stack into its page tables
    unsafe {
        core::arch::asm!(
            "mov cr3, {}",
            in(reg) process_cr3,
            options(nostack, preserves_flags)
        );
    }

    // Map initial pages at the TOP of the stack region (stack grows downward).
    // Full region: stack_base_addr to stack_base_addr + STACK_MAX_PAGES * 4096
    // RSP starts at the top, so we map the topmost pages eagerly.
    let stack_region_top = stack_base_addr + (STACK_MAX_PAGES as u64 * PAGE_SIZE as u64);
    let mut map_result = Ok(());
    for i in 0..STACK_INITIAL_PAGES {
        let page_addr = stack_region_top - ((i as u64 + 1) * 4096);
        let phys = memory::allocate_frame().map_err(|_| "Failed to allocate stack frame")?;
        let frame = PhysFrame::<Size4KiB>::containing_address(x86_64::PhysAddr::new(
            phys.as_usize() as u64,
        ));
        let page = Page::<Size4KiB>::containing_address(x86_64::VirtAddr::new(page_addr));
        let r = unsafe {
            paging::map_page_current_cr3(page, frame, flags, &mut paging::CatalystFrameAllocator)
        };
        if r.is_err() {
            map_result = r;
            break;
        }
    }

    // Restore kernel CR3
    unsafe {
        core::arch::asm!(
            "mov cr3, {}",
            in(reg) kernel_cr3,
            options(nostack, preserves_flags)
        );
    }

    // Check if mapping succeeded
    map_result.map_err(|_| "Failed to map stack page")?;

    // Register a Stack VMA covering the full region for demand paging
    let stack_region_end = stack_region_top;
    let _ = crate::vma::add_vma(
        pid,
        crate::vma::VmaType::Stack,
        stack_base_addr,
        stack_region_end,
        STACK_MAX_PAGES as u16,
    );

    // Allocate per-process kernel stack + guard page for SYSCALL entry and TSS RSP0
    let kernel_alloc = memory::allocate_contiguous_frames(KERNEL_STACK_TOTAL_PAGES)
        .map_err(|_| "Failed to allocate kernel stack frames")?;
    let kernel_alloc_base = kernel_alloc.as_usize() as u64;

    // Guard page is the bottom page — fill with canary pattern
    unsafe {
        let guard_ptr = kernel_alloc_base as *mut u64;
        for i in 0..512 {
            core::ptr::write_volatile(guard_ptr.add(i), STACK_GUARD_CANARY);
        }
    }

    // kernel_stack_base stores the allocation start (including guard) for cleanup
    let kernel_stack_base_addr = kernel_alloc_base;
    let kernel_stack_top_addr =
        kernel_alloc_base + (KERNEL_STACK_TOTAL_PAGES as u64 * PAGE_SIZE as u64);

    // SYNTHOS-092: the per-process FPU/SIMD save area — one frame,
    // seeded with the canonical init state. Mandatory (fail closed:
    // without an area the process would silently share the live FP
    // register file — the exact bug this fixes).
    let xsave_area = crate::fpu::alloc_area().ok_or("Failed to allocate FPU context area")?;

    // Update scheduler entry with stack info and context
    let mut sched = cell().scheduler.lock();
    if let Some(entry) = sched.find_process(pid) {
        entry.stack_base = Some(stack_base);
        entry.kernel_stack_top = Some(kernel_stack_top_addr);
        entry.kernel_stack_base = Some(kernel_stack_base_addr);
        entry.xsave_area = Some(xsave_area);

        // RSP starts at top of the full reserved region
        let stack_top = VirtAddr::new(stack_region_top as usize);

        // Initialize process context
        entry.context = Some(ProcessContext::new(entry_point, stack_top));

        Ok(())
    } else {
        Err("Process not found")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_ready_queue_basic() {
        let mut queue = ReadyQueue::with_capacity(table_capacity());
        assert!(queue.is_empty());

        let p1 = ProcessId::new(1);
        assert!(queue.enqueue(p1).is_ok());
        assert!(!queue.is_empty());

        let dequeued = queue.dequeue();
        assert_eq!(dequeued, Some(p1));
        assert!(queue.is_empty());
    }

    #[test]
    fn test_ready_queue_fifo() {
        let mut queue = ReadyQueue::with_capacity(table_capacity());
        let p1 = ProcessId::new(1);
        let p2 = ProcessId::new(2);
        let p3 = ProcessId::new(3);

        queue.enqueue(p1).unwrap();
        queue.enqueue(p2).unwrap();
        queue.enqueue(p3).unwrap();

        assert_eq!(queue.dequeue(), Some(p1));
        assert_eq!(queue.dequeue(), Some(p2));
        assert_eq!(queue.dequeue(), Some(p3));
        assert_eq!(queue.dequeue(), None);
    }

    #[test]
    fn test_scheduler_register() {
        let mut sched = Scheduler::with_capacity(8);
        let p1 = ProcessId::new(1);

        assert!(sched.register_process(p1, 0).is_ok());
        assert!(sched.should_schedule());
    }

    #[test]
    fn test_scheduler_round_robin() {
        let mut sched = Scheduler::with_capacity(8);
        let p1 = ProcessId::new(1);
        let p2 = ProcessId::new(2);

        sched.register_process(p1, 0).unwrap();
        sched.register_process(p2, 0).unwrap();

        // Schedule p1
        let dec = sched.schedule();
        assert_eq!(dec, SchedulerDecision::SwitchTo(p1));
        assert_eq!(sched.current(), Some(p1));

        // Exhaust quantum
        for _ in 0..DEFAULT_QUANTUM {
            sched.tick();
        }

        // Yield p1
        assert!(sched.should_yield());
        sched.yield_current();
        assert_eq!(sched.current(), None);

        // Schedule p2
        let dec = sched.schedule();
        assert_eq!(dec, SchedulerDecision::SwitchTo(p2));
        assert_eq!(sched.current(), Some(p2));

        // SYNTHOS-080 (2026-11-20): close the round-robin cycle —
        // this concrete p1 -> p2 -> p1 fairness scenario was the old
        // verify_round_robin_fairness Kani harness (CBMC-intractable
        // composed model; the Kani-side fairness core is now
        // verify_aging_forces_preemption and TLA+ Scheduler.tla proves
        // StarvationFreedom at the protocol level).

        // Exhaust p2's quantum and yield
        for _ in 0..DEFAULT_QUANTUM {
            sched.tick();
        }
        assert!(sched.should_yield());
        sched.yield_current();
        assert_eq!(sched.current(), None);

        // Property: p1 is scheduled again (round-robin fairness)
        assert_eq!(sched.schedule(), SchedulerDecision::SwitchTo(p1));
    }

    #[test]
    fn test_rt_early_unblock_resumes_not_releases() {
        // SYNTHOS-082 slice (c) finding: an early unblock (e.g. a
        // sleep(0) cycle) must NOT grant a fresh deadline — that let
        // a demoted overrunner escape its demotion every period.
        let mut sched = Scheduler::with_capacity(8);
        let rt = ProcessId::new(1);

        sched.register_process(rt, 0).unwrap();
        assert!(sched
            .rt_admit(rt, 100, 2, crate::rt::RT_PIN_AUTO, 0)
            .is_ok());
        assert_eq!(sched.schedule(), SchedulerDecision::SwitchTo(rt));

        // Overrun -> demoted until the current deadline.
        sched.tick();
        sched.tick();
        sched.tick();
        assert!(sched.should_yield());
        sched.yield_current();
        let idx = rt.as_u64() as usize;
        let deadline_at_demotion = sched.processes[idx].rt.as_ref().unwrap().deadline;
        assert!(sched.processes[idx].demoted_until_deadline.is_some());

        // The task blocks and immediately unblocks (sleep(0) cycle):
        // well before the deadline. The demotion and deadline MUST
        // be preserved — no fresh release, no demotion lift. (Block
        // requires the task to be current: reschedule it from RR —
        // it is demoted, so round-robin picks it up.)
        assert_eq!(sched.schedule(), SchedulerDecision::SwitchTo(rt));
        sched.block(rt).unwrap();
        sched.unblock(rt).unwrap();
        assert_eq!(
            sched.processes[idx].rt.as_ref().unwrap().deadline,
            deadline_at_demotion
        );
        assert!(sched.processes[idx].demoted_until_deadline.is_some());
        // And it competes in round-robin, not EDF.
        assert!(!sched.rt_queues[0].contains(rt));
        assert!(sched.ready_queue.contains(rt));

        // Past the deadline, the rollover re-release applies: fresh
        // deadline, budget reset, demotion lifted (via tick's
        // demotion-rollover pass).
        for _ in 0..101 {
            sched.tick();
        }
        assert!(sched.processes[idx].demoted_until_deadline.is_none());
        assert_eq!(sched.processes[idx].rt.as_ref().unwrap().budget_used, 0);
    }

    #[test]
    fn test_rt_sleep_period_wakes_with_fresh_release() {
        // The good-citizen pattern: sleep(period) wakes at the job
        // boundary -> fresh release (deadline rolls, budget reset).
        let mut sched = Scheduler::with_capacity(8);
        let rt = ProcessId::new(1);

        sched.register_process(rt, 0).unwrap();
        assert!(sched.rt_admit(rt, 50, 5, crate::rt::RT_PIN_AUTO, 0).is_ok());
        assert_eq!(sched.schedule(), SchedulerDecision::SwitchTo(rt));
        let idx = rt.as_u64() as usize;
        let d0 = sched.processes[idx].rt.as_ref().unwrap().deadline;

        // Block (sleep), then tick past the deadline.
        sched.block(rt).unwrap();
        for _ in 0..55 {
            sched.tick();
        }
        // Wake: fresh release with a NEW deadline beyond the old one.
        sched.unblock(rt).unwrap();
        let d1 = sched.processes[idx].rt.as_ref().unwrap().deadline;
        assert!(d1 > d0);
        assert_eq!(sched.processes[idx].rt.as_ref().unwrap().budget_used, 0);
        assert!(sched.rt_queues[0].contains(rt));
    }

    // ---- SYNTHOS-083 slice (b): the release-and-readmit boundary ----

    #[test]
    fn test_rt_sporadic_cooldown_clamps_readmission() {
        // THE BOUNDARY CLAMP (the aaf0cbb wake-clamp, extended to
        // the syscall pair): a task that releases mid-job forfeits
        // the in-flight guarantee and may not be re-admitted before
        // the released job's deadline — without the clamp, the
        // sys_rt_release/sys_rt_admit pair hands a cycling task
        // fresh budgets + deadlines faster than its period (the
        // 082 sleep(0)-escape family).
        let mut sched = Scheduler::with_capacity(8);
        let rt = ProcessId::new(1);
        sched.register_process(rt, 0).unwrap();

        assert!(sched
            .rt_admit(rt, 100, 2, crate::rt::RT_PIN_AUTO, 0)
            .is_ok());
        let idx = rt.as_u64() as usize;
        let deadline = sched.processes[idx].rt.as_ref().unwrap().deadline;

        // Release mid-job: the guarantee is forfeit (EDF queue
        // cleaned, task back to round-robin), the cooldown is the
        // released job's deadline (the sporadic boundary).
        assert!(sched.rt_release(rt).is_ok());
        assert_eq!(sched.processes[idx].rt_sporadic_until, deadline);
        assert!(!sched.rt_queues[0].contains(rt));
        assert!(sched.processes[idx].rt.is_none());

        // Immediate re-admission is REFUSED.
        assert_eq!(
            sched.rt_admit(rt, 100, 2, crate::rt::RT_PIN_AUTO, 0),
            Err("RT sporadic cooldown")
        );

        // The budget was returned in full (no leak across the
        // transition — a 90% task fits on the emptied CPU).
        assert_eq!(sched.rt_utilization_fp[0], 0);
        assert_eq!(sched.rt_admitted_count[0], 0);

        // After the boundary, re-admission succeeds and issues a
        // FRESH sporadic release (deadline >= old deadline + period).
        for _ in 0..105 {
            sched.tick();
        }
        assert!(sched
            .rt_admit(rt, 100, 2, crate::rt::RT_PIN_AUTO, 0)
            .is_ok());
        let fresh = sched.processes[idx].rt.as_ref().unwrap().deadline;
        assert!(fresh >= deadline + 100);
        assert_eq!(sched.processes[idx].rt_sporadic_until, 0);
    }

    #[test]
    fn test_rt_release_readmit_budget_composition() {
        // THE EQUIVALENCE (slice (b)'s decision record): "migration"
        // is release + a new admission with a constrained mask/pin.
        // The share charged at admit is exactly the share returned
        // at release (wcet_eff fixed at admit), and the re-admission
        // charges the NEW owner's budget — here a re-pin from CPU 0
        // to CPU 2 (on the synthetic topology that is a CLASS
        // change; on the uniform host table the same composition
        // runs with identical arithmetic).
        let mut sched = Scheduler::with_capacity(8);
        let a = ProcessId::new(1);
        let b = ProcessId::new(2);
        sched.register_process(a, 0).unwrap();
        sched.register_process(b, 0).unwrap();

        // a: 20% pinned to CPU 0.
        assert!(sched.rt_admit(a, 100, 20, 0, 0).is_ok());
        let share_a = crate::rt::task_utilization_fp(20, 100).unwrap();
        assert_eq!(sched.rt_utilization_fp[0], share_a);

        // b: 90% pinned to CPU 0 — must REFUSE (20% + 90% > 95%).
        assert_eq!(
            sched.rt_admit(b, 100, 90, 0, 0),
            Err("Utilization budget exhausted")
        );

        // a releases: the cooldown lands at a's deadline; the
        // budget on CPU 0 is empty again.
        assert!(sched.rt_release(a).is_ok());
        assert_eq!(sched.rt_utilization_fp[0], 0);

        // b can now take the freed budget on CPU 0 (the release
        // really returned the share) — while a is still in its
        // cooldown (the clamp is per-process).
        assert!(sched.rt_admit(b, 100, 90, 0, 0).is_ok());
        assert_eq!(
            sched.rt_admit(a, 100, 20, 0, 0),
            Err("RT sporadic cooldown")
        );

        // Past a's boundary: a re-admits pinned to CPU 2 — the
        // "migration" — charging CPU 2's budget, leaving CPU 0's
        // untouched (b's guarantee is not perturbed by a's move).
        for _ in 0..105 {
            sched.tick();
        }
        assert!(sched.rt_admit(a, 100, 20, 2, 0).is_ok());
        assert_eq!(sched.processes[1].rt_cpu, 2);
        assert_eq!(
            sched.rt_utilization_fp[0],
            crate::rt::task_utilization_fp(90, 100).unwrap()
        );
        assert_eq!(sched.rt_utilization_fp[2], share_a);

        // Releasing b (long-lived, past its deadline) does NOT
        // impose a wait: the cooldown is the in-flight job's
        // deadline, which has already passed.
        for _ in 0..200 {
            sched.tick();
        }
        assert!(sched.rt_release(b).is_ok());
        assert!(sched.rt_admit(b, 100, 90, 0, 0).is_ok());
    }

    // ---- SYNTHOS-082 slice (a): EDF + admission + demotion ----

    // Composed scenarios for the re-scoped Kani harnesses (080
    // playbook: pure predicates verified in Kani, composed behavior
    // verified here on concrete state — Kani's memory model leaves
    // unwritten table entries nondeterministic, which made the
    // composed tick() paths CBMC-intractable).

    #[test]
    fn test_tick_exhausts_quantum_one() {
        let mut sched = Scheduler::with_capacity(8);
        sched.quantum = 1;

        let pid = ProcessId::new(1);
        sched.register_process(pid, 0).unwrap();
        assert_eq!(sched.schedule(), SchedulerDecision::SwitchTo(pid));
        assert_eq!(sched.per_cpu_quantum[0], 1);

        sched.tick();
        assert_eq!(sched.per_cpu_quantum[0], 0);
        assert!(sched.should_yield());
    }

    #[test]
    fn test_tick_per_cpu_isolation_composed() {
        let mut sched = Scheduler::with_capacity(8);
        let pid = ProcessId::new(1);
        sched.register_process(pid, 0).unwrap();
        sched.schedule();

        sched.per_cpu_current[1] = Some(ProcessId::new(2));
        sched.per_cpu_quantum[1] = 5;

        sched.tick(); // ticks CPU 0 (pinned in tests)
        assert_eq!(sched.per_cpu_quantum[1], 5);
    }

    #[test]
    fn test_tick_decrements_quantum_composed() {
        let mut sched = Scheduler::with_capacity(8);
        let pid = ProcessId::new(1);
        sched.register_process(pid, 0).unwrap();
        sched.schedule();

        let initial = sched.per_cpu_quantum[0];
        sched.tick();
        assert_eq!(sched.per_cpu_quantum[0], initial - 1);
    }

    #[test]
    fn test_rt_admission_budget() {
        let mut sched = Scheduler::with_capacity(8);
        let p1 = ProcessId::new(1);
        let p2 = ProcessId::new(2);

        sched.register_process(p1, 0).unwrap();
        sched.register_process(p2, 0).unwrap();

        // p1: 50% utilization
        assert!(sched
            .rt_admit(p1, 100, 50, crate::rt::RT_PIN_AUTO, 0)
            .is_ok());
        assert_eq!(sched.rt_utilization(), crate::rt::UTIL_SCALE / 2);

        // SYNTHOS-088 (partitioned): p2 at 50% does NOT fit CPU 0
        // (0.5 + 0.5 = 1.0 > 0.95) but first-fit moves to the
        // cell's OTHER CPU — admitted, PINNED there. Host tests
        // run as CPU 0 = cell 0, whose sibling under the
        // interleaved 2x2 map is CPU 2 (rt_cpu == 2).
        assert!(sched
            .rt_admit(p2, 100, 50, crate::rt::RT_PIN_AUTO, 0)
            .is_ok());
        assert_eq!(sched.processes[2].rt_cpu, 2);

        // The per-CELL total now sums both budgets (0.5 + 0.5).
        assert_eq!(sched.rt_utilization(), crate::rt::UTIL_SCALE);

        // A third 50% task fits NOWHERE in the cell — rejected.
        let p3 = ProcessId::new(3);
        sched.register_process(p3, 0).unwrap();
        assert!(sched
            .rt_admit(p3, 100, 50, crate::rt::RT_PIN_AUTO, 0)
            .is_err());

        // Explicit pin to a FULL budget is rejected even though the
        // OTHER CPU has room (no migration: the pin is the policy).
        assert!(sched.rt_admit(p3, 100, 50, 0, 0).is_err());

        // An explicit pin to the other CPU works (pinned, not
        // first-fit): 20% fits CPU 2's remaining headroom.
        assert!(sched.rt_admit(p3, 100, 20, 2, 0).is_ok());
        assert_eq!(sched.processes[3].rt_cpu, 2);

        // A pin outside the caller's cell (host tests run as cell
        // 0; CPU 1 belongs to CELL 1 under the interleaved map)
        // is rejected.
        assert!(sched.rt_admit(ProcessId::new(4), 100, 1, 1, 0).is_err());
        sched.register_process(ProcessId::new(4), 0).unwrap();
        assert!(sched.rt_admit(ProcessId::new(4), 100, 1, 1, 0).is_err());

        // Invalid parameters are rejected before the budget test.
        assert!(sched
            .rt_admit(ProcessId::new(3), 0, 1, crate::rt::RT_PIN_AUTO, 0)
            .is_err());
        assert!(sched
            .rt_admit(ProcessId::new(3), 100, 0, crate::rt::RT_PIN_AUTO, 0)
            .is_err());
        assert!(sched
            .rt_admit(ProcessId::new(3), 100, 101, crate::rt::RT_PIN_AUTO, 0)
            .is_err());
        assert!(sched
            .rt_admit(ProcessId::new(5), 100, 1, crate::rt::RT_PIN_AUTO, 0)
            .is_err()); // unknown pid

        // Release returns the budget (p1's share to CPU 0's);
        // the cell total keeps p2 (0.5) + p3 (0.2).
        assert!(sched.rt_release(p1).is_ok());
        assert_eq!(sched.rt_utilization(), 7 * crate::rt::UTIL_SCALE / 10);
        assert!(sched.rt_release(p1).is_err()); // no longer RT

        // SYNTHOS-088 Stage 4: the rotation gate releases EVERYTHING
        // (per-cell: only the cell's own entries).
        assert_eq!(sched.rt_release_all(), 2); // p2 + p3 (p1 released above)
        assert_eq!(sched.rt_utilization(), 0);
        assert!(sched.rt_admitted_count.iter().all(|&c| c == 0));
    }

    /// SYNTHOS-086 slice (e) (bounded-stall fold): rt_release_cpu
    /// demotes ONLY the tasks pinned to the named CPU — the
    /// sibling CPU's guarantees survive the rotation window (the
    /// per-CPU half of the gate; see rotation.rs).
    #[test]
    fn test_rt_release_cpu_is_per_cpu() {
        let mut sched = Scheduler::with_capacity(8);
        let a = ProcessId::new(1);
        let b = ProcessId::new(2);
        let c = ProcessId::new(3);

        sched.register_process(a, 0).unwrap();
        sched.register_process(b, 0).unwrap();
        sched.register_process(c, 0).unwrap();

        // a and c on CPU 0 (the stalled caller), b on sibling CPU 2.
        assert!(sched.rt_admit(a, 100, 50, 0, 0).is_ok());
        assert!(sched.rt_admit(b, 100, 50, 2, 0).is_ok());
        assert!(sched.rt_admit(c, 100, 20, 0, 0).is_ok());

        // The gate demotes ONLY the stalled CPU's tasks.
        assert_eq!(sched.rt_release_cpu(0), 2); // a + c
        assert!(sched.processes[1].rt.is_none());
        assert!(sched.processes[3].rt.is_none());
        // b (sibling CPU) KEEPS its admission and its budget.
        assert!(sched.processes[2].rt.is_some());
        assert_eq!(sched.rt_utilization_fp[0], 0);
        assert_eq!(sched.rt_utilization_fp[2], crate::rt::UTIL_SCALE / 2);
        assert_eq!(sched.rt_admitted_count[2], 1);

        // Idempotent + empty-CPU fast paths.
        assert_eq!(sched.rt_release_cpu(0), 0);
        assert_eq!(sched.rt_release_cpu(2), 1); // now release b too
        assert_eq!(sched.rt_utilization(), 0);
    }

    /// SYNTHOS-088: the within-cell partitioning property (the
    /// gauntlet's within-cell isolation, host-level): RT tasks
    /// pinned to DIFFERENT CPUs of one cell occupy disjoint
    /// queues and disjoint budgets — an overrunning task on one
    /// CPU can never consume another CPU's budget or steal its
    /// queue slots.
    #[test]
    fn test_rt_partitioned_within_cell_isolation() {
        let mut sched = Scheduler::with_capacity(8);
        let a = ProcessId::new(1);
        let b = ProcessId::new(2);

        sched.register_process(a, 0).unwrap();
        sched.register_process(b, 0).unwrap();

        // a pinned to CPU 0, b pinned to CPU 2 (cell 0's two CPUs
        // under the interleaved 2x2 map; host tests run as CPU 0).
        assert!(sched.rt_admit(a, 100, 50, 0, 0).is_ok());
        assert!(sched.rt_admit(b, 100, 50, 2, 0).is_ok());
        assert_eq!(sched.processes[1].rt_cpu, 0);
        assert_eq!(sched.processes[2].rt_cpu, 2);

        // Disjoint budgets: each CPU at exactly 50%.
        assert_eq!(sched.rt_utilization_fp[0], crate::rt::UTIL_SCALE / 2);
        assert_eq!(sched.rt_utilization_fp[2], crate::rt::UTIL_SCALE / 2);

        // a runs on CPU 0 (host tests pin cpu 0); its EDF entry
        // sits in queue 0 — queue 2 (the cell-0 sibling under the
        // interleaved map) holds b.
        assert_eq!(sched.schedule(), SchedulerDecision::SwitchTo(a));
        assert!(sched.rt_queues[2].contains(b));
        assert!(!sched.rt_queues[0].contains(b));

        // a overruns (demoted) — b's budget and queue untouched.
        // Pin a's deadline far out first: the tick counter is a
        // SHARED test global (parallel tests advance it), and the
        // demotion-rollover pass would lift the demotion the
        // moment `now` crossed the admit-time deadline.
        sched.processes[1].rt.as_mut().unwrap().deadline = u64::MAX / 2;
        for _ in 0..60 {
            sched.tick();
        }
        assert!(sched.processes[1].demoted_until_deadline.is_some());
        assert_eq!(sched.rt_utilization_fp[2], crate::rt::UTIL_SCALE / 2);
        assert!(sched.rt_queues[2].contains(b));

        // Releasing a returns ONLY CPU 0's budget.
        assert!(sched.rt_release(a).is_ok());
        assert_eq!(sched.rt_utilization_fp[0], 0);
        assert_eq!(sched.rt_utilization_fp[2], crate::rt::UTIL_SCALE / 2);
    }

    #[test]
    fn test_edf_schedules_over_round_robin() {
        let mut sched = Scheduler::with_capacity(8);
        let rr = ProcessId::new(1);
        let rt = ProcessId::new(2);

        sched.register_process(rr, 0).unwrap();
        sched.register_process(rt, 0).unwrap();
        assert!(sched
            .rt_admit(rt, 100, 50, crate::rt::RT_PIN_AUTO, 0)
            .is_ok());

        // EDF strictly above RR: the RT task is picked first even
        // though rr was enqueued first.
        assert_eq!(sched.schedule(), SchedulerDecision::SwitchTo(rt));
        assert_eq!(sched.current(), Some(rt));

        // While the RT task runs, an RR quantum expiring must NOT
        // preempt it (aging/quantum rules don't apply to RT).
        for _ in 0..DEFAULT_QUANTUM + 5 {
            sched.tick();
        }
        assert!(!sched.should_yield());
        assert_eq!(sched.current(), Some(rt));

        // Block the RT task: round-robin takes over.
        sched.block(rt).unwrap();
        assert_eq!(sched.schedule(), SchedulerDecision::SwitchTo(rr));

        // Unblock the RT task (fresh job release): it preempts RR
        // on the next yield decision.
        sched.unblock(rt).unwrap();
        assert!(sched.should_yield());
    }

    #[test]
    fn test_rt_demotion_on_wcet_overrun() {
        let mut sched = Scheduler::with_capacity(8);
        let rt = ProcessId::new(1);

        sched.register_process(rt, 0).unwrap();
        assert!(sched
            .rt_admit(rt, 100, 2, crate::rt::RT_PIN_AUTO, 0)
            .is_ok());
        assert_eq!(sched.schedule(), SchedulerDecision::SwitchTo(rt));

        // Two ticks: exactly at wcet — no demotion.
        sched.tick();
        sched.tick();
        assert_eq!(sched.current(), Some(rt));
        assert!(!sched.should_yield());

        // Third tick: wcet+1 — demoted (round-robin rules apply: the
        // quantum is zeroed so the standard preemption path fires).
        // The task stays current until that path saves its context.
        sched.tick();
        assert_eq!(sched.current(), Some(rt));
        assert!(sched.should_yield());

        // Preemption path: save context (elided in the host model),
        // yield, reschedule.
        sched.yield_current();
        assert_eq!(sched.current(), None);
        let idx = rt.as_u64() as usize;
        assert!(sched.processes[idx].demoted_until_deadline.is_some());
        assert!(sched.ready_queue.contains(rt));

        // The utilization stays reserved while demoted.
        assert_eq!(sched.rt_utilization(), crate::rt::UTIL_SCALE / 50);
    }

    #[test]
    fn test_rt_preemption_earlier_deadline() {
        let mut sched = Scheduler::with_capacity(8);
        let slow = ProcessId::new(1);
        let fast = ProcessId::new(2);

        sched.register_process(slow, 0).unwrap();
        sched.register_process(fast, 0).unwrap();
        assert!(sched
            .rt_admit(slow, 200, 10, crate::rt::RT_PIN_AUTO, 0)
            .is_ok());

        assert_eq!(sched.schedule(), SchedulerDecision::SwitchTo(slow));

        // A second RT task with an earlier deadline arrives: the
        // current task must yield (EDF order).
        assert!(sched
            .rt_admit(fast, 50, 10, crate::rt::RT_PIN_AUTO, 0)
            .is_ok());
        assert!(sched.should_yield());

        // Yield + reschedule hands the CPU to the earlier deadline.
        sched.yield_current();
        assert_eq!(sched.schedule(), SchedulerDecision::SwitchTo(fast));

        // fast (deadline now+50) is current; slow (now+200) is
        // queued with a later deadline: no further preemption.
        assert!(!sched.should_yield());
    }
}

// ============================================================================
// Kani Verification Harnesses
// ============================================================================

#[cfg(kani)]
mod verification {
    use super::*;

    /// Property: ReadyQueue starts empty
    #[kani::proof]
    fn verify_ready_queue_initial_empty() {
        // SYNTHOS-080 slice (b): ReadyQueue::new() has an empty slice
        // (runtime-length tables) — a zero-capacity queue is trivially
        // "full". The property is about a real boot-allocated queue.
        let queue = ReadyQueue::with_capacity(table_capacity());

        // Property: New queue is empty
        assert!(queue.is_empty());
        assert!(!queue.is_full());
        assert_eq!(queue.count, 0);
        assert_eq!(queue.head, 0);
        assert_eq!(queue.tail, 0);
    }

    /// Property: ReadyQueue enqueue/dequeue maintains FIFO order
    #[kani::proof]
    fn verify_ready_queue_fifo() {
        let mut queue = ReadyQueue::with_capacity(table_capacity());

        let p1 = ProcessId::new(1);
        let p2 = ProcessId::new(2);

        // Enqueue p1, then p2
        assert!(queue.enqueue(p1).is_ok());
        assert!(queue.enqueue(p2).is_ok());

        // Property: Dequeue returns FIFO order
        assert_eq!(queue.dequeue(), Some(p1));
        assert_eq!(queue.dequeue(), Some(p2));
        assert_eq!(queue.dequeue(), None);
    }

    /// Property: ReadyQueue full detection
    #[kani::proof]
    fn verify_ready_queue_full() {
        let mut queue = ReadyQueue::with_capacity(table_capacity());

        // Fill queue to capacity
        for i in 0..table_capacity() {
            let pid = ProcessId::new(i as u64);
            assert!(queue.enqueue(pid).is_ok());
        }

        // Property: Queue is now full
        assert!(queue.is_full());
        assert_eq!(queue.count, table_capacity());

        // Property: Cannot enqueue when full
        let overflow = ProcessId::new(999);
        assert!(queue.enqueue(overflow).is_err());
    }

    /// Property: ReadyQueue wrap-around works correctly
    #[kani::proof]
    fn verify_ready_queue_wraparound() {
        let mut queue = ReadyQueue::with_capacity(table_capacity());

        // Add table_capacity() items
        for i in 0..table_capacity() {
            assert!(queue.enqueue(ProcessId::new(i as u64)).is_ok());
        }

        // Remove half
        for _ in 0..table_capacity() / 2 {
            assert!(queue.dequeue().is_some());
        }

        // Add more to force wraparound
        for i in 0..table_capacity() / 2 {
            assert!(queue.enqueue(ProcessId::new(100 + i as u64)).is_ok());
        }

        // Property: Queue is full again
        assert!(queue.is_full());
        assert_eq!(queue.count, table_capacity());
    }

    /// Property: ReadyQueue contains() detects membership
    #[kani::proof]
    fn verify_ready_queue_contains() {
        let mut queue = ReadyQueue::with_capacity(table_capacity());

        let p1 = ProcessId::new(1);
        let p2 = ProcessId::new(2);
        let p3 = ProcessId::new(3);

        // Add p1 and p2
        assert!(queue.enqueue(p1).is_ok());
        assert!(queue.enqueue(p2).is_ok());

        // Property: Contains returns true for enqueued processes
        assert!(queue.contains(p1));
        assert!(queue.contains(p2));

        // Property: Contains returns false for not-enqueued process
        assert!(!queue.contains(p3));
    }

    /// Property: Scheduler starts with no current process
    #[kani::proof]
    fn verify_scheduler_initial_state() {
        let sched = Scheduler::new();

        // Property: No process is running initially
        assert_eq!(sched.per_cpu_current[0], None);

        // Property: Quantum is at default
        assert_eq!(sched.quantum, DEFAULT_QUANTUM);

        // Property: Ready queue is empty
        assert!(sched.ready_queue.is_empty());
    }

    /// Property: Process registration adds to ready queue
    #[kani::proof]
    fn verify_process_registration() {
        let mut sched = Scheduler::with_capacity(8);
        let pid = ProcessId::new(1);

        let result = sched.register_process(pid, 0);

        // Property: Registration succeeds
        assert!(result.is_ok());

        // Property: Process is in ready queue
        assert!(!sched.ready_queue.is_empty());
    }

    /// Property: Cannot register more than table_capacity()
    #[kani::proof]
    fn verify_max_processes_limit() {
        let mut sched = Scheduler::with_capacity(8);

        // Register table_capacity() processes
        for i in 0..table_capacity() {
            let pid = ProcessId::new(i as u64 + 1);
            assert!(sched.register_process(pid, 0).is_ok());
        }

        // Property: Registering one more fails
        let overflow = ProcessId::new(999);
        assert!(sched.register_process(overflow, 0).is_err());
    }

    /// Property: Schedule with empty queue returns Idle
    #[kani::proof]
    fn verify_schedule_empty_queue() {
        let mut sched = Scheduler::with_capacity(8);

        let decision = sched.schedule();

        // Property: Empty queue results in Idle
        assert_eq!(decision, SchedulerDecision::Idle);
        assert_eq!(sched.per_cpu_current[0], None);
    }

    /// Property: Schedule switches to ready process
    #[kani::proof]
    fn verify_schedule_switches() {
        let mut sched = Scheduler::with_capacity(8);
        let pid = ProcessId::new(1);

        sched.register_process(pid, 0).unwrap();
        let decision = sched.schedule();

        // Property: Scheduler switches to registered process
        assert_eq!(decision, SchedulerDecision::SwitchTo(pid));
        assert_eq!(sched.per_cpu_current[0], Some(pid));

        // Property: Quantum is reset
        assert_eq!(sched.per_cpu_quantum[0], DEFAULT_QUANTUM);
    }

    /// Property: Tick decrements quantum
    #[kani::proof]
    fn verify_tick_decrements_quantum() {
        // SYNTHOS-082 re-scope (080 playbook): the delegation anchor
        // is now the pure predicate with a SYMBOLIC quantum — the
        // composed single-tick call over table data became
        // CBMC-intractable with the EDF-era tick body (nondetermin-
        // istic entry values under Kani's memory model). The
        // concrete composed scenario is a host test.
        let quantum: TimeQuantum = kani::any();
        kani::assume(quantum > 0);
        assert_eq!(tick_quantum_step(true, quantum), quantum - 1);
        // No current process: quantum untouched (the step's guard).
        let q2: TimeQuantum = kani::any();
        assert_eq!(tick_quantum_step(false, q2), q2);
    }

    /// Property: Tick stops at zero (quantum saturation)
    ///
    /// SYNTHOS-080 verification backlog re-scope (2026-11-20): the
    /// original harness ran DEFAULT_QUANTUM+1 concrete tick() calls —
    /// each tick() iterates the whole runtime-length process table,
    /// and CBMC could not complete the symex (5400s escalation
    /// timeout; 80K VCCs generated, solver never finished). The
    /// property lives entirely in tick's quantum step, extracted as
    /// the pure fn tick_quantum_step — tick() delegates to it (see
    /// the delegation note there). This harness verifies the core
    /// SYMBOLICALLY over (has_current, quantum): coverage of every
    /// quantum value, not just DEFAULT_QUANTUM. The end-to-end
    /// single-tick delegation is anchored by the passing
    /// verify_tick_decrements_quantum; the multi-tick exhaustion
    /// scenario adds only repetition of that same delegation (each
    /// tick applies the identical step), so it is not preserved
    /// separately — the boot gauntlet exercises real multi-tick
    /// quantum exhaustion on every run.
    #[kani::proof]
    fn verify_tick_stops_at_zero() {
        let has_current: bool = kani::any();
        let quantum: TimeQuantum = kani::any();

        // At zero the step is a no-op, however many times applied.
        assert_eq!(tick_quantum_step(has_current, 0), 0);

        // Saturation under repetition: the step is non-increasing and
        // idempotent at zero (this plus induction covers any number
        // of consecutive ticks, which is what the old loop checked).
        let once = tick_quantum_step(has_current, quantum);
        let twice = tick_quantum_step(has_current, once);
        assert!(twice <= once);
        if once == 0 {
            assert_eq!(twice, 0);
        }
    }

    /// Property: should_yield detects exhausted quantum
    ///
    /// SYNTHOS-080 verification backlog re-scope (2026-11-20): the
    /// original harness exhausted the quantum with DEFAULT_QUANTUM
    /// concrete tick() calls — composing the table-iterating tick()
    /// ten times is what OOM'd CBMC at 16G after 85 min (doubly
    /// stuck). should_yield itself is already the pure decision
    /// predicate over (per_cpu_current, per_cpu_quantum) — no table
    /// iteration, nothing to extract — so the property is verified
    /// through the REAL method with a symbolic quantum (every value,
    /// not just the exhaustion path) and both current arms. The
    /// concrete exhaustion scenario is not preserved separately: the
    /// symbolic quantum subsumes it, the single-tick quantum
    /// semantics are anchored by the passing
    /// verify_tick_decrements_quantum, and the boot gauntlet
    /// exercises real quantum exhaustion on every run.
    #[kani::proof]
    fn verify_should_yield() {
        let mut sched = Scheduler::with_capacity(8);
        let pid = ProcessId::new(1);

        sched.register_process(pid, 0).unwrap();
        sched.schedule(); // per_cpu_current[0] = Some(pid) (BSP under Kani)

        // Symbolic quantum: the predicate must be exactly "exhausted".
        let quantum: TimeQuantum = kani::any();
        sched.per_cpu_quantum[0] = quantum;
        assert_eq!(sched.should_yield(), quantum == 0);

        // No current process: never yield, at any quantum.
        sched.per_cpu_current[0] = None;
        assert!(!sched.should_yield());
    }

    /// Property: Yield moves process back to ready queue
    #[kani::proof]
    fn verify_yield_requeues() {
        let mut sched = Scheduler::with_capacity(8);
        let pid = ProcessId::new(1);

        sched.register_process(pid, 0).unwrap();
        sched.schedule();

        // SYNTHOS-082 re-scope (080 playbook): quantum exhaustion by
        // tick-loop replaced by direct assignment — the exhaustion
        // mechanism is the pure tick_quantum_step (verified
        // symbolically); this harness verifies the YIELD property.
        sched.per_cpu_quantum[0] = 0;

        let before_count = sched.ready_queue.count;
        sched.yield_current();

        // Property: Process moved back to ready queue
        assert_eq!(sched.ready_queue.count, before_count + 1);

        // Property: No current process
        assert_eq!(sched.per_cpu_current[0], None);
    }

    /// Property: Block removes current process
    #[kani::proof]
    fn verify_block_removes_current() {
        let mut sched = Scheduler::with_capacity(8);
        let pid = ProcessId::new(1);

        sched.register_process(pid, 0).unwrap();
        sched.schedule();

        let result = sched.block(pid);

        // Property: Block succeeds
        assert!(result.is_ok());

        // Property: No current process
        assert_eq!(sched.per_cpu_current[0], None);

        // Property: Quantum reset
        assert_eq!(sched.per_cpu_quantum[0], 0);
    }

    /// Property: Cannot block non-current process
    #[kani::proof]
    fn verify_block_requires_current() {
        let mut sched = Scheduler::with_capacity(8);
        let p1 = ProcessId::new(1);
        let p2 = ProcessId::new(2);

        sched.register_process(p1, 0).unwrap();
        sched.register_process(p2, 0).unwrap();
        sched.schedule(); // Schedules p1

        // Property: Cannot block p2 when p1 is current
        let result = sched.block(p2);
        assert!(result.is_err());
    }

    /// Property: Unblock adds process to ready queue
    #[kani::proof]
    fn verify_unblock_adds_to_queue() {
        let mut sched = Scheduler::with_capacity(8);
        let pid = ProcessId::new(1);

        sched.register_process(pid, 0).unwrap();
        sched.schedule();
        sched.block(pid).unwrap();

        let before_count = sched.ready_queue.count;
        let result = sched.unblock(pid);

        // Property: Unblock succeeds
        assert!(result.is_ok());

        // Property: Process added to ready queue
        assert_eq!(sched.ready_queue.count, before_count + 1);
    }

    /// Pure decision core of tick()'s aging branch — mirrors the
    /// "Age all runnable processes waiting in the ready queue" loop
    /// body in Scheduler::tick (kept in sync manually). Returns
    /// (new ticks_waiting, preempt-this-tick).
    fn aging_step_core(
        ticks_waiting: usize,
        quantum: TimeQuantum,
        runnable_and_queued: bool,
    ) -> (usize, bool) {
        if runnable_and_queued {
            let aged = ticks_waiting.saturating_add(1);
            (aged, aged >= AGING_THRESHOLD && quantum > 1)
        } else {
            (ticks_waiting, false)
        }
    }

    /// Property: Aging forces preemption (the round-robin fairness core)
    ///
    /// SYNTHOS-080 verification backlog re-scope (2026-11-20, the
    /// shared_memory lesson): the old verify_round_robin_fairness body
    /// drove the full concrete p1 -> p2 -> p1 cycle (two DEFAULT_QUANTUM
    /// tick() loops over the 8-entry table) — OOM at 16G in 212s.
    /// Protocol-level StarvationFreedom is proven by TLA+
    /// Scheduler.tla, and the concrete cycle is now the #[cfg(test)]
    /// test_scheduler_round_robin (which closes the loop).
    ///
    /// The kernel-side fairness core is tick()'s AGING branch: a
    /// Runnable process queued to the aging threshold forces the
    /// running CPU's quantum to zero (preemption). Executing that
    /// loop body through the real tick() is CBMC-intractable — proven
    /// by bisection on 2026-11-20 (2-entry table, single tick(),
    /// concrete AND symbolic waiting counts, find_process AND
    /// direct-index writes: every variant that executes the aging
    /// loop body balloons CBMC 6.10 past 10G in conversion, while the
    /// passing tick-family harnesses never execute it — their only
    /// process is Running, so the aging branch is skipped). Following
    /// the verify_pml4_share_count_protocol and tick_quantum_step
    /// precedents, the decision core is extracted as a pure fn
    /// (aging_step_core above) and verified SYMBOLICALLY over all
    /// inputs. When the scheduler-side core extraction grows an
    /// aging-step sibling to tick_quantum_step, this harness should
    /// switch to calling the kernel fn directly.
    #[kani::proof]
    fn verify_aging_forces_preemption() {
        let waited: usize = kani::any();
        let quantum: TimeQuantum = kani::any();
        let queued: bool = kani::any();

        let (aged, preempt) = aging_step_core(waited, quantum, queued);

        // Property: preemption fires exactly when a queued runnable
        // entry crosses the aging threshold against a preemptible
        // quantum — the round-robin anti-starvation guarantee.
        assert_eq!(
            preempt,
            queued && waited.saturating_add(1) >= AGING_THRESHOLD && quantum > 1
        );

        // A minimal quantum (0 or 1) is never aged away: the last
        // tick of a quantum always completes.
        if quantum <= 1 {
            assert!(!preempt);
        }

        // Monotonicity: aging never de-ages or wraps (saturating),
        // and non-queued entries are untouched.
        assert!(aged >= waited);
        if !queued {
            assert_eq!(aged, waited);
        } else if waited < usize::MAX {
            assert_eq!(aged, waited + 1);
        } else {
            assert_eq!(aged, usize::MAX);
        }

        // Kernel anchoring: the deployed constants make the mechanism
        // live — the default quantum is preemptible by aging.
        assert!(DEFAULT_QUANTUM > 1);
        assert!(AGING_THRESHOLD > 0);
    }

    // ========================================================================
    // ProcessEntry Properties
    // ========================================================================

    /// Property: ProcessEntry is Copy
    #[kani::proof]
    fn verify_process_entry_copy() {
        let entry = ProcessEntry {
            pid: ProcessId::new(42),
            state: ProcessState::Running,
            active: true,
            reserved: false,
            context: None,
            stack_base: None,
            cr3: None,
            kernel_stack_top: None,
            kernel_stack_base: None,
            ticks_waiting: 0,
            allocated_frames: 0,
            manifest: None,
            held_for_policy: false,
            security_label: 0,
            reply_from: 0,
            console_pid: 0,
            wait_events: WaitEventsState::new(),
            waiting_on_events: false,
            wake_tick: 0,
            rt: None,
            rt_cpu: 0,
            demoted_until_deadline: None,
            rt_sporadic_until: 0,
            xsave_area: None,
        };

        let copied = entry;

        // Property: Copy preserves all fields
        assert_eq!(copied.pid, entry.pid);
        assert_eq!(copied.state, entry.state);
        assert_eq!(copied.active, entry.active);
    }

    /// Property: ProcessEntry::new() creates inactive entry
    #[kani::proof]
    fn verify_process_entry_new() {
        let entry = ProcessEntry::new();

        // Property: New entry is inactive
        assert!(!entry.active);

        // Property: PID is 0 (sentinel)
        assert_eq!(entry.pid, ProcessId::new(0));

        // Property: State is Blocked
        assert_eq!(entry.state, ProcessState::Blocked);
    }

    /// Property: ProcessEntry Clone correctness
    #[kani::proof]
    fn verify_process_entry_clone() {
        let entry = ProcessEntry {
            pid: ProcessId::new(5),
            state: ProcessState::Runnable,
            active: true,
            reserved: false,
            context: None,
            stack_base: None,
            cr3: None,
            kernel_stack_top: None,
            kernel_stack_base: None,
            ticks_waiting: 0,
            allocated_frames: 0,
            manifest: None,
            held_for_policy: false,
            security_label: 0,
            reply_from: 0,
            console_pid: 0,
            wait_events: WaitEventsState::new(),
            waiting_on_events: false,
            wake_tick: 0,
            rt: None,
            rt_cpu: 0,
            demoted_until_deadline: None,
            rt_sporadic_until: 0,
            xsave_area: None,
        };

        let cloned = entry.clone();

        // Property: Clone equals original
        assert_eq!(cloned.pid, entry.pid);
        assert_eq!(cloned.state, entry.state);
        assert_eq!(cloned.active, entry.active);
    }

    // ========================================================================
    // ReadyQueue Additional Properties
    // ========================================================================

    /// Property: Dequeue from empty returns None
    #[kani::proof]
    fn verify_ready_queue_dequeue_empty() {
        let mut queue = ReadyQueue::with_capacity(table_capacity());

        // Property: Dequeue from empty queue returns None
        assert_eq!(queue.dequeue(), None);

        // Property: Count stays at zero
        assert_eq!(queue.count, 0);
        assert!(queue.is_empty());
    }

    /// Property: Enqueue-dequeue maintains count
    #[kani::proof]
    fn verify_ready_queue_count_consistency() {
        let mut queue = ReadyQueue::with_capacity(table_capacity());
        let p1 = ProcessId::new(1);
        let p2 = ProcessId::new(2);

        // Enqueue two
        assert!(queue.enqueue(p1).is_ok());
        assert_eq!(queue.count, 1);

        assert!(queue.enqueue(p2).is_ok());
        assert_eq!(queue.count, 2);

        // Dequeue one
        let result = queue.dequeue();
        assert!(result.is_some());
        assert_eq!(queue.count, 1);

        // Dequeue another
        let result = queue.dequeue();
        assert!(result.is_some());
        assert_eq!(queue.count, 0);

        // Property: Queue is empty again
        assert!(queue.is_empty());
    }

    /// Property: ReadyQueue head/tail indices stay bounded
    #[kani::proof]
    fn verify_ready_queue_index_bounds() {
        let mut queue = ReadyQueue::with_capacity(table_capacity());

        // Fill and drain multiple times
        for _ in 0..3 {
            for i in 0..table_capacity() {
                let pid = ProcessId::new(i as u64 + 1);
                assert!(queue.enqueue(pid).is_ok());
            }

            for _ in 0..table_capacity() {
                assert!(queue.dequeue().is_some());
            }
        }

        // Property: Indices are always < table_capacity()
        assert!(queue.head < table_capacity());
        assert!(queue.tail < table_capacity());
    }

    /// Property: contains() doesn't find dequeued process
    #[kani::proof]
    fn verify_ready_queue_contains_after_dequeue() {
        let mut queue = ReadyQueue::with_capacity(table_capacity());
        let p1 = ProcessId::new(1);
        let p2 = ProcessId::new(2);

        queue.enqueue(p1).unwrap();
        queue.enqueue(p2).unwrap();

        // Dequeue p1
        let dequeued = queue.dequeue();
        assert_eq!(dequeued, Some(p1));

        // Property: p1 no longer in queue
        assert!(!queue.contains(p1));

        // Property: p2 still in queue
        assert!(queue.contains(p2));
    }

    // ========================================================================
    // Scheduler Constants
    // ========================================================================

    /// Property: DEFAULT_QUANTUM has expected value
    #[kani::proof]
    fn verify_default_quantum_value() {
        // Property: DEFAULT_QUANTUM is 10 ticks
        assert_eq!(DEFAULT_QUANTUM, 10);

        // Property: Quantum is positive
        assert!(DEFAULT_QUANTUM > 0);
    }

    /// Property: table_capacity() has expected value
    #[kani::proof]
    fn verify_max_processes_value() {
        // Property: table_capacity() is the kani bound (4 — see
        // table_capacity's cfg(kani) arm; was 16 in an earlier era)
        assert_eq!(table_capacity(), 4);

        // Property: table_capacity() is power of 2 (efficient modulo)
        assert_eq!(table_capacity() & (table_capacity() - 1), 0);
    }

    // ========================================================================
    // Scheduler State Transitions
    // ========================================================================

    /// Property: Schedule with current process continues it
    #[kani::proof]
    fn verify_schedule_continues_current() {
        let mut sched = Scheduler::with_capacity(8);
        let pid = ProcessId::new(1);

        sched.register_process(pid, 0).unwrap();
        sched.schedule(); // Sets current to pid

        // Call schedule again without yielding
        let decision = sched.schedule();

        // Property: Current process continues (no switch)
        assert_eq!(decision, SchedulerDecision::Continue);
        assert_eq!(sched.per_cpu_current[0], Some(pid));
    }

    /// Property: find_process returns None for non-existent PID
    #[kani::proof]
    fn verify_find_process_nonexistent() {
        let mut sched = Scheduler::with_capacity(8);
        let fake_pid = ProcessId::new(999);

        // Property: find_process returns None for unregistered PID
        assert!(sched.find_process(fake_pid).is_none());
    }

    /// Property: Quantum remaining resets on schedule
    #[kani::proof]
    fn verify_quantum_reset_on_schedule() {
        let mut sched = Scheduler::with_capacity(8);
        let p1 = ProcessId::new(1);
        let p2 = ProcessId::new(2);

        sched.register_process(p1, 0).unwrap();
        sched.register_process(p2, 0).unwrap();

        // Schedule p1
        sched.schedule();
        assert_eq!(sched.per_cpu_quantum[0], DEFAULT_QUANTUM);

        // SYNTHOS-082 re-scope (080 playbook): the tick-driven
        // decrement to a non-default quantum is replaced by direct
        // assignment — the decrement mechanism is the pure
        // tick_quantum_step, verified symbolically elsewhere; the
        // composed scenario is a host test.
        sched.per_cpu_quantum[0] = DEFAULT_QUANTUM - 2;

        // Yield and schedule p2
        sched.yield_current();
        sched.schedule();

        // Property: Quantum reset for new process
        assert_eq!(sched.per_cpu_quantum[0], DEFAULT_QUANTUM);
    }

    /// Property: Block clears current process
    #[kani::proof]
    fn verify_block_clears_current() {
        let mut sched = Scheduler::with_capacity(8);
        let pid = ProcessId::new(1);

        sched.register_process(pid, 0).unwrap();
        sched.schedule();

        assert_eq!(sched.per_cpu_current[0], Some(pid));

        sched.block(pid).unwrap();

        // Property: current is None after block
        assert_eq!(sched.per_cpu_current[0], None);
    }

    /// Property: Block sets process state to Blocked
    #[kani::proof]
    fn verify_block_sets_state() {
        let mut sched = Scheduler::with_capacity(8);
        let pid = ProcessId::new(1);

        sched.register_process(pid, 0).unwrap();
        sched.schedule();

        sched.block(pid).unwrap();

        // Property: Process state is Blocked
        let entry = sched.find_process(pid).unwrap();
        assert_eq!(entry.state, ProcessState::Blocked);
    }

    /// Property: Unblock sets process state to Runnable
    #[kani::proof]
    fn verify_unblock_sets_state() {
        let mut sched = Scheduler::with_capacity(8);
        let pid = ProcessId::new(1);

        sched.register_process(pid, 0).unwrap();
        sched.schedule();
        sched.block(pid).unwrap();

        sched.unblock(pid).unwrap();

        // Property: Process state is Runnable
        let entry = sched.find_process(pid).unwrap();
        assert_eq!(entry.state, ProcessState::Runnable);
    }

    // ========================================================================
    // Error Conditions
    // ========================================================================

    /// Property: Cannot yield when no current process
    #[kani::proof]
    fn verify_yield_requires_current() {
        let mut sched = Scheduler::with_capacity(8);

        // Call yield_current with no current process
        sched.yield_current();

        // Property: No crash (graceful handling)
        // (Implementation should handle this safely)
    }

    /// Property: Cannot unblock non-blocked process
    #[kani::proof]
    fn verify_unblock_requires_blocked() {
        let mut sched = Scheduler::with_capacity(8);
        let pid = ProcessId::new(1);

        sched.register_process(pid, 0).unwrap();
        // Process is Runnable, not Blocked

        let result = sched.unblock(pid);

        // Property: Unblock fails for non-blocked process
        assert!(result.is_err());
    }

    /// Property: Cannot unblock non-existent process
    #[kani::proof]
    fn verify_unblock_nonexistent() {
        let mut sched = Scheduler::with_capacity(8);
        let fake_pid = ProcessId::new(999);

        let result = sched.unblock(fake_pid);

        // Property: Unblock fails for non-existent process
        assert!(result.is_err());
    }

    // ========================================================================
    // Quantum Edge Cases
    // ========================================================================

    /// Property: Quantum == 1 works correctly
    #[kani::proof]
    fn verify_quantum_one() {
        // SYNTHOS-082 re-scope (080 playbook): the composed tick()
        // path over table data is CBMC-intractable (table entries
        // hold nondeterministic values under Kani's memory model —
        // mem::zeroed yields arbitrary valid values, not literal
        // zeros; full-table iteration multiplies paths). The
        // quantum-exhaustion property is the pure tick_quantum_step
        // (verified symbolically here); the composed behavior is a
        // host test (tests::test_tick_exhausts_quantum_one).
        let mut sched = Scheduler::with_capacity(8);
        sched.quantum = 1;

        let pid = ProcessId::new(1);
        sched.register_process(pid, 0).unwrap();
        sched.schedule();

        // Property: Quantum set to 1
        assert_eq!(sched.per_cpu_quantum[0], 1);

        // Property (pure core): one tick step exhausts quantum 1,
        // and should_yield follows from a zero quantum with a
        // current process and no RT work.
        assert_eq!(tick_quantum_step(true, 1), 0);
        sched.per_cpu_quantum[0] = 0;
        assert!(sched.should_yield());
    }

    /// Property: Tick doesn't underflow
    ///
    /// SYNTHOS-080 verification backlog re-scope (2026-11-20): the
    /// original harness ran DEFAULT_QUANTUM+5 concrete tick() calls
    /// (same table-iteration blowup as verify_tick_stops_at_zero —
    /// 5400s escalation timeout). The underflow property is the
    /// monotonicity of tick's quantum step, extracted as the pure fn
    /// tick_quantum_step: a naive `quantum - 1` at zero would wrap to
    /// TimeQuantum::MAX. Verified symbolically over (has_current,
    /// quantum); the over-tick scenario is not preserved separately
    /// (repetition of the anchored single-tick delegation; the boot
    /// gauntlet exercises real over-ticking between schedules).
    #[kani::proof]
    fn verify_tick_no_underflow() {
        let has_current: bool = kani::any();
        let quantum: TimeQuantum = kani::any();

        // Never wraps: the step is non-increasing for any input.
        let stepped = tick_quantum_step(has_current, quantum);
        assert!(stepped <= quantum);

        // Exact semantics: decrements iff a current process exists and
        // the quantum is positive; otherwise the value is unchanged.
        if has_current && quantum > 0 {
            assert_eq!(stepped, quantum - 1);
        } else {
            assert_eq!(stepped, quantum);
        }
    }

    /// Property: Multiple processes can be registered
    #[kani::proof]
    // SYNTHOS-082 (retained): the original harness registered PIDs
    // 1..=8 into an 8-slot table, and PID 8 is out of range by
    // construction (fixed per the 080 verify_file_capacity_bounded
    // precedent) — the registered PIDs must fit the table.
    //
    // RUNAWAY-AUDIT RE-SCOPE (2026-12-23): capacity 16, NOT 8, was
    // the 082-era fix — but a 16-slot table of ~6KB ProcessEntry
    // zeroings is the historical 61GB-class model. sweep-070 failed
    // it at the unwinding assertion (31s); the FIRST fully-sound
    // re-run (audit validation, fishtank 0.69, 16G cap) OOM'd CBMC
    // at 63s — the annotation #[kani::unwind(32)] made the model
    // BIGGER, not smaller. Capacity 9 is the MINIMAL table in
    // which PIDs 1..=8 are all in range (pid N lands at index N;
    // index 8 needs len 9), preserving the 082 property with 9/16
    // of the zeroing model — the same class as the sibling
    // with_capacity(8) scheduler harnesses, which complete.
    // Zeroing: 9 iterations; registration loop: 8; queue ops O(8).
    //
    // SYNTHOS-093 RE-SCOPE (2026-12-25): even at capacity 9 the SAT
    // phase OOM'd CBMC (50G+ RSS; 32G and 48G solo caps both
    // watchdog-killed it after ~70m — audit-mpr-r3 log). The residual
    // width driver is ProcessEntry itself: 1232 bytes, 58% of it the
    // Option<ProcessManifest> payload and 13% the wait_events sources
    // array. Both are now cfg(kani)-slimmed at the TYPE level
    // (polymer-format MAX_MANIFEST_* 1-element instances;
    // MAX_WAIT_SOURCES 2) — no harness reaches manifest or
    // wait_events code, so the property is asserted over the same
    // code paths with a bounded-instance model, the established
    // sibling-cluster pattern.
    #[kani::unwind(12)]
    fn verify_multiple_process_registration() {
        let mut sched = Scheduler::with_capacity(9);

        for i in 0..8 {
            let pid = ProcessId::new(i + 1);
            let result = sched.register_process(pid, 0);
            assert!(result.is_ok());
        }

        // Property: 8 processes in ready queue
        assert_eq!(sched.ready_queue.count, 8);
    }

    // ========================================================================
    // ProcessContext Verification
    // ========================================================================

    /// Property: ProcessContext has correct size
    #[kani::proof]
    fn verify_process_context_size() {
        // Full register file saved across preemption:
        // 16 GPRs + rflags + user_mode (+ padding) + rcx + r11 = 152 bytes
        assert_eq!(core::mem::size_of::<ProcessContext>(), 152);
    }

    /// Property: ProcessContext has correct alignment
    #[kani::proof]
    fn verify_process_context_alignment() {
        assert_eq!(core::mem::align_of::<ProcessContext>(), 8);
    }

    /// Property: ProcessContext field offsets (critical for assembly)
    #[kani::proof]
    fn verify_process_context_layout() {
        use core::mem::offset_of;
        // Assembly code depends on these exact offsets
        assert_eq!(offset_of!(ProcessContext, rip), 0);
        assert_eq!(offset_of!(ProcessContext, rsp), 8);
        assert_eq!(offset_of!(ProcessContext, rflags), 16);
    }

    /// Property: New context has interrupts enabled (IF flag)
    #[kani::proof]
    fn verify_context_interrupts_enabled() {
        let entry = VirtAddr::new(0x400000);
        let stack = VirtAddr::new(0x7FFF_F000_0000);
        let ctx = ProcessContext::new(entry, stack);

        // RFLAGS bit 9 (IF) should be set
        assert_eq!(ctx.rflags & 0x200, 0x200);
    }

    /// Property: New context has reserved bit set (x86-64 requirement)
    #[kani::proof]
    fn verify_context_reserved_bit() {
        let entry = VirtAddr::new(0x400000);
        let stack = VirtAddr::new(0x7FFF_F000_0000);
        let ctx = ProcessContext::new(entry, stack);

        // RFLAGS bit 1 (reserved, always 1) should be set
        assert_eq!(ctx.rflags & 0x2, 0x2);
    }

    /// Property: Context stores entry point correctly
    #[kani::proof]
    fn verify_context_entry_point() {
        let entry = VirtAddr::new(0x401234);
        let stack = VirtAddr::new(0x7FFF_F000_0000);
        let ctx = ProcessContext::new(entry, stack);

        assert_eq!(ctx.rip, 0x401234);
    }

    /// Property: Context stores stack top correctly
    #[kani::proof]
    fn verify_context_stack_top() {
        let entry = VirtAddr::new(0x400000);
        let stack = VirtAddr::new(0x7FFF_ABCD_0000);
        let ctx = ProcessContext::new(entry, stack);

        assert_eq!(ctx.rsp, 0x7FFF_ABCD_0000);
    }

    /// Property: ProcessContext is Copy
    #[kani::proof]
    fn verify_process_context_copy() {
        let entry = VirtAddr::new(0x400000);
        let stack = VirtAddr::new(0x7FFF_F000_0000);
        let ctx = ProcessContext::new(entry, stack);
        let copied = ctx; // Copy

        assert_eq!(copied.rip, ctx.rip);
        assert_eq!(copied.rsp, ctx.rsp);
        assert_eq!(copied.rflags, ctx.rflags);
    }

    /// Property: ProcessContext is Clone
    #[kani::proof]
    fn verify_process_context_clone() {
        let entry = VirtAddr::new(0x400000);
        let stack = VirtAddr::new(0x7FFF_F000_0000);
        let ctx = ProcessContext::new(entry, stack);
        let cloned = ctx.clone();

        assert_eq!(cloned.rip, ctx.rip);
        assert_eq!(cloned.rsp, ctx.rsp);
        assert_eq!(cloned.rflags, ctx.rflags);
    }

    /// Property: ProcessEntry with context is copyable
    #[kani::proof]
    fn verify_process_entry_with_context() {
        let entry = VirtAddr::new(0x400000);
        let stack = VirtAddr::new(0x7FFF_F000_0000);
        let ctx = ProcessContext::new(entry, stack);

        let mut pe = ProcessEntry::new();
        pe.context = Some(ctx);

        let copied = pe; // Copy
        assert!(copied.context.is_some());
        assert_eq!(copied.context.unwrap().rip, ctx.rip);
    }

    /// Property: Initial ProcessEntry has no context
    #[kani::proof]
    fn verify_process_entry_initial_no_context() {
        let pe = ProcessEntry::new();
        assert!(pe.context.is_none());
    }

    /// Property: RFLAGS value is sane
    #[kani::proof]
    fn verify_context_rflags_sane() {
        let entry = VirtAddr::new(0x400000);
        let stack = VirtAddr::new(0x7FFF_F000_0000);
        let ctx = ProcessContext::new(entry, stack);

        // RFLAGS should be exactly 0x202 (IF + reserved bit)
        assert_eq!(ctx.rflags, 0x202);
    }

    // ========================================================================
    // Stack Allocation Properties
    // ========================================================================

    /// Property: Stack base calculation is correct
    #[kani::proof]
    fn verify_stack_base_calculation() {
        const USER_STACK_BASE: u64 = 0x0000_7000_0000_0000;
        const STACK_REGION_SIZE: u64 = 0x1_0000_0000; // 4GB

        // PID 1 should get base at USER_STACK_BASE - (1 * 4GB)
        let pid1_base = USER_STACK_BASE - (1 * STACK_REGION_SIZE);
        assert_eq!(pid1_base, 0x0000_6FFF_0000_0000);

        // PID 2 should get base at USER_STACK_BASE - (2 * 4GB)
        let pid2_base = USER_STACK_BASE - (2 * STACK_REGION_SIZE);
        assert_eq!(pid2_base, 0x0000_6FFE_0000_0000);
    }

    /// Property: Stack regions don't overlap
    #[kani::proof]
    fn verify_stack_regions_non_overlapping() {
        const USER_STACK_BASE: u64 = 0x0000_7000_0000_0000;
        const STACK_REGION_SIZE: u64 = 0x1_0000_0000; // 4GB

        let pid1_base = USER_STACK_BASE - (1 * STACK_REGION_SIZE);
        let pid1_top = pid1_base + PAGE_SIZE as u64;

        let pid2_base = USER_STACK_BASE - (2 * STACK_REGION_SIZE);
        let pid2_top = pid2_base + PAGE_SIZE as u64;

        // PID 1 stack should not overlap with PID 2
        assert!(pid1_top <= pid2_base || pid2_top <= pid1_base);
    }

    /// Property: Stack top is PAGE_SIZE above stack base
    #[kani::proof]
    fn verify_stack_top_calculation() {
        const USER_STACK_BASE: u64 = 0x0000_7000_0000_0000;
        const STACK_REGION_SIZE: u64 = 0x1_0000_0000;

        let stack_base = USER_STACK_BASE - (1 * STACK_REGION_SIZE);
        let stack_top = stack_base + PAGE_SIZE as u64;

        // Stack top should be exactly 4KB above base
        assert_eq!(stack_top - stack_base, PAGE_SIZE as u64);
    }

    /// Property: PID 0 is rejected for user stacks
    #[kani::proof]
    fn verify_stack_rejects_pid_zero() {
        let pid = 0u64;

        // PID 0 should fail validation
        assert!(pid == 0 || pid >= table_capacity() as u64);
    }

    /// Property: PIDs >= table_capacity() are rejected
    #[kani::proof]
    fn verify_stack_rejects_invalid_pid() {
        let pid = table_capacity() as u64;

        // PID >= table_capacity() should fail
        assert!(pid >= table_capacity() as u64);
    }

    /// Property: Valid PIDs (1..table_capacity()-1) pass validation
    #[kani::proof]
    fn verify_stack_accepts_valid_pids() {
        let pid: u64 = kani::any();
        kani::assume(pid > 0 && pid < table_capacity() as u64);

        // Valid PID should pass checks
        assert!(!(pid == 0 || pid >= table_capacity() as u64));
    }

    /// Property: ProcessEntry with stack has Some(stack_base)
    #[kani::proof]
    fn verify_process_entry_with_stack() {
        let mut entry = ProcessEntry::new();
        let stack_base = VirtAddr::new(0x6FFF_FFFF_0000);

        entry.stack_base = Some(stack_base);

        // Property: stack_base is Some
        assert!(entry.stack_base.is_some());

        // Property: Retrieved value matches
        assert_eq!(entry.stack_base.unwrap(), stack_base);
    }

    /// Property: New ProcessEntry has no stack initially
    #[kani::proof]
    fn verify_process_entry_no_initial_stack() {
        let entry = ProcessEntry::new();

        // Property: New entry has no stack
        assert!(entry.stack_base.is_none());
    }

    /// Property: Stack allocation sets both stack_base and context
    #[kani::proof]
    fn verify_stack_allocation_sets_both_fields() {
        let mut entry = ProcessEntry::new();
        let stack_base = VirtAddr::new(0x6FFF_FFFF_0000);
        let entry_point = VirtAddr::new(0x400000);
        let stack_top = VirtAddr::new((stack_base.as_usize() + PAGE_SIZE) as usize);

        // Simulate what allocate_user_stack does
        entry.stack_base = Some(stack_base);
        entry.context = Some(ProcessContext::new(entry_point, stack_top));

        // Property: Both fields are set
        assert!(entry.stack_base.is_some());
        assert!(entry.context.is_some());

        // Property: Context has correct RSP (stack top)
        let ctx = entry.context.unwrap();
        assert_eq!(ctx.rsp, stack_top.as_usize() as u64);
    }

    /// Property: Stack addresses are in user space
    #[kani::proof]
    fn verify_stack_addresses_in_user_space() {
        const USER_STACK_BASE: u64 = 0x0000_7000_0000_0000;
        const STACK_REGION_SIZE: u64 = 0x1_0000_0000;
        const USER_SPACE_MAX: u64 = 0x0000_7FFF_FFFF_FFFF;

        let pid: u64 = kani::any();
        kani::assume(pid > 0 && pid < table_capacity() as u64);

        let stack_base = USER_STACK_BASE - (pid * STACK_REGION_SIZE);
        let stack_top = stack_base + PAGE_SIZE as u64;

        // Property: Stack is in user space (< USER_SPACE_MAX)
        assert!(stack_top <= USER_SPACE_MAX);
    }

    // ========================================================================
    // SMP Scheduler Properties (Phase 18.5)
    // ========================================================================

    /// Property: Per-CPU current arrays are properly sized
    #[kani::proof]
    fn verify_per_cpu_arrays_size() {
        let sched = Scheduler::new();
        assert_eq!(sched.per_cpu_current.len(), crate::acpi::MAX_CPUS);
        assert_eq!(sched.per_cpu_quantum.len(), crate::acpi::MAX_CPUS);
    }

    /// Property: Per-CPU state starts empty
    #[kani::proof]
    fn verify_per_cpu_initial_state() {
        let sched = Scheduler::new();
        for i in 0..crate::acpi::MAX_CPUS {
            assert!(sched.per_cpu_current[i].is_none());
            assert_eq!(sched.per_cpu_quantum[i], 0);
        }
    }

    /// Property: Schedule assigns to CPU 0 (BSP)
    #[kani::proof]
    fn verify_schedule_assigns_to_cpu0() {
        let mut sched = Scheduler::with_capacity(8);
        let pid = ProcessId::new(1);
        sched.register_process(pid, 0).unwrap();

        sched.schedule();

        // In Kani, current_cpu_id() returns 0 (no GS setup)
        assert_eq!(sched.per_cpu_current[0], Some(pid));
    }

    /// Property: No process runs on two CPUs simultaneously
    ///
    /// SYNTHOS-080 verification backlog re-scope (2026-11-20): the
    /// original body asserted via ReadyQueue::contains — its
    /// `for i in 0..self.count` loop iterates a count that CBMC
    /// cannot bound in the Scheduler context (a symbolic phi through
    /// the raw-parts-backed queue; the direct-queue harness
    /// verify_ready_queue_contains folds the same loop fine), so the
    /// unwinder ran away — 3300+ iterations at 5400s on fishtank,
    /// 1197+ in 20 min locally, zero VCCs ever generated. The
    /// property is restated with equivalent, LOOP-FREE queue
    /// observables: with p1/p2 registered and p1 scheduled on CPU 0,
    /// the queue holds exactly one entry and draining it yields the
    /// OTHER process — an exhaustive characterization of the
    /// 1-entry queue, so the scheduled process is provably not in
    /// it (dequeue-before-current). ReadyQueue::contains itself
    /// stays covered by the passing verify_ready_queue_contains.
    #[kani::proof]
    fn verify_no_double_scheduling() {
        let mut sched = Scheduler::with_capacity(8);
        let p1 = ProcessId::new(1);
        let p2 = ProcessId::new(2);
        sched.register_process(p1, 0).unwrap();
        sched.register_process(p2, 0).unwrap();

        // Schedule on CPU 0 (FIFO: p1 was registered first)
        sched.schedule();
        assert_eq!(sched.per_cpu_current[0], Some(p1));

        // The queue holds exactly the other process — p1 (the
        // scheduled one) is not in it.
        assert_eq!(sched.ready_queue.count, 1);
        assert_eq!(sched.ready_queue.dequeue(), Some(p2));
        assert!(sched.ready_queue.is_empty());
    }

    /// Property: Yield returns process to ready queue
    ///
    /// SYNTHOS-080 verification backlog re-scope (2026-11-20): same
    /// contains-loop runaway as verify_no_double_scheduling (see
    /// there). Restated with loop-free observables that are
    /// STRONGER than the old contains check: after yield, the CPU
    /// slot is empty and the queue's single entry IS the yielded
    /// process (identity, not just membership).
    #[kani::proof]
    fn verify_smp_yield_returns_to_queue() {
        let mut sched = Scheduler::with_capacity(8);
        let pid = ProcessId::new(1);
        sched.register_process(pid, 0).unwrap();

        sched.schedule();
        assert_eq!(sched.per_cpu_current[0], Some(pid));

        sched.yield_current();
        assert_eq!(sched.per_cpu_current[0], None);
        assert_eq!(sched.ready_queue.count, 1);
        assert_eq!(sched.ready_queue.dequeue(), Some(pid));
        assert!(sched.ready_queue.is_empty());
    }

    /// Property: clear_all_processes resets all per-CPU state
    #[kani::proof]
    fn verify_clear_resets_per_cpu() {
        let mut sched = Scheduler::with_capacity(8);
        let pid = ProcessId::new(1);
        sched.register_process(pid, 0).unwrap();
        sched.schedule();

        sched.clear_all_processes();

        for i in 0..crate::acpi::MAX_CPUS {
            assert!(sched.per_cpu_current[i].is_none());
            assert_eq!(sched.per_cpu_quantum[i], 0);
        }
        assert!(sched.ready_queue.is_empty());
    }

    /// Property: Block clears per-CPU current
    #[kani::proof]
    fn verify_smp_block_clears_per_cpu() {
        let mut sched = Scheduler::with_capacity(8);
        let pid = ProcessId::new(1);
        sched.register_process(pid, 0).unwrap();
        sched.schedule();

        sched.block(pid).unwrap();
        assert_eq!(sched.per_cpu_current[0], None);
        assert_eq!(sched.per_cpu_quantum[0], 0);
    }

    /// Property: Tick only decrements calling CPU's quantum
    #[kani::proof]
    fn verify_tick_per_cpu_isolation() {
        // SYNTHOS-082 re-scope (080 playbook): loop-free restatement.
        // The property — CPU 0's tick steps ONLY CPU 0's quantum —
        // is the pure tick_quantum_step applied at the calling CPU's
        // index; no other per-CPU slot is read or written by the
        // step. The composed tick() over table data is CBMC-
        // intractable (nondeterministic entry values); the concrete
        // two-CPU scenario is a host test.
        const CPUS: usize = 2;
        let mut quanta = [0 as TimeQuantum; CPUS];
        let q0: TimeQuantum = kani::any();
        let q1: TimeQuantum = kani::any();
        quanta[0] = q0;
        quanta[1] = q1;

        // CPU 0 ticks with a current process (cpu() is pinned to 0
        // under Kani); only slot 0 is stepped.
        quanta[0] = tick_quantum_step(true, quanta[0]);

        // Property: CPU 1's quantum is unchanged
        assert_eq!(quanta[1], q1);
        // And CPU 0's obeyed the step semantics
        assert_eq!(quanta[0], if q0 > 0 { q0 - 1 } else { 0 });
    }

    // ========================================================================
    // PolicyServer Held-for-Policy Properties
    // ========================================================================

    /// Property: New ProcessEntry has held_for_policy = false
    #[kani::proof]
    fn verify_new_entry_not_held() {
        let entry = ProcessEntry::new();
        assert!(!entry.held_for_policy);
    }

    /// Property: register_process_held creates Blocked + held entry
    #[kani::proof]
    fn verify_register_process_held_state() {
        let mut sched = Scheduler::with_capacity(8);
        let pid = ProcessId::new(2);

        let result = sched.register_process_held(pid, 0x1000);
        assert!(result.is_ok());

        let entry = sched.find_process(pid).unwrap();
        assert_eq!(entry.state, ProcessState::Blocked);
        assert!(entry.held_for_policy);
        assert!(entry.active);
    }

    /// Property: mark_dead clears held_for_policy
    #[kani::proof]
    fn verify_mark_dead_clears_held() {
        let mut sched = Scheduler::with_capacity(8);
        let pid = ProcessId::new(2);

        sched.register_process_held(pid, 0x1000).unwrap();
        assert!(sched.processes[2].held_for_policy);

        // mark_dead clears the flag
        if let Some(entry) = sched.find_process(pid) {
            entry.state = ProcessState::Dead;
            entry.active = false;
            entry.manifest = None;
            entry.held_for_policy = false;
        }
        assert!(!sched.processes[2].held_for_policy);
    }

    /// Property: Held process is not in ready queue
    #[kani::proof]
    fn verify_held_not_in_ready_queue() {
        let mut sched = Scheduler::with_capacity(8);
        let pid = ProcessId::new(2);

        sched.register_process_held(pid, 0x1000).unwrap();

        // Ready queue should be empty — held process was not enqueued
        assert!(sched.ready_queue.is_empty());
    }

    /// Property: Unblocking a held process adds it to ready queue
    #[kani::proof]
    fn verify_unblock_held_enqueues() {
        let mut sched = Scheduler::with_capacity(8);
        let pid = ProcessId::new(2);

        sched.register_process_held(pid, 0x1000).unwrap();
        assert!(sched.ready_queue.is_empty());

        // Clear held flag and unblock
        sched.processes[2].held_for_policy = false;
        let result = sched.unblock(pid);
        assert!(result.is_ok());

        // Now in ready queue
        assert!(!sched.ready_queue.is_empty());
        assert_eq!(sched.processes[2].state, ProcessState::Runnable);
    }
}

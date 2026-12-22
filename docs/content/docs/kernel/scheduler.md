+++
title = "Scheduler"
weight = 10
+++

Catalyst uses a round-robin scheduler with time quantum enforcement and aging-based
starvation prevention. Every process receives equal priority -- there are no priority
levels. The scheduler implementation lives in `catalyst/src/scheduler.rs` and its
formal specification in `formal/tla/Scheduler.tla`.

## Process states

Every process is in exactly one of four states, defined in `catalyst-verified/src/types.rs`
as `ProcessState`:

| State | Meaning |
|-------|---------|
| `Runnable` | Ready to execute, waiting in the ready queue |
| `Running` | Currently executing on a CPU |
| `Blocked` | Waiting for an event (IPC reply, sleep timer, IRQ) |
| `Dead` | Terminated, slot pending cleanup |

State predicates (`is_runnable()`, `is_running()`, etc.) are const functions, verified by
Kani to be mutually exclusive.

## Ready queue

The ready queue is a ring buffer of `ProcessId` values, sized to the compile-time
hard cap `MAX_PROCESSES` (256 in production, 4 under Kani). It matches the
`ready_queue` variable in the TLA+ spec:

```
ReadyQueue {
    processes: [Option<ProcessId>; MAX_PROCESSES],
    head: usize,   // next to dequeue
    tail: usize,   // next to enqueue
    count: usize,
}
```

When the scheduler selects the next process, it dequeues from the head. When a process
becomes runnable (after unblocking, yielding, or quantum expiration), it is enqueued at
the tail.

## Time quantum and preemption

Each process receives a time quantum of `DEFAULT_QUANTUM` (10 ticks). The timer interrupt
handler decrements the remaining quantum on each tick. When the quantum expires:

1. The current process transitions from `Running` to `Runnable`.
2. It is enqueued at the tail of the ready queue.
3. The scheduler dequeues the next process from the head.
4. That process transitions to `Running` and receives a fresh quantum.

This is preemptive scheduling -- a process does not need to cooperate. The timer interrupt
fires regardless of what the process is doing.

## Yield and sleep

A process can voluntarily give up its remaining quantum by calling `sys_yield` (syscall
`0x01`). The effect is the same as quantum expiration: the process moves to the back of
the ready queue.

`sys_sleep` (syscall `0x02`) transitions the process to `Blocked` and records a wakeup
tick count. The timer interrupt checks sleeping processes on each tick and moves them
back to `Runnable` when their sleep duration expires.

## Starvation prevention

The scheduler tracks `ticks_waiting` on each `ProcessEntry`. Every tick, processes in
the ready queue that are not running accumulate wait ticks. This aging mechanism ensures
that no runnable process waits indefinitely -- the TLA+ spec verifies the
`StarvationFreedom` property: every runnable process eventually executes.

## Scheduler interaction with IPC

When a process blocks on IPC (waiting for a message or a reply), the scheduler moves it
to `Blocked` and selects the next runnable process. When a message arrives or a reply is
sent, the target process transitions to `Runnable` and is enqueued. This tight integration
between the scheduler and IPC subsystem is modeled in the `SyncIPC.tla` specification.

## Process table

The process table is a fixed-size array of `ProcessEntry` structs, indexed by PID. Each
entry contains:

- CPU context (`ProcessContext`) -- registers saved/restored on context switch
- Page table root (`cr3`) -- physical address of the process's PML4
- Kernel stack pointers -- per-process kernel stack for syscall handling
- Intent manifest -- capabilities and permissions from the `.poly` binary
- Security label -- mandatory access control bitfield
- Console PID -- output routing for `debug_print`
- Session ID -- session membership for isolation

## Process limit

The static tables are sized by a compile-time hard cap of 256 processes, but the
*effective* limit is a boot-time decision (SYNTHOS-080): the kernel derives it
from managed RAM — 64 for <= 1 GB, then 64 + 32 per additional GB, capped at
256 — or takes an explicit `max_processes` value from BootInfo (0 = derive).
The limit is enforced at PID allocation (`scheduler::allocate_pid`) and process
registration; a small-memory boot (including the 1 GB QEMU CI) behaves exactly
like the historical compile-time-64 kernel.

## SMP: per-cell AP scheduling

Each CPU schedules **its own cell's** `Scheduler` instance — the
BSP (cell 0) schedules cell 0's processes, and each AP runs
`ap_schedule_loop` against its cell's instance
(`cells::current()` routing; `smp::enable_scheduling()` opens the
gate from `kernel_main` after the boot gauntlet). Processes reach a
non-authority cell only via the SYNTHOS-086 migration machinery —
at boot the kernel autonomously migrates the ESP `migrant` program
into cell 1 as scheduling evidence (`MIGRANT.POLY`, pid 0 =
kernel-side load). The lock-order audit backing this is
`docs/AP_SCHEDULING_AUDIT.md` (SYNTHOS-087, re-run for
SYNTHOS-088 in its section 10): the nesting graph is acyclic and
topology-independent, so cells may host MULTIPLE CPUs — the
static map is the partitioned 2x2 (INTERLEAVED: cell 0 owns CPUs
{0,2}, cell 1 owns {1,3}; at `-smp 2` each cell hosts one CPU —
the 087-audited world — and `-smp 4` gives two CPUs per cell).

## Hard real time: partitioned per-CPU EDF (SYNTHOS-082/088)

Admitted RT tasks run under EDF **strictly above** round-robin,
partitioned **per CPU within each cell** (SYNTHOS-088):

- `rt_queues[cpu]`, `rt_utilization_fp[cpu]`, and
  `rt_admitted_count[cpu]` are per-CPU arrays inside the cell's
  `Scheduler`; `schedule()` pops **only the calling CPU's** queue
  and every enqueue routes by the task's `rt_cpu` pin — a pinned
  RT task never migrates (migration is what breaks
  partitioned-EDF bounds). The pre-088 single per-cell queue was
  global-EDF-within-cell, rejected (Dhall effect) once a cell has
  more than one scheduling CPU.
- **Admission is first-fit** across the cell's CPUs (caller's CPU
  first), or an **explicit pin** via `sys_rt_admit`'s third
  argument (`rt::PIN_AUTO` = 0xFF for first-fit; a pin outside
  the caller's cell is rejected). It never admits inadmissible
  load on any one CPU (per-CPU U <= 0.95 in Q32.32); first-fit
  can reject admissible sets (bin-packing availability loss —
  the recorded honest gap). Verified unbounded by the Verus
  `CellBudgets::first_fit_admit` model
  (`catalyst-verified/src/rt_model.rs`), bounded-checked by Kani
  (`verify_first_fit_never_overcommits`).
- **Demotion on WCET overrun**: an RT task exceeding its declared
  wcet within a period is demoted to round-robin for the rest of
  that period — the proof's wcet assumption is an enforced
  invariant, and a lying task can only lose its own CPU's
  guarantee (within-cell isolation).
- The per-CPU deadline theorem is `formal/tla/RTScheduler.tla`
  (UNCHANGED by 088 — the composition note in its header: per-CPU
  instances compose within a cell by partitioning, across cells
  by 085's structural isolation).

The rotation interlock (SYNTHOS-086 (e) / 088 Stage 4): a cell
rotation stalls the target cell's CPUs for a bounded window, so
`rotation::rotate_cell` DEMOTES the target cell's admitted RT
tasks first (the "ROTATION RT GATE" serial line). The
bounded-stall theorem (SYNTHOS-086 (e) closeout) extends the
fold to the AUTHORITY side: the patch window (staging →
rotate → rollback) runs in kernel mode on the caller's CPU —
tick-visible but not dispatch-yielding (the timer ISR's preempt
path requires user mode) — so the gate also demotes the
caller-CPU's pinned RT tasks at staging entry
(`open_patch_window` → `rt_release_cpu`) and again at rotation
entry, and `sys_rt_admit` is REFUSED while the window is open
(fail-closed). Sibling cell-0 CPUs keep their guarantees (their
only interference is the lock-held kernel sections, B_np « one
tick — inside the U_max 5% margin). Formal:
`formal/tla/CellRotation.tla` (`NoGuaranteeAcrossStall`,
`DeadlinesSurviveRotation`; negative control `StallGate = FALSE`);
gauntlet: `scripts/test-rt-rotation.sh` (strict strong form:
a sibling-CPU RT worker meets every deadline through the full
patch chain) and the cells gauntlet's probe assertions. The B
derivation is documented in `docs/LIVE_PATCHING_RESEARCH.md`.

## Gauntlet recovery notes (SYNTHOS-088, 2026-12-21)

The 088 red-tree recovery root-caused the phase-1 starvation to
an interaction, not a single fix: `sys_exit`'s `PreemptGuard`
leaked its `gs:[18]` increment on the diverging exit tail, and
088's GS both-slots fix made the timer ISR read that REAL
counter for the first time (pre-088 it read through the user GS
base — aliased zeros). After the first process exit, timer
preemption was permanently disabled: the spinning overunner
became unpreemptable while EDF-ready workers starved ~600
ticks. The guard is now an explicit disable/enable pair
balanced before the tail. Related fixes in the same recovery:
the spawn-hold invariant (`held_for_policy` true ⟺
blocked-by-hold — auto-approve unblocks now clear the flag, and
a held process stays blocked on early IPC delivery) and the
`set_idle_tail_masked` byte store (an 8-byte store clobbered
the next PerCpuData entry). With these, all gauntlets are green
including the previously-blocked phase-2 partitioned gauntlet
(`SYNTHOS_RT_PARTITION=1`, `-smp 4`: two 60% citizens across
cell 0's two CPUs, 2/2 zero misses). The strict zero-miss
assertion lives on the QUIET phase-1 disk; the cells disk
asserts composition with a bounded boot-storm tolerance
(kernel-mode non-preemptability — e.g. a 314-page
`SYS_SHM_CREATE` — can delay a woken EDF task past the 5%
kernel-work margin; see `scripts/test-rt-deadlines.sh` and
audit §10.8).

## Formally verified properties

The TLA+ `Scheduler.tla` specification verifies:

- **MutualExclusion** -- only one process runs at a time
- **StarvationFreedom** -- every runnable process eventually executes
- **QuantumEnforcement** -- no process exceeds its time quantum

These properties are checked by TLC model checking over a bounded state space of three
processes.

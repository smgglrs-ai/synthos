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

## Heterogeneous cores: speed classes (SYNTHOS-083 slice (a))

Static asymmetric cores — big.LITTLE-style clusters — extend the
admission arithmetic from a single wcet/period number to a
per-(task, **CPU-class**) utilization. The design (locked in the
item):

- **Topology table** (`catalyst/src/topology.rs`): one entry per
  CPU — a speed **class id** and a Q16.16 **capacity**, with the
  FASTEST class as the 1.0 reference. Populated at boot: the BSP
  and each AP probe CPUID for hybrid core types (leaf 0x1A under
  the leaf-7 hybrid bit); uniform silicon — and every QEMU/TCG
  boot — finalizes to a single class, where the arithmetic is
  BIT-IDENTICAL to the 082/088 formulas (`wcet_eff == wcet`).
  The `rt-test-topology` cargo feature installs a SYNTHETIC
  asymmetric table (CPU 0/1 fast 1.0x, CPU 2/3 slow 0.5x) so the
  class-aware paths are exercisable on uniform QEMU hardware.
- **Speed-normalized admission**: a task's declared wcet is
  "execution time at the FASTEST class's reference speed". On a
  CPU of capacity `cap`, its effective budget is
  `wcet_eff = ceil(wcet * 0x10000 / cap)` (the ceiling is the
  SOUND rounding direction — never under-estimates demand), and
  the utilization tested against that CPU's budget is
  `wcet_eff / period`. `wcet_eff` is fixed at admit time and used
  by the demotion boundary and every budget-return path.
- **Capability-style class sets**: `sys_rt_admit`'s FOURTH
  argument is a speed-class mask (bit b = class b allowed; 0 =
  any class, the backward-compatible default). First-fit skips
  excluded classes entirely; an explicit pin to a disallowed
  class is rejected outright.
- **Migration policy (slice (a)): pin-to-class** — an RT task
  NEVER migrates between speed classes. The 088 no-migration
  invariant, class-scoped: a class migration would invalidate the
  admission arithmetic (a task admitted against a fast core's
  budget and migrated to a slow one can miss deadlines the kernel
  promised).
- **Verification**: the Verus model (`rt_model.rs` twins) proves
  the ceiling arithmetic, the **normalization monotonicity** (a
  slower class's utilization is never below the fastest class's
  for the same task), and the class-aware first-fit's
  never-admits-inadmissible + mask-respected properties unbounded
  (81 verified, 0 errors in `rt_model.rs`). TLA+
  (`RTScheduler.tla`) gains per-class speed (`EffWcet`); the base
  1/1-speed configs are UNCHANGED regressions (identical 151,949
  states), and `RTScheduler-hetero.cfg` checks the per-class
  theorem with an order-independent rejection witness (1,165
  states, 0 violations; non-vacuous — the witness is violated at
  full speed). Kani harnesses `verify_wcet_effective` and
  `verify_class_aware_first_fit` pin the deployed pure decisions
  (deferred to a Kani-capable host at the time: the 090 toolchain
  refresh pinned x86_64 0.16-rc, whose rustc gate rejected Kani
  0.67's bundled rustc — recorded in the 083 ledger; RESOLVED by
  the Kani 0.69 adoption, issue #7, and paid by the fishtank
  sweep).
- **Gauntlet**: `scripts/test-rt-deadlines.sh` phase 3 (opt-in
  `SYNTHOS_RT_HETERO=1`) boots the synthetic-asymmetric kernel at
  `-smp 4`: a fast-only masked admit succeeds (and can only land
  on the fast CPU), the same request slow-only-masked and the
  same wcet pinned to the slow CPU are both REFUSED, and the
  fast-pinned good citizen meets every deadline.

**Honest gaps** (the item's ledger, restated in the module docs):
TCG executes both classes at the SAME real speed — the gauntlet
proves the admission arithmetic and the pinning, not real speed
differences (real heterogeneous validation is SYNTHOS-071/084
territory). Class capacities are CALIBRATION numbers, not
theorems — enforced assumptions like WCET itself; the hybrid
probe assigns distinct classes per CPUID core type with a
conservative 0.5x placeholder for slower ranks, uncalibrated
until hardware bring-up, and a core that proves slower than its
class degrades the whole class's admissions (demotion extension
for capacity violations is future work).

## RT migration policy: pin-to-class, confirmed (SYNTHOS-083 slice (b))

Slice (b) decided the cross-class migration question by the item's
gauntlet + proof-cost framework. **The decision: PIN-TO-CLASS
stands; no kernel migration API is added.** The reasoning:

- **The class mask IS the migration policy, decided up-front.** A
  task that wants fast-class spillover onto idle slow CPUs
  requests BOTH classes at admit (mask 0 or multi-bit); the
  class-aware first-fit then does class-level load balancing at
  admission time. The residual availability loss — a task that
  constrained its mask and later wants out — is served by the
  user-space sequence `sys_rt_release(); sys_rt_admit(...,
  new_mask)`, which IS release-and-readmit, self-service: the
  release returns the old class's normalized share exactly, the
  re-admission runs the full class-aware admission test against
  the new mask and issues a fresh sporadic release. A kernel API
  would add only cross-task migration (there is no RT load
  balancer — the recorded 088 partitioned-EDF gap) and atomicity
  (worthless here: the between-syscalls gap is one round-robin
  dispatch, strictly smaller than the forfeit window either form
  must have).
- **The boundary semantics — what is promised across a
  release-and-readmit transition: NOTHING.** The in-flight job's
  remaining guarantee is FORFEIT at the release (explicit and
  bounded: at most its remaining budget, and invisible to other
  tasks' guarantees — the share returns to the owning CPU's
  budget atomically under the scheduler lock). Re-admission is a
  FRESH sporadic release (deadline = now + period, budget reset),
  never a continuation — and never before the released job's
  deadline.
- **The sporadic cooldown** (`rt_sporadic_until` on the process
  entry, set by `rt_release` to the released job's deadline,
  checked by `rt_admit`): without it, the syscall pair would hand
  a cycling task fresh budgets + deadlines faster than its period
  — up to ~100% of EDF-priority CPU at a 20% admitted share,
  breaking the sporadic discipline the utilization test assumes
  (the 082 sleep(0)-escape family; the wake path was clamped in
  aaf0cbb, slice (b) closed the syscall path). With the clamp a
  re-admitting liar is bounded to its declared
  (wcet+1)/period per period — the 082 demotion cost model. The
  refusal is availability-only (fail-closed
  `ERR_OUT_OF_RESOURCES`, the 086 patch-window precedent).
- **Verification**: the pin-to-class theorem itself needed NO new
  global proof — no deadline promised by an admission can span a
  release (after one, the task is not admitted anywhere), so the
  per-class deadline property is slice (a)'s theorem composed
  through the 088 note. The boundary got its own evidence: TLA+
  `RTScheduler.tla` gained a `Release` action and an Admit
  cooldown guard (`RTScheduler-migrate.cfg`: 16,780,880 states, 0
  violations with the clamp armed; the base configs pin the new
  constants to the disabled/vacuous values and are byte-identical
  regressions — 151,949 states as recorded in 082/083-a; the
  negative control runs the SAME constants with the guard off and
  TLC finds the cycling attack violating NoHonestMiss — the clamp
  is load-bearing). Verus proves the budget composition across
  the boundary unbounded (`UtilBudget::release_and_readmit` /
  `migrate_across`: the stored share returns exactly, the new
  share charges only on fit, a failed re-admission still returns
  the budget — 83 verified, 0 errors in `rt_model.rs`).
- **Gauntlet**: the hetero phase's mask probe now sequences the
  boundary end-to-end — fast-only admit, release, immediate
  slow-only re-admit REFUSED by the cooldown, post-cooldown
  slow-only retry refused by the class arithmetic, post-cooldown
  fast-only re-admit SUCCEEDS (the equivalence witness).

**Honest gaps** (slice (b)'s ledger): the LAUNDERING squeeze — a
released task's consumed ticks do not return to the scheduling
window, so a rotating coalition can push a window's demand to
100% even though every admission passed the 95% ceiling, squeezing
an honest task's completion onto its deadline boundary (a 1-tick
miss under the strict accounting; found by TLC on a deliberately
tight task set during this slice, trace recorded in the item
ledger). Window-aware admission (charging the released share
against a window, not just the static sum) is future work; the
migrate config's task set is chosen so the effect is unreachable
(laundered caps sum to 9 of 10 ticks per window). The cooldown is
per-(cell, pid-slot): a task that migrates CELLS via the 086
live-upgrade machinery gets a fresh slot and thus skips the
cooldown — acceptable because cell migration is the operator's
patch chain, not a task-attacker-controlled transition (recorded
as future hardening). The strict rotation gauntlet's
post-gate re-admission is delayed by up to one period (the
cooldown applies to kernel-initiated releases too — uniform
semantics); misses in that extension are SOFT-classified by the
rotation probe (no outstanding guarantee), never hard.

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

## FPU/SIMD context state (SYNTHOS-092)

The context switch saves and restores the floating-point/SIMD
register file per process, eagerly. `catalyst/src/fpu.rs` probes
the save mechanism at boot (XSAVE with a CPUID leaf 0xD-sized
area, XSAVEOPT when reported; FXSAVE fallback with a 512-byte
area on CPUs without CPUID.01H.ECX[26] -- QEMU's default qemu64
CPU model is the standing example), clears CR0.EM/TS (the FPU is
always live -- no #NM trap gate), sets CR4.OSFXSR/OSXSAVE and
XCR0 = x87|SSE|AVX per CPU, and captures the canonical init
state (`fninit` + `ldmxcsr 0x1F80`) once into a template that
seeds every fresh area.

Each process owns one identity-mapped frame (the `xsave_area` in
its `ProcessEntry`): allocated and template-seeded at spawn
(spawn fails closed when the allocator is exhausted), freed at
`reclaim_dead_slot`, and carried through migration
(`MigrationRecord` v2). The kernel itself never touches the FP
register file -- the target disables all FP/SIMD codegen
(`-mmx,-sse,...,+soft-float`) -- so the handover in
`perform_context_switch` (the one switch-in funnel) is sound:
save the outgoing owner's live file into its area, restore the
incoming process's state, and name the new owner in the per-CPU
GS slot `fp_owner`. `update_context` also saves the owner's file
alongside the integer context, closing the block-then-idle and
migrate-out windows; the funnel save repeats this idempotently.

The gauntlet (`scripts/test-fpu-context.sh`,
`examples/isolation/fpu_test`) runs two FP-using processes
interleaved under timer and block preemption -- each holding
evolving private values in `xmm0..xmm3` -- across two QEMU CPU
models (FXSAVE and XSAVE paths), plus mechanism assertions via
INFO 0x47 (mode, area size, save/restore counters, areas
allocated). The pre-fix baseline run showed the fresh-process
init-state leak is visible under QEMU on both CPU models (the
worker's entry `xmm0..3` read back the parent's magic), making
the gate red->green under QEMU as well as on real hardware.

## Formally verified properties

The TLA+ `Scheduler.tla` specification verifies:

- **MutualExclusion** -- only one process runs at a time
- **StarvationFreedom** -- every runnable process eventually executes
- **QuantumEnforcement** -- no process exceeds its time quantum

These properties are checked by TLC model checking over a bounded state space of three
processes.

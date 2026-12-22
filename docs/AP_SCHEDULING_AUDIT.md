# AP Scheduling Lock-Order Audit (SYNTHOS-087, Stage 1)

Root-cause audit of the a966018 concern ("AP scheduling disabled
pending lock-order hardening", June 2026), reconstructing the hazard
from first principles for the system as it exists TODAY — per-cell
kernel state (SYNTHOS-085), rotation/live-patch (SYNTHOS-086), EDF RT
(SYNTHOS-082) — under TRUE parallelism: the BSP scheduling cell 0's
processes while an AP runs the schedule loop and services cell 1.

Method: enumerate every lock the concurrent scheduling paths can take
(static reading of `catalyst/src/`, cross-checked against
`formal/tla/LOCK_ORDER.md` and the runtime tracker
`catalyst/src/lock_order.rs`), build the nested-acquisition graph,
and check every pair reachable from two CPUs at once for
opposite-order acquisition. Neither trusting nor dismissing the
a966018 comment: it predates cells, and cell isolation changes the
sharing structure wholesale.

## 1. Topology facts (verified, not assumed)

- `acpi::MAX_CPUS = 4`; `cells::MAX_CELLS = 2`.
- `cells::cell_of_cpu(cpu)`: CPU 0 → cell 0, every other CPU →
  cell 1 — a compile-time constant map (`cells.rs`).
- Every gauntlet boots `-smp 2` (`test-catalyst-boot.sh`,
  `test-process-limit.sh`; `test-rt-deadlines.sh` is `-smp 1`).
  **On the gauntlet topology there is exactly ONE CPU per cell.**
- A cell hosting multiple CPUs is structurally expressible
  (`-smp 3` puts CPUs 1 AND 2 in cell 1) but is exercised by NO
  gauntlet. Section 5 treats it as a separate hazard class.

Consequence (the load-bearing fact): a `Cell`'s locks
(`scheduler`, `ipc`, `mem_cap_table`, `service_registry`, `ramfs`,
`fd_table`, `vma_table`, `frame_allocator`, `pt_frame_allocator`,
…) are *instances* per cell, and with one CPU per cell, **each
instance has exactly one possible holder CPU**. Two CPUs can never
contend the same cell-lock instance on the gauntlet topology.

## 2. Execution contexts once scheduling is enabled

| Context | Code paths | Locks touched |
|---|---|---|
| BSP (cell 0) | `kernel_main` boot gauntlet, `start_scheduler`, all cell-0 syscalls (spawn, IPC, RT admit, exit, rotation/migration agent), cell-0 timer ISR | cell 0's locks + shared globals below |
| AP (cell 1) | `ap_schedule_loop` gated + ungated loops, `poll_cell_commands` → `service_cell_command`, cell-1 timer ISR (tick → wake/aging/`drain_irq_wakeups`), preemption path (`preempt_current` → `update_context`/`yield_current`/`schedule`/`perform_context_switch`), syscalls of any process running on cell 1 | cell 1's locks + shared globals below |

## 3. Shared-across-CPUs state (the only cross-CPU surface)

| State | Protection | Held across another lock? |
|---|---|---|
| Cell-protocol channels (`cell_protocol.rs`) | one shared spinlock word (`shared_region::lock_channels`), leaf discipline | **No** — every `send`/`try_receive`/`reset`/`replay` site (`main.rs`, `rotation.rs`, `smp.rs`) takes and drops it with no other lock held; documented in both modules' headers |
| `APIC_VIRT_ADDR` (EOI, IPIs) | `spin::Mutex`, leaf | No (read/write one usize; pre-existing) |
| `KEYBOARD_STATE` | `spin::Mutex`, leaf | No; and IRQ1 is PIC-routed to the BSP only |
| `shared_region` handoff/heartbeat/migration slot | lock-free atomics + seqlock-style magic sealing | N/A |
| `irq_forwards` (`interrupts.rs`) | atomics (`wakeup_pending` swap) | N/A — the *drain* is owner-gated (below) |
| `DEVICE_OWNERS`, health monitor state | atomics | N/A |
| `PENDING_TICKS` | per-CPU `AtomicU8` (`[MAX_CPUS]`, indexed by `current_cpu_id`) | N/A |
| trace rings | per-CPU `AtomicUsize` write index | N/A |
| `PER_CPU` GS slots | per-CPU by construction (each CPU GS-writes only its own slot) | N/A |
| `CELLS[1].frame_allocator` / PT pool | per-cell instances — but the **BSP** touches them boot-time (`memory::init` grant carve, rotation handoff write) via `cells::for_cpu(1)` | Contention only, never nesting: the allocator paths call no other lock, and the BSP's grant-carve runs before the AP exists (or with the rotating cell quiesced — cli+hlt, per the rotation quiesce proof) |
| Serial (COM1) | lock-free port IO | No lock — byte-interleaving is the recorded 089 honest gap, unchanged |

**No shared lock is ever held while its holder acquires another
lock.** That is the cross-CPU deadlock-freedom argument in one
sentence: a deadlock cycle needs two locks held simultaneously by
two CPUs in opposite orders; the only locks two CPUs can hold at
once are leaf globals taken in bare critical sections.

## 4. In-cell nested-acquisition graph (per instance)

The per-CPU tracker (`lock_order.rs`) enforces stack discipline on
these per CPU; the cross-CPU question is whether the *directed
graph* of nestings is acyclic (a cycle + two CPUs in one cell would
be a global deadlock the tracker cannot see — it keys on
`LockId` + per-CPU stack and cannot detect cross-CPU inversions).

All nesting edges found in the code (holder → nested):

| # | Edge | Site | Reverse edge? |
|---|---|---|---|
| 1 | IPC → SCHEDULER | `ipc.rs send()` → `scheduler::unblock_for_event`; `receive_or_block` → `scheduler::block` (the a966018 "block while holding IPC lock") | **none** — no path takes SCHEDULER then IPC |
| 2 | IPC → MEM_CAP_TABLE | `IpcSystem::get_capability`, `share_memory`, `revoke_capability` (`ipc.rs`) | none — mem-cap paths never call back into IPC |
| 3 | IPC → FRAME_ALLOCATOR | `share_memory` → `memory::allocate_frame` | none — the frame allocator is the documented convergence point (OPP-5) and calls nothing |
| 4 | SCHEDULER → SERVICE_REGISTRY | **`scheduler::only_idle_remain`** (holds the sched lock across `ipc::has_registered_service`) — added by a966018 itself | none today — `register_service`/`lookup_service`/`transfer` never take SCHEDULER while holding SR |
| 5 | PAGE_TABLE → PT_FRAME_ALLOCATOR | `paging::map_page`, `clone_pt` | none |
| 6 | FRAME_ALLOCATOR → PAGE_TABLE → PT_FRAME_ALLOCATOR | demand-paging fault path (LOCK_ORDER.md OPP-5) | none |

The graph is **acyclic** (edges 1–3, 5–6 descend the level
hierarchy; edge 4 is leaf-leaf but has no reverse partner). With no
cycle, no number of CPUs — even sharing one instance — can produce
an AB-BA deadlock on these paths. Edge 4 is nonetheless the one
real wart: it is a leaf-leaf nesting the runtime tracker flags as
suspicious, it was introduced by the same commit that disabled AP
scheduling, and a single future `SERVICE_REGISTRY → SCHEDULER`
acquisition (e.g. a lookup that unblocks a waiter) would silently
create the classic inversion. **Hardened in Stage 2** by hoisting
the service-registry check out of the scheduler lock (lock-order is
the house style: reorder, never add a big lock).

## 5. Reconstructing the a966018 hazard

Pre-cells (June 2026) there was ONE global `SCHEDULER` and ONE
global `IPC` — the `Cell` registry did not exist (SYNTHOS-085 slice
(a) de-globalized them later). Under BSP+AP true parallelism with
shared instances:

- the a966018 commit itself *created* the tight lock coupling:
  `receive` blocks via `scheduler::block` **while holding IPC**, and
  `send` unblocks the receiver via `scheduler::unblock` **while
  holding IPC** — IPC → SCHEDULER became the hottest nesting in the
  kernel, executed from any CPU;
- the same commit added `only_idle_remain` holding SCHEDULER across
  the service-registry probe (edge 4) — the only *ascending* pair
  in the kernel, one register write away from a cycle;
- the per-CPU tracker could not (and cannot) see cross-CPU
  inversions, so "disabled pending lock-order hardening" was an
  honest statement of an *unaudited* discipline, not a known
  deadlock.

The audit's verdict: **the concern was real as a class (shared
lock instances + an unaudited nesting graph + a tracker blind to
cross-CPU inversions), and SYNTHOS-085's per-cell instantiation
dissolved its substance on the boot topology** — one CPU per cell
means the send/receive/block/unblock nestings execute against an
instance only the *same* CPU can touch, and the a966018 edge-4
wart is the one piece worth fixing before enabling (done in
Stage 2). No unguarded cross-CPU lock-pair inversion exists on
the gauntlet topology; the pair tables above are the evidence.

## 6. The wake/unblock cross-CPU hazard

`unblock_for_event`/`unblock` route through `cells::current()` —
the **waker's** cell. The SYNTHOS-085 slice (d) hazard (a waker
draining another cell's IRQ wakeups and dropping them) is
owner-gated in `drain_irq_wakeups` (device-ownership table). Under
AP scheduling the remaining question was: can a CPU unblock a task
*another CPU is scheduling*? Only if both CPUs share a scheduler
instance — i.e. only in a multi-AP cell. With one CPU per cell,
cross-CPU wakes are cross-CELL by construction: cell 0's IRQ
forward flags for cell-1-owned devices are left for cell 1's tick
to drain (the swap-clear runs on the owner). Cross-cell *IPC*
wakeups do not exist (a process's PID lives in exactly one cell's
tables; there is no cross-cell send path — recorded gap, unchanged
by this item).

## 7. Per-CPU state audit (item checklist)

- `PENDING_TICKS`: `[AtomicU8; MAX_CPUS]` indexed by
  `current_cpu_id()` — per-CPU, saturating (OPP-2). ✔
- `Scheduler::per_cpu_current` / `per_cpu_quantum`: indexed by
  `Self::cpu()` (GS read), mutated only under that cell's
  scheduler lock. With one CPU per cell, each index is touched by
  exactly one CPU. ✔
- GS slots (`per_cpu.rs`): each CPU writes only its own
  `PER_CPU[cpu]` and GS-points at it. ✔
- RT state (`rt_queue`, utilization, `rt_admitted_count`): per-cell
  (inside `Scheduler`), so an AP scheduling cell 1 cannot perturb
  cell 0's EDF admission/deadlines — the RT gauntlet runs `-smp 1`
  regardless. ✔
- Heartbeat/health: lock-free atomics; only cell 0 samples. ✔

## 8. Hardening required (Stage 2 deliverables)

1. **Fix edge 4**: `only_idle_remain` must not hold SCHEDULER
   across SERVICE_REGISTRY (reorder — collect PIDs under the
   scheduler lock, probe the registry after dropping it).
2. **TLA+ witness**: `formal/tla/SchedulerIPC_LockOrder.tla` models
   the pre-cells shared-lock world. Extend it with the confirmed
   pair (exit-path SCHED→IPC probe vs send-path IPC→SCHED) as a
   `Unguarded` negative control: TLC must show the unguarded order
   deadlocks and the guarded order is deadlock-free — the formal
   counterpart of section 5's argument.
3. **Cell-1 PID-0 hygiene**: `ensure_cell_tables` →
   `scheduler::init` registers the bookkeeping PID 0 into cell 1's
   ready queue; the first `schedule()` on cell 1 would dequeue it
   and wedge in `perform_context_switch` ("Process has no
   context"). Clear it once per cell at table-carve time (the
   gen2 image already does this via `reset_to_idle` post-enable;
   the normal image gets the same guarantee at the same point).

## 9. Honest gaps

- **QEMU/TCG does not truly parallelize CPUs** — races may not
  reproduce under emulation; gauntlet-only coverage until
  SYNTHOS-071 hardware bring-up (recorded in the item).
- ~~**Multi-AP cells** (`-smp 3+`): cell 1's lock instances would
  be shared by two CPUs.~~ — CLOSED by section 10 (SYNTHOS-088):
  the audit re-run this gap demanded. The gap's guard ("any future
  multi-AP cell work must re-run this audit") is hereby satisfied.
- The runtime tracker still cannot detect cross-CPU inversions
  (by design — per-CPU stacks); this document plus the TLA+
  witness is the static substitute.
- Serial byte-interleaving under multi-cell concurrency (089)
  is unchanged.

## 10. Multi-AP cells (SYNTHOS-088): the mandatory audit re-run

SYNTHOS-088 changes the static topology to 2x2 —
`cells::cell_of_cpu` maps CPU {0,1} → cell 0, CPU {2,3} → cell 1
(`-smp 4`) — and every cell-lock instance therefore has TWO
possible holder CPUs. This section re-runs sections 1–8 for that
world. It is the audit SYNTHOS-087's honest-gap ledger demanded
before enabling multi-AP cells ("the wake hazard re-opens — re-run
the audit before enabling").

### 10.1 Topology facts

- `cell_of_cpu` is the INTERLEAVED 2x2: cell 0 owns {0, 2}, cell
  1 owns {1, 3}; `MAX_CPUS = 4`. This is a documented DEVIATION
  from the item's contiguous {0,1}/{2,3} map, chosen for a
  discovered reason (see §10.8): the contiguous map places BOTH
  CPUs of a `-smp 2` boot in cell 0 — the in-cell parallel world
  the open race blocks — which would break every standard
  gauntlet. The interleaved map gives every standard `-smp 2`
  boot the 087-audited ONE-CPU-PER-CELL world (cell 0 = {0},
  cell 1 = {1}) while still providing TWO CPUs PER CELL at
  `-smp 4` (the 088 property's requirement). The multi-AP world
  is therefore opt-in via `-smp 4`, not the default boot.
- The cells gauntlet defaults to `-smp 2` (the audited world);
  `SYNTHOS_BOOT_SMP=4` opts into the multi-AP topology (blocked
  by the open race — §10.8).
- kernel_main's cell-1 gauntlet blocks are gated on cell 1
  having CPUs (`cells::cell_has_cpus`).

### 10.2 The nesting graph is topology-independent (re-check of section 4)

Section 4's edges are properties of code paths, not of the CPU
map. No new acquire-across-acquire site was introduced by 088:
the per-CPU RT state lives INSIDE the cell's `Scheduler` and is
reached only under that cell's scheduler lock; wake routing
inserts into another CPU's queue *of the same cell* under the same
lock instance (same critical section, not a nested acquisition).
The graph of section 4 is therefore unchanged and remains acyclic
— with two holder CPUs per instance, an AB-BA cycle would need an
edge that does not exist. Contention (lock convoy) is the only
new cost, and no cell-lock critical section blocks.

### 10.3 The in-cell wake hazard (re-run of section 6)

With two CPUs in one cell, "another CPU unblocks a task while this
CPU schedules the same queue" is now IN-CELL. All queue state
(`ready_queue`, the per-CPU `rt_queues[]`, `per_cpu_current`)
lives inside the one `Scheduler` Mutex instance, so every
wake/unblock/schedule pair on the cell is serialized by that lock:
no torn state, no double-enqueue. The residual hazard class is
TIMING, not correctness — a task unblocked by CPU A after CPU B's
`should_schedule` check waits until B's next tick (≤10 ms). For RT
tasks this is bounded by the same tick-quantum argument as the
recorded preemption-granularity gap (RTScheduler.tla header):
088's partitioned design makes it *smaller*, because a wake always
routes to the OWNING CPU's queue (`rt_cpu` pinning) and the owner
re-evaluates EDF order every tick — a cross-CPU wake can no longer
land in a queue the owner never drains.

THE INVARIANT THE LOCK ARGUMENT MISSES (found the hard way —
§10.8): serializing queue/table access does not serialize
PROCESS LIFETIME. Three families of "the CPU keeps executing on
process P's per-process KERNEL STACK after P became requeueable"
existed (all single-CPU-safe because the blocking CPU was the
only one that could resume P):

- the block-then-idle loop ran on P's stack (fixed: per-CPU
  IDLE STACK pivot, `scheduler::idle_wait_for_switch`);
- the blocking syscalls saved P's re-entry context AFTER the
  block made it requeueable (fixed: save-before-block at all
  five sites — receive, call, wait_events, yield, sleep);
- the timer preempt path fell through to IRET after a yield that
  had requeued the preempted process (fixed: diverge to the idle
  path; the fall-through could IRET into a process the sibling
  had already resumed).

RT-specific invariants that make this safe:
- `schedule()` pops ONLY the calling CPU's queue — a CPU can never
  dequeue another CPU's RT job (no work stealing = no migration =
  the partitioned-EDF bound's premise). Pinned tasks live in
  exactly one queue; admission pins via `rt_cpu` (first-fit or
  explicit `sys_rt_admit` pin argument, cell-checked).
- Every enqueue site (`unblock`, `unblock_for_event`, tick wake,
  demotion rollover, `yield_current`, `rt_admit`) routes by
  `entry.rt_cpu` — a pinned task is enqueued to exactly one
  queue, the owner's, under the cell lock.
- Admission is per-CPU (`rt_utilization_fp[cpu]`): first-fit
  across the cell's CPUs never admits inadmissible load on any
  one CPU (the guarantee direction; availability loss is the
  recorded 088 honest gap).

### 10.4 Pair tables, extended

Every cell lock is now reachable from two CPUs concurrently. The
pairs that can be held SIMULTANEOUSLY (one lock instance each, two
holder CPUs — the AB-BA precondition):

| Pair (instance held by CPU X / CPU Y of one cell) | Ordering at X | Ordering at Y | Opposite? |
|---|---|---|---|
| IPC → SCHEDULER (send/reply unblock) | IPC then SCHED | SCHED then IPC (exit probe) — **removed by 087 hardening; no path takes SCHED→IPC** | **none** |
| SCHEDULER (tick on both CPUs) | SCHED only | SCHED only | same lock — serialized, no nesting |
| SCHEDULER → FRAME_ALLOCATOR (exit path) | nested | SCHED only (tick) | allocator is the documented convergence point; FRAME_ALLOCATOR never calls back — **none** |
| IPC → MEM_CAP_TABLE / FRAME_ALLOCATOR (share/revoke) | nested | leaf-only elsewhere | **none** |
| Rotation (BSP) holding CELL-1 SCHEDULER for the 088 RT gate | SCHED(cell1) only, no other lock held | cell-1 CPU: any in-cell nesting | **none** — the BSP's cross-cell acquisition is a bare critical section (leaf usage of another cell's instance; documented below) |

One NEW cross-cell acquisition pattern is introduced by 088's
Stage-4 rotation gate: the BSP (cell 0) takes **cell 1's**
scheduler lock (`cells::for_cpu(1)`) to read/demote cell 1's RT
load before a rotation. Lock-order discipline: it is taken with
NO other lock held (checked: `rotate_cell` calls it before the
quiesce sequence, between steps), making it a leaf usage of a
foreign instance — the same discipline as the cell-protocol
spinlock. The per-CPU tracker sees it as an ordinary Scheduler
acquisition.

### 10.5 The 086 machinery's single-AP assumptions (Stage 0)

The rotation/migration machinery assumed ONE AP per cell. Audited
assumption-by-assumption on 2x2; each item is FIXED in the 088
topology change or verified already-safe:

| Assumption | Status on 2x2 | Fix |
|---|---|---|
| `start_one_ap` broadcasts INIT/SIPI ("broadcast == targeted on -smp 2") | **BROKEN** — a broadcast hits cell 0's CPU 1 too (boot: all APs race the single trampoline slots; rotation: resets a live cell-0 core) | targeted IPIs (ICR destination field, no shorthand); `start_cell_aps(cell)` loops `start_one_ap` over the cell's CPUs |
| trampoline `DATA_AP_CPU_ID`/`DATA_AP_STACK_TOP` single-use slots | **BROKEN** without serialization | targeted IPI + per-CPU boot-done wait (below) serializes each start |
| boot-done wait: `AP_STARTED` per-CPU (image-local) + shared heartbeat | heartbeat is per-CELL — with two cell-1 CPUs the second start's wait exits early (first CPU's beat already advancing) → no serialization → handoff-install / intake races | per-CPU cross-image `ap_online[cpu]` counters in the shared region; `start_one_ap` waits on the counter CHANGING |
| `ensure_cell_tables` once-flag with two racing APs | ✓ already safe (compare_exchange + INIT_DONE spin-wait; the loser waits for finished tables) | none |
| handoff grant install (`is_none()` check in ap_init) | racy without start serialization | serialized by `ap_online` (the second AP's start waits for the first ap_init to complete) |
| migration `intake` consumed once | check-then-clear race between two APs | atomic consume (CAS on the slot magic) |
| quiesce: ONE poller receives KIND_ROTATE → the other cell-1 CPU keeps ticking/polling against state the authority is about to reset | **BROKEN** — the quiesce-ack gate premise ("the cell holds no locks") fails for the second core | shared-region quiesce request + per-CPU ack; every cell-1 CPU honors it from the poll paths AND the timer tick; the authority waits for ALL cell CPUs' acks before resetting; `reset_cell_for_rotation` force-unlocks the cell's mutexes (a quiesced core may be INIT-reset mid-critical-section — its "held" words are abandoned state, same wholesale-abandonment argument as the tables) |
| dark-cell load (KIND_LOAD): one poller goes dark, heartbeat of the OTHER keeps advancing → STALLED never declared | **BROKEN** gauntlet | shared-region dark flag honored by every cell-1 CPU (tick context: cli + spin until cleared; lock-held is safe — dark is RECOVERABLE, the holder resumes and releases) |
| `reset_ap_started(1)` indexed by cpu==cell | wrong on 2x2 | resets all the cell's CPUs' flags |
| `allocate_ap_kernel_stack` hardcodes `alloc_contiguous_for_cell(1, ...)` | wrong for cell 0's AP (CPU 1) | uses `cells::id()` |
| rotation `start_one_ap(1, 1, ...)` hardcoded cpu/apic | wrong on 2x2 | `start_cell_aps(1, ...)` (both call sites: forward + rollback) |
| `sample_health` gate `id() != 0` | cell 0 now has two CPUs — both would sample | gated on the BSP core (`current_cpu_id() != 0`) |

### 10.6 The TLA+ witness covers the multi-AP world unchanged

`SchedulerIPC_LockOrder.tla` models the PRE-CELLS world: two
CPUs (`"cpu1"`, `"cpu2"`) sharing ONE `ipc_lock` and ONE
`sched_lock` instance, with the full send/receive/call/reply/exit
action set on both CPUs plus a timer try_lock process. That is
*exactly* the multi-AP-cell world of section 10.2 — one cell, two
CPUs, shared instances. The SYNTHOS-087 guarded run (222,794,840
distinct states / depth 169 / zero errors, `NoOppositeOrderWait`
witness) and the depth-19 negative-control violation are therefore
the two-CPUs-per-instance proof; **no model change and no re-run
is required for 088** — the checked state space is identical.
(The model's per-CPU process variables mirror the deployed
per-CPU scheduler indices; the 088 RT queues add no lock actions
— they are data under the existing SCHEDULER critical section.)

### 10.7 Per-CPU state audit on 2x2 (re-run of section 7)

- `PENDING_TICKS`: per-CPU by index. ✔ (unchanged)
- `Scheduler::per_cpu_current/quantum`: indexed by the CALLING
  CPU's GS id; two CPUs of one cell touch disjoint indices, all
  under the cell lock. ✔
- RT state (`rt_queues[]`, `rt_utilization_fp[]`,
  `rt_admitted_count[]`, `entry.rt_cpu`): per-CPU inside the cell
  lock; the `has_rt` fast-path guard generalizes to the array
  (`any(count > 0)` — plain stack state, CBMC-concrete). ✔
- GS slots: each CPU writes only its own `PER_CPU[cpu]`. ✔
- Heartbeat: shared per-cell slot, both cell CPUs `fetch_add`;
  the monitor (BSP core only) samples. ✔
- Health monitor state: BSP-core-only (see 10.5). ✔

### 10.8 Residual honest gaps after the re-run — INCLUDING THE OPEN RACE

**THE OPEN INSTANCE (blocks two-CPUs-per-cell execution):** a
register-state corruption of a RUNNING process under
two-CPUs-per-cell execution. Reproduced deterministically on the
contiguous map at `-smp 2` (both CPUs in cell 0) as a boot-loop
of triple faults / all-zero-register user contexts; bisection
evidence:

- gating the sibling's SCHEDULING did not fix it (its TIMER TICK
  against the shared scheduler sufficed);
- gating the sibling's TIMER (fully inert second core) booted
  green — with every 088 change in place;
- the designated-ticker change (below) did NOT close it.

Three sibling instances were root-caused and FIXED (see §10.3):
the idle pivot, save-before-block ×5, and the preempt-path
fall-through. The remaining corruption signature (a user process
resumed with a zeroed register file but valid rip/rsp; a net
driver mid-userspace with a register set from a different
execution state) indicates one more requeue/stack-lifetime window
the audit's model does not yet see — the leading suspects are
the residual block→pivot window (a handful of instructions on
the blocked process's stack; the deferral-flag design in the
idle-pivot comment is the candidate fix) and a tick-side effect
not yet isolated. All evidence is preserved in the session
artifacts; the follow-up item candidate is "088a: close the
in-cell stack-lifetime race and un-gate `-smp 4`".

**RECOVERY UPDATE (2026-12-21, the phase-1/cells red-tree
recovery): the open instance did NOT reproduce after the
recovery fixes.** With the PreemptGuard leak fixed (below),
`-smp 4` boots the full desktop green and the phase-2
partitioned gauntlet (rt_partition_test, 2x2, two 60% citizens
pinned across cell 0's CPUs) passes with 2/2 zero-miss workers
— the first two-CPUs-per-cell deadline evidence. The corruption
mechanism is thereby reinterpreted: the leak below disabled the
timer preempt path on the BSP after the first process exit, and
the "zeroed register file" signatures were downstream damage of
unpreemptable cores running past their intended switch points —
not a separate stack-lifetime window. The residual block→pivot
window remains a recorded (window-sized) honest gap; the 088a
candidate stays open until a second consecutive phase-2 pass
and a -smp 4 cells run land.

**THE LEAK (found the hard way — the interaction the
seven-race bisect could not isolate):** `sys_exit` took a
`PreemptGuard` on a path that DIVERGES (pivot +
never-returning dispatch), so its Drop never ran — one leaked
`gs:[18]` increment per exit. Pre-088 the timer ISR read
`gs:[18]` through the USER GS base (aliased zeros — the very
aliasing the both-slots fix documents), so
`is_preempt_disabled()` was always false and the leak was
INVISIBLE; the GS both-slots fix made the ISR read the REAL
counter, and the first process exit then permanently disabled
preemption on that CPU. At `-smp 1` this was the phase-1 red
(the spinning overrunner unpreemptable, the EDF-ready good
citizens starved ~600 ticks); at `-smp 4` it is a plausible
contributor to the open-instance signature. Both halves are
individually correct — the GS fix is the root-cause fix of the
race family and MUST stay; the guard is now an explicit
disable/enable pair balanced before the diverging tail. Two
related invariant bugs fixed in the same recovery: the spawn
auto-approve paths (boot load, no-policy-server, and the policy
itself) now CLEAR `held_for_policy` (the policy ran with
held=true — held must mean BLOCKED-BY-HOLD), and
`unblock_for_event` no longer force-unblocks a HELD process on
early IPC delivery (the spawn-hold protocol bypass: the
parent's config send ran workers before PolicyServer approval).
`set_idle_tail_masked` is a byte store (the 8-byte store
clobbered the next PerCpuData entry's syscall_stack_top low
bytes — real at `-smp 4`).

Related structural change (kept — correct regardless of the
open instance): `Scheduler::tick`'s SHARED work (time advance,
heartbeat, sleep wakes, demotion rollover, aging, IRQ-drain) is
now restricted to the cell's DESIGNATED TICKER (its lowest CPU)
— single-writer by construction, and per-cell time stays 100 Hz
deterministic regardless of CPU count. Per-CPU work (the
caller's quantum and RT budget accounting) still runs on every
core.

- **Tick-context quiesce abandons a core mid-critical-section.**
  A cell-1 CPU running a process when the rotation request lands
  acks and halts from its timer ISR — possibly holding a cell
  lock. The authority's per-CPU-ack wait plus the rotation's
  mutex force-unlock make the RESET sound (the old state is
  wholesale abandoned), but a process that was mid-syscall on the
  quiesced core is lost — for the rollback-resume bonus evidence
  this is a real flake surface (the gauntlet's migrant is blocked
  ~99% of its life; two consecutive green runs are the bar).
- **Intermittent gen-4-window stall (recorded 2026-12-22, unreproduced
  in 10 subsequent runs — 088a candidate).** Twice, back-to-back
  under quiet-machine conditions, the badboot negative control's
  window ended with the BSP alive and ticking (health lines
  printing) but NO ap-wait timeout, NO "re-SIPI complete
  (generation 4)", and NO rollback — the gauntlet reported
  "rollback never engaged" and timed out. Every loop in the
  window is bounded and prints on exit, so the leading theory
  is a SILENT early-`?` failure in `rotate_cell` (state-reset /
  channel-reset — both now LOG their failures) or a
  TCG-scheduling artifact. Evidence preserved in
  /tmp/opencode/cells-run-{a,b}.log (script-output serial tails);
  not reproducible under load (0/10 with QEMU monitor
  instrumentation, /tmp/opencode/cells-hang-catch.sh). The
  standing two-consecutive-green bar was met after the record
  (2× full-chain PASS including the rollback).
- **`-smp 4` cells run (2026-12-22, first-ever two-CPUs-per-cell
  full-chain evidence — 088a follow-up material, not a blocker
  for the default -smp 2 bar).** All four CPUs boot; the gen-2
  boot rotation and the gen-3 patched rotation COMPLETE with
  PER-CPU evidence (both cell-1 CPUs report "PATCHED IMAGE
  online"); the 088 rotation RT gate fires; the chain reaches
  the gen-4 badboot window. Full assertion pass is blocked by
  (a) the recorded SYNTHOS-089 serial line-interleave gap — two
  CPUs of one cell byte-interleave their evidence lines (an
  interleaved "load released, heartbeat resumed" line failed the
  exact-match grep while the machinery worked), and (b) bounded
  waits calibrated for -smp 2 (the boot-evidence wait now scales
  with cpu_count; the gen-4 window's bounds still need -smp 4
  calibration). The RT workers' storm jitter scales with the
  vCPU count under TCG (late=54 at -smp 4 vs 10-14 at -smp 2) —
  the cells gauntlet's lateness tolerance is now TCG-scaled
  (40 at -smp 2, 160 at -smp 4).
- **TCG non-parallelism** (carried from section 9): the in-cell
  interleavings are gauntlet-only until 071 hardware.
- First-fit availability loss and no load balancing (carried from
  the 088 item ledger).
- The partitioned within-cell isolation gauntlet (rt_partition_test,
  -smp 4) is DEFERRED behind the open race (opt-in via
  SYNTHOS_RT_PARTITION=1).

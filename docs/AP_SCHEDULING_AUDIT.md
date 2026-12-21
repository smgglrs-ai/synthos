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
- **Multi-AP cells** (`-smp 3+`): cell 1's lock instances would be
  shared by two CPUs. The nesting graph is acyclic (section 4), so
  no known deadlock exists, but the one-CPU-per-cell argument is
  gone and the wake hazard of section 6 re-opens. No gauntlet
  exercises this topology; enabling scheduling there is *not*
  covered by this audit's evidence. Guard: the boot-time migration
  evidence path is skipped below 2 CPUs, and any future multi-AP
  cell work must re-run this audit.
- The runtime tracker still cannot detect cross-CPU inversions
  (by design — per-CPU stacks); this document plus the TLA+
  witness is the static substitute.
- Serial byte-interleaving under multi-cell concurrency (089)
  is unchanged.

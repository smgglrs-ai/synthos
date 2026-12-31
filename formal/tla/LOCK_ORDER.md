# SynthOS Kernel Lock Ordering

Established by static analysis of `catalyst/src/` lock acquisitions (June 2026).
PlusCal concurrency specs in this directory verify these orderings hold.

## Lock Hierarchy

Locks must be acquired in descending level order. Acquiring a higher-level
lock while holding a lower-level lock is a deadlock risk.

```
Level 2 (highest):  IPC
                      acquires -> SCHEDULER (via send -> unblock)
                      acquires -> FRAME_ALLOCATOR (via share_memory -> allocate_frame)

Level 1:            PAGE_TABLE
                      acquires -> PT_FRAME_ALLOCATOR (via allocate_pt_frame)

Level 0 (leaf):     SCHEDULER, FRAME_ALLOCATOR, PT_FRAME_ALLOCATOR,
                    MEM_CAP_TABLE, IO_CAP_TABLE, SERVICE_REGISTRY,
                    POLICY_SERVER_PID, VMA_TABLE, RAMFS, FD_TABLE,
                    CAPABILITY_AUTHORITY, IDT, PICS, KEYBOARD_STATE,
                    APIC_VIRT_ADDR
```

## Interrupt Safety

Since SYNTHOS-078 the page fault handler **spins** (`.lock()`) on its locks —
the OPP-4 try_lock skip made a contended user fault fall through to the
kernel-fault panic and killed the whole system. The spin is safe under three
premises plus one arbitration rider, verified by `PageFaultLocking.tla`
(issue #9: deadlock-free, every firing terminates):

- **P1 — the from_user gate**: user-mode faults (CS.RPL=3, interrupts.rs:649)
  interrupt user-mode context, which holds no kernel locks. Kernel-mode faults
  never take the spin path — they panic (interrupts.rs:745-751).
- **P2 — leaf sections**: every spun lock is held only across short,
  non-blocking critical sections; a sibling CPU's holder always releases
  (interrupts.rs:652-663, vma.rs:171-177, scheduler.rs:1749-1751).
- **P3 — handler holds nothing across acquisitions**: each spin site is
  entered holding no lock; all Rust guards drop at function return.
- **Fair arbitration**: the spinner keeps re-testing and eventually wins a
  re-test — modeled as strong fairness (`SpecSF`); a release-and-reacquire
  loop on the sibling CPU could starve a weakly-fair spinner forever.

| Lock | Interrupt context | Method | Safe? |
|------|-------------------|--------|-------|
| SCHEDULER | timer_interrupt (scheduler.rs:2484) | try_lock + PENDING_TICKS deferral | Safe (the OPP-2/OPP-4 mechanism, intact — the timer never spins) |
| SCHEDULER | page_fault user path (interrupts.rs:664) | lock (spin) | Safe under P1+P2+P3 (verified) |
| SCHEDULER | page_fault debug-log diagnostic (interrupts.rs:607-642) | none — lock-free per-CPU read (`per_cpu::current_pid`, GS:[32]) — **before the from_user gate** | **FIXED (issue #10)**: the diagnostic reads this CPU's own current slot (maintained at `perform_context_switch`) with no scheduler lock, so a kernel fault interrupting a SCHEDULER holder walks past it to the designed panic. Pre-#10 it spun (`try_current`) and P1 did not hold at that site — the debug-log build hung instead of panicking. Flip witness: `PageFaultLocking-debug-negative.cfg` (violated `NoFrozenHolderSpin` at PFDebug, depth 6 → green) |
| VMA_TABLE | page_fault — find_vma (vma.rs:186), record_mapped_page (vma.rs:209) | lock (spin) | Safe under P1+P2+P3 (verified) |
| FRAME_ALLOCATOR | page_fault demand paging (interrupts.rs:777) | lock (spin) | Safe under P1+P2+P3 — the OPP-5 residual is decided below (verified) |
| PT_FRAME_ALLOCATOR | page_fault map_page_current_cr3 → CatalystFrameAllocator (memory.rs:901) | lock (spin) | Safe under P1+P2+P3 (leaf) |
| SCHEDULER | irq wakeup drain — try_drain_irq_wakeups (scheduler.rs:1716) | try_lock | Safe (skips on contention; retried on the next interrupt) |
| APIC_VIRT_ADDR | all interrupt EOI | lock | Safe (short critical section) |
| KEYBOARD_STATE | keyboard interrupt | lock | Safe (only accessed from this interrupt) |

Historical: the OPP-4-era row "SCHEDULER | timer_interrupt, page_fault |
try_lock (both) | Safe (OPP-4 fixed)" described the skip-on-contention
protocol. SYNTHOS-078 replaced the page-fault half with the spin; the timer
half is unchanged. The `try_current()` wrapper (which SYNTHOS-078 had turned
into a spin despite its name) was REMOVED by issue #10 — its single caller,
the pre-gate debug diagnostic, is now the lock-free per-CPU read.

## Fixed Risks

### OPP-4: Page fault SCHEDULER access (HISTORICAL — superseded by SYNTHOS-078)

Previously `interrupts.rs:370` called `scheduler::current()` using `lock()`.
The OPP-4 fix switched to `try_current()` with `try_lock()`, skipping demand
paging on contention. SYNTHOS-078 reversed the page-fault half: a user fault
that lost the try_lock fell through to the kernel-fault panic and killed the
whole system, so the handler spins again (interrupts.rs:664) — now under the
explicit P1/P2/P3 premises of the Interrupt Safety section above. The OPP-4
try_lock survives in the timer path (timer_interrupt + PENDING_TICKS,
scheduler.rs:2484-2498) and try_drain_irq_wakeups (scheduler.rs:1716).

### OPP-2: Timer try_lock tick skipping (FIXED — unchanged by SYNTHOS-078)

Previously, skipped timer ticks were lost entirely, allowing unbounded quantum
over-extension under lock contention. Fixed: per-CPU `PENDING_TICKS` atomic
counter tracks skipped ticks. On next successful lock acquisition, all
accumulated ticks are applied at once.

### OPP-5: FRAME_ALLOCATOR as convergence point (disposition under SYNTHOS-078)

Multiple paths acquire FRAME_ALLOCATOR while holding another lock:
- IPC (Level 2) -> FRAME_ALLOCATOR (Level 0): share_memory
- PAGE_TABLE (Level 1) -> PT_FRAME_ALLOCATOR (Level 0): page table allocation
- Page fault handler -> FRAME_ALLOCATOR (Level 0): demand paging

The demand-paging acquisition is NOT nested: the handler enters
`allocate_frame()` holding nothing (P3), and the guard drops before
`map_page_current_cr3` runs (interrupts.rs:777-796) — the acquisitions are
sequential. The old residual row ("RISK: if interrupted while held") described
the try_lock era; under the spin semantics it is decided: a user-mode fault
cannot interrupt THIS CPU's FRAME_ALLOCATOR holder (P1 — the holder is kernel
code, and a user fault means the interrupted context was user mode), and a
cross-CPU holder releases in bounded time (P2). Verified: `PageFaultLocking.tla`
green — no deadlock, every firing terminates.

FRAME_ALLOCATOR never calls back into any other module, so no cycles exist.
This invariant must be preserved.

## Nesting Map (observed in code)

```
ipc::send()           : IPC -> SCHEDULER
ipc::share_memory()   : IPC -> FRAME_ALLOCATOR
paging::map_page()    : PAGE_TABLE -> PT_FRAME_ALLOCATOR
paging::clone_pt()    : PAGE_TABLE -> PT_FRAME_ALLOCATOR
demand_page()         : [interrupt] SCHED -> VMA -> FRAME -> PT_FRAME -> VMA
                        (five SEQUENTIAL leaf acquisitions, each entered
                        holding nothing; map_page_current_cr3 takes NO
                        PAGE_TABLE mutex — it walks the active CR3,
                        paging.rs:717; PT_FRAME is acquired inside map_to
                        via CatalystFrameAllocator, 0+ times)
sys_call()            : SCHEDULER (release) -> IPC (sequential, not nested)
```

## PlusCal Specs

- `SchedulerIPC_LockOrder.tla` — verifies IPC+SCHEDULER lock ordering (OPP-1, OPP-2)
- `PreemptionRace.tla` — verifies preemption window atomicity (OPP-3)
- `PageFaultLocking.tla` — verifies interrupt-context lock safety for the
  SYNTHOS-078 spin path (issue #9): deadlock-free and every firing terminates
  under P1+P2+P3+fair-spin; the `Unguarded` negative cfg witnesses the hazard
  P1 excludes, and the `DebugLog` cfg is the issue #10 fix's flip witness
  (pre-fix: `NoFrozenHolderSpin` violated at the pre-gate diagnostic; now
  green — the diagnostic is a lock-free per-CPU read)

### SYNTHOS-068 Concurrency Model Checking (formal/pluscal/)

- `SchedulerTimer.tla` — scheduler+timer tick conservation, mutual exclusion, quantum bounds
- `IPC.tla` — IPC message integrity, capability revocation consistency, receive_or_block atomicity
- `PageTable.tla` — TLB shootdown + frame reuse safety, per-CPU IPI flush, deadlock freedom

## Runtime Lock Ordering Enforcement

`catalyst/src/lock_order.rs` provides `TrackedMutex<T>`, a `spin::Mutex` wrapper that
instruments lock acquire/release with ordering checks (debug-log feature only).

- 17 individual `LockId` variants (not 3 coarse levels)
- Per-CPU held-lock stack (depth 4)
- Detects: level violations, leaf-leaf nesting, double acquire
- Trace integration: lock events recorded to trace channel when trace-log is enabled
- Validation: `tools/trace-validate/validate-locks.py` parses serial trace output

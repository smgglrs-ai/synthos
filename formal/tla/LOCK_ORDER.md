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

Locks accessed from interrupt context must use `try_lock()` to avoid
self-deadlock on the interrupted CPU.

| Lock | Interrupt context | Method | Safe? |
|------|-------------------|--------|-------|
| SCHEDULER | timer_interrupt, page_fault | try_lock (both) | Safe (OPP-4 fixed) |
| VMA_TABLE | page_fault | try_lock | Safe |
| FRAME_ALLOCATOR | page_fault (demand paging) | lock | RISK: if interrupted while held |
| APIC_VIRT_ADDR | all interrupt EOI | lock | Safe (short critical section) |
| KEYBOARD_STATE | keyboard interrupt | lock | Safe (only accessed from this interrupt) |

## Fixed Risks

### OPP-4: Page fault SCHEDULER access (FIXED)

Previously `interrupts.rs:370` called `scheduler::current()` using `lock()`.
Fixed: now calls `scheduler::try_current()` using `try_lock()`. If the lock
is contended, the page fault handler skips demand paging — the process will
fault again after the lock holder releases.

### OPP-2: Timer try_lock tick skipping (FIXED)

Previously, skipped timer ticks were lost entirely, allowing unbounded quantum
over-extension under lock contention. Fixed: per-CPU `PENDING_TICKS` atomic
counter tracks skipped ticks. On next successful lock acquisition, all
accumulated ticks are applied at once.

### OPP-5: FRAME_ALLOCATOR as convergence point

Multiple paths acquire FRAME_ALLOCATOR while holding another lock:
- IPC (Level 2) -> FRAME_ALLOCATOR (Level 0): share_memory
- PAGE_TABLE (Level 1) -> PT_FRAME_ALLOCATOR (Level 0): page table allocation
- Page fault handler -> FRAME_ALLOCATOR (Level 0): demand paging

FRAME_ALLOCATOR never calls back into any other module, so no cycles exist.
This invariant must be preserved.

## Nesting Map (observed in code)

```
ipc::send()           : IPC -> SCHEDULER
ipc::share_memory()   : IPC -> FRAME_ALLOCATOR
paging::map_page()    : PAGE_TABLE -> PT_FRAME_ALLOCATOR
paging::clone_pt()    : PAGE_TABLE -> PT_FRAME_ALLOCATOR
demand_page()         : [interrupt] -> FRAME_ALLOCATOR -> PAGE_TABLE (via map_page_current_cr3)
sys_call()            : SCHEDULER (release) -> IPC (sequential, not nested)
```

## PlusCal Specs

- `SchedulerIPC_LockOrder.tla` — verifies IPC+SCHEDULER lock ordering (OPP-1, OPP-2)
- `PreemptionRace.tla` — verifies preemption window atomicity (OPP-3)
- `PageFaultLocking.tla` — verifies interrupt-context lock safety (OPP-4, OPP-5)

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

+++
title = "TLA+ Specifications"
weight = 10
+++

SynthOS uses [TLA+](https://lamport.azurewebsites.net/tla/tla.html) for protocol-level model checking. Each specification models a kernel subsystem as a state machine and defines invariants (safety properties) and liveness properties that TLC exhaustively checks across all reachable states.

There are over 50 TLA+ specification files defining 115+ properties across the verified subsystems.

## Specifications by Subsystem

### Scheduler

| Specification | Key Properties | Description |
|---|---|---|
| `Scheduler.tla` | TypeOK, ReadyQueueConsistency, NoStarvation | Round-robin scheduler with ready queue, preemption, and fairness |
| `Scheduler_Interrupt_Atomicity.tla` | AtomicityInvariant, StateConsistency | Proves context switch and interrupt handling are atomic with respect to scheduler state |
| `SchedulerIPC_LockOrder.tla` | NoDeadlock, LockOrderInvariant | Verifies lock acquisition order between scheduler and IPC prevents deadlock |
| `PreemptionRace.tla` | NoLostWakeup, PreemptionSafety | Models race conditions between timer preemption and voluntary yield |
| `WaitEvents.tla` | WaitCorrectness, EventDelivery | Models process wait/wake semantics for event-driven blocking |

### IPC and Communication

| Specification | Key Properties | Description |
|---|---|---|
| `IPCProtocol.tla` | MessageDelivery, QueueBounded, NoMessageLoss | Core asynchronous message-passing protocol with bounded queues |
| `IPCScheduler.tla` | UnblockOnSend, BlockOnEmptyReceive | Cross-subsystem interaction between IPC and scheduler state transitions |
| `SyncIPC.tla` | CallReplyPtrSaved, NoReplyWithoutRequest, NoSelfCall | Synchronous CALL/REPLY round-trip protocol with 6 invariants |
| `IPC_Memory_Safety.tla` | NoPermissionEscalation, MemoryIsolation, SharedMemoryRequiresCapability | Memory capability safety during IPC operations; verified with 46M states |
| `ConsoleProtocol.tla` | MessageOrdering, TypeSafety | Structured console IPC command protocol (typed commands, not VT100) |
| `ConsoleRouting.tla` | RoutingCorrectness, DualOutput | Per-PID console routing with serial fallback |

### Memory Management

| Specification | Key Properties | Description |
|---|---|---|
| `PageFrameAllocator.tla` | NoDoubleAllocation, CountInvariant, ExhaustionSafety | Bitmap frame allocator: conservation, bounded allocation, exhaustion handling |
| `ContiguousAllocator.tla` | ContiguousReturnsContiguous, NoOverlap | Extension for contiguous multi-frame allocation |
| `DualPoolAllocator.tla` | CrossPoolConservation, ClassIsolation | Dual-pool (kernel + user) allocation with cross-pool conservation |
| `TypedPool.tla` | Conservation, HandleValidity, PhaseSpace, FrameConservation | Cross-disciplinary typed pool allocator with Noether conservation and apoptotic destroy |
| `Memory_Paging_Safety.tla` | PageTableIsolation, MappingConsistency | Virtual memory paging safety at the page table level |
| `PageTable.tla` | EntryConsistency, FlagCorrectness | Page table entry structure and flag manipulation |
| `PageTableIsolation.tla` | CrossProcessIsolation, KernelMappingIntegrity | Per-process page table isolation and kernel mapping protection |
| `PageFaultLocking.tla` | TypeOK, HoldersConsistent, UserModeHoldsNoLocks, PfAcquiresLockFree, NoFrozenHolderSpin, PFTerminates | SYNTHOS-078 page-fault spin safety: the from_user gate (P1), leaf sections (P2), and handler-holds-nothing (P3) premises, checked against the freeze semantics; the `Unguarded` negative cfg witnesses P1, and the `DebugLog` cfg is the issue #10 fix's flip witness (the pre-gate debug diagnostic is a lock-free per-CPU read — the cfg ran red pre-fix, green post-fix) |
| `SharedMemory.tla` | RegionConservation, RefcountNonNeg, DestroyRequiresZeroRefcount, HandleMonotonicity | Shared memory regions with reference counting and capability-based access |

### Security and Capabilities

| Specification | Key Properties | Description |
|---|---|---|
| `MemoryCapability.tla` | NoEscalation, OwnershipConsistency | Memory capability derivation and permission subsetting |
| `ManifestEnforcement.tla` | EnforcementCompleteness, NoBypass | Intent manifest enforcement at IPC and capability boundaries |
| `ManifestEnforcementDefs.tla` | (definitions module) | Shared definitions for manifest enforcement specifications |
| `PolicyServer.tla` | PolicyConsistency, DecisionDeterminism | User-space policy server for dynamic access control decisions |
| `SessionLifecycle.tla` | SessionIsolation, LoginLogoutCorrectness | Capability-based session lifecycle (no UNIX uid/gid) |
| `ServiceRegistry.tla` | RegistrationUniqueness, LookupCorrectness | Named service registration and lookup for IPC endpoint discovery |
| `NetControlPlane.tla` | AppliedOnlyByPolicy, AppliedPolicyWasRegistered, AppliedFromMember, FibBounded, Fib6Bounded, FibPartitioned, VrfSliceBounded, NaptBounded, VlanBounded | Router configuration authority: kernel-attested policy PID, session-gated forwarding, post-exit denial, per-VRF FIB partition, bounded IPv6/NAPT/VLAN tables |

### Live Patching and Real Time

| Specification | Key Properties | Description |
|---|---|---|
| `CellRotation.tla` | TypeOK, OneCellPerCoreSet, BootRequiresAck, RollbackRequiresGate, NoGuaranteeAcrossStall, DeadlinesSurviveRotation | Cell-rotation restart protocol: quiesce-ack gate, state reset, re-SIPI, channel drain, stability gate + rollback; the bounded-stall dimension (SYNTHOS-086 (e)): no RT deadline guarantee outstanding on the window's host CPU, no miss under an outstanding guarantee — negative controls: `AckGate = FALSE` (boot races the quiesce), `StallGate = FALSE` (the stall races an outstanding guarantee) |
| `MonomerUpgrade.tla` | InFlightQueued, NoDanglingClients, ExactlyOnceService, SlotSoundness | Supervised monomer reincarnation: capability re-issue and exactly-once IPC across a version boundary (negative control: `Linger = FALSE`) |
| `RTScheduler.tla` | NoHonestMiss (temporal), DemotionVacuity | Uniprocessor EDF with utilization admission and WCET-overrun demotion — the per-CPU theorem (unchanged by 088's partitioning; the composition note is in its header). SYNTHOS-083 adds per-class speed (`EffWcet = ceil(W * SpeedNum/SpeedDen)`): the base 1/1-speed configs are unchanged regressions; `RTScheduler-hetero.cfg` checks the 0.5x-class instance with an order-independent admission-rejection witness |

### Boot and Initialization


| Specification | Key Properties | Description |
|---|---|---|
| `Bootloader.tla` | BootServicesRequired, PageTablesBeforeJump, EntryPointBeforeJump | UEFI boot sequence: firmware to kernel handoff with page table setup |
| `SpawnLifecycle.tla` | SpawnCorrectness, ResourceCleanup | Process spawn and teardown lifecycle |
| `SMPStartup.tla` | APStartupSafety, BSPHandoff | Symmetric multiprocessing startup protocol |

### Interrupts and I/O

| Specification | Key Properties | Description |
|---|---|---|
| `InterruptHandling.tla` | HandlerSafety, NoNestedInterrupts | Interrupt dispatch and handler registration |
| `IrqForwarding.tla` | ForwardingCorrectness, AckOrdering | IRQ forwarding from kernel to user-space drivers |
| `SyscallRegisterSave.tla` | RegisterPreservation, CallerSaved | Syscall entry/exit register save and restore correctness |
| `SyscallSemantics.tla` | DispatchCorrectness, ReturnValueConsistency | Syscall dispatch semantics across the 16-syscall interface |
| `TLBShootdown.tla` | ShootdownCompleteness, NoStaleEntries | TLB invalidation protocol for multi-core page table updates |

### Storage and Tracing

| Specification | Key Properties | Description |
|---|---|---|
| `RAMFilesystem.tla` | FileConsistency, HandleUniqueness | In-memory filesystem with file descriptor lifecycle |
| `MetadataLog.tla` | LogOrdering, Durability | Append-only metadata log for storage operations |
| `TraceChannel.tla` | NoDataLoss, BoundedBuffer | Runtime trace channel with zero-overhead-when-off design |

### Display and GPU

| Specification | Key Properties | Description |
|---|---|---|
| `DisplayProtocol.tla` | SurfaceLifecycleValid, BufferOwnershipExclusive, CompositorBufferRelease | Surface lifecycle, buffer ownership (client XOR compositor), z-order, damage accumulation, FRAME_DONE release |
| `InputRouting.tla` | SingleFocus, EventDelivery, NoFocusDeadlock | Input event delivery to focused surface, focus change protocol |
| `VirtioGPU.tla` | DescriptorChainWellFormed, ResourceLifecycleValid, GrantBeforeMap, TransferBeforeFlush | Virtqueue descriptor chaining (VRING_DESC_F_NEXT), GPU resource lifecycle, compositor-GPU capability grant protocol, TRANSFER/FLUSH ordering |

## Running TLC

To verify a specification, run TLC with the corresponding `.cfg` configuration file:

```bash
tlc -workers 4 formal/tla/Scheduler.tla -config formal/tla/Scheduler.cfg
```

Most specifications complete in under a second. The largest specification, `IPC_Memory_Safety.tla`, explores 46 million states and takes approximately 37 minutes with 4 workers.

All TLA+ specifications are checked automatically in CI on every commit via the `verification.yml` GitHub Actions workflow.

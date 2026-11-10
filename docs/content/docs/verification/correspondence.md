+++
title = "Spec-to-Code Correspondence"
weight = 30
+++

Having TLA+ specifications and Kani harnesses is necessary but not sufficient for verified correctness. Specifications can be accurate models of the wrong system, and code-level proofs can verify properties that do not match the protocol-level invariants. Correspondence bridges this gap: it establishes that every TLA+ property has a corresponding Kani harness verifying the same property in Rust, and that the Rust implementation refines the TLA+ specification.

SynthOS achieves 100% correspondence: every TLA+ property has a Kani verification harness verifying the same property in Rust (many properties map to several harnesses that verify different aspects of the same invariant). The current inventory is in `formal/refinement/harness-mapping-intelligent-v2.yaml`; the newest protocol mapping is `formal/refinement/net-control-refinement.md`.

## The Correspondence System

The correspondence system has three components:

1. **Contract registry** (`formal/contracts/registry.yaml`) -- defines assume-guarantee chains between allocator layers
2. **Harness mapping** (`formal/refinement/harness-mapping-intelligent-v2.yaml`) -- maps every TLA+ property to its Kani harnesses with confidence scores
3. **Refinement mappings** (`formal/refinement/*.md`) -- detailed state and action correspondence between TLA+ variables and Rust types

### Contract Registry

The contract registry in `formal/contracts/registry.yaml` organizes verified components into layers with explicit assume-guarantee relationships. Each contract specifies what the layer guarantees (with references to the Kani proof and TLA+ invariant) and what it assumes about the layer below.

```yaml
contracts:
  - name: frame-allocator
    layer: 0
    source: catalyst-verified/src/allocator.rs
    tla_spec: formal/tla/PageFrameAllocator.tla
    assumes: []
    guarantees:
      - property: no_double_allocation
        proof: verify_no_double_allocation_bounded
        description: Two allocs never return the same frame
      - property: alloc_bounded
        proof: verify_allocator_alloc_bounded
        description: Returned frame number < num_frames
```

The layered structure enables compositional verification:

| Layer | Contract | Assumes | Kani Proofs | TLA+ Invariants |
|---|---|---|---|---|
| 0 | frame-allocator | (none -- ground truth) | 19 | PageFrameAllocator |
| 0.5 | size-class-allocator | frame-allocator | 10 | -- |
| 1 | typed-pool | frame-allocator | 12 | TypedPool (8 invariants) |
| 2 | compartment | typed-pool | 6 | -- |
| 3 | fd-table, vma-table, io-capabilities, mem-capabilities, ipc-process-table, scheduler-process-table | typed-pool, frame-allocator | boot tests | -- |
| 3.5 | sync-ipc | ipc-process-table, scheduler-process-table | -- | SyncIPC (7 invariants) |
| 4 | shared-memory | frame-allocator, mem-capabilities | 10 | SharedMemory (7 invariants) |

By induction: if each layer satisfies its contract assuming the layer below satisfies its contract, and layer 0 is proven outright, then the full system satisfies the top-level properties.

### Harness Mapping

The file `formal/refinement/harness-mapping-intelligent-v2.yaml` maps every TLA+ property to one or more Kani harnesses. Each mapping includes a confidence score indicating the strength of the semantic match:

```yaml
- TLA_Spec: TypedPool.tla
  TLA_Property: Conservation
  Property_Type: invariant
  Coverage: complete
  Kani_Harnesses:
    - path: catalyst-verified/src/typed_pool.rs
      name: verify_conservation_after_alloc
      confidence: 0.95
    - path: catalyst-verified/src/typed_pool.rs
      name: verify_conservation_after_free
      confidence: 0.95
```

A confidence of 0.95 indicates a direct semantic match between the TLA+ invariant and the Kani harness. Lower scores (0.50-0.80) indicate harnesses that verify related but not identical properties.

### Refinement Mappings

The `formal/refinement/` directory contains detailed refinement mapping documents for cross-subsystem interactions:

| Document | Specification | Implementation | Focus |
|---|---|---|---|
| `ipc-memory-refinement.md` | `IPC_Memory_Safety.tla` | `catalyst/src/ipc.rs` | Memory capability safety during IPC, state correspondence for message queues and capabilities |
| `scheduler-ipc-refinement.md` | `Scheduler.tla` + `IPCProtocol.tla` | `catalyst/src/scheduler.rs` + `catalyst/src/ipc.rs` | Cross-subsystem state transitions, block/unblock semantics |
| `typed-pool-refinement.md` | `TypedPool.tla` | `catalyst-verified/src/typed_pool.rs` | Conservation invariants, phase space restrictions |
| `contiguous-allocator-refinement.md` | `ContiguousAllocator.tla` | `catalyst-verified/src/allocator.rs` | Contiguous allocation correctness |
| `paging-refinement.md` | `Memory_Paging_Safety.tla` | `catalyst/src/paging.rs` | Page table isolation properties |
| `syscall-refinement.md` | `SyscallSemantics.tla` | `catalyst/src/syscall/handler.rs` | Syscall dispatch and register preservation |
| `ram-filesystem-refinement.md` | `RAMFilesystem.tla` | `catalyst/src/ramfs.rs` | File descriptor lifecycle |
| `net-control-refinement.md` | `NetControlPlane.tla` | `monomers/policy-server`, `monomers/net-driver`, `libsynthos/src/policy.rs`, `libdatapath/src/config.rs` | Router configuration authority: kernel-attested policy PID, session-gated forwarding, bounded table mutation |

Each refinement mapping document follows a standard structure:

1. **State correspondence** -- maps each TLA+ variable to its Rust type and location
2. **Action mapping** -- maps each TLA+ action to its Rust function
3. **Invariant verification strategy** -- lists which Kani harnesses verify which TLA+ invariants
4. **Gap analysis** -- documents where the implementation diverges from the specification, with severity ratings and remediation plans

## Why Correspondence Matters

Without correspondence, two failure modes are possible:

**Spec-code divergence**: the TLA+ specification models one protocol, but the Rust code implements a different one. Both can be independently "correct" while the system as a whole is wrong. Refinement mappings prevent this by requiring an explicit mapping from every TLA+ state variable to a Rust type, and from every TLA+ action to a Rust function.

**Property mismatch**: a Kani harness might verify a property that sounds similar to a TLA+ invariant but is subtly different. The harness mapping with confidence scores makes these matches explicit and auditable. A harness with confidence 0.50 signals that the correspondence is weak and deserves closer inspection.

The refinement mapping process has already found real bugs. The scheduler-IPC refinement mapping discovered that `IpcSystem::send()` incorrectly set a blocked receiver's state to `Running` instead of `Runnable`, violating the TLA+ property `MessageArrivalUnblocksReceiver`. This bug would have been invisible to either TLA+ or Kani alone -- it required comparing the two.

## Verification in CI

All 1057 Kani harnesses and 105 TLA+ properties are checked on every commit via the `verification.yml` GitHub Actions workflow. A failure in any harness or property blocks the merge.

The correspondence itself is verified by checking that `harness-mapping-intelligent-v2.yaml` reports 100% coverage -- no TLA+ property may lack a corresponding Kani harness.

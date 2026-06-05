# SynthOS Formal Verification Strategy

**Status:** Strategic Roadmap
**Date:** November 21, 2025
**Context:** Post-Phase 3 Verification Review

## 1. Executive Summary

The initial formal verification phase for SynthOS successfully validated the *design* of critical components (Scheduler, Memory Capabilities, Page Tables) using TLA+, and the *memory safety* of implementation details using Kani.

However, a gap remains: **the specifications are disconnected from the implementation.** Code changes do not automatically trigger spec re-verification, and spec invariants are not automatically enforced on the code.

This document outlines the strategy to bridge this gap, moving from "Design Validation" to "Model-Based Testing" and "Continuous Verification."

---

## 2. Current Status & Lessons Learned

### Successes
*   **Design Soundness:** TLA+ specifications proved that the core protocols (Capability Delegation, Round-Robin Scheduling) are mathematically sound. The `MemoryCapability` spec withstood exploration of 1.9 billion states without violations.
*   **Code Safety:** Kani harnesses successfully verified low-level properties (bitwise operations, boundary conditions) that are prone to off-by-one errors.
*   **Bug Detection:** The verification process identified real bugs (e.g., the `WRITABLE` flag implicitly granting `EXECUTE` permission on x86).

### Limitations (The "Gap")
*   **Drift:** TLA+ specs and Rust code exist in parallel. It is possible to modify the Rust code to violate the spec without any automated tool detecting it.
*   **Hardware Assumptions:** TLA+ models rely on axioms about hardware behavior. If these axioms are incorrect (e.g., how the CPU handles page table flags), the proof is valid but irrelevant.
*   **CI Strategy:** Unbounded model checking (TLC) can be time-consuming, but is acceptable within a tiered CI strategy (e.g., fast checks on PRs, longer runs nightly/weekly). It is not "impractical."
*   **Interaction Blindness:** Components were verified in isolation. Complex bugs often arise from the interaction of subsystems (e.g., Scheduler interrupting an IPC call).

---

## 3. Strategic Improvements

To address these limitations, we are shifting our formal methods approach to the following four pillars.

### Pillar 1: Model-Based Testing (The "Missing Link")
**Goal:** Turn the TLA+ spec into an executable "oracle" for the Rust code.

**Workflow:**
1.  **Trace Generation:** Use TLC to generate execution traces (sequences of states) from the TLA+ specs. These traces represent valid "happy paths" and complex edge cases (e.g., deep capability delegation chains).
2.  **Trace Export:** Export these traces to a machine-readable format (JSON).
3.  **Replay Harness:** Create Rust test harnesses that ingest these JSON traces.
4.  **Verification:** The harness executes the steps defined in the trace against the actual kernel components and asserts that the kernel state matches the model state at every step.

**ROI:** High. Guarantees that the code implements the verified design.

### Pillar 2: Symbolic Model Checking (Apalache)
**Goal:** Make formal verification fast enough for CI.

**Approach:**
*   Transition specific specs from the explicit-state model checker (`TLC`) to the symbolic model checker (**Apalache**).
*   Apalache translates TLA+ to SMT (Satisfiability Modulo Theories), similar to Kani.
*   It handles large data ranges efficiently without enumeration.

**ROI:** Medium. Enables "Continuous Verification" but requires rewriting some specs to be "SMT-friendly."

### Pillar 3: Hardware Assumption Validation
**Goal:** Validate the axioms used in formal proofs.

**Approach:**
*   Extract every hardware assumption from the TLA+ specs (e.g., "A TLB flush is required after page table updates," "Bit 1 controls Write access").
*   Create a suite of bare-metal tests (QEMU/Runner) that explicitly attempt to violate these assumptions.
*   If a test fails (i.e., the hardware behaves differently than assumed), the spec must be updated.

**ROI:** High. Ensures our proofs are grounded in reality.

### Pillar 4: Spec Composition

**Current Status:**
*   **IPC + Memory:** Verified in `IPC_Memory_Safety.tla`. Proves shared memory
    IPC maintains isolation and prevents permission escalation.
*   **Scheduler + Interrupts:** Verified in `Scheduler_Interrupt_Atomicity.tla`.
    Proves timer interrupts don't corrupt scheduler state.
*   **Memory + Paging:** Verified in `Memory_Paging_Safety.tla`. Proves page
    table flags respect capability permissions across 3.4B state transitions.
    This is the largest cross-subsystem proof (55.3M distinct states).

**Phase 21 Addition (June 2026):**
*   **Contract Registry:** `formal/contracts/registry.yaml` formalizes assume-guarantee
    chains across 4 allocator layers (frame allocator → typed pool → compartment → subsystems).
    37 proven properties with explicit dependency tracking. This realizes the compositional
    verification goal of Pillar 4 for the memory management stack.
*   **TypedPool spec:** `TypedPool.tla` verified 8 invariants across 13,089 states. Conservation,
    phase-space restriction, and frame conservation proven across all reachable states.

**Remaining Gap:**
*   **Scheduler + IPC:** Verify IPC blocking correctly integrates with scheduler.
    *   *Property:* "A process blocked on `IPC.Receive` is eventually marked `Runnable` by the Scheduler when `IPC.Send` occurs."
    *   *Deadlock Risk:* A race condition where the wakeup signal is lost because the receiver wasn't fully `Blocked` yet.

**Approach:**
*   Create `Scheduler_IPC.tla` importing both modules.
*   Link `IPC.Receive` (empty queue) → `Scheduler.Block`.
*   Link `IPC.Send` → `Scheduler.Unblock`.

**ROI:** High value for reliability.

---

## 4. Roadmap & Priorities

### Phase 1: Close the Gap (Immediate - Weeks 1-3) ⭐

**1A. Apalache Migration (Week 1 PoC)**
**Priority:** HIGHEST - Addresses "toy system" limitation
**Rationale:** We're only verifying N=2 systems, need N=10+ for production confidence

**Scope:** Migrate `IPC_Memory_Safety.tla` from TLC to Apalache symbolic model checker

**Hypothesis:**
- TLC baseline: 2 caps, 4 addresses, 35 min (explicit-state enumeration)
- Apalache target: 10 caps, 10 addresses, 10-30 min (symbolic reasoning)
- Coverage: Proves safety for ALL N (not just N=2)

**Execution Plan:** See `formal/apalache/migration-plan.md` for detailed Week 1 timeline

**Success Criteria:**
- Minimum: Verify 4 processes, 10 caps in ≤ 35 min
- Good: Same in ≤ 20 min + liveness properties
- Exceptional: Find new bugs OR 10+ processes < 30 min

**Deliverables:**
- `formal/apalache/IPC_Memory_Safety_Symbolic.tla` (type-annotated spec)
- `formal/proofs/apalache-evaluation.md` (TLC vs Apalache comparison)
- Decision: Adopt Apalache OR keep TLC (both outcomes valuable)

**Effort:** 1 week (Days 1-7)
**ROI:** CRITICAL - validates that our proofs scale beyond toy systems

---

**1B. Refinement Mapping: IPC + Memory**
**Priority:** HIGH (parallel with 1A)
**Rationale:** We have concrete finding (revocation race) with clear implementation requirement

**Scope:** Prove `catalyst/src/ipc.rs` refines `IPC_Memory_Safety.tla`

**Approach:**
1. **State Correspondence:**
   ```
   TLA+ Variable         ↔  Rust Variable
   ────────────────────────────────────────────
   messageQueues[p]      ↔  IPC_SYSTEM.queues[p]
   capabilities          ↔  CAPABILITY_SYSTEM.caps
   revoked               ↔  CAPABILITY_SYSTEM.revoked
   next_cap_id           ↔  CAPABILITY_SYSTEM.next_id
   ```

2. **Action Mapping:**
   ```
   TLA+ Action                    ↔  Rust Function
   ──────────────────────────────────────────────────────────
   SendValue(sender, receiver, v) ↔  ipc::send_message(sender, receiver, Message::Value(v))
   SendSharedMemory(...)          ↔  ipc::send_shared_memory(...)
   Receive(p)                     ↔  ipc::receive_message(p)
   RevokeMemoryCapability(cap)    ↔  capability::revoke(cap)
   ```

3. **Invariant Preservation (Kani Proofs):**
   ```rust
   // Prove: SharedMemoryRequiresCapability
   #[kani::proof]
   fn verify_receive_validates_capability() {
       let msg: Message = kani::any();
       kani::assume(msg is SharedMemory);

       let result = receive_message();

       // MUST validate capability (required by TLA+ spec)
       assert!(
           result.is_err_and(|e| e == CapabilityRevoked) ||
           result.is_ok_and(|_| capability_is_valid(msg.cap_id))
       );
   }
   ```

**Deliverable:**
- `formal/refinement/ipc-memory-refinement.md` (proof document)
- 3-5 new Kani harnesses verifying critical properties
- Traceability matrix (TLA+ invariants → Rust checks)

**Effort:** 2-3 weeks
**ROI:** Highest - directly addresses spec-code drift

---

**1C. Hardware Assumption Validation Suite**
**Priority:** HIGH (parallel with 1A and 1B)

**Scope:** Validate all hardware assumptions from 3 cross-subsystem proofs

**Deliverable:**
```
catalyst/tests/hardware_assumptions/
├── page_table_flags.rs       (WRITABLE, NO_EXECUTE semantics)
├── tlb_coherence.rs           (TLB flush requirements)
├── interrupt_masking.rs       (CLI/STI behavior)
├── timer_regularity.rs        (PIT interrupt intervals)
└── memory_isolation.rs        (Page table isolation enforcement)
```

**Effort:** 1 week
**ROI:** Critical - validates proof foundations

---

### Phase 2: Expand Coverage (Short Term - Weeks 4-6)

**2A. Kani Harnesses for Unsafe Paging**
**Current:** 85 harnesses
**Target:** 100+ harnesses
**Gap:** ~200 unsafe blocks in catalyst

**Priority Targets:**
1. `catalyst/src/paging.rs` - Page table manipulation (uses verified `flags_to_permissions`)
2. `catalyst/src/interrupts/idt.rs` - IDT writes
3. `catalyst/src/memory.rs` - Memory region operations

**Example New Harness:**
```rust
#[cfg(kani)]
#[kani::proof]
fn verify_map_page_enforces_capability_coverage() {
    let vpage: VirtAddr = kani::any();
    let frame: PhysFrame = kani::any();
    let cap: MemoryCapability = kani::any();

    kani::assume(cap.is_valid());

    let result = map_page_with_capability(vpage, frame, ..., &cap, ...);

    // Property: If capability doesn't cover frame, mapping MUST fail
    if !cap.covers_frame(frame) {
        assert!(result.is_err());
    }
}
```

**Deliverable:** +15-20 new harnesses
**Effort:** 1 week
**ROI:** High - memory safety critical

---

**2B. Fourth Cross-Subsystem Proof: Scheduler + IPC**
**Priority:** MEDIUM

STRATEGY.md correctly identifies this gap. The proposed approach is sound:

```tla
EXTENDS Scheduler, IPC_Memory_Safety

(* Link IPC blocking to Scheduler state *)
IPCBlockingUpdatesScheduler ==
    IPC!Receive(p) /\ messageQueues[p] = <<>> =>
        Scheduler!Block(p)'

(* Link IPC send to Scheduler wakeup *)
IPCSendUnblocksReceiver ==
    IPC!Send(sender, receiver, msg) /\ Scheduler!state[receiver] = "blocked" =>
        Scheduler!Unblock(receiver)'

(* Property: No lost wakeups *)
NoLostWakeups ==
    [](\A p : (state[p] = "blocked" /\ messageQueues[p] /\ = <<>>) =>
        <>(state[p] = "runnable"))
```

**Deliverable:** `Scheduler_IPC.tla` + proof documentation
**Effort:** 1-2 weeks
**ROI:** High - prevents IPC/scheduler deadlocks

---

**2C. Model-Based Testing (After Refinement)**
**Priority:** MEDIUM (do AFTER 1A)

**Why After Refinement:**
- Refinement mapping proves implementation matches spec
- Model-based testing adds regression detection
- TLC-generated traces validate end-to-end behavior

**Approach:**
1. Generate traces: `tlc Scheduler_Interrupt_Atomicity.tla -dump trace.json`
2. Create Rust harness:
   ```rust
   #[test]
   fn replay_scheduler_interrupt_trace() {
       let trace = load_tlc_trace("trace.json");
       let mut kernel = TestKernel::new();

       for step in trace.steps {
           kernel.execute_action(&step.action);
           assert_eq!(kernel.state(), step.expected_state);
       }
   }
   ```

**Deliverable:** `catalyst/tests/model_traces/` with TLC trace replay
**Effort:** 1 week
**ROI:** Medium - good for regression testing

---

### Phase 3: CI Integration (Medium Term - Weeks 7-9)

**3A. Tiered Verification Pipeline**

```yaml
# .github/workflows/formal-verification.yml

name: Formal Verification

on:
  pull_request:
    paths:
      - 'catalyst/**'
      - 'formal/**'

jobs:
  pr-checks:
    runs-on: ubuntu-latest
    timeout-minutes: 10
    steps:
      - name: Kani Harnesses
        run: ./run-kani.sh

      - name: Fast TLA+ Specs
        run: |
          tlc Scheduler_Interrupt_Atomicity.tla  # <1 sec

      - name: Hardware Assumption Tests
        run: cargo test --test hardware_assumptions

  nightly-verification:
    runs-on: ubuntu-latest
    timeout-minutes: 60
    if: github.event_name == 'schedule'
    steps:
      - name: Medium TLA+ Specs
        run: |
          tlc IPC_Memory_Safety.tla  # 35 min

  weekly-comprehensive:
    runs-on: ubuntu-latest
    timeout-minutes: 180
    if: github.event_name == 'schedule' && github.event.schedule == '0 0 * * 0'
    steps:
      - name: All Cross-Subsystem Proofs
        run: |
          tlc Memory_Paging_Safety.tla        # 1h 57min
          tlc Scheduler_IPC.tla               # TBD
```

**Deliverable:** GitHub Actions workflows
**Effort:** 3 days
**ROI:** High - prevents regressions

---

### Phase 4: Certification Prep (Long Term - Weeks 10+)

**4A. Traceability Matrix**
Map every TLA+ invariant to Rust implementation check:

| TLA+ Spec | Invariant | Rust Location | Verification Method |
|-----------|-----------|---------------|---------------------|
| IPC_Memory_Safety | SharedMemoryRequiresCapability | `ipc.rs:receive_message()` | Refinement proof + Kani harness `verify_receive_validates_capability` |
| Memory_Paging_Safety | FlagsRespectCapabilities | `paging.rs:map_page_with_capability()` | Refinement proof + Kani harness `verify_map_page_enforces_capability_coverage` |
| Scheduler_Interrupt_Atomicity | ProcessAccountability | `scheduler.rs:schedule()` | Kani harness `verify_no_lost_processes` |

**Deliverable:** `formal/traceability-matrix.md`
**Effort:** 1 week
**ROI:** Required for DO-178C / Common Criteria certification

---

**4B. Liveness Properties**
Currently safety invariants are verified, but liveness properties were commented out due to StateConstraint limitations.

**Properties to Verify:**
```tla
(* From Scheduler_Interrupt_Atomicity.tla *)
StarvationFreedomWithInterrupts ==
    \A p \in Process : [](state[p] = "runnable" => <>(state[p] = "running"))

(* From IPC_Memory_Safety.tla *)
MessagesEventuallyDelivered ==
    \A msg : <>(msg is delivered \/ msg is dropped)
```

**Approach:**
- Unbounded TLC checking (remove StateConstraint)
- Manual proofs with fairness assumptions
- Or: Theorem prover (Isabelle/HOL) for infinite-state properties

**Effort:** 2-3 weeks
**ROI:** Medium - completes verification picture



## 5. Obsolete Documents
*   `review.md`: Replaced by this strategy document.
*   `tla-review.md`: Replaced by this strategy document.

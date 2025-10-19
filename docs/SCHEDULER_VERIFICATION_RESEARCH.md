# Research: Formally Verified Process Schedulers for Microkernels

**Research Date:** October 14, 2025
**Focus:** State-of-the-art in formally verified schedulers for microkernel operating systems
**Target Application:** SynthOS Catalyst microkernel scheduler design

## Executive Summary

This document surveys current research and practice in formally verifying process schedulers for microkernel operating systems. Based on available literature and verified OS implementations (primarily seL4, CertiKOS, and xv6), we provide recommendations for SynthOS's scheduler verification strategy using TLA+.

### Key Findings

1. **Limited Recent Academic Work**: Scheduler verification remains a specialized field with few recent (2020-2025) publications focused specifically on scheduler correctness
2. **seL4 Leadership**: seL4 provides the most mature verified microkernel with Isabelle/HOL proofs, though scheduler fairness is not fully verified
3. **TLA+ Patterns**: Temporal logic specifications for fairness exist but require careful modeling of time and progress
4. **Practical Approach**: Simple round-robin with basic invariants is tractable; complex fairness properties remain challenging

---

## 1. Academic Research Landscape

### 1.1 Recent Publications (2020-2025)

**ThreadAbs: A template to build verified thread-local interfaces with software scheduler abstractions**
- **Authors:** Jieung Kim et al.
- **Venue:** Journal of Systems Architecture, 2024
- **Contribution:** Template-based approach for building verified thread-local scheduler interfaces
- **Verification Tool:** Not specified in abstract (likely Coq or Isabelle based on context)
- **Relevance:** Demonstrates continued interest in modular scheduler verification

**Citation:** Kim, J., et al. (2024). "ThreadAbs: A template to build verified thread-local interfaces with software scheduler abstractions." Journal of Systems Architecture.

### 1.2 Foundational Work

**CertiKOS: Certified Concurrent OS Kernel**
- **Year:** 2016 (OSDI)
- **Authors:** Ronghui Gu et al., Yale FLINT Group
- **Verification Approach:**
  - Compositional verification in Coq
  - Layered abstraction approach
  - Contextual refinement proofs
- **Scheduler Verification:**
  - Verified functional correctness of thread scheduler
  - Proved correctness under any context and thread interleaving
  - Fine-grained locking verification
  - **Not verified:** Explicit fairness properties (starvation-freedom, bounded waiting)
- **Scale:** 6,500 lines of C and x86 assembly
- **Key Innovation:** First proof of functional correctness for complete concurrent OS kernel

**Citation:** Gu, R., et al. (2016). "CertiKOS: An Extensible Architecture for Building Certified Concurrent OS Kernels." USENIX OSDI.

**seL4: Scheduling-Context Capabilities**
- **Year:** 2018 (EuroSys)
- **Authors:** Lyons, M. A., et al., Trustworthy Systems Group
- **Contribution:** Light-weight OS mechanism for managing time via scheduling contexts
- **Verification:**
  - Scheduling behavior verification in presence of interrupts (Andronick et al., 2016)
  - Uses Isabelle/HOL for formal proofs
  - Controlled Owicki-Gries concurrency reasoning
- **Properties Verified:**
  - Interrupt-aware scheduling behavior
  - Temporal isolation between scheduling contexts
  - Priority-based selection correctness
- **Fairness:** Not explicitly verified; focuses on temporal isolation and correctness

**Citations:**
- Lyons, M. A., et al. (2018). "Scheduling-context capabilities: A principled, light-weight OS mechanism for managing time." EuroSys.
- Andronick, J., et al. (2016). "Proof of OS scheduling behavior in the presence of interrupt-induced concurrency." Interactive Theorem Proving.

---

## 2. Verified Microkernel Implementations

### 2.1 seL4: The Gold Standard

**Architecture:**
- Priority-based preemptive scheduler
- Fixed-priority round-robin within priority levels
- Scheduling Context (SchedContext) objects for temporal management
- Support for sporadic and round-robin scheduling models

**Verified Properties:**
- **Functional Correctness:** Implementation refines abstract specification
- **Access Control:** Threads only execute with valid scheduling context
- **Temporal Isolation:** Scheduling contexts provide budget isolation
- **Interrupt Handling:** Correct behavior with interrupt-induced concurrency

**NOT Verified:**
- Starvation-freedom guarantees
- Bounded waiting times
- Fairness within priority classes
- Real-time schedulability properties

**Scheduling Algorithm (from kernel/thread.c analysis):**
```c
// Simplified conceptual model from seL4 source
chooseThread() {
    domain = current_domain;
    priority_bitmap = domain.ready_queue_bitmap;

    if (priority_bitmap != 0) {
        highest_priority = find_highest_bit(priority_bitmap);
        thread = dequeue_head(ready_queue[domain][highest_priority]);
        return thread;
    }

    return idle_thread;
}
```

**Key Insight:** seL4 verifies *correctness* (the right thread runs given the state) but not *fairness* (every thread eventually runs).

**References:**
- seL4 API Documentation: https://docs.sel4.systems/
- seL4 Verification Repository: https://github.com/seL4/l4v

### 2.2 CertiKOS

**Scheduler Verification Approach:**
- Verified at proper abstraction level using layered methodology
- Proved contextual refinement for scheduler functions
- Handles concurrent modifications to scheduler state
- Uses Coq for verification

**Verified Properties:**
- Functional correctness of scheduler implementation
- Safety under concurrent access
- Correctness of thread state transitions

**Limitations:**
- Fairness properties not explicitly proven
- Focus on correctness, not liveness

**Reference:** https://flint.cs.yale.edu/certikos/

### 2.3 xv6: Educational Round-Robin Implementation

**Algorithm (from kernel/proc.c):**
```c
void scheduler(void) {
    struct proc *p;
    struct cpu *c = mycpu();

    c->proc = 0;
    for(;;) {
        // Enable interrupts to avoid deadlock
        intr_on();

        // Iterate through all processes
        for(p = proc; p < &proc[NPROC]; p++) {
            acquire(&p->lock);
            if(p->state == RUNNABLE) {
                // Switch to process
                p->state = RUNNING;
                c->proc = p;
                swtch(&c->context, &p->context);

                // Process returned, continue iteration
                c->proc = 0;
            }
            release(&p->lock);
        }

        // No runnable process, wait for interrupt
        if(found == 0) {
            asm volatile("wfi");
        }
    }
}
```

**Fairness Properties (informal):**
- Every RUNNABLE process visited in array order
- Time quantum enforced by timer interrupt
- Deterministic iteration order provides fairness

**Not Verified:** xv6 is unverified but provides clean implementation patterns

**Reference:** https://github.com/mit-pdos/xv6-riscv

---

## 3. Formal Verification Approaches

### 3.1 TLA+ for Scheduler Verification

**Temporal Logic of Actions** (Leslie Lamport) is well-suited for specifying schedulers because:
- Native support for fairness properties (Weak Fairness, Strong Fairness)
- Temporal operators for liveness (Eventually, Always)
- Model checking with TLC for state space exploration

**Relevant TLA+ Example: EWD840 (Distributed Termination Detection)**

From the TLA+ Examples repository, this specification demonstrates:
- Process state modeling (active/inactive)
- Fairness constraints using `WF_vars`
- Liveness properties (eventual termination detection)

**Key Pattern from EWD840.tla:**
```tla
THEOREM Spec => []TypeOK /\ []Safety /\ Liveness

(* Weak Fairness: Action eventually taken if continuously enabled *)
WF_vars(action)

(* Liveness Property: Eventually termination is detected *)
Liveness == <>[](terminationDetected)
```

**Applicable to Schedulers:**
- Replace "termination detection" with "process execution"
- Model runnable processes as "enabled actions"
- Use fairness to ensure enabled processes eventually run

**Citation:** TLA+ Examples Repository - https://github.com/tlaplus/Examples

### 3.2 Isabelle/HOL (seL4 Approach)

**Verification Strategy:**
- Multiple refinement layers:
  1. Abstract specification (what should happen)
  2. Executable specification (Haskell model)
  3. C implementation
- Prove refinement between each layer
- Invariant preservation proofs

**Scheduler-Specific Techniques:**
- Model interrupt handling explicitly
- Use Owicki-Gries method for concurrency
- Prove determinism of scheduler decisions

**Limitations:**
- Highly labor-intensive (person-years of effort)
- Requires deep theorem-proving expertise
- Liveness properties difficult to express

### 3.3 Coq (CertiKOS Approach)

**Compositional Verification:**
- Break scheduler into verified layers
- Each layer abstracts implementation details
- Contextual refinement between layers

**Concurrency Handling:**
- Fine-grained locking verification
- Prove safety under arbitrary interleavings
- Use separation logic for resource reasoning

---

## 4. Fairness Properties and Verification Patterns

### 4.1 Common Fairness Invariants

Based on surveyed literature, these are standard fairness properties for schedulers:

#### 4.1.1 Starvation-Freedom
**Property:** Every runnable process eventually executes

**TLA+ Formulation:**
```tla
StarvationFreedom ==
    \A p \in Process :
        [](state[p] = "runnable" => <>ExecuteAction(p))
```

**English:** Always, if a process is runnable, it will eventually execute.

**Verification Challenge:** Requires liveness checking, not just safety

#### 4.1.2 Bounded Waiting
**Property:** No process waits indefinitely; maximum wait time is bounded

**TLA+ Formulation (informal):**
```tla
BoundedWaiting ==
    \A p \in Process :
        [](state[p] = "runnable" =>
            <>_<= MaxWaitTime ExecuteAction(p))
```

**Verification Challenge:** Requires real-time reasoning; TLA+ has limited native support

#### 4.1.3 Fair Scheduling (Equal Opportunity)
**Property:** Over time, each process receives approximately equal CPU time

**TLA+ Formulation (informal):**
```tla
FairCPUDistribution ==
    \A p1, p2 \in Process :
        LET execTime1 == /* count of p1 executions */
            execTime2 == /* count of p2 executions */
        IN
        <>[]( Abs(execTime1 - execTime2) <= Epsilon )
```

**Verification Challenge:** Requires quantitative reasoning about history

### 4.2 Fairness Operators in TLA+

**Weak Fairness (WF):**
```tla
WF_vars(Action) ==
    []<>ENABLED Action => []<>Action
```
**Meaning:** If Action is *continuously* enabled, it will eventually occur.

**Application to Schedulers:**
- Ensures scheduler loop doesn't skip checking runnable processes
- Guarantees progress if process stays runnable

**Strong Fairness (SF):**
```tla
SF_vars(Action) ==
    <>[]ENABLED Action => []<>Action
```
**Meaning:** If Action is *infinitely often* enabled, it will *infinitely often* occur.

**Application to Schedulers:**
- Ensures processes that become runnable repeatedly will execute
- Handles cases where process briefly becomes non-runnable

**Recommended for Simple Round-Robin:** Use `WF_vars` for scheduler selection action

---

## 5. Recommended TLA+ Specification for SynthOS Round-Robin Scheduler

Based on research findings and SynthOS requirements, here's a practical TLA+ specification approach:

### 5.1 Specification Structure

```tla
-------------------------------- MODULE Scheduler --------------------------------
EXTENDS Naturals, Sequences, FiniteSets, TLC

CONSTANTS
    Process,          \* Set of process IDs {p1, p2, p3, ...}
    MaxTimeQuantum    \* Time quantum for round-robin

VARIABLES
    state,            \* Process state: "runnable" | "running" | "blocked"
    current,          \* Currently running process (or null)
    ready_queue,      \* Sequence of runnable processes
    quantum_remaining \* Remaining time quantum for current process

vars == <<state, current, ready_queue, quantum_remaining>>

-----------------------------------------------------------------------------

(* Type Invariant *)
TypeOK ==
    /\ state \in [Process -> {"runnable", "running", "blocked"}]
    /\ current \in Process \cup {null}
    /\ ready_queue \in Seq(Process)
    /\ quantum_remaining \in 0..MaxTimeQuantum
    /\ current # null => state[current] = "running"

(* Safety: Only one process running at a time *)
MutualExclusion ==
    \A p1, p2 \in Process :
        (state[p1] = "running" /\ state[p2] = "running") => p1 = p2

(* Safety: Ready queue contains only runnable processes *)
ReadyQueueInvariant ==
    \A i \in DOMAIN ready_queue : state[ready_queue[i]] = "runnable"

(* Safety: Current process is running or null *)
CurrentInvariant ==
    current # null => state[current] = "running"

-----------------------------------------------------------------------------

(* Initial State *)
Init ==
    /\ state = [p \in Process |-> "runnable"]
    /\ current = null
    /\ ready_queue = SetToSeq(Process)  (* All processes initially runnable *)
    /\ quantum_remaining = 0

(* Schedule next process from ready queue *)
Schedule ==
    /\ current = null
    /\ ready_queue # <<>>
    /\ LET next_process == Head(ready_queue)
       IN
           /\ state' = [state EXCEPT ![next_process] = "running"]
           /\ current' = next_process
           /\ ready_queue' = Tail(ready_queue)
           /\ quantum_remaining' = MaxTimeQuantum

(* Current process yields (quantum expired) *)
Yield ==
    /\ current # null
    /\ quantum_remaining = 0
    /\ state' = [state EXCEPT ![current] = "runnable"]
    /\ ready_queue' = Append(ready_queue, current)
    /\ current' = null
    /\ UNCHANGED quantum_remaining

(* Time passes (decrement quantum) *)
Tick ==
    /\ current # null
    /\ quantum_remaining > 0
    /\ quantum_remaining' = quantum_remaining - 1
    /\ UNCHANGED <<state, current, ready_queue>>

(* Process blocks (system call, I/O, etc.) *)
Block(p) ==
    /\ state[p] = "running"
    /\ current = p
    /\ state' = [state EXCEPT ![p] = "blocked"]
    /\ current' = null
    /\ quantum_remaining' = 0
    /\ UNCHANGED ready_queue

(* Blocked process becomes runnable *)
Unblock(p) ==
    /\ state[p] = "blocked"
    /\ state' = [state EXCEPT ![p] = "runnable"]
    /\ ready_queue' = Append(ready_queue, p)
    /\ UNCHANGED <<current, quantum_remaining>>

-----------------------------------------------------------------------------

(* Next-state relation *)
Next ==
    \/ Schedule
    \/ Yield
    \/ Tick
    \/ \E p \in Process : Block(p)
    \/ \E p \in Process : Unblock(p)

(* Fairness: Scheduler actions must eventually occur *)
Fairness ==
    /\ WF_vars(Schedule)  \* Scheduling action is weakly fair
    /\ WF_vars(Yield)     \* Yielding action is weakly fair
    /\ WF_vars(Tick)      \* Time progression is weakly fair

(* Complete specification *)
Spec == Init /\ [][Next]_vars /\ Fairness

-----------------------------------------------------------------------------

(* LIVENESS PROPERTIES *)

(* Starvation-Freedom: Runnable processes eventually execute *)
StarvationFreedom ==
    \A p \in Process :
        [](state[p] = "runnable" => <>(state[p] = "running"))

(* Progress: System always makes progress if processes are runnable *)
Progress ==
    [](\E p \in Process : state[p] = "runnable") =>
        []<>(current # null)

(* Eventually all runnable processes get chance to run *)
EventualExecution ==
    \A p \in Process :
        state[p] = "runnable" ~> state[p] = "running"

-----------------------------------------------------------------------------

(* VERIFICATION *)

THEOREM Spec => []TypeOK
THEOREM Spec => []MutualExclusion
THEOREM Spec => []ReadyQueueInvariant
THEOREM Spec => []CurrentInvariant

(* Liveness theorems (require fairness assumptions) *)
THEOREM Spec => StarvationFreedom
THEOREM Spec => Progress

=============================================================================
```

### 5.2 Model Configuration (Scheduler.cfg)

```
CONSTANTS
    Process = {p1, p2, p3}
    MaxTimeQuantum = 5

SPECIFICATION Spec

INVARIANTS
    TypeOK
    MutualExclusion
    ReadyQueueInvariant
    CurrentInvariant

PROPERTIES
    StarvationFreedom
    Progress
    EventualExecution
```

### 5.3 Verification Strategy

**Phase 1: Safety Properties**
```bash
tlc Scheduler.tla -workers 4 -config Scheduler.cfg
```
- Verify TypeOK, MutualExclusion, ReadyQueueInvariant
- Should complete quickly (state space ~10^4 states)

**Phase 2: Liveness Properties**
```bash
tlc Scheduler.tla -workers 4 -config Scheduler.cfg -check liveness
```
- Verify StarvationFreedom and Progress
- Requires fairness constraints
- May need to limit state space (reduce Process count or MaxTimeQuantum)

**Phase 3: Refinement (Future)**
- Create abstract specification without quantum mechanics
- Prove round-robin implementation refines abstract spec

---

## 6. Key Fairness Properties for SynthOS

Based on research and SynthOS's deterministic execution goals:

### 6.1 Must Verify (Critical)

1. **MutualExclusion:** Only one process runs at a time
2. **TypeInvariant:** All state variables maintain correct types
3. **ReadyQueueCorrectness:** Queue contains only runnable processes
4. **StarvationFreedom:** Every runnable process eventually executes

### 6.2 Should Verify (Important)

5. **Progress:** System doesn't deadlock when processes are runnable
6. **QuantumEnforcement:** No process exceeds time quantum
7. **EventualExecution:** Process becoming runnable will run within bounded time

### 6.3 Nice to Verify (Determinism Goals)

8. **DeterministicScheduling:** Given same initial state, same execution order
9. **FairCPUDistribution:** Processes receive approximately equal CPU over time
10. **BoundedLatency:** Maximum time from runnable to running is bounded

---

## 7. Novel Approaches for SynthOS

### 7.1 Deterministic Scheduling for Reproducibility

**Challenge:** Traditional schedulers are non-deterministic due to timing variations

**Proposed Approach:**
- **Logical Time:** Replace wall-clock time with logical clock
- **Deterministic Quantum:** Fixed quantum measured in instructions, not time
- **Seeded Randomness:** If needed, use deterministic PRNG for tie-breaking

**TLA+ Modeling:**
```tla
(* Replace Tick with instruction count *)
Execute(p) ==
    /\ current = p
    /\ instruction_count' = instruction_count + 1
    /\ quantum_remaining' = quantum_remaining - 1
    /\ UNCHANGED <<state, ready_queue>>

(* Deterministic specification *)
DeterministicSpec ==
    \A execution1, execution2 \in Executions :
        (InitState(execution1) = InitState(execution2)) =>
            (FinalState(execution1) = FinalState(execution2))
```

**Benefits for SynthOS:**
- Reproducible bugs and testing
- Formal verification is easier with determinism
- Aligns with DETERMINISTIC_EXECUTION.md requirements

### 7.2 Separation of Mechanism and Policy

**Inspired by:** Exokernel and L4 philosophies

**Approach:**
- Verify scheduler *mechanism* (context switch, ready queue, dispatch)
- Leave scheduling *policy* to verified user-space monomer
- Catalyst only ensures mechanism correctness

**Verification Strategy:**
1. Verify mechanism invariants (TypeOK, MutualExclusion)
2. Prove mechanism provides required interface
3. Separately verify scheduling policy in user-space

**Benefits:**
- Smaller trusted computing base
- Policy flexibility without re-verification
- Clear separation of concerns

### 7.3 Integrated IPC and Scheduling

**Observation:** IPC and scheduling interact in complex ways

**Recommendation:**
- Combine IPC (from IPCProtocol.tla) and scheduler specifications
- Verify composed system, not separately
- Model IPC blocking behavior in scheduler

**TLA+ Integration:**
```tla
(* Process blocks waiting for IPC message *)
IPCReceiveBlock(sender, receiver) ==
    /\ state[receiver] = "running"
    /\ message_queue[sender][receiver] = <<>>  \* No message available
    /\ state' = [state EXCEPT ![receiver] = "blocked_ipc"]
    /\ current' = null
    /\ ipc_wait_list' = ipc_wait_list \union {receiver}
    /\ UNCHANGED ready_queue

(* Process unblocks when message arrives *)
IPCReceiveUnblock(sender, receiver) ==
    /\ state[receiver] = "blocked_ipc"
    /\ message_queue[sender][receiver] # <<>>  \* Message now available
    /\ state' = [state EXCEPT ![receiver] = "runnable"]
    /\ ready_queue' = Append(ready_queue, receiver)
    /\ ipc_wait_list' = ipc_wait_list \ {receiver}
    /\ UNCHANGED current
```

**Benefits:**
- Realistic model of SynthOS behavior
- Detect IPC-scheduler interaction bugs
- Verify end-to-end properties (message delivery implies eventual execution)

---

## 8. Verification Roadmap for SynthOS

### Phase 1: Simple Round-Robin (Current)
**Target Date:** Q4 2025

1. Implement TLA+ specification (Section 5.1)
2. Verify safety properties:
   - TypeOK
   - MutualExclusion
   - ReadyQueueInvariant
3. Verify basic liveness:
   - StarvationFreedom
   - Progress

**Deliverable:** `formal/tla/Scheduler.tla` with verified invariants

### Phase 2: Deterministic Scheduling
**Target Date:** Q1 2026

1. Extend specification with logical time
2. Add determinism property
3. Verify execution reproducibility

**Deliverable:** `formal/tla/DeterministicScheduler.tla`

### Phase 3: IPC-Scheduler Integration
**Target Date:** Q2 2026

1. Compose IPCProtocol.tla and Scheduler.tla
2. Verify IPC blocking/unblocking
3. Prove end-to-end properties:
   - Message delivery eventually causes receiver execution
   - No IPC deadlocks under valid protocols

**Deliverable:** `formal/tla/CatalystCore.tla` (combined spec)

### Phase 4: Refinement to Implementation
**Target Date:** Q3 2026

1. Create executable specification in Rust (using Kani)
2. Prove refinement from TLA+ spec to executable spec
3. Code review implementation against executable spec

**Deliverable:** Verified Rust scheduler implementation

---

## 9. Recommended Reading and Resources

### Essential Papers

1. **Lamport, L.** "Fairness and Hyperfairness" (1989)
   - Foundational work on fairness in concurrent systems
   - http://lamport.azurewebsites.net/pubs/pubs.html

2. **Lamport, L.** "Specifying Systems" (Book, 2002)
   - Chapter 8: Liveness and Fairness
   - Free PDF: http://lamport.azurewebsites.net/tla/book.html

3. **Gu, R., et al.** "CertiKOS: An Extensible Architecture for Building Certified Concurrent OS Kernels" (OSDI 2016)
   - First verified concurrent OS kernel
   - Demonstrates compositional verification

4. **Lyons, M. A., et al.** "Scheduling-context capabilities" (EuroSys 2018)
   - Modern approach to temporal management in microkernels
   - Verified implementation in seL4

5. **Andronick, J., et al.** "Proof of OS scheduling behavior in the presence of interrupt-induced concurrency" (ITP 2016)
   - Techniques for verifying interrupt-aware scheduling

### TLA+ Resources

1. **TLA+ Video Course:** Leslie Lamport's TLA+ Video Course
   - http://lamport.azurewebsites.net/video/videos.html

2. **TLA+ Examples Repository**
   - https://github.com/tlaplus/Examples
   - Key examples: DijkstraMutex, EWD840

3. **Learn TLA+**
   - https://learntla.com/
   - Practical introduction with examples

### Verified OS Projects

1. **seL4:** https://sel4.systems/
   - Source: https://github.com/seL4/seL4
   - Verification: https://github.com/seL4/l4v

2. **CertiKOS:** https://flint.cs.yale.edu/certikos/

3. **xv6 (educational, unverified):** https://github.com/mit-pdos/xv6-riscv

---

## 10. Conclusions and Recommendations

### Summary of Findings

1. **Verification Focus:** Existing verified OS projects prioritize *functional correctness* over *fairness properties*
   - seL4: Verifies correct thread selection, not starvation-freedom
   - CertiKOS: Verifies safety under concurrency, not liveness

2. **TLA+ Suitability:** TLA+ is well-suited for scheduler verification
   - Native fairness operators (WF, SF)
   - Temporal logic for liveness properties
   - Model checking with TLC for rapid iteration

3. **Practical Scope:** For a research OS like SynthOS:
   - Verifying safety properties is tractable and valuable
   - Verifying basic liveness (starvation-freedom) is achievable
   - Verifying quantitative properties (bounded latency) is challenging

### Recommendations for SynthOS

1. **Start with TLA+ Safety Properties**
   - Implement specification from Section 5.1
   - Verify TypeOK, MutualExclusion, ReadyQueueInvariant
   - Build confidence in specification before implementation

2. **Add Liveness Incrementally**
   - Begin with StarvationFreedom
   - Use weak fairness assumptions
   - Accept state space limitations (3-5 processes for model checking)

3. **Leverage Determinism**
   - Make deterministic scheduling a first-class feature
   - Use logical time instead of wall-clock time
   - Specification and verification are simpler with determinism

4. **Integrate with IPC Verification**
   - Don't verify scheduler in isolation
   - Model blocking on IPC operations
   - Verify composed system properties

5. **Use Refinement Layers**
   - Abstract spec (what to schedule)
   - Concrete spec (how to schedule)
   - Implementation (Rust code)
   - Prove refinement between layers

### Novel Contribution Opportunity

**Research Gap:** No published work on verified deterministic schedulers for reproducible execution

**SynthOS Opportunity:**
- First microkernel with verified deterministic scheduling
- Enable reproducible formal verification
- Support debugging and testing through determinism
- Publish findings on deterministic scheduler verification

**Potential Publication:** "Verified Deterministic Scheduling for Reproducible Microkernel Execution"

---

## Appendix A: TLA+ Fairness Operators Quick Reference

### Weak Fairness (WF)
```tla
WF_vars(Action)  ==  []<>ENABLED Action => []<>Action
```
**Meaning:** If Action is *always eventually* enabled, it will *always eventually* occur.

**Use Case:** Action that, once enabled, stays enabled until it occurs (e.g., dequeue from non-empty queue)

### Strong Fairness (SF)
```tla
SF_vars(Action)  ==  <>[]ENABLED Action => []<>Action
```
**Meaning:** If Action is *infinitely often* enabled, it will *infinitely often* occur.

**Use Case:** Action that can become disabled and re-enabled (e.g., process alternates between runnable and blocked)

### Choosing Between WF and SF

**Use WF when:**
- Action remains enabled until it occurs
- Example: `Schedule` action (ready queue stays non-empty)

**Use SF when:**
- Action can be disabled by other actions
- Example: `Unblock` for specific process (process might be blocked/unblocked multiple times)

**For SynthOS Scheduler:** Start with WF; only use SF if model checking reveals unfair behaviors

---

## Appendix B: State Space Considerations

### Model Checking Scalability

**Parameters:**
- `|Process|`: Number of processes
- `MaxTimeQuantum`: Time quantum size

**State Space Estimate:**
```
States ≈ |Process|^3 × MaxTimeQuantum × 2^|Process|
```

**Practical Limits (TLC):**
- 3 processes, quantum 5: ~10,000 states (seconds)
- 5 processes, quantum 10: ~1,000,000 states (minutes)
- 10 processes, quantum 10: ~10^9 states (hours to days)

**Recommendations:**
1. Start small (3 processes, quantum 3)
2. Verify properties hold
3. Incrementally increase to test scalability
4. Use symmetry reduction if processes are identical
5. Consider bounded model checking for larger systems

---

## Appendix C: Glossary

**Fairness:** Property ensuring that continuously enabled actions eventually occur

**Liveness:** Property asserting something good eventually happens (e.g., progress)

**Safety:** Property asserting something bad never happens (e.g., mutual exclusion)

**Starvation:** Situation where a runnable process never gets to execute

**Temporal Logic:** Logic for reasoning about properties over time (sequences of states)

**Weak Fairness:** Guarantee for actions that remain continuously enabled

**Strong Fairness:** Guarantee for actions that become enabled infinitely often

**Refinement:** Relationship where one specification implements another at a higher level of abstraction

**Model Checking:** Automated verification by exhaustive state space exploration

**Theorem Proving:** Interactive verification by constructing mathematical proofs

---

**Document Version:** 1.0
**Last Updated:** October 14, 2025
**Next Review:** January 2026 (before Phase 2 scheduler implementation)

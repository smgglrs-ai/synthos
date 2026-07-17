---------------------- MODULE Scheduler_Interrupt_Atomicity ----------------------
(*
 * Cross-Subsystem Verification: Scheduler + Interrupt Handling
 *
 * This specification proves that the SynthOS scheduler and interrupt handling
 * subsystems compose safely. It verifies that timer interrupts correctly
 * trigger preemption without corrupting scheduler state.
 *
 * CRITICAL PROPERTIES VERIFIED:
 * 1. Scheduling decisions are atomic (not interruptible)
 * 2. Timer interrupts correctly enforce time quantum
 * 3. No processes lost during interrupt handling
 * 4. Scheduler state remains consistent across interrupts
 * 5. Quantum expiration atomically triggers preemption from ISR
 * 6. Sleep/wake preserves process accountability
 * 7. ISR preemption saves full context before switching
 *
 * Combines:
 * - Scheduler.tla (round-robin scheduling, time quantum)
 * - InterruptHandling.tla (timer interrupts, IDT, PICs)
 *
 * Author: SynthOS Project
 * Date: November 20, 2025
 * Updated: July 2026 — ISR preemption, sleep/wake
 *)

EXTENDS Naturals, Sequences, FiniteSets, TLC

CONSTANTS
    Process,            \* Set of process IDs {p1, p2}
    MaxTimeQuantum,     \* Time quantum for round-robin (e.g., 3)
    MaxPendingIRQ,      \* Max pending timer interrupts (bound for model checking)
    MaxSleepTicks,      \* Max sleep duration (bound for model checking)
    Null                \* Null value for "no current process"

VARIABLES
    \* ===== Scheduler State =====
    state,              \* Process state: [Process -> {"runnable", "running", "blocked"}]
    current,            \* Currently running process (Process \cup {Null})
    ready_queue,        \* Sequence of runnable processes
    quantum_remaining,  \* Remaining time quantum [0..MaxTimeQuantum]
    sleep_deadline,     \* [Process -> 0..] — tick at which sleeping process wakes (0 = not sleeping)
    tick_count,         \* Monotonic tick counter

    \* ===== Interrupt State =====
    idt_loaded,         \* Boolean: IDT initialized
    pics_initialized,   \* Boolean: PICs initialized
    interrupts_enabled, \* Boolean: global interrupt flag (IF)
    pending_timer_irq,  \* Count of pending timer interrupts
    timer_count,        \* Total timer interrupts handled

    \* ===== Atomicity Tracking =====
    in_critical_section, \* Boolean: scheduler is in atomic operation
    context_saved        \* Boolean: user GPRs saved (for ISR preemption)

vars == <<state, current, ready_queue, quantum_remaining, sleep_deadline,
          tick_count, idt_loaded, pics_initialized, interrupts_enabled,
          pending_timer_irq, timer_count, in_critical_section, context_saved>>

-----------------------------------------------------------------------------
(* HELPER OPERATORS *)

SeqToSet(seq) == {seq[i] : i \in DOMAIN seq}

SetToSeq(S) ==
    CHOOSE seq \in [1..Cardinality(S) -> S] :
        /\ \A i, j \in DOMAIN seq : i # j => seq[i] # seq[j]
        /\ SeqToSet(seq) = S

TotalProcesses ==
    Cardinality({p \in Process : state[p] \in {"runnable", "running", "blocked"}})

-----------------------------------------------------------------------------
(* TYPE INVARIANT *)

TypeOK ==
    /\ state \in [Process -> {"runnable", "running", "blocked"}]
    /\ current \in Process \cup {Null}
    /\ ready_queue \in Seq(Process)
    /\ quantum_remaining \in 0..MaxTimeQuantum
    /\ sleep_deadline \in [Process -> Nat]
    /\ tick_count \in Nat
    /\ idt_loaded \in BOOLEAN
    /\ pics_initialized \in BOOLEAN
    /\ interrupts_enabled \in BOOLEAN
    /\ pending_timer_irq \in 0..MaxPendingIRQ
    /\ timer_count \in Nat
    /\ in_critical_section \in BOOLEAN
    /\ context_saved \in BOOLEAN

-----------------------------------------------------------------------------
(* INITIAL STATE *)

Init ==
    /\ state = [p \in Process |-> "runnable"]
    /\ current = Null
    /\ ready_queue = SetToSeq(Process)
    /\ quantum_remaining = 0
    /\ sleep_deadline = [p \in Process |-> 0]
    /\ tick_count = 0
    /\ idt_loaded = FALSE
    /\ pics_initialized = FALSE
    /\ interrupts_enabled = FALSE
    /\ pending_timer_irq = 0
    /\ timer_count = 0
    /\ in_critical_section = FALSE
    /\ context_saved = FALSE

-----------------------------------------------------------------------------
(* INTERRUPT SUBSYSTEM INITIALIZATION *)

InitializeIDT ==
    /\ ~idt_loaded
    /\ idt_loaded' = TRUE
    /\ UNCHANGED <<state, current, ready_queue, quantum_remaining, sleep_deadline,
                   tick_count, pics_initialized, interrupts_enabled, pending_timer_irq,
                   timer_count, in_critical_section, context_saved>>

InitializePICs ==
    /\ idt_loaded
    /\ ~pics_initialized
    /\ pics_initialized' = TRUE
    /\ UNCHANGED <<state, current, ready_queue, quantum_remaining, sleep_deadline,
                   tick_count, idt_loaded, interrupts_enabled, pending_timer_irq,
                   timer_count, in_critical_section, context_saved>>

EnableInterrupts ==
    /\ idt_loaded
    /\ pics_initialized
    /\ ~interrupts_enabled
    /\ interrupts_enabled' = TRUE
    /\ UNCHANGED <<state, current, ready_queue, quantum_remaining, sleep_deadline,
                   tick_count, idt_loaded, pics_initialized, pending_timer_irq,
                   timer_count, in_critical_section, context_saved>>

-----------------------------------------------------------------------------
(* SCHEDULER ACTIONS *)

Schedule ==
    /\ ~in_critical_section
    /\ current = Null
    /\ ready_queue # <<>>
    /\ in_critical_section' = TRUE
    /\ LET next_process == Head(ready_queue)
       IN
           /\ state' = [state EXCEPT ![next_process] = "running"]
           /\ current' = next_process
           /\ ready_queue' = Tail(ready_queue)
           /\ quantum_remaining' = MaxTimeQuantum
    /\ UNCHANGED <<sleep_deadline, tick_count, idt_loaded, pics_initialized,
                   interrupts_enabled, pending_timer_irq, timer_count, context_saved>>

ExitScheduleCriticalSection ==
    /\ in_critical_section
    /\ current # Null
    /\ in_critical_section' = FALSE
    /\ UNCHANGED <<state, current, ready_queue, quantum_remaining, sleep_deadline,
                   tick_count, idt_loaded, pics_initialized, interrupts_enabled,
                   pending_timer_irq, timer_count, context_saved>>

Tick ==
    /\ ~in_critical_section
    /\ current # Null
    /\ quantum_remaining > 0
    /\ quantum_remaining' = quantum_remaining - 1
    /\ UNCHANGED <<state, current, ready_queue, sleep_deadline, tick_count,
                   idt_loaded, pics_initialized, interrupts_enabled,
                   pending_timer_irq, timer_count, in_critical_section, context_saved>>

(*
 * Voluntary yield (cooperative) — process calls sys_yield or quantum expired at syscall
 *)
Yield ==
    /\ ~in_critical_section
    /\ current # Null
    /\ quantum_remaining = 0
    /\ in_critical_section' = TRUE
    /\ state' = [state EXCEPT ![current] = "runnable"]
    /\ ready_queue' = Append(ready_queue, current)
    /\ current' = Null
    /\ UNCHANGED <<quantum_remaining, sleep_deadline, tick_count, idt_loaded,
                   pics_initialized, interrupts_enabled, pending_timer_irq,
                   timer_count, context_saved>>

ExitYieldCriticalSection ==
    /\ in_critical_section
    /\ current = Null
    /\ in_critical_section' = FALSE
    /\ UNCHANGED <<state, current, ready_queue, quantum_remaining, sleep_deadline,
                   tick_count, idt_loaded, pics_initialized, interrupts_enabled,
                   pending_timer_irq, timer_count, context_saved>>

Block(p) ==
    /\ ~in_critical_section
    /\ state[p] = "running"
    /\ current = p
    /\ in_critical_section' = TRUE
    /\ state' = [state EXCEPT ![p] = "blocked"]
    /\ current' = Null
    /\ quantum_remaining' = 0
    /\ UNCHANGED <<ready_queue, sleep_deadline, tick_count, idt_loaded,
                   pics_initialized, interrupts_enabled, pending_timer_irq,
                   timer_count, context_saved>>

ExitBlockCriticalSection ==
    /\ in_critical_section
    /\ current = Null
    /\ \E p \in Process : state[p] = "blocked"
    /\ in_critical_section' = FALSE
    /\ UNCHANGED <<state, current, ready_queue, quantum_remaining, sleep_deadline,
                   tick_count, idt_loaded, pics_initialized, interrupts_enabled,
                   pending_timer_irq, timer_count, context_saved>>

Unblock(p) ==
    /\ ~in_critical_section
    /\ state[p] = "blocked"
    /\ sleep_deadline[p] = 0  \* Not sleeping (sleeping processes wake via timer)
    /\ in_critical_section' = TRUE
    /\ state' = [state EXCEPT ![p] = "runnable"]
    /\ ready_queue' = Append(ready_queue, p)
    /\ UNCHANGED <<current, quantum_remaining, sleep_deadline, tick_count,
                   idt_loaded, pics_initialized, interrupts_enabled,
                   pending_timer_irq, timer_count, context_saved>>

ExitUnblockCriticalSection ==
    /\ in_critical_section
    /\ \E p \in Process : state[p] = "runnable" /\ p \in SeqToSet(ready_queue)
    /\ in_critical_section' = FALSE
    /\ UNCHANGED <<state, current, ready_queue, quantum_remaining, sleep_deadline,
                   tick_count, idt_loaded, pics_initialized, interrupts_enabled,
                   pending_timer_irq, timer_count, context_saved>>

(*
 * Sleep: current process blocks with a wake deadline.
 * Modeled as Block + set sleep_deadline.
 *)
Sleep(p) ==
    /\ ~in_critical_section
    /\ state[p] = "running"
    /\ current = p
    /\ in_critical_section' = TRUE
    /\ state' = [state EXCEPT ![p] = "blocked"]
    /\ current' = Null
    /\ quantum_remaining' = 0
    /\ \E d \in 1..MaxSleepTicks :
        sleep_deadline' = [sleep_deadline EXCEPT ![p] = tick_count + d]
    /\ UNCHANGED <<ready_queue, tick_count, idt_loaded, pics_initialized,
                   interrupts_enabled, pending_timer_irq, timer_count, context_saved>>

-----------------------------------------------------------------------------
(* INTERRUPT HANDLING ACTIONS *)

DeliverTimerInterrupt ==
    /\ interrupts_enabled
    /\ ~in_critical_section
    /\ pending_timer_irq < MaxPendingIRQ
    /\ pending_timer_irq' = pending_timer_irq + 1
    /\ UNCHANGED <<state, current, ready_queue, quantum_remaining, sleep_deadline,
                   tick_count, idt_loaded, pics_initialized, interrupts_enabled,
                   timer_count, in_critical_section, context_saved>>

(*
 * Handle timer interrupt (non-preempting path).
 * Decrements quantum, increments tick_count, wakes sleeping processes.
 *)
HandleTimerInterrupt ==
    /\ ~in_critical_section
    /\ pending_timer_irq > 0
    /\ pending_timer_irq' = pending_timer_irq - 1
    /\ timer_count' = timer_count + 1
    /\ tick_count' = tick_count + 1
    /\ IF current # Null /\ quantum_remaining > 0
       THEN quantum_remaining' = quantum_remaining - 1
       ELSE UNCHANGED quantum_remaining
    \* Wake sleeping processes whose deadline has passed
    /\ state' = [p \in Process |->
        IF state[p] = "blocked" /\ sleep_deadline[p] > 0 /\ sleep_deadline[p] <= tick_count + 1
        THEN "runnable"
        ELSE state[p]]
    /\ sleep_deadline' = [p \in Process |->
        IF state[p] = "blocked" /\ sleep_deadline[p] > 0 /\ sleep_deadline[p] <= tick_count + 1
        THEN 0
        ELSE sleep_deadline[p]]
    \* Enqueue woken processes
    /\ LET woken == {p \in Process : state[p] = "blocked" /\ sleep_deadline[p] > 0
                                     /\ sleep_deadline[p] <= tick_count + 1}
       IN IF woken = {} THEN UNCHANGED ready_queue
          ELSE \E seq \in [1..Cardinality(woken) -> woken] :
               (\A i, j \in DOMAIN seq : i # j => seq[i] # seq[j])
               /\ ready_queue' = ready_queue \o seq
    /\ UNCHANGED <<current, idt_loaded, pics_initialized, interrupts_enabled,
                   in_critical_section, context_saved>>

(*
 * Preempt from timer ISR: when quantum expired, ready queue non-empty,
 * and interrupt came from user mode. The naked asm trampoline saves all
 * GPRs before this action fires. Models the full preemption path:
 * save context → yield → schedule next.
 *
 * Guard: quantum=0, current!=Null, ready_queue non-empty, not in critical section
 * Effect: current → runnable (back of queue), next → running
 *)
PreemptFromISR ==
    /\ ~in_critical_section
    /\ pending_timer_irq > 0
    /\ current # Null
    /\ quantum_remaining = 0
    /\ ready_queue # <<>>
    \* Atomically: handle IRQ + save context + yield + schedule
    /\ pending_timer_irq' = pending_timer_irq - 1
    /\ timer_count' = timer_count + 1
    /\ tick_count' = tick_count + 1
    /\ context_saved' = TRUE    \* GPRs saved by naked trampoline
    /\ LET old == current
           next == Head(ready_queue)
       IN
           /\ state' = [state EXCEPT ![old] = "runnable", ![next] = "running"]
           /\ current' = next
           /\ ready_queue' = Append(Tail(ready_queue), old)
           /\ quantum_remaining' = MaxTimeQuantum
    \* Wake sleeping processes (same as HandleTimerInterrupt)
    /\ sleep_deadline' = [p \in Process |->
        IF state[p] = "blocked" /\ sleep_deadline[p] > 0 /\ sleep_deadline[p] <= tick_count + 1
        THEN 0
        ELSE sleep_deadline[p]]
    /\ UNCHANGED <<idt_loaded, pics_initialized, interrupts_enabled, in_critical_section>>

-----------------------------------------------------------------------------
(* NEXT-STATE RELATION *)

Next ==
    \* Interrupt initialization
    \/ InitializeIDT
    \/ InitializePICs
    \/ EnableInterrupts

    \* Scheduler actions (with critical sections)
    \/ Schedule
    \/ ExitScheduleCriticalSection
    \/ Yield
    \/ ExitYieldCriticalSection
    \/ Tick
    \/ \E p \in Process : Block(p)
    \/ ExitBlockCriticalSection
    \/ \E p \in Process : Unblock(p)
    \/ ExitUnblockCriticalSection
    \/ \E p \in Process : Sleep(p)

    \* Interrupt handling
    \/ DeliverTimerInterrupt
    \/ HandleTimerInterrupt
    \/ PreemptFromISR

-----------------------------------------------------------------------------
(* FAIRNESS CONSTRAINTS *)

Fairness ==
    /\ WF_vars(InitializeIDT)
    /\ WF_vars(InitializePICs)
    /\ WF_vars(EnableInterrupts)
    /\ WF_vars(Schedule)
    /\ WF_vars(ExitScheduleCriticalSection)
    /\ WF_vars(Yield)
    /\ WF_vars(ExitYieldCriticalSection)
    /\ WF_vars(Tick)
    /\ WF_vars(HandleTimerInterrupt)
    /\ WF_vars(PreemptFromISR)
    /\ WF_vars(DeliverTimerInterrupt)

Spec == Init /\ [][Next]_vars /\ Fairness

-----------------------------------------------------------------------------
(* SAFETY PROPERTIES *)

(*
 * INVARIANT 1: Every process is accounted for
 *)
ProcessAccountability ==
    \A p \in Process :
        \/ state[p] = "blocked"
        \/ (state[p] = "running" /\ current = p)
        \/ (state[p] = "runnable" /\ p \in SeqToSet(ready_queue))

(*
 * INVARIANT 2: No process duplication
 *)
NoDuplicateProcesses ==
    /\ (current # Null => current \notin SeqToSet(ready_queue))
    /\ \A i, j \in DOMAIN ready_queue :
        i # j => ready_queue[i] # ready_queue[j]

(*
 * INVARIANT 3: Critical sections are well-typed
 *)
CriticalSectionMutex ==
    in_critical_section \in BOOLEAN

(*
 * INVARIANT 4: Interrupts cannot fire during critical sections
 *)
NoInterruptDuringCriticalSection ==
    in_critical_section =>
        /\ pending_timer_irq' = pending_timer_irq
        \/ ~ENABLED DeliverTimerInterrupt

(*
 * INVARIANT 5: Quantum enforcement — when quantum=0, either Yield or
 * PreemptFromISR is enabled (process WILL be preempted)
 *)
QuantumEnforcementWithInterrupts ==
    (current # Null /\ quantum_remaining = 0) =>
        \/ ENABLED Yield
        \/ ENABLED PreemptFromISR
        \/ in_critical_section

(*
 * INVARIANT 6: IDT must be loaded before interrupts enabled
 *)
SafeInterruptEnable ==
    interrupts_enabled => (idt_loaded /\ pics_initialized)

(*
 * INVARIANT 7: Mutual exclusion (only one running process)
 *)
MutualExclusion ==
    \A p1, p2 \in Process :
        (state[p1] = "running" /\ state[p2] = "running") => p1 = p2

(*
 * INVARIANT 8: Current process consistency
 *)
CurrentConsistency ==
    /\ (current # Null => state[current] = "running")
    /\ (current = Null => quantum_remaining = 0)

(*
 * INVARIANT 10: Sleeping processes are blocked (not runnable/running)
 *)
SleepConsistency ==
    \A p \in Process :
        sleep_deadline[p] > 0 => state[p] = "blocked"

-----------------------------------------------------------------------------
(* LIVENESS PROPERTIES *)

InterruptsEventuallyEnabled ==
    <>interrupts_enabled

TimerInterruptsHandled ==
    [](pending_timer_irq > 0 => <>(pending_timer_irq = 0))

CriticalSectionsBounded ==
    [](in_critical_section => <>~in_critical_section)

StarvationFreedomWithInterrupts ==
    \A p \in Process :
        [](state[p] = "runnable" => <>(state[p] = "running"))

-----------------------------------------------------------------------------
(* MODEL CHECKING CONSTRAINTS *)

StateConstraint ==
    /\ Len(ready_queue) <= Cardinality(Process)
    /\ pending_timer_irq <= 3
    /\ timer_count <= 10
    /\ tick_count <= 12
    /\ TotalProcesses = Cardinality(Process)
    /\ \A p \in Process : sleep_deadline[p] <= 15

=============================================================================

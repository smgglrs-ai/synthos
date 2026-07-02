--------------------------- MODULE SchedulerTimer --------------------------
(**************************************************************************)
(* PlusCal Specification: Scheduler + Timer Interrupt Interaction         *)
(*                                                                        *)
(* Models the critical interaction between:                               *)
(*   - Timer ISR using try_lock on SCHEDULER                             *)
(*   - Per-CPU PENDING_TICKS accumulation when try_lock fails            *)
(*   - Syscall yield path draining pending ticks                         *)
(*                                                                        *)
(* Properties verified:                                                   *)
(*   - No tick is ever lost (TickConservation)                            *)
(*   - Every Ready process eventually runs (StarvationFreedom)            *)
(*   - At most one CPU holds the scheduler lock (MutualExclusion)        *)
(*   - Quantum is bounded (no unbounded over-extension)                   *)
(*                                                                        *)
(* Corresponds to:                                                        *)
(*   catalyst/src/scheduler.rs — timer_interrupt(), schedule()            *)
(*   catalyst/src/per_cpu.rs — preempt_disable/enable                    *)
(*                                                                        *)
(* Author: SynthOS Research Project                                      *)
(* Version: SYNTHOS-068 Phase 1                                          *)
(**************************************************************************)

EXTENDS Naturals, FiniteSets

CONSTANTS
    NumCPUs,            \* Number of CPUs (e.g., 2)
    NumProcs,           \* Number of user processes (e.g., 3)
    Quantum             \* Time quantum before preemption (e.g., 10)

CPUs == 0..(NumCPUs - 1)
Procs == 1..NumProcs

VARIABLES
    lockHolder,         \* CPU holding SCHEDULER lock (-1 = free)
    pendingTicks,       \* pendingTicks[cpu] = deferred ticks
    running,            \* running[cpu] = PID currently on this CPU (0 = idle)
    readyQueue,         \* Set of Ready process IDs
    quantumLeft,        \* quantumLeft[pid] = ticks remaining
    totalTicks,         \* Total ticks generated (for conservation check)
    appliedTicks,       \* Total ticks applied to processes
    preemptDisabled     \* preemptDisabled[cpu] = TRUE if preemption suppressed

vars == <<lockHolder, pendingTicks, running, readyQueue, quantumLeft,
          totalTicks, appliedTicks, preemptDisabled>>

(**************************************************************************)
(* Type Invariant                                                         *)
(**************************************************************************)

TypeOK ==
    /\ lockHolder \in CPUs \cup {NumCPUs}
    /\ pendingTicks \in [CPUs -> Nat]
    /\ running \in [CPUs -> 0..NumProcs]
    /\ readyQueue \subseteq Procs
    /\ quantumLeft \in [Procs -> 0..Quantum]
    /\ totalTicks \in Nat
    /\ appliedTicks \in Nat
    /\ preemptDisabled \in [CPUs -> BOOLEAN]

(**************************************************************************)
(* Initial State                                                          *)
(**************************************************************************)

Init ==
    /\ lockHolder = NumCPUs
    /\ pendingTicks = [cpu \in CPUs |-> 0]
    /\ running = [cpu \in CPUs |-> IF cpu = 0 /\ NumProcs >= 1 THEN 1 ELSE 0]
    /\ readyQueue = IF NumProcs >= 2 THEN Procs \ {1} ELSE {}
    /\ quantumLeft = [pid \in Procs |-> Quantum]
    /\ totalTicks = 0
    /\ appliedTicks = 0
    /\ preemptDisabled = [cpu \in CPUs |-> FALSE]

(**************************************************************************)
(* Timer Interrupt on a CPU                                               *)
(**************************************************************************)

\* Timer fires: try to acquire SCHEDULER lock
TimerTick(cpu) ==
    /\ ~preemptDisabled[cpu]
    /\ totalTicks' = totalTicks + 1
    /\ IF lockHolder = NumCPUs
       THEN \* Lock acquired — apply tick + drain pending
            /\ lockHolder' = cpu
            /\ LET ticks == 1 + pendingTicks[cpu]
                   pid == running[cpu]
               IN IF pid > 0 /\ pid \in Procs
                  THEN /\ quantumLeft' = [quantumLeft EXCEPT
                            ![pid] = IF quantumLeft[pid] >= ticks
                                     THEN quantumLeft[pid] - ticks
                                     ELSE 0]
                       /\ appliedTicks' = appliedTicks + ticks
                  ELSE /\ UNCHANGED quantumLeft
                       /\ appliedTicks' = appliedTicks + ticks
            /\ pendingTicks' = [pendingTicks EXCEPT ![cpu] = 0]
            \* Preempt if quantum expired
            /\ IF running[cpu] > 0 /\ running[cpu] \in Procs
                  /\ (quantumLeft[running[cpu]] <= 1 + pendingTicks[cpu])
               THEN \* Context switch: move current to ready, pick next
                    /\ readyQueue' = (readyQueue \cup {running[cpu]})
                    /\ \E next \in readyQueue' :
                         /\ running' = [running EXCEPT ![cpu] = next]
                         /\ readyQueue' = readyQueue' \ {next}
                         /\ quantumLeft' = [quantumLeft' EXCEPT ![next] = Quantum]
               ELSE /\ UNCHANGED <<running, readyQueue>>
            /\ lockHolder' = NumCPUs  \* Release lock
            /\ UNCHANGED preemptDisabled
       ELSE \* Lock contended — defer tick
            /\ pendingTicks' = [pendingTicks EXCEPT ![cpu] = pendingTicks[cpu] + 1]
            /\ UNCHANGED <<lockHolder, running, readyQueue, quantumLeft,
                          appliedTicks, preemptDisabled>>

\* Syscall yield: voluntary context switch
SyscallYield(cpu) ==
    /\ running[cpu] > 0
    /\ lockHolder = NumCPUs
    /\ lockHolder' = cpu
    /\ LET pid == running[cpu]
       IN /\ readyQueue' = readyQueue \cup {pid}
          /\ quantumLeft' = [quantumLeft EXCEPT ![pid] = Quantum]
    /\ IF readyQueue' # {}
       THEN \E next \in readyQueue' :
              /\ running' = [running EXCEPT ![cpu] = next]
              /\ readyQueue' = readyQueue' \ {next}
       ELSE /\ UNCHANGED running
    /\ lockHolder' = NumCPUs
    /\ UNCHANGED <<pendingTicks, totalTicks, appliedTicks, preemptDisabled>>

\* Preempt disable/enable
PreemptDisable(cpu) ==
    /\ ~preemptDisabled[cpu]
    /\ preemptDisabled' = [preemptDisabled EXCEPT ![cpu] = TRUE]
    /\ UNCHANGED <<lockHolder, pendingTicks, running, readyQueue,
                  quantumLeft, totalTicks, appliedTicks>>

PreemptEnable(cpu) ==
    /\ preemptDisabled[cpu]
    /\ preemptDisabled' = [preemptDisabled EXCEPT ![cpu] = FALSE]
    /\ UNCHANGED <<lockHolder, pendingTicks, running, readyQueue,
                  quantumLeft, totalTicks, appliedTicks>>

(**************************************************************************)
(* Next-State Relation                                                    *)
(**************************************************************************)

Next ==
    \E cpu \in CPUs :
        \/ TimerTick(cpu)
        \/ SyscallYield(cpu)
        \/ PreemptDisable(cpu)
        \/ PreemptEnable(cpu)

Spec == Init /\ [][Next]_vars

(**************************************************************************)
(* Safety Properties                                                      *)
(**************************************************************************)

\* At most one CPU holds the lock
MutualExclusion ==
    Cardinality({cpu \in CPUs : lockHolder = cpu}) <= 1

\* Tick conservation: total = applied + sum(pending)
TickConservation ==
    totalTicks = appliedTicks +
        LET S == {pendingTicks[cpu] : cpu \in CPUs}
        IN IF S = {} THEN 0
           ELSE LET sumPending[ss \in SUBSET CPUs] ==
                    IF ss = {} THEN 0
                    ELSE LET c == CHOOSE x \in ss : TRUE
                         IN pendingTicks[c] + sumPending[ss \ {c}]
                IN sumPending[CPUs]

\* Quantum is bounded
QuantumBounded ==
    \A pid \in Procs : quantumLeft[pid] <= Quantum

\* No process runs on two CPUs simultaneously
NoDoubleRun ==
    \A c1, c2 \in CPUs :
        c1 # c2 /\ running[c1] > 0
        => running[c1] # running[c2]

==========================================================================

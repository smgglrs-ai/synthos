-------------------------------- MODULE Scheduler --------------------------------
(*
 * Formal specification of SynthOS round-robin process scheduler
 *
 * This specification models a simple round-robin scheduler with time quantum
 * enforcement. It verifies both safety properties (mutual exclusion, type
 * correctness) and liveness properties (starvation-freedom, progress).
 *
 * Based on: Research document SCHEDULER_VERIFICATION_RESEARCH.md
 * Author: SynthOS Project
 * Date: October 14, 2025
 *)

EXTENDS Naturals, Sequences, FiniteSets, TLC

CONSTANTS
    Process,          \* Set of process IDs {p1, p2, p3}
    MaxTimeQuantum,   \* Time quantum for round-robin (e.g., 5)
    Null              \* Null value for "no current process"

VARIABLES
    state,            \* Process state: [Process -> {"runnable", "running", "blocked"}]
    current,          \* Currently running process (Process \cup {Null})
    ready_queue,      \* Sequence of runnable processes waiting to run
    quantum_remaining \* Remaining time quantum for current process [0..MaxTimeQuantum]

vars == <<state, current, ready_queue, quantum_remaining>>

-----------------------------------------------------------------------------
(* HELPER OPERATORS *)

(* Convert sequence to set *)
SeqToSet(seq) == {seq[i] : i \in DOMAIN seq}

(* Convert set to sequence (arbitrary but deterministic order for TLC) *)
SetToSeq(S) ==
    CHOOSE seq \in [1..Cardinality(S) -> S] :
        /\ \A i, j \in DOMAIN seq : i # j => seq[i] # seq[j]
        /\ SeqToSet(seq) = S

-----------------------------------------------------------------------------
(* TYPE INVARIANTS *)

TypeOK ==
    /\ state \in [Process -> {"runnable", "running", "blocked"}]
    /\ current \in Process \cup {Null}
    /\ ready_queue \in Seq(Process)
    /\ quantum_remaining \in 0..MaxTimeQuantum
    /\ current # Null => state[current] = "running"
    /\ current = Null => quantum_remaining = 0

-----------------------------------------------------------------------------
(* SAFETY PROPERTIES *)

(* Only one process can be running at a time *)
MutualExclusion ==
    \A p1, p2 \in Process :
        (state[p1] = "running" /\ state[p2] = "running") => p1 = p2

(* Ready queue contains only runnable processes *)
ReadyQueueInvariant ==
    \A i \in DOMAIN ready_queue : state[ready_queue[i]] = "runnable"

(* Current process must be in running state *)
CurrentInvariant ==
    current # Null => state[current] = "running"

(* No duplicate processes in ready queue *)
NoDuplicatesInQueue ==
    \A i, j \in DOMAIN ready_queue :
        i # j => ready_queue[i] # ready_queue[j]

(* Process is either current, in queue, or blocked *)
ProcessLocationInvariant ==
    \A p \in Process :
        \/ state[p] = "blocked"
        \/ state[p] = "running" /\ current = p
        \/ state[p] = "runnable" /\ p \in SeqToSet(ready_queue)

-----------------------------------------------------------------------------
(* INITIAL STATE *)

Init ==
    /\ state = [p \in Process |-> "runnable"]
    /\ current = Null
    /\ ready_queue = SetToSeq(Process)  \* All processes initially runnable
    /\ quantum_remaining = 0

-----------------------------------------------------------------------------
(* ACTIONS *)

(* Schedule next process from ready queue *)
Schedule ==
    /\ current = Null                    \* No process currently running
    /\ ready_queue # <<>>                \* Ready queue is not empty
    /\ LET next_process == Head(ready_queue)
       IN
           /\ state' = [state EXCEPT ![next_process] = "running"]
           /\ current' = next_process
           /\ ready_queue' = Tail(ready_queue)
           /\ quantum_remaining' = MaxTimeQuantum

(* Current process yields CPU (quantum expired) *)
Yield ==
    /\ current # Null                    \* Process is running
    /\ quantum_remaining = 0             \* Quantum has expired
    /\ state' = [state EXCEPT ![current] = "runnable"]
    /\ ready_queue' = Append(ready_queue, current)  \* Add to end of queue
    /\ current' = Null
    /\ UNCHANGED quantum_remaining

(* Time passes: decrement quantum *)
Tick ==
    /\ current # Null                    \* Process is running
    /\ quantum_remaining > 0             \* Quantum not yet expired
    /\ quantum_remaining' = quantum_remaining - 1
    /\ UNCHANGED <<state, current, ready_queue>>

(* Process blocks (e.g., waiting for IPC) *)
Block(p) ==
    /\ state[p] = "running"
    /\ current = p
    /\ state' = [state EXCEPT ![p] = "blocked"]
    /\ current' = Null
    /\ quantum_remaining' = 0
    /\ UNCHANGED ready_queue

(* Blocked process becomes runnable (e.g., IPC message received) *)
Unblock(p) ==
    /\ state[p] = "blocked"
    /\ state' = [state EXCEPT ![p] = "runnable"]
    /\ ready_queue' = Append(ready_queue, p)
    /\ UNCHANGED <<current, quantum_remaining>>

-----------------------------------------------------------------------------
(* NEXT-STATE RELATION *)

Next ==
    \/ Schedule
    \/ Yield
    \/ Tick
    \/ \E p \in Process : Block(p)
    \/ \E p \in Process : Unblock(p)

-----------------------------------------------------------------------------
(* FAIRNESS CONSTRAINTS *)

(* Weak Fairness: If action is continuously enabled, it will eventually occur *)
Fairness ==
    /\ WF_vars(Schedule)  \* Scheduling must eventually occur if enabled
    /\ WF_vars(Yield)     \* Yielding must eventually occur if enabled
    /\ WF_vars(Tick)      \* Time must eventually progress if enabled

-----------------------------------------------------------------------------
(* COMPLETE SPECIFICATION *)

Spec == Init /\ [][Next]_vars /\ Fairness

-----------------------------------------------------------------------------
(* LIVENESS PROPERTIES *)

(* Starvation-Freedom: Every runnable process eventually executes *)
StarvationFreedom ==
    \A p \in Process :
        [](state[p] = "runnable" => <>(state[p] = "running"))

(* Progress: System makes progress when processes are runnable *)
Progress ==
    [](\E p \in Process : state[p] = "runnable") =>
        []<>(current # Null)

(* Eventual Execution: Runnable processes eventually run *)
EventualExecution ==
    \A p \in Process :
        (state[p] = "runnable") ~> (state[p] = "running")

(* Quantum Enforcement: Running process respects time quantum *)
QuantumEnforcement ==
    [](current # Null => quantum_remaining <= MaxTimeQuantum)

-----------------------------------------------------------------------------
(* THEOREMS *)

(* Safety theorems *)
THEOREM Spec => []TypeOK
THEOREM Spec => []MutualExclusion
THEOREM Spec => []ReadyQueueInvariant
THEOREM Spec => []CurrentInvariant
THEOREM Spec => []NoDuplicatesInQueue
THEOREM Spec => []ProcessLocationInvariant

(* Liveness theorems (require fairness assumptions) *)
THEOREM Spec => StarvationFreedom
THEOREM Spec => Progress

=============================================================================

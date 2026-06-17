------------------------ MODULE IPCScheduler ------------------------
(**************************************************************************)
(* TLA+ Specification of SynthOS IPC + Scheduler Protocol                *)
(*                                                                        *)
(* Models the interaction between IPC send/receive and the scheduler's    *)
(* block/unblock/schedule operations. Uses message queue LENGTH (not      *)
(* content) to keep the state space finite.                               *)
(*                                                                        *)
(* Author: SynthOS Research Project                                      *)
(**************************************************************************)

EXTENDS Naturals, FiniteSets, Sequences, TLC

CONSTANTS
    Process,        \* Set of process IDs
    MaxQueueLen     \* Maximum message queue length

VARIABLES
    state,          \* state[p] \in {"Running", "Runnable", "Blocked", "Dead"}
    queueLen,       \* queueLen[p] \in 0..MaxQueueLen
    readyQueue,     \* Sequence of process IDs (FIFO)
    current,        \* Currently running process (or "none")
    blockedIn       \* blockedIn[p] \in {"none", "receive", "call"}

vars == <<state, queueLen, readyQueue, current, blockedIn>>

(**************************************************************************)
(* Helpers                                                                *)
(**************************************************************************)

RemoveFromQueue(q, pid) ==
    SelectSeq(q, LAMBDA p : p /= pid)

InQueue(q, pid) ==
    \E i \in 1..Len(q) : q[i] = pid

RECURSIVE SeqFromSet(_)
SeqFromSet(S) ==
    IF S = {} THEN <<>>
    ELSE LET x == CHOOSE x \in S : TRUE
         IN <<x>> \o SeqFromSet(S \ {x})

(**************************************************************************)
(* Type Invariant                                                         *)
(**************************************************************************)

TypeOK ==
    /\ state \in [Process -> {"Running", "Runnable", "Blocked", "Dead"}]
    /\ queueLen \in [Process -> 0..MaxQueueLen]
    /\ readyQueue \in Seq(Process)
    /\ current \in Process \cup {"none"}
    /\ blockedIn \in [Process -> {"none", "receive", "call"}]

(**************************************************************************)
(* Initial State                                                          *)
(**************************************************************************)

Init ==
    /\ state = [p \in Process |-> "Runnable"]
    /\ queueLen = [p \in Process |-> 0]
    /\ readyQueue = SeqFromSet(Process)
    /\ current = "none"
    /\ blockedIn = [p \in Process |-> "none"]

(**************************************************************************)
(* Scheduler Operations                                                   *)
(**************************************************************************)

Sched_Schedule ==
    /\ current = "none"
    /\ readyQueue /= <<>>
    /\ LET next == Head(readyQueue)
       IN
       /\ state' = [state EXCEPT ![next] = "Running"]
       /\ current' = next
       /\ readyQueue' = Tail(readyQueue)
       /\ blockedIn' = [blockedIn EXCEPT ![next] = "none"]
       /\ UNCHANGED queueLen

Sched_Yield ==
    /\ current /= "none"
    /\ state[current] = "Running"
    /\ state' = [state EXCEPT ![current] = "Runnable"]
    /\ readyQueue' = Append(readyQueue, current)
    /\ current' = "none"
    /\ UNCHANGED <<queueLen, blockedIn>>

(**************************************************************************)
(* IPC Operations (atomic — interrupts disabled during syscall)           *)
(**************************************************************************)

\* IPC_Receive: dequeue if available, else block atomically
IPC_Receive(pid) ==
    /\ state[pid] = "Running"
    /\ current = pid
    /\ IF queueLen[pid] > 0
       THEN \* Message available — dequeue, stay Running
            /\ queueLen' = [queueLen EXCEPT ![pid] = @ - 1]
            /\ UNCHANGED <<state, readyQueue, current, blockedIn>>
       ELSE \* Queue empty — block (atomic: check + block under IPC lock)
            /\ state' = [state EXCEPT ![pid] = "Blocked"]
            /\ current' = "none"
            /\ readyQueue' = RemoveFromQueue(readyQueue, pid)
            /\ blockedIn' = [blockedIn EXCEPT ![pid] = "receive"]
            /\ UNCHANGED queueLen

\* SYS_Call: send to target + block self (atomic)
\* Enqueues message in target's queue, unblocks target if Blocked,
\* blocks self, all under IPC lock with interrupts disabled.
SYS_Call(from, to) ==
    /\ from /= to
    /\ state[from] = "Running"
    /\ current = from
    /\ queueLen[to] < MaxQueueLen
    /\ queueLen' = [queueLen EXCEPT ![to] = @ + 1]
    \* Unblock receiver if Blocked, then block sender
    /\ IF state[to] = "Blocked"
       THEN /\ state' = [state EXCEPT
                  ![to] = "Runnable",
                  ![from] = "Blocked"]
            /\ blockedIn' = [blockedIn EXCEPT ![from] = "call", ![to] = "none"]
            /\ readyQueue' = Append(RemoveFromQueue(readyQueue, from), to)
       ELSE /\ state' = [state EXCEPT ![from] = "Blocked"]
            /\ blockedIn' = [blockedIn EXCEPT ![from] = "call"]
            /\ readyQueue' = RemoveFromQueue(readyQueue, from)
    /\ current' = "none"

\* SYS_Reply: send reply, server stays Running
SYS_Reply(from, to) ==
    /\ from /= to
    /\ state[from] = "Running"
    /\ current = from
    /\ queueLen[to] < MaxQueueLen
    /\ queueLen' = [queueLen EXCEPT ![to] = @ + 1]
    /\ IF state[to] = "Blocked"
       THEN /\ state' = [state EXCEPT ![to] = "Runnable"]
            /\ readyQueue' = Append(readyQueue, to)
            /\ blockedIn' = [blockedIn EXCEPT ![to] = "none"]
       ELSE /\ UNCHANGED <<state, readyQueue, blockedIn>>
    /\ UNCHANGED current

\* Timer preemption: yield + schedule atomically
Timer_Preempt ==
    /\ current /= "none"
    /\ state[current] = "Running"
    /\ LET newQueue == Append(readyQueue, current)
           next == Head(newQueue)
       IN
       /\ state' = [state EXCEPT ![current] = "Runnable", ![next] = "Running"]
       /\ readyQueue' = Tail(newQueue)
       /\ current' = next
       /\ blockedIn' = [blockedIn EXCEPT ![next] = "none"]
       /\ UNCHANGED queueLen

\* Process exit
ProcessExit(pid) ==
    /\ state[pid] = "Running"
    /\ current = pid
    /\ state' = [state EXCEPT ![pid] = "Dead"]
    /\ current' = "none"
    /\ blockedIn' = [blockedIn EXCEPT ![pid] = "none"]
    /\ UNCHANGED <<queueLen, readyQueue>>

(**************************************************************************)
(* Next State                                                             *)
(**************************************************************************)

Next ==
    \/ Sched_Schedule
    \/ Sched_Yield
    \/ Timer_Preempt
    \/ \E p \in Process : IPC_Receive(p)
    \/ \E p \in Process : ProcessExit(p)
    \/ \E s \in Process, r \in Process : SYS_Call(s, r)
    \/ \E s \in Process, r \in Process : SYS_Reply(s, r)

Spec == Init /\ [][Next]_vars

(**************************************************************************)
(* Safety Properties                                                      *)
(**************************************************************************)

MutualExclusion ==
    Cardinality({p \in Process : state[p] = "Running"}) <= 1

RunningIsCurrent ==
    \A p \in Process :
        state[p] = "Running" => current = p

CurrentIsRunning ==
    current /= "none" => state[current] = "Running"

RunnableInQueue ==
    \A p \in Process :
        state[p] = "Runnable" => InQueue(readyQueue, p)

BlockedNotInQueue ==
    \A p \in Process :
        state[p] = "Blocked" => ~InQueue(readyQueue, p)

DeadNotSchedulable ==
    \A p \in Process :
        state[p] = "Dead" => (~InQueue(readyQueue, p) /\ current /= p)

NoDuplicatesInQueue ==
    \A i, j \in 1..Len(readyQueue) :
        i /= j => readyQueue[i] /= readyQueue[j]

\* KEY PROPERTY: A process blocked in receive MUST have an empty queue.
\* If it has messages, ipc::send should have unblocked it.
ReceiveBlockedImpliesEmptyQueue ==
    \A p \in Process :
        (blockedIn[p] = "receive" /\ state[p] = "Blocked")
        => queueLen[p] = 0

========================================================================

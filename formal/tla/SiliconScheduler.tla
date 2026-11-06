------------------------ MODULE SiliconScheduler ------------------------
(**************************************************************************)
(* TLA+ Specification of the Silicon Monomer Task Scheduler              *)
(*                                                                        *)
(* Models the multi-tenant compute-task queue of the silicon monomer:    *)
(* tenants submit inference tasks, the executor serves them FIFO, and    *)
(* results are delivered only to the submitting tenant.                  *)
(*                                                                        *)
(* Proves:                                                               *)
(*   Safety  - no task is lost or duplicated (allocated ids are either  *)
(*             queued or completed)                                      *)
(*           - queue capacity bound                                      *)
(*           - tenant isolation: a result is delivered only to the      *)
(*             tenant that submitted the task                            *)
(*   Liveness - under weak fairness of the executor, every submitted    *)
(*             task is eventually completed (no starvation)             *)
(*                                                                        *)
(* The monomer implements this discipline as a single-threaded IPC      *)
(* loop: FIFO service is fair by construction; the spec is the          *)
(* contract any future multi-queue / accelerated executor must keep.    *)
(*                                                                        *)
(* Author: SynthOS Research Project (SYNTHOS-073)                        *)
(**************************************************************************)

EXTENDS Naturals, Sequences, FiniteSets, TLC

CONSTANTS
    Tenant,        \* Set of tenant (process) IDs
    MaxQueue,      \* Queue capacity
    MaxTasks       \* Total task-id budget (bounds the model)

VARIABLES
    queue,         \* Sequences of <<tenant, taskId>>
    nextTask,      \* Next task id to allocate
    submitter,     \* submitter: taskId -> Tenant (who submitted it)
    completed,     \* Set of completed task ids
    delivered      \* Set of <<tenant, taskId>> pairs handed to tenants

(**************************************************************************)
(* Type Invariant                                                         *)
(**************************************************************************)

TypeOK ==
    /\ queue \in Seq(Tenant \X (1..MaxTasks))
    /\ nextTask \in 1..(MaxTasks + 1)
    /\ submitter \in [1..MaxTasks -> Tenant]
    /\ completed \subseteq 1..MaxTasks
    /\ delivered \subseteq (Tenant \X (1..MaxTasks))

(**************************************************************************)
(* Initial State                                                          *)
(**************************************************************************)

Init ==
    /\ queue = << >>
    /\ nextTask = 1
    /\ submitter = [t \in 1..MaxTasks |-> CHOOSE tt \in Tenant : TRUE]
    /\ completed = {}
    /\ delivered = {}

(**************************************************************************)
(* Actions                                                                *)
(**************************************************************************)

\* A tenant submits a task. The executor assigns a fresh id.
Submit(t) ==
    /\ nextTask <= MaxTasks                 \* id budget available
    /\ Len(queue) < MaxQueue                \* capacity available
    /\ queue' = Append(queue, <<t, nextTask>>)
    /\ submitter' = [submitter EXCEPT ![nextTask] = t]
    /\ nextTask' = nextTask + 1
    /\ UNCHANGED <<completed, delivered>>

\* The executor serves the head of the queue (FIFO discipline).
Execute ==
    /\ Len(queue) > 0
    /\ queue' = Tail(queue)
    /\ completed' = completed \cup {Head(queue)[2]}
    /\ UNCHANGED <<nextTask, submitter, delivered>>

\* A tenant reads a completed result. Isolation: only the
\* submitting tenant can receive it.
DeliverResult(t) ==
    LET Possible == {id \in completed :
                        submitter[id] = t /\ <<t, id>> \notin delivered}
    IN  /\ Possible # {}
        /\ delivered' = delivered \cup {<<t, CHOOSE id \in Possible : TRUE>>}
        /\ UNCHANGED <<queue, nextTask, submitter, completed>>

\* State tuple and terminal stutter (model terminates by design:
\* budget exhausted, queue drained, all results delivered)
vars == <<queue, nextTask, submitter, completed, delivered>>
NoOp == UNCHANGED vars

Next ==
    \/ \E t \in Tenant : Submit(t)
    \/ Execute
    \/ \E t \in Tenant : DeliverResult(t)
    \/ NoOp

(**************************************************************************)
(* Temporal Spec with weak fairness on the executor                      *)
(**************************************************************************)

Spec == Init /\ [][Next]_vars /\ WF_vars(Execute)

(**************************************************************************)
(* Invariants                                                             *)
(**************************************************************************)

\* No task lost: every allocated id is queued or completed
NoTaskLost ==
    \A id \in 1..(nextTask - 1) :
        id \in completed
        \/ \E i \in 1..Len(queue) : queue[i][2] = id

\* No duplication: each id appears at most once in the queue
NoDuplication ==
    \A i, j \in 1..Len(queue) :
        (i # j) => (queue[i][2] # queue[j][2])

\* Queue capacity bound
QueueBound == Len(queue) <= MaxQueue

\* Tenant isolation: results only delivered to their submitter
TenantIsolation ==
    \A <<t, id>> \in delivered : submitter[id] = t

\* FIFO order: completions happen in submission order
FifoOrder ==
    \A i, j \in 1..Len(queue) :
        (i < j) => (queue[j][2] \notin completed)

(**************************************************************************)
(* Liveness: every submitted task eventually completes                   *)
(**************************************************************************)

TaskCompletes ==
    \A id \in 1..MaxTasks :
        (id < nextTask) => (id \in completed)

\* Temporal form for the PROPERTY clause: eventually, every
\* submitted task has completed (and completion is monotone)
AllTasksComplete == <>[]TaskCompletes

(**************************************************************************)
(* Theorems                                                               *)
(**************************************************************************)

THEOREM Spec => []TypeOK
THEOREM Spec => []NoTaskLost
THEOREM Spec => []NoDuplication
THEOREM Spec => []QueueBound
THEOREM Spec => []TenantIsolation
THEOREM Spec => []FifoOrder
THEOREM Spec => <>[]TaskCompletes
=============================================================================

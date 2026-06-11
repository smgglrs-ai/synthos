---------------------------- MODULE SyncIPC ----------------------------
(**************************************************************************)
(* TLA+ Specification of SynthOS Synchronous IPC (SYS_CALL / SYS_REPLY) *)
(*                                                                        *)
(* Models the synchronous RPC round-trip:                                 *)
(*   Caller: SYS_CALL → enqueue request → block → (rescheduled as        *)
(*           SYS_RECEIVE) → dequeue reply → return                       *)
(*   Server: SYS_RECEIVE → dequeue request → process → SYS_REPLY →      *)
(*           enqueue reply + unblock caller                               *)
(*                                                                        *)
(* The caller's saved context is rewritten (RIP-=2, RAX=SYS_RECEIVE,     *)
(* RDI=reply_ptr) so that when rescheduled it re-enters the syscall      *)
(* path as a receive, collecting the reply from its own queue.            *)
(*                                                                        *)
(* Invariants: TypeOK, CallReplyPtrSaved, CallTargetCleared,             *)
(*   NoReplyWithoutRequest, QueueBounded, NoSelfCall,                    *)
(*   PendingRequestConsistency                                           *)
(*                                                                        *)
(* Corresponds to:                                                        *)
(*   catalyst/src/syscall/ipc_syscalls.rs  (sys_call, sys_reply)          *)
(*   catalyst/src/ipc.rs                  (send, receive, set_blocked)   *)
(*   catalyst/src/scheduler.rs            (block, unblock, schedule)     *)
(*                                                                        *)
(* Author: SynthOS Research Project                                      *)
(* Version: Phase 25.5                                                   *)
(**************************************************************************)

EXTENDS Naturals, FiniteSets, Sequences, TLC

CONSTANTS
    Procs,          \* Set of process IDs (e.g. {1, 2, 3})
    MaxQueueSize    \* Maximum messages per process queue

VARIABLES
    state,          \* state[p] \in {"running", "blocked", "idle"}
    queue,          \* queue[p] = sequence of messages for process p
    callTarget,     \* callTarget[p] = server PID that p called (0 = not in call)
    callReplyPtr,   \* callReplyPtr[p] = saved reply_ptr for p (0 = none)
    replyFrom,      \* replyFrom[p] = PID that replied to p (0 = no reply yet)
    pendingReq,     \* pendingReq[p] = caller PID whose request p received (0 = none)
    running         \* The currently running process (0 = idle)

vars == <<state, queue, callTarget, callReplyPtr, replyFrom, pendingReq, running>>

(**************************************************************************)
(* Messages                                                              *)
(**************************************************************************)

\* Messages carry sender, type (request or reply), and a payload value
MsgTypes == {"request", "reply"}
Messages == [from: Procs, type: MsgTypes]

(**************************************************************************)
(* Type Invariant                                                        *)
(**************************************************************************)

TypeOK ==
    /\ state \in [Procs -> {"running", "blocked", "idle"}]
    /\ queue \in [Procs -> Seq(Messages)]
    /\ callTarget \in [Procs -> Procs \cup {0}]
    /\ callReplyPtr \in [Procs -> {0, 1}]
    /\ replyFrom \in [Procs -> Procs \cup {0}]
    /\ pendingReq \in [Procs -> Procs \cup {0}]
    /\ running \in Procs \cup {0}

(**************************************************************************)
(* Initial State                                                         *)
(**************************************************************************)

Init ==
    /\ state = [p \in Procs |-> "idle"]
    /\ queue = [p \in Procs |-> <<>>]
    /\ callTarget = [p \in Procs |-> 0]
    /\ callReplyPtr = [p \in Procs |-> 0]
    /\ replyFrom = [p \in Procs |-> 0]
    /\ pendingReq = [p \in Procs |-> 0]
    /\ running = 0

(**************************************************************************)
(* Scheduler                                                             *)
(**************************************************************************)

\* Schedule an idle process to run
Schedule(p) ==
    /\ running = 0
    /\ state[p] = "idle"
    /\ running' = p
    /\ state' = [state EXCEPT ![p] = "running"]
    /\ UNCHANGED <<queue, callTarget, callReplyPtr, replyFrom, pendingReq>>

\* Deschedule the running process (timer preemption)
Deschedule(p) ==
    /\ running = p
    /\ state[p] = "running"
    /\ running' = 0
    /\ state' = [state EXCEPT ![p] = "idle"]
    /\ UNCHANGED <<queue, callTarget, callReplyPtr, replyFrom, pendingReq>>

(**************************************************************************)
(* SYS_CALL — Synchronous RPC                                           *)
(* Caller sends request to target, saves reply_ptr, blocks.              *)
(* If target is blocked (waiting in SYS_RECEIVE), unblock it.            *)
(**************************************************************************)

SysCall(caller, target) ==
    /\ running = caller
    /\ state[caller] = "running"
    /\ caller # target
    /\ callTarget[caller] = 0               \* not already in a call
    /\ Len(queue[target]) < MaxQueueSize    \* target queue not full
    \* Enqueue request in target's queue
    /\ LET msg == [from |-> caller, type |-> "request"]
       IN queue' = [queue EXCEPT ![target] = Append(@, msg)]
    \* Save call state and block
    /\ callTarget' = [callTarget EXCEPT ![caller] = target]
    /\ callReplyPtr' = [callReplyPtr EXCEPT ![caller] = 1]
    /\ state' = [state EXCEPT ![caller] = "blocked",
                               \* If target was blocked (in SYS_RECEIVE), unblock it
                               ![target] = IF state[target] = "blocked"
                                           THEN "idle"
                                           ELSE state[target]]
    /\ running' = 0                         \* caller yields CPU
    /\ UNCHANGED <<replyFrom, pendingReq>>

(**************************************************************************)
(* SYS_RECEIVE — Dequeue a message                                       *)
(* If queue has a message, dequeue it and continue running.               *)
(* If queue is empty, block until a message arrives.                      *)
(**************************************************************************)

\* Receive succeeds — message available
SysReceive(p) ==
    /\ running = p
    /\ state[p] = "running"
    /\ queue[p] # <<>>
    /\ LET msg == Head(queue[p])
       IN /\ queue' = [queue EXCEPT ![p] = Tail(@)]
          \* Track who sent this request so we know who to reply to
          /\ IF msg.type = "request"
             THEN pendingReq' = [pendingReq EXCEPT ![p] = msg.from]
             ELSE pendingReq' = pendingReq
          \* If this is a reply arriving at a caller, record it
          /\ IF msg.type = "reply" /\ callTarget[p] # 0
             THEN /\ replyFrom' = [replyFrom EXCEPT ![p] = msg.from]
                  /\ callTarget' = [callTarget EXCEPT ![p] = 0]
                  /\ callReplyPtr' = [callReplyPtr EXCEPT ![p] = 0]
             ELSE /\ UNCHANGED <<replyFrom, callTarget, callReplyPtr>>
    /\ UNCHANGED <<state, running>>

\* Receive blocks — queue empty
SysReceiveBlock(p) ==
    /\ running = p
    /\ state[p] = "running"
    /\ queue[p] = <<>>
    /\ state' = [state EXCEPT ![p] = "blocked"]
    /\ running' = 0
    /\ UNCHANGED <<queue, callTarget, callReplyPtr, replyFrom, pendingReq>>

(**************************************************************************)
(* SYS_REPLY — Reply to a caller                                         *)
(* Server sends reply to the caller that sent the request.                *)
(* If caller is blocked (waiting for reply), unblock it.                  *)
(**************************************************************************)

SysReply(server, caller) ==
    /\ running = server
    /\ state[server] = "running"
    /\ server # caller
    /\ pendingReq[server] = caller          \* server has a pending request from caller
    /\ callTarget[caller] = server          \* caller is waiting for reply from this server
    /\ Len(queue[caller]) < MaxQueueSize    \* caller queue not full
    \* Enqueue reply in caller's queue
    /\ LET msg == [from |-> server, type |-> "reply"]
       IN queue' = [queue EXCEPT ![caller] = Append(@, msg)]
    \* Unblock caller if blocked; clear pending request
    /\ state' = [state EXCEPT ![caller] = IF state[caller] = "blocked"
                                           THEN "idle"
                                           ELSE state[caller]]
    /\ pendingReq' = [pendingReq EXCEPT ![server] = 0]
    /\ UNCHANGED <<callTarget, callReplyPtr, replyFrom, running>>

(**************************************************************************)
(* Caller resumes as SYS_RECEIVE after being unblocked                   *)
(* This models the RIP-=2, RAX=SYS_RECEIVE context rewrite.             *)
(* When the scheduler reschedules a caller, it re-enters as RECEIVE.     *)
(**************************************************************************)

\* Modeled as: when a blocked caller with callTarget#0 becomes idle
\* and then is scheduled, it can execute SysReceive to collect the reply.
\* The Schedule + SysReceive sequence models the context rewrite.

(**************************************************************************)
(* Next-State Relation                                                   *)
(**************************************************************************)

Next ==
    \/ \E p \in Procs : Schedule(p)
    \/ \E p \in Procs : Deschedule(p)
    \/ \E caller, target \in Procs : SysCall(caller, target)
    \/ \E p \in Procs : SysReceive(p)
    \/ \E p \in Procs : SysReceiveBlock(p)
    \/ \E server, caller \in Procs : SysReply(server, caller)

Spec == Init /\ [][Next]_vars

(**************************************************************************)
(* Safety Invariants                                                     *)
(**************************************************************************)

\* An outstanding call always has reply_ptr saved
CallReplyPtrSaved ==
    \A p \in Procs :
        callTarget[p] # 0 => callReplyPtr[p] = 1

\* No new SYS_CALL while one is outstanding
\* (enforced by SysCall guard: callTarget[caller] = 0)
\* This invariant checks that callTarget is cleared only by receiving the reply
CallTargetCleared ==
    \A p \in Procs :
        (callTarget[p] = 0) => (callReplyPtr[p] = 0)

\* No reply without a preceding request — server can only reply
\* to a caller that actually called it
NoReplyWithoutRequest ==
    \A s \in Procs, c \in Procs :
        (pendingReq[s] = c /\ c # 0) => callTarget[c] = s

\* Queue length never exceeds maximum
QueueBounded ==
    \A p \in Procs : Len(queue[p]) <= MaxQueueSize

\* No self-calls
NoSelfCall ==
    \A p \in Procs : callTarget[p] # p

\* Pending request consistency — if server has pendingReq from caller,
\* caller must be in a call to that server
PendingRequestConsistency ==
    \A s \in Procs :
        pendingReq[s] # 0 => callTarget[pendingReq[s]] = s

\* Aggregate invariant
Invariant ==
    /\ TypeOK
    /\ CallReplyPtrSaved
    /\ CallTargetCleared
    /\ NoReplyWithoutRequest
    /\ QueueBounded
    /\ NoSelfCall
    /\ PendingRequestConsistency

=============================================================================

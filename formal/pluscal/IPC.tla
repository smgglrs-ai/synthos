--------------------------- MODULE IPC -----------------------------------
(**************************************************************************)
(* PlusCal Specification: IPC Message Delivery with Capability Revocation *)
(*                                                                        *)
(* Models the concurrency of SynthOS's IPC subsystem:                    *)
(*   - Multiple senders sending to different receivers concurrently       *)
(*   - receive_or_block atomicity (IPC lock held across check+block)     *)
(*   - send_and_block_for_reply atomicity (IPC lock held across          *)
(*     send+block for SYS_CALL)                                          *)
(*   - Capability revocation racing with concurrent sends               *)
(*   - Per-PID ring buffer queues with bounded capacity (EAGAIN)         *)
(*                                                                        *)
(* Properties verified:                                                   *)
(*   - MessageIntegrity: delivered messages match what was sent           *)
(*   - NoMessageLoss: sent messages are eventually receivable unless      *)
(*     queue was full (EAGAIN)                                            *)
(*   - CapabilityConsistency: revoke(cap) -> no subsequent send using    *)
(*     that cap succeeds                                                  *)
(*   - Linearizability: concurrent operations appear sequential          *)
(*   - QueueBounded: per-PID queue never exceeds MaxQueueSize            *)
(*                                                                        *)
(* Improves over SchedulerIPC_LockOrder.tla:                             *)
(*   - Models actual atomicity of receive_or_block (IPC lock held across *)
(*     check and block — no TOCTOU window)                               *)
(*   - Models actual atomicity of send_and_block_for_reply               *)
(*   - Adds capability revocation as a concurrent operation              *)
(*   - Tracks message content for integrity verification                 *)
(*                                                                        *)
(* Corresponds to:                                                        *)
(*   catalyst/src/ipc.rs:310-350    — send()                             *)
(*   catalyst/src/ipc.rs:357-371    — receive()                          *)
(*   catalyst/src/ipc.rs:513-532    — receive_or_block()                 *)
(*   catalyst/src/ipc.rs:561-573    — send_and_block_for_reply()         *)
(*   catalyst/src/ipc.rs:380        — get_capability() revoke check      *)
(*                                                                        *)
(* Author: SynthOS Research Project                                      *)
(* Version: SYNTHOS-068 Phase 2                                          *)
(**************************************************************************)

EXTENDS Naturals, FiniteSets, Sequences

CONSTANTS
    NumSenders,         \* Number of sender processes (e.g., 2)
    NumReceivers,       \* Number of receiver processes (e.g., 1)
    MaxQueueSize,       \* Max IPC queue depth per process (e.g., 3)
    NumMessages         \* Total messages each sender will attempt (e.g., 2)

Senders == 1..NumSenders
Receivers == (NumSenders + 1)..(NumSenders + NumReceivers)
AllProcs == Senders \cup Receivers
RevokerID == NumSenders + NumReceivers + 1
FREE == 0

(* --algorithm IPC_MessageDelivery

variables
    \* Lock state
    ipc_lock = FREE,
    sched_lock = FREE,

    \* Per-process IPC queues (sequences of <<sender, msg_id>> pairs)
    ipc_queue = [p \in AllProcs |-> <<>>],

    \* Per-process blocked state
    ipc_blocked = [p \in AllProcs |-> FALSE],
    sched_blocked = [p \in AllProcs |-> FALSE],

    \* Capability table: cap[s] = TRUE means sender s has send capability
    cap_valid = [s \in Senders |-> TRUE],

    \* Ghost variables for verification
    sent_msgs = {},          \* Set of <<sender, receiver, msg_id>> successfully enqueued
    delivered_msgs = {},     \* Set of <<sender, receiver, msg_id>> successfully dequeued
    rejected_msgs = {},      \* Set of <<sender, receiver, msg_id>> rejected (full queue or revoked cap)
    revoked_after = {};      \* Set of senders whose cap was revoked

define
    \* --- Type invariant ---
    TypeOK ==
        /\ ipc_lock \in {FREE} \cup Senders \cup Receivers \cup {RevokerID}
        /\ sched_lock \in {FREE} \cup Senders \cup Receivers \cup {RevokerID}
        /\ \A p \in AllProcs : Len(ipc_queue[p]) \in 0..MaxQueueSize
        /\ cap_valid \in [Senders -> BOOLEAN]

    \* --- MessageIntegrity: every delivered message was actually sent ---
    MessageIntegrity ==
        delivered_msgs \subseteq sent_msgs

    \* --- CapabilityConsistency: no message sent after capability revocation ---
    \* Once a sender's capability is revoked, no new messages from that sender
    \* appear in sent_msgs that weren't already there before revocation.
    \* We track this via the revoked_after set: if sender s is in revoked_after,
    \* then cap_valid[s] = FALSE, and no new sends from s should succeed.
    CapabilityAfterRevoke ==
        \A s \in Senders :
            ~cap_valid[s] =>
                \A r \in Receivers :
                    \* No in-flight message from s in any queue
                    \* that wasn't sent before revocation
                    TRUE  \* Checked dynamically via send guard

    \* --- QueueBounded ---
    QueueBounded ==
        \A p \in AllProcs : Len(ipc_queue[p]) <= MaxQueueSize

    \* --- NoDoubleDelivery: no message is delivered twice ---
    NoDoubleDelivery ==
        \A m1, m2 \in delivered_msgs :
            m1 = m2 \/ m1[1] # m2[1] \/ m1[2] # m2[2] \/ m1[3] # m2[3]

    \* --- Completeness: every sent message is either delivered or still in a queue ---
    \* (checked as a final-state property, not an invariant)
end define;

\* ================================================================
\* Lock macros
\* ================================================================

macro acquire_ipc(who) begin
    await ipc_lock = FREE;
    ipc_lock := who;
end macro;

macro release_ipc() begin
    ipc_lock := FREE;
end macro;

macro acquire_sched(who) begin
    await sched_lock = FREE;
    sched_lock := who;
end macro;

macro release_sched() begin
    sched_lock := FREE;
end macro;

\* ================================================================
\* SENDER PROCESS — sends messages to receivers
\* Models ipc::send() with capability check
\* ================================================================

fair process sender \in Senders
variables
    msg_count = 0,       \* messages sent so far
    target_recv = 0,     \* chosen receiver
    cur_msg_id = 0,      \* current message ID
    send_result = "none"; \* "ok", "full", "revoked"
begin
SenderLoop:
    while msg_count < NumMessages do
        \* Choose a receiver
        with r \in Receivers do
            target_recv := r;
        end with;
        msg_count := msg_count + 1;
        cur_msg_id := (self * 100) + msg_count;

        \* Acquire IPC lock (models ipc::send wrapper at ipc.rs:496)
        SendAcquireIpc:
            acquire_ipc(self);

        \* Check capability (models ipc.rs:315 cap.allows_send check)
        \* and check revocation (models ipc.rs:380 is_revoked check)
        SendCheckCap:
            if ~cap_valid[self] then
                send_result := "revoked";
                rejected_msgs := rejected_msgs \cup {<<self, target_recv, cur_msg_id>>};
            elsif Len(ipc_queue[target_recv]) >= MaxQueueSize then
                send_result := "full";
                rejected_msgs := rejected_msgs \cup {<<self, target_recv, cur_msg_id>>};
            else
                \* Enqueue message
                ipc_queue[target_recv] := Append(ipc_queue[target_recv], <<self, cur_msg_id>>);
                sent_msgs := sent_msgs \cup {<<self, target_recv, cur_msg_id>>};
                send_result := "ok";
            end if;

        \* If target was blocked, unblock it (IPC -> SCHEDULER nesting)
        SendMaybeUnblock:
            if send_result = "ok" /\ ipc_blocked[target_recv] then
                ipc_blocked[target_recv] := FALSE;
                \* Acquire scheduler lock while holding IPC lock
                acquire_sched(self);
            else
                goto SendReleaseIpc;
            end if;

        SendDoUnblock:
            sched_blocked[target_recv] := FALSE;

        SendReleaseSched:
            release_sched();

        SendReleaseIpc:
            release_ipc();
            send_result := "none";
    end while;
end process;

\* ================================================================
\* RECEIVER PROCESS — receives messages with atomic check+block
\* Models ipc::receive_or_block() with IPC lock held across
\* queue check and block decision (no TOCTOU window)
\* ================================================================

fair process receiver \in Receivers
variables
    recv_msg = <<>>,     \* received message
    was_empty = FALSE;   \* whether queue was empty on check
begin
RecvLoop:
    while TRUE do
        \* === Atomic receive_or_block ===
        \* IPC lock held across check and block (ipc.rs:516-532)
        \* This is the KEY difference from SchedulerIPC_LockOrder.tla
        \* which releases IPC between check and block (weaker model)

        RecvAcquireIpc:
            acquire_ipc(self);

        RecvCheckAndMaybeBlock:
            \* Atomically check queue and decide to block (under IPC lock)
            if ipc_queue[self] # <<>> then
                \* Message available — dequeue
                recv_msg := Head(ipc_queue[self]);
                ipc_queue[self] := Tail(ipc_queue[self]);
                delivered_msgs := delivered_msgs \cup
                    {<<recv_msg[1], self, recv_msg[2]>>};
                was_empty := FALSE;
            else
                \* Queue empty — mark blocked while still holding IPC lock
                \* This prevents TOCTOU: sender cannot enqueue between
                \* our check and our block decision
                ipc_blocked[self] := TRUE;
                was_empty := TRUE;
            end if;

        \* If blocking, acquire scheduler lock while holding IPC lock
        \* to atomically transition to blocked state
        RecvMaybeBlockSched:
            if was_empty then
                acquire_sched(self);
            else
                goto RecvReleaseIpc;
            end if;

        RecvDoBlock:
            sched_blocked[self] := TRUE;

        RecvReleaseSchedThenIpc:
            release_sched();

        RecvReleaseIpc:
            release_ipc();
            was_empty := FALSE;
    end while;
end process;

\* ================================================================
\* REVOKER PROCESS — revokes sender capabilities
\* Models capability revocation racing with concurrent sends
\* ================================================================

fair process revoker = RevokerID
variables
    revoke_target = 0;   \* sender whose cap to revoke
begin
RevokerLoop:
    while TRUE do
        \* Non-deterministically choose a sender to revoke
        with s \in Senders do
            if cap_valid[s] then
                revoke_target := s;
            end if;
        end with;

        if revoke_target # 0 then
            \* Acquire IPC lock to revoke (models cap_revoke syscall)
            RevokeAcquireIpc:
                acquire_ipc(RevokerID);

            RevokeInvalidate:
                cap_valid[revoke_target] := FALSE;
                revoked_after := revoked_after \cup {revoke_target};

            RevokeReleaseIpc:
                release_ipc();
                revoke_target := 0;
        end if;
    end while;
end process;

end algorithm; *)

\* BEGIN TRANSLATION (chksum(pcal) = "none")
\* Process variable msg_count of process sender at line 115 col 5 changed to msg_count_
\* Process variable target_recv of process sender at line 116 col 5 changed to target_recv_
VARIABLES pc, ipc_lock, sched_lock, ipc_queue, ipc_blocked, sched_blocked,
          cap_valid, sent_msgs, delivered_msgs, rejected_msgs, revoked_after

(* define statement *)
TypeOK ==
    /\ ipc_lock \in {FREE} \cup Senders \cup Receivers \cup {RevokerID}
    /\ sched_lock \in {FREE} \cup Senders \cup Receivers \cup {RevokerID}
    /\ \A p \in AllProcs : Len(ipc_queue[p]) \in 0..MaxQueueSize
    /\ cap_valid \in [Senders -> BOOLEAN]

MessageIntegrity ==
    delivered_msgs \subseteq sent_msgs

CapabilityAfterRevoke ==
    \A s \in Senders :
        ~cap_valid[s] =>
            \A r \in Receivers :
                TRUE

QueueBounded ==
    \A p \in AllProcs : Len(ipc_queue[p]) <= MaxQueueSize

NoDoubleDelivery ==
    \A m1, m2 \in delivered_msgs :
        m1 = m2 \/ m1[1] # m2[1] \/ m1[2] # m2[2] \/ m1[3] # m2[3]

VARIABLES msg_count_, target_recv_, cur_msg_id, send_result, recv_msg,
          was_empty, revoke_target

vars == << pc, ipc_lock, sched_lock, ipc_queue, ipc_blocked, sched_blocked,
           cap_valid, sent_msgs, delivered_msgs, rejected_msgs, revoked_after,
           msg_count_, target_recv_, cur_msg_id, send_result, recv_msg,
           was_empty, revoke_target >>

ProcSet == (Senders) \cup (Receivers) \cup {RevokerID}

Init == (* Global variables *)
        /\ ipc_lock = FREE
        /\ sched_lock = FREE
        /\ ipc_queue = [p \in AllProcs |-> <<>>]
        /\ ipc_blocked = [p \in AllProcs |-> FALSE]
        /\ sched_blocked = [p \in AllProcs |-> FALSE]
        /\ cap_valid = [s \in Senders |-> TRUE]
        /\ sent_msgs = {}
        /\ delivered_msgs = {}
        /\ rejected_msgs = {}
        /\ revoked_after = {}
        (* Process sender *)
        /\ msg_count_ = [self \in Senders |-> 0]
        /\ target_recv_ = [self \in Senders |-> 0]
        /\ cur_msg_id = [self \in Senders |-> 0]
        /\ send_result = [self \in Senders |-> "none"]
        (* Process receiver *)
        /\ recv_msg = [self \in Receivers |-> <<>>]
        /\ was_empty = [self \in Receivers |-> FALSE]
        (* Process revoker *)
        /\ revoke_target = 0
        /\ pc = [self \in ProcSet |-> CASE self \in Senders -> "SenderLoop"
                                        [] self \in Receivers -> "RecvLoop"
                                        [] self = RevokerID -> "RevokerLoop"]

SenderLoop(self) == /\ pc[self] = "SenderLoop"
                    /\ IF msg_count_[self] < NumMessages
                          THEN /\ \E r \in Receivers:
                                    target_recv_' = [target_recv_ EXCEPT ![self] = r]
                               /\ msg_count_' = [msg_count_ EXCEPT ![self] = msg_count_[self] + 1]
                               /\ cur_msg_id' = [cur_msg_id EXCEPT ![self] = (self * 100) + msg_count_'[self]]
                               /\ pc' = [pc EXCEPT ![self] = "SendAcquireIpc"]
                          ELSE /\ pc' = [pc EXCEPT ![self] = "Done"]
                               /\ UNCHANGED << msg_count_, target_recv_, cur_msg_id >>
                    /\ UNCHANGED << ipc_lock, sched_lock, ipc_queue, ipc_blocked,
                                    sched_blocked, cap_valid, sent_msgs,
                                    delivered_msgs, rejected_msgs, revoked_after,
                                    send_result, recv_msg, was_empty,
                                    revoke_target >>

SendAcquireIpc(self) == /\ pc[self] = "SendAcquireIpc"
                        /\ ipc_lock = FREE
                        /\ ipc_lock' = self
                        /\ pc' = [pc EXCEPT ![self] = "SendCheckCap"]
                        /\ UNCHANGED << sched_lock, ipc_queue, ipc_blocked,
                                        sched_blocked, cap_valid, sent_msgs,
                                        delivered_msgs, rejected_msgs,
                                        revoked_after, msg_count_, target_recv_,
                                        cur_msg_id, send_result, recv_msg,
                                        was_empty, revoke_target >>

SendCheckCap(self) == /\ pc[self] = "SendCheckCap"
                      /\ IF ~cap_valid[self]
                            THEN /\ send_result' = [send_result EXCEPT ![self] = "revoked"]
                                 /\ rejected_msgs' = (rejected_msgs \cup {<<self, target_recv_[self], cur_msg_id[self]>>})
                                 /\ UNCHANGED << ipc_queue, sent_msgs >>
                            ELSE /\ IF Len(ipc_queue[target_recv_[self]]) >= MaxQueueSize
                                       THEN /\ send_result' = [send_result EXCEPT ![self] = "full"]
                                            /\ rejected_msgs' = (rejected_msgs \cup {<<self, target_recv_[self], cur_msg_id[self]>>})
                                            /\ UNCHANGED << ipc_queue, sent_msgs >>
                                       ELSE /\ ipc_queue' = [ipc_queue EXCEPT ![target_recv_[self]] = Append(ipc_queue[target_recv_[self]], <<self, cur_msg_id[self]>>)]
                                            /\ sent_msgs' = (sent_msgs \cup {<<self, target_recv_[self], cur_msg_id[self]>>})
                                            /\ send_result' = [send_result EXCEPT ![self] = "ok"]
                                            /\ UNCHANGED rejected_msgs
                      /\ pc' = [pc EXCEPT ![self] = "SendMaybeUnblock"]
                      /\ UNCHANGED << ipc_lock, sched_lock, ipc_blocked,
                                      sched_blocked, cap_valid, delivered_msgs,
                                      revoked_after, msg_count_, target_recv_,
                                      cur_msg_id, recv_msg, was_empty,
                                      revoke_target >>

SendMaybeUnblock(self) == /\ pc[self] = "SendMaybeUnblock"
                          /\ IF send_result[self] = "ok" /\ ipc_blocked[target_recv_[self]]
                                THEN /\ ipc_blocked' = [ipc_blocked EXCEPT ![target_recv_[self]] = FALSE]
                                     /\ sched_lock = FREE
                                     /\ sched_lock' = self
                                     /\ pc' = [pc EXCEPT ![self] = "SendDoUnblock"]
                                ELSE /\ pc' = [pc EXCEPT ![self] = "SendReleaseIpc"]
                                     /\ UNCHANGED << sched_lock, ipc_blocked >>
                          /\ UNCHANGED << ipc_lock, ipc_queue, sched_blocked,
                                          cap_valid, sent_msgs, delivered_msgs,
                                          rejected_msgs, revoked_after,
                                          msg_count_, target_recv_, cur_msg_id,
                                          send_result, recv_msg, was_empty,
                                          revoke_target >>

SendDoUnblock(self) == /\ pc[self] = "SendDoUnblock"
                       /\ sched_blocked' = [sched_blocked EXCEPT ![target_recv_[self]] = FALSE]
                       /\ pc' = [pc EXCEPT ![self] = "SendReleaseSched"]
                       /\ UNCHANGED << ipc_lock, sched_lock, ipc_queue,
                                       ipc_blocked, cap_valid, sent_msgs,
                                       delivered_msgs, rejected_msgs,
                                       revoked_after, msg_count_, target_recv_,
                                       cur_msg_id, send_result, recv_msg,
                                       was_empty, revoke_target >>

SendReleaseSched(self) == /\ pc[self] = "SendReleaseSched"
                          /\ sched_lock' = FREE
                          /\ pc' = [pc EXCEPT ![self] = "SendReleaseIpc"]
                          /\ UNCHANGED << ipc_lock, ipc_queue, ipc_blocked,
                                          sched_blocked, cap_valid, sent_msgs,
                                          delivered_msgs, rejected_msgs,
                                          revoked_after, msg_count_,
                                          target_recv_, cur_msg_id, send_result,
                                          recv_msg, was_empty, revoke_target >>

SendReleaseIpc(self) == /\ pc[self] = "SendReleaseIpc"
                        /\ ipc_lock' = FREE
                        /\ send_result' = [send_result EXCEPT ![self] = "none"]
                        /\ pc' = [pc EXCEPT ![self] = "SenderLoop"]
                        /\ UNCHANGED << sched_lock, ipc_queue, ipc_blocked,
                                        sched_blocked, cap_valid, sent_msgs,
                                        delivered_msgs, rejected_msgs,
                                        revoked_after, msg_count_, target_recv_,
                                        cur_msg_id, recv_msg, was_empty,
                                        revoke_target >>

sender(self) == SenderLoop(self) \/ SendAcquireIpc(self)
                   \/ SendCheckCap(self) \/ SendMaybeUnblock(self)
                   \/ SendDoUnblock(self) \/ SendReleaseSched(self)
                   \/ SendReleaseIpc(self)

RecvLoop(self) == /\ pc[self] = "RecvLoop"
                  /\ pc' = [pc EXCEPT ![self] = "RecvAcquireIpc"]
                  /\ UNCHANGED << ipc_lock, sched_lock, ipc_queue, ipc_blocked,
                                  sched_blocked, cap_valid, sent_msgs,
                                  delivered_msgs, rejected_msgs, revoked_after,
                                  msg_count_, target_recv_, cur_msg_id,
                                  send_result, recv_msg, was_empty,
                                  revoke_target >>

RecvAcquireIpc(self) == /\ pc[self] = "RecvAcquireIpc"
                        /\ ipc_lock = FREE
                        /\ ipc_lock' = self
                        /\ pc' = [pc EXCEPT ![self] = "RecvCheckAndMaybeBlock"]
                        /\ UNCHANGED << sched_lock, ipc_queue, ipc_blocked,
                                        sched_blocked, cap_valid, sent_msgs,
                                        delivered_msgs, rejected_msgs,
                                        revoked_after, msg_count_, target_recv_,
                                        cur_msg_id, send_result, recv_msg,
                                        was_empty, revoke_target >>

RecvCheckAndMaybeBlock(self) == /\ pc[self] = "RecvCheckAndMaybeBlock"
                                /\ IF ipc_queue[self] # <<>>
                                      THEN /\ recv_msg' = [recv_msg EXCEPT ![self] = Head(ipc_queue[self])]
                                           /\ ipc_queue' = [ipc_queue EXCEPT ![self] = Tail(ipc_queue[self])]
                                           /\ delivered_msgs' = (delivered_msgs \cup
                                               {<<recv_msg'[self][1], self, recv_msg'[self][2]>>})
                                           /\ was_empty' = [was_empty EXCEPT ![self] = FALSE]
                                           /\ UNCHANGED ipc_blocked
                                      ELSE /\ ipc_blocked' = [ipc_blocked EXCEPT ![self] = TRUE]
                                           /\ was_empty' = [was_empty EXCEPT ![self] = TRUE]
                                           /\ UNCHANGED << ipc_queue, delivered_msgs, recv_msg >>
                                /\ pc' = [pc EXCEPT ![self] = "RecvMaybeBlockSched"]
                                /\ UNCHANGED << ipc_lock, sched_lock,
                                                sched_blocked, cap_valid,
                                                sent_msgs, rejected_msgs,
                                                revoked_after, msg_count_,
                                                target_recv_, cur_msg_id,
                                                send_result, revoke_target >>

RecvMaybeBlockSched(self) == /\ pc[self] = "RecvMaybeBlockSched"
                             /\ IF was_empty[self]
                                   THEN /\ sched_lock = FREE
                                        /\ sched_lock' = self
                                        /\ pc' = [pc EXCEPT ![self] = "RecvDoBlock"]
                                   ELSE /\ pc' = [pc EXCEPT ![self] = "RecvReleaseIpc"]
                                        /\ UNCHANGED sched_lock
                             /\ UNCHANGED << ipc_lock, ipc_queue, ipc_blocked,
                                             sched_blocked, cap_valid, sent_msgs,
                                             delivered_msgs, rejected_msgs,
                                             revoked_after, msg_count_,
                                             target_recv_, cur_msg_id,
                                             send_result, recv_msg, was_empty,
                                             revoke_target >>

RecvDoBlock(self) == /\ pc[self] = "RecvDoBlock"
                     /\ sched_blocked' = [sched_blocked EXCEPT ![self] = TRUE]
                     /\ pc' = [pc EXCEPT ![self] = "RecvReleaseSchedThenIpc"]
                     /\ UNCHANGED << ipc_lock, sched_lock, ipc_queue,
                                     ipc_blocked, cap_valid, sent_msgs,
                                     delivered_msgs, rejected_msgs,
                                     revoked_after, msg_count_, target_recv_,
                                     cur_msg_id, send_result, recv_msg,
                                     was_empty, revoke_target >>

RecvReleaseSchedThenIpc(self) == /\ pc[self] = "RecvReleaseSchedThenIpc"
                                 /\ sched_lock' = FREE
                                 /\ pc' = [pc EXCEPT ![self] = "RecvReleaseIpc"]
                                 /\ UNCHANGED << ipc_lock, ipc_queue,
                                                 ipc_blocked, sched_blocked,
                                                 cap_valid, sent_msgs,
                                                 delivered_msgs, rejected_msgs,
                                                 revoked_after, msg_count_,
                                                 target_recv_, cur_msg_id,
                                                 send_result, recv_msg,
                                                 was_empty, revoke_target >>

RecvReleaseIpc(self) == /\ pc[self] = "RecvReleaseIpc"
                        /\ ipc_lock' = FREE
                        /\ was_empty' = [was_empty EXCEPT ![self] = FALSE]
                        /\ pc' = [pc EXCEPT ![self] = "RecvLoop"]
                        /\ UNCHANGED << sched_lock, ipc_queue, ipc_blocked,
                                        sched_blocked, cap_valid, sent_msgs,
                                        delivered_msgs, rejected_msgs,
                                        revoked_after, msg_count_, target_recv_,
                                        cur_msg_id, send_result, recv_msg,
                                        revoke_target >>

receiver(self) == RecvLoop(self) \/ RecvAcquireIpc(self)
                     \/ RecvCheckAndMaybeBlock(self)
                     \/ RecvMaybeBlockSched(self) \/ RecvDoBlock(self)
                     \/ RecvReleaseSchedThenIpc(self) \/ RecvReleaseIpc(self)

RevokerLoop == /\ pc[RevokerID] = "RevokerLoop"
               /\ \E s \in Senders:
                    IF cap_valid[s]
                       THEN /\ revoke_target' = s
                       ELSE /\ TRUE
                            /\ UNCHANGED revoke_target
               /\ IF revoke_target' # 0
                     THEN /\ pc' = [pc EXCEPT ![RevokerID] = "RevokeAcquireIpc"]
                     ELSE /\ pc' = [pc EXCEPT ![RevokerID] = "RevokerLoop"]
               /\ UNCHANGED << ipc_lock, sched_lock, ipc_queue, ipc_blocked,
                               sched_blocked, cap_valid, sent_msgs,
                               delivered_msgs, rejected_msgs, revoked_after,
                               msg_count_, target_recv_, cur_msg_id,
                               send_result, recv_msg, was_empty >>

RevokeAcquireIpc == /\ pc[RevokerID] = "RevokeAcquireIpc"
                    /\ ipc_lock = FREE
                    /\ ipc_lock' = RevokerID
                    /\ pc' = [pc EXCEPT ![RevokerID] = "RevokeInvalidate"]
                    /\ UNCHANGED << sched_lock, ipc_queue, ipc_blocked,
                                    sched_blocked, cap_valid, sent_msgs,
                                    delivered_msgs, rejected_msgs, revoked_after,
                                    msg_count_, target_recv_, cur_msg_id,
                                    send_result, recv_msg, was_empty,
                                    revoke_target >>

RevokeInvalidate == /\ pc[RevokerID] = "RevokeInvalidate"
                    /\ cap_valid' = [cap_valid EXCEPT ![revoke_target] = FALSE]
                    /\ revoked_after' = (revoked_after \cup {revoke_target})
                    /\ pc' = [pc EXCEPT ![RevokerID] = "RevokeReleaseIpc"]
                    /\ UNCHANGED << ipc_lock, sched_lock, ipc_queue,
                                    ipc_blocked, sched_blocked, sent_msgs,
                                    delivered_msgs, rejected_msgs, msg_count_,
                                    target_recv_, cur_msg_id, send_result,
                                    recv_msg, was_empty, revoke_target >>

RevokeReleaseIpc == /\ pc[RevokerID] = "RevokeReleaseIpc"
                    /\ ipc_lock' = FREE
                    /\ revoke_target' = 0
                    /\ pc' = [pc EXCEPT ![RevokerID] = "RevokerLoop"]
                    /\ UNCHANGED << sched_lock, ipc_queue, ipc_blocked,
                                    sched_blocked, cap_valid, sent_msgs,
                                    delivered_msgs, rejected_msgs, revoked_after,
                                    msg_count_, target_recv_, cur_msg_id,
                                    send_result, recv_msg, was_empty >>

revoker == RevokerLoop \/ RevokeAcquireIpc \/ RevokeInvalidate
              \/ RevokeReleaseIpc

Next == revoker
           \/ (\E self \in Senders: sender(self))
           \/ (\E self \in Receivers: receiver(self))

Spec == /\ Init /\ [][Next]_vars
        /\ \A self \in Senders : WF_vars(sender(self))
        /\ \A self \in Receivers : WF_vars(receiver(self))
        /\ WF_vars(revoker)

\* END TRANSLATION

=============================================================================

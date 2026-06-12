---- MODULE ManifestEnforcement ----
\* Phase 26: Manifest-based intent enforcement for IPC and capabilities.
\*
\* Models kernel-cached manifest enforcement: each process has a set of
\* allowed IPC targets. Privileged processes bypass all checks. Replies
\* are always unrestricted. Capability operations are gated by the same
\* manifest target set.
\*
\* Model: 3 processes (p1=privileged, p2 may reach p3, p3 may reach nobody)

EXTENDS Integers, Sequences, FiniteSets, TLC

CONSTANTS p1, p2, p3

Process == {p1, p2, p3}
Privileged == {p1}
MaxQueueSize == 3

\* p1: privileged, bypass checked elsewhere; manifest says {p2,p3}
\* p2: may send to p3 only
\* p3: may send to nobody (empty manifest)
ManifestTargets == (p1 :> {p2, p3} @@ p2 :> {p3} @@ p3 :> {})

VARIABLES
    messageQueues,
    capTable,
    replyPending

vars == <<messageQueues, capTable, replyPending>>

TypeOK ==
    /\ \A p \in Process: messageQueues[p] \in Seq(Process)
    /\ \A p \in Process: Len(messageQueues[p]) <= MaxQueueSize
    /\ \A p \in Process: capTable[p] \subseteq Process
    /\ \A p \in Process: replyPending[p] \subseteq Process

Init ==
    /\ messageQueues = [p \in Process |-> <<>>]
    /\ capTable = [p \in Process |-> {}]
    /\ replyPending = [p \in Process |-> {}]

\* --- Actions ---

Send(sender, target) ==
    /\ sender # target
    /\ sender \in Privileged \/ target \in ManifestTargets[sender]
    /\ Len(messageQueues[target]) < MaxQueueSize
    /\ messageQueues' = [messageQueues EXCEPT ![target] = Append(@, sender)]
    /\ UNCHANGED <<capTable, replyPending>>

Call(caller, target) ==
    /\ caller # target
    /\ caller \in Privileged \/ target \in ManifestTargets[caller]
    /\ Len(messageQueues[target]) < MaxQueueSize
    /\ messageQueues' = [messageQueues EXCEPT ![target] = Append(@, caller)]
    /\ replyPending' = [replyPending EXCEPT ![caller] = @ \cup {target}]
    /\ UNCHANGED <<capTable>>

Reply(replier, caller) ==
    /\ replier \in replyPending[caller]
    /\ replyPending' = [replyPending EXCEPT ![caller] = @ \ {replier}]
    /\ UNCHANGED <<messageQueues, capTable>>

Receive(receiver) ==
    /\ Len(messageQueues[receiver]) > 0
    /\ messageQueues' = [messageQueues EXCEPT ![receiver] = Tail(@)]
    /\ UNCHANGED <<capTable, replyPending>>

DeriveCap(granter, target) ==
    /\ granter # target
    /\ granter \in Privileged \/ target \in ManifestTargets[granter]
    /\ capTable' = [capTable EXCEPT ![target] = @ \cup {granter}]
    /\ UNCHANGED <<messageQueues, replyPending>>

\* --- Specification ---

Next ==
    \/ \E s, t \in Process: Send(s, t)
    \/ \E s, t \in Process: Call(s, t)
    \/ \E s, t \in Process: Reply(s, t)
    \/ \E r \in Process: Receive(r)
    \/ \E g, t \in Process: DeriveCap(g, t)

Spec == Init /\ [][Next]_vars

\* --- Invariants ---

\* Every message in any queue was sent by someone allowed to reach the queue owner
SendersAllowed ==
    \A target \in Process:
        \A i \in 1..Len(messageQueues[target]):
            LET sender == messageQueues[target][i]
            IN sender \in Privileged \/ target \in ManifestTargets[sender]

\* Capability derivation only to manifest-allowed targets
CapTargetsAllowed ==
    \A target \in Process:
        \A granter \in capTable[target]:
            granter \in Privileged \/ target \in ManifestTargets[granter]

\* Queue bounded
QueueBounded ==
    \A p \in Process: Len(messageQueues[p]) <= MaxQueueSize

====

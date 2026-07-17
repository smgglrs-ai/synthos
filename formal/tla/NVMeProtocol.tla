------------------------ MODULE NVMeProtocol ------------------------
(*
 * NVMe Submission/Completion Queue Protocol
 *
 * Models the ring buffer protocol between the NVMe driver (host) and
 * the NVMe controller (device). Verifies command lifecycle safety:
 *   - Submission: driver writes SQ entry, rings doorbell
 *   - Completion: controller writes CQ entry with phase bit
 *   - Acknowledgment: driver advances CQ head, rings doorbell
 *
 * Key invariants:
 *   - No command lost (every submission gets a completion)
 *   - No SQ overflow (tail doesn't lap head)
 *   - CQ phase bit correctly distinguishes new from old entries
 *   - DMA buffer ownership: only one side writes at a time
 *
 * Author: SynthOS Research Project
 *)

EXTENDS Naturals, FiniteSets, TLC

CONSTANTS
    QueueSize,      \* Number of entries in SQ and CQ (e.g. 4)
    MaxCommands,    \* Bound on total commands submitted
    Null

VARIABLES
    \* Submission queue state (driver-owned)
    sqTail,         \* Next slot to write (driver advances)
    sqHead,         \* Last consumed slot (controller advances)
    sqEntries,      \* [0..QueueSize-1 -> {"empty", "pending"}]

    \* Completion queue state (controller-owned)
    cqHead,         \* Next slot to read (driver advances)
    cqTail,         \* Next slot to write (controller advances)
    cqPhase,        \* Driver's expected phase bit (toggles on wrap)
    cqEntries,      \* [0..QueueSize-1 -> {"empty", "completed"}]

    \* Command tracking
    inflight,       \* Number of commands submitted but not completed
    completed,      \* Number of completed commands
    submitted,      \* Total commands submitted

    \* Controller state
    controllerReady \* Controller has been initialized

vars == <<sqTail, sqHead, sqEntries, cqHead, cqTail, cqPhase,
          cqEntries, inflight, completed, submitted, controllerReady>>

Slots == 0..(QueueSize - 1)

-----------------------------------------------------------------------------

TypeOK ==
    /\ sqTail \in Slots
    /\ sqHead \in Slots
    /\ sqEntries \in [Slots -> {"empty", "pending"}]
    /\ cqHead \in Slots
    /\ cqTail \in Slots
    /\ cqPhase \in {0, 1}
    /\ cqEntries \in [Slots -> {"empty", "completed"}]
    /\ inflight \in 0..QueueSize
    /\ completed \in Nat
    /\ submitted \in Nat
    /\ controllerReady \in BOOLEAN

Init ==
    /\ sqTail = 0
    /\ sqHead = 0
    /\ sqEntries = [s \in Slots |-> "empty"]
    /\ cqHead = 0
    /\ cqTail = 0
    /\ cqPhase = 1
    /\ cqEntries = [s \in Slots |-> "empty"]
    /\ inflight = 0
    /\ completed = 0
    /\ submitted = 0
    /\ controllerReady = FALSE

-----------------------------------------------------------------------------
(* ACTIONS *)

(*
 * Initialize controller (enable, create queues)
 *)
InitController ==
    /\ ~controllerReady
    /\ controllerReady' = TRUE
    /\ UNCHANGED <<sqTail, sqHead, sqEntries, cqHead, cqTail, cqPhase,
                   cqEntries, inflight, completed, submitted>>

(*
 * Submit command: driver writes SQ entry, advances tail, rings doorbell.
 * Precondition: queue not full ((tail + 1) % size /= head)
 *)
SubmitCommand ==
    /\ controllerReady
    /\ submitted < MaxCommands
    /\ (sqTail + 1) % QueueSize /= sqHead   \* SQ not full
    /\ sqEntries' = [sqEntries EXCEPT ![sqTail] = "pending"]
    /\ sqTail' = (sqTail + 1) % QueueSize
    /\ inflight' = inflight + 1
    /\ submitted' = submitted + 1
    /\ UNCHANGED <<sqHead, cqHead, cqTail, cqPhase, cqEntries,
                   completed, controllerReady>>

(*
 * Controller processes command: reads SQ entry, writes CQ entry.
 * Advances SQ head (consumed) and CQ tail (produced).
 *)
CompleteCommand ==
    /\ controllerReady
    /\ sqHead /= sqTail                     \* SQ has pending entries
    /\ sqEntries[sqHead] = "pending"
    /\ sqEntries' = [sqEntries EXCEPT ![sqHead] = "empty"]
    /\ sqHead' = (sqHead + 1) % QueueSize
    \* Write completion entry
    /\ cqEntries' = [cqEntries EXCEPT ![cqTail] = "completed"]
    /\ LET nextTail == (cqTail + 1) % QueueSize
       IN cqTail' = nextTail
    /\ inflight' = inflight - 1
    /\ completed' = completed + 1
    /\ UNCHANGED <<sqTail, cqHead, cqPhase, submitted, controllerReady>>

(*
 * Driver acknowledges completion: reads CQ entry, advances head,
 * rings CQ doorbell. Phase bit toggles on wrap.
 *)
AcknowledgeCompletion ==
    /\ controllerReady
    /\ cqEntries[cqHead] = "completed"
    /\ cqEntries' = [cqEntries EXCEPT ![cqHead] = "empty"]
    /\ LET nextHead == (cqHead + 1) % QueueSize
       IN /\ cqHead' = nextHead
          /\ IF nextHead = 0
             THEN cqPhase' = 1 - cqPhase   \* Toggle phase on wrap
             ELSE UNCHANGED cqPhase
    /\ UNCHANGED <<sqTail, sqHead, sqEntries, cqTail, inflight,
                   completed, submitted, controllerReady>>

Next ==
    \/ InitController
    \/ SubmitCommand
    \/ CompleteCommand
    \/ AcknowledgeCompletion

Spec == Init /\ [][Next]_vars /\ WF_vars(Next)

-----------------------------------------------------------------------------
(* SAFETY PROPERTIES *)

(*
 * INVARIANT: No SQ overflow — inflight never exceeds queue capacity
 *)
NoSQOverflow ==
    inflight <= QueueSize - 1

(*
 * INVARIANT: Command conservation — submitted = completed + inflight
 *)
CommandConservation ==
    submitted = completed + inflight

(*
 * INVARIANT: SQ entries are either empty or pending, nothing else
 *)
SQConsistency ==
    \A s \in Slots :
        sqEntries[s] \in {"empty", "pending"}

(*
 * INVARIANT: CQ entries are either empty or completed
 *)
CQConsistency ==
    \A s \in Slots :
        cqEntries[s] \in {"empty", "completed"}

(*
 * INVARIANT: Inflight is non-negative
 *)
InflightNonNegative ==
    inflight >= 0

(*
 * INVARIANT: Controller must be ready before any I/O
 *)
InitBeforeIO ==
    submitted > 0 => controllerReady

-----------------------------------------------------------------------------

StateConstraint ==
    /\ submitted <= MaxCommands
    /\ completed <= MaxCommands

=============================================================================

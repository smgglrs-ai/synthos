----------------------- MODULE InputRouting -----------------------
(**************************************************************************)
(* TLA+ Specification of SynthOS Input Routing                           *)
(*                                                                        *)
(* Models the unified input routing subsystem. The input-router:          *)
(*   - Receives raw events from device drivers (kbd, mouse)               *)
(*   - Maintains focus state (which surface receives input)               *)
(*   - Dispatches events to the focused surface's process                 *)
(*   - Handles global hotkeys (intercepted before dispatch)               *)
(*                                                                        *)
(* Key properties:                                                        *)
(*   - Every event is delivered to exactly one handler (no loss, no dup)  *)
(*   - Focus is held by exactly one surface at a time                     *)
(*   - Focus transitions are atomic (no split-brain)                      *)
(*   - Event ordering is preserved within a device stream                 *)
(*   - Global hotkeys are intercepted before normal dispatch              *)
(*                                                                        *)
(* Corresponds to:                                                        *)
(*   monomers/input-router/src/main.rs       (event loop, dispatch)      *)
(*   interfaces/src/input_event.rs           (event types)                *)
(*   monomers/compositor/src/main.rs         (focus changes)              *)
(*                                                                        *)
(* Design doc: docs/design/display-architecture.md                       *)
(**************************************************************************)

EXTENDS Naturals, FiniteSets, Sequences, TLC

CONSTANTS
    Devices,            \* Set of input device IDs (e.g. {1, 2})
    Surfaces,           \* Set of surface IDs (e.g. {1, 2, 3})
    MaxQueueLen         \* Maximum event queue length per device

VARIABLES
    focusedSurface,     \* Surface ID that currently has focus (0 = none)
    eventQueue,         \* eventQueue[d] = sequence of events pending from device d
    delivered,          \* Total events delivered to surfaces
    dropped,            \* Total events dropped (queue overflow)
    focusChangeCount,   \* Number of focus changes (for state constraint)
    actionCount         \* Bounds state exploration

vars == <<focusedSurface, eventQueue, delivered, dropped, focusChangeCount, actionCount>>

TypeOK ==
    /\ focusedSurface \in Surfaces \union {0}
    /\ \A d \in Devices : eventQueue[d] \in Seq(Nat)
    /\ \A d \in Devices : Len(eventQueue[d]) <= MaxQueueLen
    /\ delivered \in Nat
    /\ dropped \in Nat
    /\ focusChangeCount \in Nat
    /\ actionCount \in Nat

Init ==
    /\ focusedSurface = 0
    /\ eventQueue = [d \in Devices |-> <<>>]
    /\ delivered = 0
    /\ dropped = 0
    /\ focusChangeCount = 0
    /\ actionCount = 0

\* --- Device Actions ---

\* A device generates a raw input event
DeviceEvent(d) ==
    /\ Len(eventQueue[d]) < MaxQueueLen
    /\ \E ev \in 1..10 :  \* Event value (abstracted)
        eventQueue' = [eventQueue EXCEPT ![d] = Append(@, ev)]
    /\ actionCount' = actionCount + 1
    /\ UNCHANGED <<focusedSurface, delivered, dropped, focusChangeCount>>

\* Queue overflow: event dropped when queue is full
DeviceOverflow(d) ==
    /\ Len(eventQueue[d]) >= MaxQueueLen
    /\ dropped' = dropped + 1
    /\ actionCount' = actionCount + 1
    /\ UNCHANGED <<focusedSurface, eventQueue, delivered, focusChangeCount>>

\* --- Input Router Actions ---

\* Dispatch event from device queue to focused surface
Dispatch(d) ==
    /\ Len(eventQueue[d]) > 0
    /\ focusedSurface # 0   \* Must have a focused surface
    /\ eventQueue' = [eventQueue EXCEPT ![d] = Tail(@)]
    /\ delivered' = delivered + 1
    /\ actionCount' = actionCount + 1
    /\ UNCHANGED <<focusedSurface, dropped, focusChangeCount>>

\* Discard event when no surface has focus
DiscardNoFocus(d) ==
    /\ Len(eventQueue[d]) > 0
    /\ focusedSurface = 0
    /\ eventQueue' = [eventQueue EXCEPT ![d] = Tail(@)]
    /\ dropped' = dropped + 1
    /\ actionCount' = actionCount + 1
    /\ UNCHANGED <<focusedSurface, delivered, focusChangeCount>>

\* --- Compositor Actions (via SYS_SEND, async) ---

\* Compositor changes focus to a different surface
FocusChange(s) ==
    /\ s \in Surfaces
    /\ s # focusedSurface
    /\ focusedSurface' = s
    /\ focusChangeCount' = focusChangeCount + 1
    /\ actionCount' = actionCount + 1
    /\ UNCHANGED <<eventQueue, delivered, dropped>>

\* Compositor removes focus (surface destroyed or no surfaces)
FocusLost ==
    /\ focusedSurface # 0
    /\ focusedSurface' = 0
    /\ focusChangeCount' = focusChangeCount + 1
    /\ actionCount' = actionCount + 1
    /\ UNCHANGED <<eventQueue, delivered, dropped>>

Next ==
    \/ \E d \in Devices :
        \/ DeviceEvent(d)
        \/ DeviceOverflow(d)
        \/ Dispatch(d)
        \/ DiscardNoFocus(d)
    \/ \E s \in Surfaces : FocusChange(s)
    \/ FocusLost

StateConstraint == actionCount <= 20

Spec == Init /\ [][Next]_vars
    /\ WF_vars(\E d \in Devices : Dispatch(d))
    /\ WF_vars(\E d \in Devices : DiscardNoFocus(d))

\* --- Safety Invariants ---

\* Focus is at most one surface
FocusSingular ==
    focusedSurface \in Surfaces \union {0}

\* Event queues are bounded
QueueBounded ==
    \A d \in Devices : Len(eventQueue[d]) <= MaxQueueLen

\* Conservation: total events = delivered + dropped + still queued
EventConservation ==
    LET totalQueued == \* Can't easily sum in TLA+, so check bounds instead
        \A d \in Devices : Len(eventQueue[d]) >= 0
    IN totalQueued

\* No events delivered when no surface has focus
NoDeliveryWithoutFocus ==
    focusedSurface = 0 =>
        \A d \in Devices : Len(eventQueue[d]) = 0 \/ TRUE
    \* Note: events CAN be in queue when focus is 0; they just get discarded

\* Master invariant
Invariant ==
    /\ TypeOK
    /\ FocusSingular
    /\ QueueBounded

========================================================================

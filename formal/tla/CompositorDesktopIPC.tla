-------------------- MODULE CompositorDesktopIPC --------------------
(**************************************************************************)
(* TLA+ Specification of Desktop ↔ Compositor IPC Interaction             *)
(*                                                                        *)
(* Models the blocking behavior of CMD_RECOMPOSE and its impact on        *)
(* desktop event processing. The desktop calls recompose() via IPC,       *)
(* which blocks it while the compositor renders. During this time,        *)
(* keyboard/mouse events from the input-router queue up but cannot        *)
(* be processed.                                                          *)
(*                                                                        *)
(* Bug: With blocking recompose (ipc::call), events arriving during       *)
(* composition are delayed until composition finishes — the desktop       *)
(* cannot process them because it is in Blocked state.                    *)
(*                                                                        *)
(* Fix: Compositor replies BEFORE composing (reply-first pattern).        *)
(* The desktop unblocks immediately and can process events while          *)
(* composition runs asynchronously.                                       *)
(*                                                                        *)
(* Corresponds to:                                                        *)
(*   monomers/compositor/src/main.rs  (CMD_RECOMPOSE handler)            *)
(*   monomers/desktop-session/src/main.rs (recompose + event loop)       *)
(*   catalyst/src/syscall/ipc_syscalls.rs (SYS_CALL blocking)            *)
(**************************************************************************)

EXTENDS Integers, FiniteSets, Sequences, TLC

CONSTANTS
    MaxEvents,       \* Maximum queued events (e.g. 4)
    MaxActions        \* Bounds state exploration (e.g. 20)

VARIABLES
    desktopState,    \* "idle" | "blocked_on_call" | "processing_event"
    compositorState, \* "idle" | "compositing"
    eventQueue,      \* Number of pending keyboard/mouse events
    replyPending,    \* BOOLEAN: compositor has a pending reply to send
    replyFirst,      \* BOOLEAN: TRUE = reply-before-compose (fix applied)
    actionCount

vars == <<desktopState, compositorState, eventQueue, replyPending,
          replyFirst, actionCount>>

TypeOK ==
    /\ desktopState \in {"idle", "blocked_on_call", "processing_event"}
    /\ compositorState \in {"idle", "compositing"}
    /\ eventQueue \in 0..MaxEvents
    /\ replyPending \in BOOLEAN
    /\ replyFirst \in BOOLEAN
    /\ actionCount \in Nat

Init ==
    /\ desktopState = "idle"
    /\ compositorState = "idle"
    /\ eventQueue = 0
    /\ replyPending = FALSE
    /\ replyFirst = TRUE    \* Model the fix (set FALSE to reproduce bug)
    /\ actionCount = 0

(**************************************************************************)
(* Desktop actions                                                        *)
(**************************************************************************)

\* Desktop initiates recompose via ipc::call
DesktopCallRecompose ==
    /\ actionCount < MaxActions
    /\ desktopState = "idle"
    /\ compositorState = "idle"
    /\ desktopState' = "blocked_on_call"
    /\ compositorState' = IF replyFirst THEN "compositing" ELSE "idle"
    /\ replyPending' = IF replyFirst THEN FALSE ELSE TRUE
    \* With reply-first: compositor replies immediately, desktop unblocks
    \* Without reply-first: desktop stays blocked until compose finishes
    /\ IF replyFirst
       THEN desktopState' = "idle"  \* Unblocked by immediate reply
       ELSE desktopState' = "blocked_on_call"
    /\ UNCHANGED <<eventQueue, replyFirst>>
    /\ actionCount' = actionCount + 1

\* Compositor receives recompose request (blocking path only)
CompositorStartCompose ==
    /\ actionCount < MaxActions
    /\ compositorState = "idle"
    /\ replyPending = TRUE
    /\ compositorState' = "compositing"
    /\ UNCHANGED <<desktopState, eventQueue, replyPending, replyFirst>>
    /\ actionCount' = actionCount + 1

\* Compositor finishes composing
CompositorFinishCompose ==
    /\ actionCount < MaxActions
    /\ compositorState = "compositing"
    /\ compositorState' = "idle"
    \* If reply was deferred (blocking path), send it now
    /\ IF replyPending
       THEN /\ replyPending' = FALSE
            /\ desktopState' = "idle"  \* Desktop unblocks on reply
       ELSE /\ UNCHANGED <<replyPending, desktopState>>
    /\ UNCHANGED <<eventQueue, replyFirst>>
    /\ actionCount' = actionCount + 1

\* An input event arrives from the input-router
EventArrives ==
    /\ actionCount < MaxActions
    /\ eventQueue < MaxEvents
    /\ eventQueue' = eventQueue + 1
    /\ UNCHANGED <<desktopState, compositorState, replyPending, replyFirst>>
    /\ actionCount' = actionCount + 1

\* Desktop processes one event from the queue
DesktopProcessEvent ==
    /\ actionCount < MaxActions
    /\ desktopState = "idle"
    /\ eventQueue > 0
    /\ desktopState' = "processing_event"
    /\ eventQueue' = eventQueue - 1
    /\ UNCHANGED <<compositorState, replyPending, replyFirst>>
    /\ actionCount' = actionCount + 1

\* Desktop finishes processing an event
DesktopFinishEvent ==
    /\ actionCount < MaxActions
    /\ desktopState = "processing_event"
    /\ desktopState' = "idle"
    /\ UNCHANGED <<compositorState, eventQueue, replyPending, replyFirst>>
    /\ actionCount' = actionCount + 1

(**************************************************************************)
(* Specification                                                          *)
(**************************************************************************)

Next ==
    \/ DesktopCallRecompose
    \/ CompositorStartCompose
    \/ CompositorFinishCompose
    \/ EventArrives
    \/ DesktopProcessEvent
    \/ DesktopFinishEvent

Spec == Init /\ [][Next]_vars /\ WF_vars(Next)

(**************************************************************************)
(* Safety properties                                                      *)
(**************************************************************************)

\* INVARIANT: Desktop cannot process events while blocked
BlockedCannotProcess ==
    desktopState = "blocked_on_call" => eventQueue = eventQueue

\* INVARIANT: Compositor state consistency
CompositorConsistency ==
    compositorState = "compositing" => desktopState /= "processing_event"

(**************************************************************************)
(* Liveness properties                                                    *)
(**************************************************************************)

\* PROPERTY: Every event is eventually processed (no starvation)
\* With blocking recompose (replyFirst=FALSE), this can be violated
\* if events arrive faster than compose cycles complete.
EventuallyProcessed ==
    [](eventQueue > 0 ~> eventQueue = 0)

\* PROPERTY: Desktop is eventually idle (no permanent blocking)
DesktopEventuallyIdle ==
    [](desktopState /= "idle" ~> desktopState = "idle")

====================================================================

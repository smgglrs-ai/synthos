---------------------- MODULE DesktopSession ----------------------
(**************************************************************************)
(* TLA+ Specification of SynthOS Desktop Session Manager                  *)
(*                                                                        *)
(* Models the desktop-session monomer's window management:                *)
(*   - Window lifecycle: Inactive -> Active -> Closed                     *)
(*   - Focus singularity: exactly one window focused per session          *)
(*   - Decoration coupling: each window has a paired decoration surface   *)
(*   - Layout modes: Tiling / Floating / Fullscreen (switchable)          *)
(*   - Input intermediary: desktop receives all events, forwards to apps  *)
(*                                                                        *)
(* The desktop-session is unprivileged — it uses the display protocol     *)
(* (see DisplayProtocol.tla) as a client. Compositor isolation is assumed *)
(* correct; this spec verifies the window manager's own invariants.       *)
(*                                                                        *)
(* Corresponds to:                                                        *)
(*   monomers/desktop-session/src/main.rs  (window management logic)     *)
(*   formal/tla/DisplayProtocol.tla        (surface lifecycle)           *)
(*   formal/tla/InputRouting.tla           (focus / event dispatch)      *)
(**************************************************************************)

EXTENDS Integers, FiniteSets, Sequences, TLC

CONSTANTS
    MaxWindows,       \* Bound for model checking (unbounded in impl)
    Programs          \* Set of launchable program IDs (e.g. {1, 2, 3})

VARIABLES
    windowState,      \* windowState[w] \in {"Inactive", "Active", "Closed"}
    windowPid,        \* windowPid[w] \in Programs \union {0}
    windowFocused,    \* windowFocused[w] \in BOOLEAN
    hasDecoration,    \* hasDecoration[w] \in BOOLEAN (decoration surface exists)
    layoutMode,       \* "Tiling" | "Floating" | "Fullscreen"
    altHeld,          \* BOOLEAN (Alt modifier currently pressed)
    windowCount,      \* Number of active windows
    actionCount       \* Bounds state exploration

Windows == 1..MaxWindows

vars == <<windowState, windowPid, windowFocused, hasDecoration,
          layoutMode, altHeld, windowCount, actionCount>>

(**************************************************************************)
(* Type invariant                                                         *)
(**************************************************************************)

TypeOK ==
    /\ \A w \in Windows : windowState[w] \in {"Inactive", "Active", "Closed"}
    /\ \A w \in Windows : windowPid[w] \in Programs \union {0}
    /\ \A w \in Windows : windowFocused[w] \in BOOLEAN
    /\ \A w \in Windows : hasDecoration[w] \in BOOLEAN
    /\ layoutMode \in {"Tiling", "Floating", "Fullscreen"}
    /\ altHeld \in BOOLEAN
    /\ windowCount \in 0..MaxWindows
    /\ actionCount \in Nat

(**************************************************************************)
(* Derived predicates                                                     *)
(**************************************************************************)

ActiveWindows == {w \in Windows : windowState[w] = "Active"}

FocusedWindows == {w \in Windows : windowState[w] = "Active" /\ windowFocused[w]}

HasFocus == FocusedWindows /= {}

(**************************************************************************)
(* Initial state                                                          *)
(**************************************************************************)

Init ==
    /\ windowState = [w \in Windows |-> "Inactive"]
    /\ windowPid = [w \in Windows |-> 0]
    /\ windowFocused = [w \in Windows |-> FALSE]
    /\ hasDecoration = [w \in Windows |-> FALSE]
    /\ layoutMode = "Tiling"
    /\ altHeld = FALSE
    /\ windowCount = 0
    /\ actionCount = 0

(**************************************************************************)
(* Actions                                                                *)
(**************************************************************************)

\* Launch a program as a new managed window
AddWindow(prog) ==
    /\ actionCount < 30
    /\ \E w \in Windows :
        /\ windowState[w] = "Inactive"
        /\ windowState' = [windowState EXCEPT ![w] = "Active"]
        /\ windowPid' = [windowPid EXCEPT ![w] = prog]
        /\ hasDecoration' = [hasDecoration EXCEPT ![w] = TRUE]
        \* First window gets focus; others don't change focus
        /\ IF windowCount = 0
           THEN windowFocused' = [windowFocused EXCEPT ![w] = TRUE]
           ELSE windowFocused' = windowFocused
        /\ windowCount' = windowCount + 1
    /\ layoutMode' = layoutMode
    /\ altHeld' = altHeld
    /\ actionCount' = actionCount + 1

\* Close the focused window
CloseWindow ==
    /\ actionCount < 30
    /\ windowCount > 0
    /\ \E w \in Windows :
        /\ windowState[w] = "Active"
        /\ windowFocused[w] = TRUE
        /\ windowState' = [windowState EXCEPT ![w] = "Closed"]
        /\ windowPid' = [windowPid EXCEPT ![w] = 0]
        /\ hasDecoration' = [hasDecoration EXCEPT ![w] = FALSE]
        /\ windowCount' = windowCount - 1
        \* Transfer focus to another active window (if any)
        /\ IF windowCount - 1 > 0
           THEN \E v \in Windows :
                /\ v /= w
                /\ windowState[v] = "Active"
                /\ windowFocused' = [windowFocused EXCEPT ![w] = FALSE, ![v] = TRUE]
           ELSE windowFocused' = [windowFocused EXCEPT ![w] = FALSE]
    /\ layoutMode' = layoutMode
    /\ altHeld' = altHeld
    /\ actionCount' = actionCount + 1

\* Cycle focus to the next active window (Alt+Tab)
CycleFocus ==
    /\ actionCount < 30
    /\ windowCount > 1
    /\ \E old, new \in Windows :
        /\ old /= new
        /\ windowState[old] = "Active" /\ windowFocused[old] = TRUE
        /\ windowState[new] = "Active" /\ windowFocused[new] = FALSE
        /\ windowFocused' = [windowFocused EXCEPT ![old] = FALSE, ![new] = TRUE]
    /\ UNCHANGED <<windowState, windowPid, hasDecoration, layoutMode,
                    altHeld, windowCount>>
    /\ actionCount' = actionCount + 1

\* Toggle layout mode (Alt+T cycles Tiling -> Floating -> Tiling;
\* Alt+F toggles Fullscreen)
ToggleMode ==
    /\ actionCount < 30
    /\ layoutMode' = IF layoutMode = "Tiling" THEN "Floating"
                      ELSE "Tiling"
    /\ UNCHANGED <<windowState, windowPid, windowFocused, hasDecoration,
                    altHeld, windowCount>>
    /\ actionCount' = actionCount + 1

ToggleFullscreen ==
    /\ actionCount < 30
    /\ layoutMode' = IF layoutMode = "Fullscreen" THEN "Tiling"
                      ELSE "Fullscreen"
    /\ UNCHANGED <<windowState, windowPid, windowFocused, hasDecoration,
                    altHeld, windowCount>>
    /\ actionCount' = actionCount + 1

\* Alt key press/release
AltPress ==
    /\ actionCount < 30
    /\ altHeld' = TRUE
    /\ UNCHANGED <<windowState, windowPid, windowFocused, hasDecoration,
                    layoutMode, windowCount>>
    /\ actionCount' = actionCount + 1

AltRelease ==
    /\ actionCount < 30
    /\ altHeld' = FALSE
    /\ UNCHANGED <<windowState, windowPid, windowFocused, hasDecoration,
                    layoutMode, windowCount>>
    /\ actionCount' = actionCount + 1

(**************************************************************************)
(* Specification                                                          *)
(**************************************************************************)

Next ==
    \/ \E p \in Programs : AddWindow(p)
    \/ CloseWindow
    \/ CycleFocus
    \/ ToggleMode
    \/ ToggleFullscreen
    \/ AltPress
    \/ AltRelease

Spec == Init /\ [][Next]_vars /\ WF_vars(Next)

(**************************************************************************)
(* Safety properties                                                      *)
(**************************************************************************)

\* INVARIANT: Focus is singular — at most one window is focused
FocusSingularity ==
    Cardinality(FocusedWindows) <= 1

\* INVARIANT: If any window is active, exactly one is focused
FocusExistence ==
    windowCount > 0 => Cardinality(FocusedWindows) = 1

\* INVARIANT: Every active window has a decoration surface
DecorationCoupling ==
    \A w \in Windows :
        windowState[w] = "Active" => hasDecoration[w] = TRUE

\* INVARIANT: Closed windows have no decoration
ClosedCleanup ==
    \A w \in Windows :
        windowState[w] = "Closed" => hasDecoration[w] = FALSE

\* INVARIANT: Focused windows are active (not closed or inactive)
FocusedIsActive ==
    \A w \in Windows :
        windowFocused[w] = TRUE => windowState[w] = "Active"

\* INVARIANT: windowCount matches actual active count
CountConsistency ==
    windowCount = Cardinality(ActiveWindows)

\* INVARIANT: Only active windows have PIDs
PidConsistency ==
    \A w \in Windows :
        windowState[w] /= "Active" => windowPid[w] = 0

\* Combined safety invariant
Safety ==
    /\ TypeOK
    /\ FocusSingularity
    /\ FocusExistence
    /\ DecorationCoupling
    /\ ClosedCleanup
    /\ FocusedIsActive
    /\ CountConsistency
    /\ PidConsistency

(**************************************************************************)
(* Liveness properties                                                    *)
(**************************************************************************)

\* PROPERTY: Focus is always eventually established when windows exist
FocusLiveness == [](windowCount > 0 ~> HasFocus)

====================================================================

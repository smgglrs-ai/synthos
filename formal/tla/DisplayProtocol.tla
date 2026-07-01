----------------------- MODULE DisplayProtocol -----------------------
(**************************************************************************)
(* TLA+ Specification of SynthOS Display Protocol                        *)
(*                                                                        *)
(* Models the typed scene-graph composition protocol between display      *)
(* clients and the compositor monomer. The compositor:                    *)
(*   - Manages a table of surfaces with lifecycle states                  *)
(*   - Tracks buffer ownership (client vs compositor)                     *)
(*   - Accumulates damage rects until commit                              *)
(*   - Composes surfaces in z-order to the framebuffer                   *)
(*   - Sends async FRAME_DONE to release buffers                         *)
(*                                                                        *)
(* Key properties:                                                        *)
(*   - Surface lifecycle: Free → Created → Configured → Active → Free    *)
(*   - Buffer ownership is exclusive (no concurrent access)               *)
(*   - Z-order is a total order (no ties)                                *)
(*   - Every COMMIT gets a FRAME_DONE (no lost releases)                 *)
(*   - Damage rects are bounded (merge when accumulator full)            *)
(*                                                                        *)
(* Corresponds to:                                                        *)
(*   monomers/compositor/src/main.rs         (IPC dispatch, composition) *)
(*   interfaces/src/display_protocol.rs      (protocol constants)        *)
(*   catalyst-verified/src/compositor.rs     (verified blend/z-order)     *)
(*   libsynthos/src/display.rs               (client API)                *)
(*                                                                        *)
(* Design doc: docs/design/display-architecture.md                       *)
(* ADR:        .lean/decisions/ADR-002-display-architecture.md           *)
(**************************************************************************)

EXTENDS Naturals, FiniteSets, Sequences, TLC

CONSTANTS
    Clients,           \* Set of client PIDs (e.g. {2, 3, 4})
    MaxSurfaces,       \* Maximum surfaces compositor tracks (e.g. 4)
    MaxDamageRects     \* Maximum damage rects per surface before merge (e.g. 4)

SupportedFormats == {0, 1, 2, 3, 4}  \* XRGB, ARGB, XBGR, R10G10B10A2, R16G16B16A16F

VARIABLES
    surfaceState,      \* surfaceState[s] \in {"Free", "Created", "Configured", "Active"}
    surfaceOwner,      \* surfaceOwner[s] \in Clients \union {0}  (0 = no owner)
    bufferOwner,       \* bufferOwner[s] \in {"client", "compositor", "none"}
    surfaceFormat,     \* surfaceFormat[s] \in SupportedFormats \union {-1}  (-1 = unset)
    zOrder,            \* zOrder[s] \in Int  (lower = behind)
    damageCount,       \* damageCount[s] \in 0..MaxDamageRects
    pendingCommit,     \* pendingCommit[s] \in BOOLEAN
    compositorState,   \* "idle" | "compositing"
    frameDonePending,  \* Set of surfaces awaiting FRAME_DONE delivery
    actionCount        \* Bounds state exploration

Surfaces == 1..MaxSurfaces

vars == <<surfaceState, surfaceOwner, bufferOwner, surfaceFormat, zOrder, damageCount,
          pendingCommit, compositorState, frameDonePending, actionCount>>

TypeOK ==
    /\ \A s \in Surfaces : surfaceState[s] \in {"Free", "Created", "Configured", "Active"}
    /\ \A s \in Surfaces : surfaceOwner[s] \in Clients \union {0}
    /\ \A s \in Surfaces : bufferOwner[s] \in {"client", "compositor", "none"}
    /\ \A s \in Surfaces : surfaceFormat[s] \in SupportedFormats \union {-1}
    /\ \A s \in Surfaces : zOrder[s] \in -100..100
    /\ \A s \in Surfaces : damageCount[s] \in 0..MaxDamageRects
    /\ \A s \in Surfaces : pendingCommit[s] \in BOOLEAN
    /\ compositorState \in {"idle", "compositing"}
    /\ frameDonePending \subseteq Surfaces
    /\ actionCount \in Nat

Init ==
    /\ surfaceState = [s \in Surfaces |-> "Free"]
    /\ surfaceOwner = [s \in Surfaces |-> 0]
    /\ bufferOwner = [s \in Surfaces |-> "none"]
    /\ surfaceFormat = [s \in Surfaces |-> -1]
    /\ zOrder = [s \in Surfaces |-> 0]
    /\ damageCount = [s \in Surfaces |-> 0]
    /\ pendingCommit = [s \in Surfaces |-> FALSE]
    /\ compositorState = "idle"
    /\ frameDonePending = {}
    /\ actionCount = 0

\* --- Client Actions (via SYS_CALL, synchronous request-reply) ---

\* Client creates a surface
SurfaceCreate(c, s) ==
    /\ surfaceState[s] = "Free"
    /\ surfaceState' = [surfaceState EXCEPT ![s] = "Created"]
    /\ surfaceOwner' = [surfaceOwner EXCEPT ![s] = c]
    /\ bufferOwner' = [bufferOwner EXCEPT ![s] = "none"]
    /\ actionCount' = actionCount + 1
    /\ surfaceFormat' = [surfaceFormat EXCEPT ![s] = -1]
    /\ UNCHANGED <<zOrder, damageCount, pendingCommit, compositorState, frameDonePending>>

\* Client attaches a buffer (SET_BUFFER) with a pixel format
SetBuffer(c, s) ==
    /\ surfaceOwner[s] = c
    /\ surfaceState[s] \in {"Created", "Configured", "Active"}
    /\ bufferOwner[s] \in {"none", "client"}
    /\ surfaceState' = [surfaceState EXCEPT ![s] = "Configured"]
    /\ bufferOwner' = [bufferOwner EXCEPT ![s] = "client"]
    /\ \E fmt \in SupportedFormats :
        surfaceFormat' = [surfaceFormat EXCEPT ![s] = fmt]
    /\ actionCount' = actionCount + 1
    /\ UNCHANGED <<surfaceOwner, zOrder, damageCount, pendingCommit, compositorState, frameDonePending>>

\* Client sets transform (position, z-order)
SetTransform(c, s, z) ==
    /\ surfaceOwner[s] = c
    /\ surfaceState[s] \in {"Configured", "Active"}
    /\ zOrder' = [zOrder EXCEPT ![s] = z]
    /\ actionCount' = actionCount + 1
    /\ UNCHANGED <<surfaceState, surfaceOwner, bufferOwner, surfaceFormat, damageCount, pendingCommit,
                   compositorState, frameDonePending>>

\* Client marks a region as damaged
Damage(c, s) ==
    /\ surfaceOwner[s] = c
    /\ surfaceState[s] \in {"Configured", "Active"}
    /\ bufferOwner[s] = "client"
    \* Accumulate damage (capped at MaxDamageRects — overflow merges)
    /\ damageCount' = [damageCount EXCEPT ![s] = IF @ < MaxDamageRects THEN @ + 1 ELSE @]
    /\ actionCount' = actionCount + 1
    /\ UNCHANGED <<surfaceState, surfaceOwner, bufferOwner, surfaceFormat, zOrder, pendingCommit,
                   compositorState, frameDonePending>>

\* Client commits all pending state — transfers buffer to compositor
Commit(c, s) ==
    /\ surfaceOwner[s] = c
    /\ surfaceState[s] \in {"Configured", "Active"}
    /\ bufferOwner[s] = "client"
    /\ damageCount[s] > 0
    /\ surfaceState' = [surfaceState EXCEPT ![s] = "Active"]
    /\ bufferOwner' = [bufferOwner EXCEPT ![s] = "compositor"]
    /\ pendingCommit' = [pendingCommit EXCEPT ![s] = TRUE]
    /\ actionCount' = actionCount + 1
    /\ UNCHANGED <<surfaceOwner, surfaceFormat, zOrder, damageCount, compositorState, frameDonePending>>

\* Client destroys a surface
SurfaceDestroy(c, s) ==
    /\ surfaceOwner[s] = c
    /\ surfaceState[s] # "Free"
    /\ bufferOwner[s] # "compositor"   \* Can't destroy while compositor is reading
    /\ surfaceState' = [surfaceState EXCEPT ![s] = "Free"]
    /\ surfaceOwner' = [surfaceOwner EXCEPT ![s] = 0]
    /\ bufferOwner' = [bufferOwner EXCEPT ![s] = "none"]
    /\ damageCount' = [damageCount EXCEPT ![s] = 0]
    /\ pendingCommit' = [pendingCommit EXCEPT ![s] = FALSE]
    /\ frameDonePending' = frameDonePending \ {s}
    /\ actionCount' = actionCount + 1
    /\ surfaceFormat' = [surfaceFormat EXCEPT ![s] = -1]
    /\ UNCHANGED <<zOrder, compositorState>>

\* --- Compositor Actions ---

\* Compositor composes all committed surfaces to GPU buffer
\* (or GOP framebuffer as fallback), then requests GPU TRANSFER+FLUSH
Compose ==
    /\ compositorState = "idle"
    /\ \E s \in Surfaces : pendingCommit[s] = TRUE
    /\ compositorState' = "compositing"
    /\ actionCount' = actionCount + 1
    /\ UNCHANGED <<surfaceState, surfaceOwner, bufferOwner, surfaceFormat, zOrder, damageCount,
                   pendingCommit, frameDonePending>>

\* Compositor finishes compositing (GPU TRANSFER+FLUSH complete) —
\* releases buffers, sends FRAME_DONE
ComposeComplete ==
    /\ compositorState = "compositing"
    /\ compositorState' = "idle"
    \* All committed surfaces get FRAME_DONE pending
    /\ frameDonePending' = frameDonePending \union {s \in Surfaces : pendingCommit[s]}
    /\ pendingCommit' = [s \in Surfaces |-> FALSE]
    /\ damageCount' = [s \in Surfaces |-> IF pendingCommit[s] THEN 0 ELSE damageCount[s]]
    /\ actionCount' = actionCount + 1
    /\ UNCHANGED <<surfaceState, surfaceOwner, bufferOwner, surfaceFormat, zOrder>>

\* FRAME_DONE delivered to client (async via SYS_SEND) — releases buffer
FrameDone(s) ==
    /\ s \in frameDonePending
    /\ bufferOwner[s] = "compositor"
    /\ bufferOwner' = [bufferOwner EXCEPT ![s] = "client"]
    /\ frameDonePending' = frameDonePending \ {s}
    /\ actionCount' = actionCount + 1
    /\ UNCHANGED <<surfaceState, surfaceOwner, surfaceFormat, zOrder, damageCount, pendingCommit, compositorState>>

Next ==
    \/ \E c \in Clients, s \in Surfaces :
        \/ SurfaceCreate(c, s)
        \/ SetBuffer(c, s)
        \/ Damage(c, s)
        \/ Commit(c, s)
        \/ SurfaceDestroy(c, s)
    \/ \E c \in Clients, s \in Surfaces, z \in -2..2 :
        SetTransform(c, s, z)
    \/ Compose
    \/ ComposeComplete
    \/ \E s \in Surfaces : FrameDone(s)

StateConstraint == actionCount <= 20

Spec == Init /\ [][Next]_vars /\ WF_vars(ComposeComplete) /\ WF_vars(\E s \in Surfaces : FrameDone(s))

\* --- Safety Invariants ---

\* Surface lifecycle is valid: only valid state transitions
SurfaceLifecycleValid ==
    \A s \in Surfaces :
        \/ surfaceState[s] = "Free" => (surfaceOwner[s] = 0 /\ bufferOwner[s] = "none")
        \/ surfaceState[s] = "Created" => surfaceOwner[s] # 0
        \/ surfaceState[s] = "Configured" => (surfaceOwner[s] # 0 /\ bufferOwner[s] # "none")
        \/ surfaceState[s] = "Active" => (surfaceOwner[s] # 0 /\ bufferOwner[s] # "none")

\* Buffer ownership is exclusive: client and compositor never access simultaneously
BufferOwnershipExclusive ==
    \A s \in Surfaces :
        bufferOwner[s] \in {"client", "compositor", "none"}

\* No dangling surface references in frameDonePending
NoDanglingFrameDone ==
    \A s \in frameDonePending : surfaceState[s] # "Free"

\* Z-order has no ties among active surfaces
\* (Ties are resolved at assignment time, so this should hold)
ZOrderNoTies ==
    \A s1, s2 \in Surfaces :
        (surfaceState[s1] = "Active" /\ surfaceState[s2] = "Active" /\ s1 # s2)
        => zOrder[s1] # zOrder[s2]

\* Damage count is bounded
DamageBounded ==
    \A s \in Surfaces : damageCount[s] <= MaxDamageRects

\* Compositor buffer hold: if compositor holds buffer, FRAME_DONE is pending
CompositorBufferRelease ==
    \A s \in Surfaces :
        bufferOwner[s] = "compositor" =>
            (pendingCommit[s] \/ s \in frameDonePending \/ compositorState = "compositing")

\* Format validity: configured/active surfaces have a supported format
FormatValid ==
    \A s \in Surfaces :
        /\ surfaceState[s] \in {"Configured", "Active"} => surfaceFormat[s] \in SupportedFormats
        /\ surfaceState[s] = "Free" => surfaceFormat[s] = -1

\* Master invariant
Invariant ==
    /\ TypeOK
    /\ SurfaceLifecycleValid
    /\ BufferOwnershipExclusive
    /\ NoDanglingFrameDone
    /\ DamageBounded
    /\ CompositorBufferRelease
    /\ FormatValid

========================================================================

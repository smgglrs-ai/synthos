----------------------- MODULE VirtioGPU -----------------------
(**************************************************************************)
(* TLA+ Specification of SynthOS Virtio-GPU Pipeline                     *)
(*                                                                        *)
(* Models three protocol layers:                                          *)
(*   1. Virtqueue descriptor chaining — command+response submitted as     *)
(*      a single descriptor chain (VRING_DESC_F_NEXT), not two           *)
(*      independent submissions.                                          *)
(*   2. GPU resource lifecycle — create, attach backing, set scanout,     *)
(*      transfer, flush. Resources cannot be used after unref.            *)
(*   3. Compositor-GPU framebuffer grant — GPU grants DMA buffer          *)
(*      capability to compositor, compositor maps and writes pixels,       *)
(*      then requests transfer+flush via IPC.                             *)
(*                                                                        *)
(* Key properties:                                                        *)
(*   - DescriptorChainWellFormed: every submission to the available ring  *)
(*     is a head descriptor with NEXT flag linking to a writable response *)
(*   - ResourceLifecycle: no TRANSFER or FLUSH on unref'd resources       *)
(*   - GrantBeforeMap: compositor maps GPU buffer only after grant         *)
(*   - TransferBeforeFlush: TRANSFER precedes FLUSH in every cycle        *)
(*   - ScanoutActive: FLUSH only when scanout is bound to a resource      *)
(*                                                                        *)
(* Corresponds to:                                                        *)
(*   monomers/gpu-driver/src/main.rs     (device init, IPC dispatch)     *)
(*   monomers/compositor/src/main.rs     (GPU mode, compose+flush)       *)
(*   libsynthos/src/virtio.rs            (SplitQueue, add_buf_chain)     *)
(**************************************************************************)

EXTENDS Naturals, FiniteSets, Sequences

CONSTANTS
    MaxResources,      \* Max GPU resources (e.g. 3)
    MaxDescriptors     \* Virtqueue size (e.g. 4)

VARIABLES
    \* Virtqueue state
    descState,         \* descState[i] \in {"free", "cmd", "resp", "chained"}
    availRing,         \* Sequence of head descriptor indices submitted
    usedRing,          \* Sequence of completed head descriptor indices
    freeHead,          \* Next free descriptor index

    \* GPU resource state
    resourceState,     \* resourceState[r] \in {"none", "created", "backed", "scanout", "unref"}
    scanoutResource,   \* Resource currently bound to scanout 0 (0 = none)

    \* Compositor-GPU protocol
    grantState,        \* "none" | "granted" | "mapped"
    transferPending,   \* BOOLEAN — compositor requested TRANSFER
    flushPending,      \* BOOLEAN — compositor requested FLUSH

    actionCount        \* Bounds state exploration

Resources == 1..MaxResources
Descriptors == 0..(MaxDescriptors - 1)

vars == <<descState, availRing, usedRing, freeHead,
          resourceState, scanoutResource,
          grantState, transferPending, flushPending, actionCount>>

TypeOK ==
    /\ \A d \in Descriptors : descState[d] \in {"free", "cmd", "resp"}
    /\ availRing \in Seq(Descriptors)
    /\ usedRing \in Seq(Descriptors)
    /\ freeHead \in Descriptors \union {MaxDescriptors}
    /\ \A r \in Resources : resourceState[r] \in {"none", "created", "backed", "scanout", "unref"}
    /\ scanoutResource \in Resources \union {0}
    /\ grantState \in {"none", "granted", "mapped"}
    /\ transferPending \in BOOLEAN
    /\ flushPending \in BOOLEAN
    /\ actionCount \in Nat

Init ==
    /\ descState = [d \in Descriptors |-> "free"]
    /\ availRing = <<>>
    /\ usedRing = <<>>
    /\ freeHead = 0
    /\ resourceState = [r \in Resources |-> "none"]
    /\ scanoutResource = 0
    /\ grantState = "none"
    /\ transferPending = FALSE
    /\ flushPending = FALSE
    /\ actionCount = 0

\* === Virtqueue Descriptor Chaining ===

\* Submit a command+response chain: allocates 2 descriptors,
\* links them via NEXT, adds only the head to avail ring.
SubmitChain ==
    /\ freeHead + 1 < MaxDescriptors
    /\ descState[freeHead] = "free"
    /\ descState[freeHead + 1] = "free"
    /\ descState' = [descState EXCEPT
        ![freeHead] = "cmd",
        ![freeHead + 1] = "resp"]
    /\ availRing' = Append(availRing, freeHead)
    /\ freeHead' = freeHead + 2
    /\ actionCount' = actionCount + 1
    /\ UNCHANGED <<usedRing, resourceState, scanoutResource,
                   grantState, transferPending, flushPending>>

\* Device processes chain head from avail ring, returns via used ring
DeviceComplete ==
    /\ Len(availRing) > 0
    /\ LET head == Head(availRing)
       IN /\ usedRing' = Append(usedRing, head)
          /\ availRing' = Tail(availRing)
    /\ actionCount' = actionCount + 1
    /\ UNCHANGED <<descState, freeHead, resourceState, scanoutResource,
                   grantState, transferPending, flushPending>>

\* Driver reclaims descriptors from used ring (both cmd + resp)
ReclaimChain ==
    /\ Len(usedRing) > 0
    /\ LET head == Head(usedRing)
       IN /\ descState[head] = "cmd"
          /\ descState[head + 1] = "resp"
          /\ descState' = [descState EXCEPT ![head] = "free", ![head + 1] = "free"]
          /\ usedRing' = Tail(usedRing)
          /\ freeHead' = head  \* Return to free list
    /\ actionCount' = actionCount + 1
    /\ UNCHANGED <<availRing, resourceState, scanoutResource,
                   grantState, transferPending, flushPending>>

\* === GPU Resource Lifecycle ===

CreateResource(r) ==
    /\ resourceState[r] = "none"
    /\ resourceState' = [resourceState EXCEPT ![r] = "created"]
    /\ actionCount' = actionCount + 1
    /\ UNCHANGED <<descState, availRing, usedRing, freeHead,
                   scanoutResource, grantState, transferPending, flushPending>>

AttachBacking(r) ==
    /\ resourceState[r] = "created"
    /\ resourceState' = [resourceState EXCEPT ![r] = "backed"]
    /\ actionCount' = actionCount + 1
    /\ UNCHANGED <<descState, availRing, usedRing, freeHead,
                   scanoutResource, grantState, transferPending, flushPending>>

SetScanout(r) ==
    /\ resourceState[r] = "backed"
    /\ resourceState' = [resourceState EXCEPT ![r] = "scanout"]
    /\ scanoutResource' = r
    /\ actionCount' = actionCount + 1
    /\ UNCHANGED <<descState, availRing, usedRing, freeHead,
                   grantState, transferPending, flushPending>>

\* === Compositor-GPU Framebuffer Grant Protocol ===

\* GPU grants DMA buffer capability to compositor
GrantFramebuffer ==
    /\ scanoutResource # 0
    /\ grantState = "none"
    /\ grantState' = "granted"
    /\ actionCount' = actionCount + 1
    /\ UNCHANGED <<descState, availRing, usedRing, freeHead,
                   resourceState, scanoutResource, transferPending, flushPending>>

\* Compositor maps the granted DMA buffer pages
MapFramebuffer ==
    /\ grantState = "granted"
    /\ grantState' = "mapped"
    /\ actionCount' = actionCount + 1
    /\ UNCHANGED <<descState, availRing, usedRing, freeHead,
                   resourceState, scanoutResource, transferPending, flushPending>>

\* Compositor writes pixels and requests TRANSFER
RequestTransfer ==
    /\ grantState = "mapped"
    /\ ~transferPending
    /\ ~flushPending
    /\ transferPending' = TRUE
    /\ actionCount' = actionCount + 1
    /\ UNCHANGED <<descState, availRing, usedRing, freeHead,
                   resourceState, scanoutResource, grantState, flushPending>>

\* GPU driver processes TRANSFER command
ProcessTransfer ==
    /\ transferPending
    /\ scanoutResource # 0
    /\ resourceState[scanoutResource] = "scanout"
    /\ transferPending' = FALSE
    /\ flushPending' = TRUE
    /\ actionCount' = actionCount + 1
    /\ UNCHANGED <<descState, availRing, usedRing, freeHead,
                   resourceState, scanoutResource, grantState>>

\* GPU driver processes FLUSH command
ProcessFlush ==
    /\ flushPending
    /\ scanoutResource # 0
    /\ resourceState[scanoutResource] = "scanout"
    /\ flushPending' = FALSE
    /\ actionCount' = actionCount + 1
    /\ UNCHANGED <<descState, availRing, usedRing, freeHead,
                   resourceState, scanoutResource, grantState, transferPending>>

Next ==
    \/ SubmitChain
    \/ DeviceComplete
    \/ ReclaimChain
    \/ \E r \in Resources :
        \/ CreateResource(r)
        \/ AttachBacking(r)
        \/ SetScanout(r)
    \/ GrantFramebuffer
    \/ MapFramebuffer
    \/ RequestTransfer
    \/ ProcessTransfer
    \/ ProcessFlush

StateConstraint == actionCount <= 15

Spec == Init /\ [][Next]_vars

\* === Safety Invariants ===

\* Descriptor chain well-formed: cmd at even index, resp at odd
DescriptorChainWellFormed ==
    \A d \in Descriptors :
        descState[d] = "cmd" => (d + 1 \in Descriptors /\ descState[d + 1] = "resp")

\* Resource lifecycle: no TRANSFER on unref'd or non-scanout resources
ResourceLifecycleValid ==
    transferPending => (scanoutResource # 0 /\ resourceState[scanoutResource] = "scanout")

\* Grant before map: compositor maps only after GPU grants
GrantBeforeMap ==
    grantState = "mapped" => scanoutResource # 0

\* Transfer before flush: FLUSH only after TRANSFER completes
TransferBeforeFlush ==
    flushPending => ~transferPending

\* Scanout active: flush only when a resource is bound to scanout
ScanoutActiveForFlush ==
    flushPending => scanoutResource # 0

\* No use-after-unref
NoUseAfterUnref ==
    \A r \in Resources :
        resourceState[r] = "unref" => r # scanoutResource

\* Master invariant
Invariant ==
    /\ TypeOK
    /\ DescriptorChainWellFormed
    /\ ResourceLifecycleValid
    /\ GrantBeforeMap
    /\ TransferBeforeFlush
    /\ ScanoutActiveForFlush
    /\ NoUseAfterUnref

========================================================================

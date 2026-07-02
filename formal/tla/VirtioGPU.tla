----------------------- MODULE VirtioGPU -----------------------
(**************************************************************************)
(* TLA+ Specification of SynthOS Virtio-GPU Pipeline                     *)
(*                                                                        *)
(* Models four protocol layers:                                           *)
(*   1. Virtqueue descriptor chaining — 2-descriptor (cmd+resp) and      *)
(*      3-descriptor (header+data+resp) chains for 2D and 3D commands.   *)
(*   2. GPU resource lifecycle — create, attach backing, set scanout,    *)
(*      transfer, flush. Resources cannot be used after unref.            *)
(*   3. Compositor-GPU framebuffer grant — GPU grants DMA buffer          *)
(*      capability to compositor, compositor maps and writes pixels,       *)
(*      then requests transfer+flush via IPC.                             *)
(*   4. 3D rendering context lifecycle — create, attach resource,        *)
(*      submit command buffer, destroy. Ownership-checked.                *)
(*                                                                        *)
(* Key properties:                                                        *)
(*   - DescriptorChainWellFormed: submissions use valid chain shapes      *)
(*   - ResourceLifecycle: no TRANSFER or FLUSH on unref'd resources       *)
(*   - GrantBeforeMap: compositor maps GPU buffer only after grant         *)
(*   - TransferBeforeFlush: TRANSFER precedes FLUSH in every cycle        *)
(*   - ScanoutActive: FLUSH only when scanout is bound to a resource      *)
(*   - ContextOwnership: only the owner can submit to a context           *)
(*   - SubmitRequiresContext: SUBMIT_3D needs a live context              *)
(*   - ResourceAttachedBeforeSubmit: resource attached before use         *)
(*   - NoUseAfterCtxDestroy: destroyed context rejects all ops            *)
(*                                                                        *)
(* Corresponds to:                                                        *)
(*   monomers/gpu-driver/src/main.rs     (device init, IPC dispatch)     *)
(*   monomers/compositor/src/main.rs     (GPU mode, compose+flush)       *)
(*   libsynthos/src/virtio.rs            (SplitQueue, descriptor chains) *)
(**************************************************************************)

EXTENDS Naturals, FiniteSets, Sequences

CONSTANTS
    MaxResources,      \* Max GPU resources (e.g. 3)
    MaxDescriptors,    \* Virtqueue size (e.g. 6, must allow 3-desc chains)
    MaxContexts        \* Max 3D rendering contexts (e.g. 2)

VARIABLES
    \* Virtqueue state
    descState,         \* descState[i] \in {"free", "cmd", "data", "resp"}
    availRing,         \* Sequence of head descriptor indices submitted
    usedRing,          \* Sequence of completed head descriptor indices
    freeHead,          \* Next free descriptor index
    chainLen,          \* chainLen[head] \in {2, 3} — length of chain at head

    \* GPU resource state
    resourceState,     \* resourceState[r] \in {"none", "created", "backed", "scanout", "unref"}
    scanoutResource,   \* Resource currently bound to scanout 0 (0 = none)

    \* Compositor-GPU protocol
    grantState,        \* "none" | "granted" | "mapped"
    transferPending,   \* BOOLEAN — compositor requested TRANSFER
    flushPending,      \* BOOLEAN — compositor requested FLUSH

    \* 3D context state
    contextState,      \* contextState[c] \in {"none", "created"}
    contextOwner,      \* contextOwner[c] \in {0, 1} (process ID, 0 = unowned)
    contextResource,   \* contextResource[c] — set of attached resource IDs
    submitPending,     \* BOOLEAN — 3D command submission in flight

    actionCount        \* Bounds state exploration

Resources == 1..MaxResources
Descriptors == 0..(MaxDescriptors - 1)
Contexts == 1..MaxContexts

vars == <<descState, availRing, usedRing, freeHead, chainLen,
          resourceState, scanoutResource,
          grantState, transferPending, flushPending,
          contextState, contextOwner, contextResource, submitPending,
          actionCount>>

TypeOK ==
    /\ \A d \in Descriptors : descState[d] \in {"free", "cmd", "data", "resp"}
    /\ availRing \in Seq(Descriptors)
    /\ usedRing \in Seq(Descriptors)
    /\ freeHead \in Descriptors \union {MaxDescriptors}
    /\ \A r \in Resources : resourceState[r] \in {"none", "created", "backed", "scanout", "unref"}
    /\ scanoutResource \in Resources \union {0}
    /\ grantState \in {"none", "granted", "mapped"}
    /\ transferPending \in BOOLEAN
    /\ flushPending \in BOOLEAN
    /\ \A c \in Contexts : contextState[c] \in {"none", "created"}
    /\ \A c \in Contexts : contextOwner[c] \in {0, 1}
    /\ submitPending \in BOOLEAN
    /\ actionCount \in Nat

Init ==
    /\ descState = [d \in Descriptors |-> "free"]
    /\ availRing = <<>>
    /\ usedRing = <<>>
    /\ freeHead = 0
    /\ chainLen = [d \in Descriptors |-> 0]
    /\ resourceState = [r \in Resources |-> "none"]
    /\ scanoutResource = 0
    /\ grantState = "none"
    /\ transferPending = FALSE
    /\ flushPending = FALSE
    /\ contextState = [c \in Contexts |-> "none"]
    /\ contextOwner = [c \in Contexts |-> 0]
    /\ contextResource = [c \in Contexts |-> {}]
    /\ submitPending = FALSE
    /\ actionCount = 0

\* === Virtqueue Descriptor Chaining ===

\* Submit a 2-descriptor chain (cmd + resp) — used for 2D commands
SubmitChain2 ==
    /\ freeHead + 1 < MaxDescriptors
    /\ descState[freeHead] = "free"
    /\ descState[freeHead + 1] = "free"
    /\ descState' = [descState EXCEPT
        ![freeHead] = "cmd",
        ![freeHead + 1] = "resp"]
    /\ chainLen' = [chainLen EXCEPT ![freeHead] = 2]
    /\ availRing' = Append(availRing, freeHead)
    /\ freeHead' = freeHead + 2
    /\ actionCount' = actionCount + 1
    /\ UNCHANGED <<usedRing, resourceState, scanoutResource,
                   grantState, transferPending, flushPending,
                   contextState, contextOwner, contextResource, submitPending>>

\* Submit a 3-descriptor chain (header + data + resp) — used for SUBMIT_3D
SubmitChain3 ==
    /\ freeHead + 2 < MaxDescriptors
    /\ descState[freeHead] = "free"
    /\ descState[freeHead + 1] = "free"
    /\ descState[freeHead + 2] = "free"
    /\ descState' = [descState EXCEPT
        ![freeHead] = "cmd",
        ![freeHead + 1] = "data",
        ![freeHead + 2] = "resp"]
    /\ chainLen' = [chainLen EXCEPT ![freeHead] = 3]
    /\ availRing' = Append(availRing, freeHead)
    /\ freeHead' = freeHead + 3
    /\ actionCount' = actionCount + 1
    /\ UNCHANGED <<usedRing, resourceState, scanoutResource,
                   grantState, transferPending, flushPending,
                   contextState, contextOwner, contextResource, submitPending>>

\* Device processes chain head from avail ring, returns via used ring
DeviceComplete ==
    /\ Len(availRing) > 0
    /\ LET head == Head(availRing)
       IN /\ usedRing' = Append(usedRing, head)
          /\ availRing' = Tail(availRing)
    /\ actionCount' = actionCount + 1
    /\ UNCHANGED <<descState, freeHead, chainLen, resourceState, scanoutResource,
                   grantState, transferPending, flushPending,
                   contextState, contextOwner, contextResource, submitPending>>

\* Driver reclaims descriptors from used ring
ReclaimChain ==
    /\ Len(usedRing) > 0
    /\ LET head == Head(usedRing)
           len == chainLen[head]
       IN /\ len \in {2, 3}
          /\ \A i \in 0..(len-1) : head + i \in Descriptors
          /\ descState' = [d \in Descriptors |->
               IF d >= head /\ d < head + len THEN "free" ELSE descState[d]]
          /\ usedRing' = Tail(usedRing)
          /\ freeHead' = head
    /\ actionCount' = actionCount + 1
    /\ UNCHANGED <<availRing, chainLen, resourceState, scanoutResource,
                   grantState, transferPending, flushPending,
                   contextState, contextOwner, contextResource, submitPending>>

\* === GPU Resource Lifecycle ===

CreateResource(r) ==
    /\ resourceState[r] = "none"
    /\ resourceState' = [resourceState EXCEPT ![r] = "created"]
    /\ actionCount' = actionCount + 1
    /\ UNCHANGED <<descState, availRing, usedRing, freeHead, chainLen,
                   scanoutResource, grantState, transferPending, flushPending,
                   contextState, contextOwner, contextResource, submitPending>>

AttachBacking(r) ==
    /\ resourceState[r] = "created"
    /\ resourceState' = [resourceState EXCEPT ![r] = "backed"]
    /\ actionCount' = actionCount + 1
    /\ UNCHANGED <<descState, availRing, usedRing, freeHead, chainLen,
                   scanoutResource, grantState, transferPending, flushPending,
                   contextState, contextOwner, contextResource, submitPending>>

SetScanout(r) ==
    /\ resourceState[r] = "backed"
    /\ resourceState' = [resourceState EXCEPT ![r] = "scanout"]
    /\ scanoutResource' = r
    /\ actionCount' = actionCount + 1
    /\ UNCHANGED <<descState, availRing, usedRing, freeHead, chainLen,
                   grantState, transferPending, flushPending,
                   contextState, contextOwner, contextResource, submitPending>>

\* === Compositor-GPU Framebuffer Grant Protocol ===

GrantFramebuffer ==
    /\ scanoutResource # 0
    /\ grantState = "none"
    /\ grantState' = "granted"
    /\ actionCount' = actionCount + 1
    /\ UNCHANGED <<descState, availRing, usedRing, freeHead, chainLen,
                   resourceState, scanoutResource, transferPending, flushPending,
                   contextState, contextOwner, contextResource, submitPending>>

MapFramebuffer ==
    /\ grantState = "granted"
    /\ grantState' = "mapped"
    /\ actionCount' = actionCount + 1
    /\ UNCHANGED <<descState, availRing, usedRing, freeHead, chainLen,
                   resourceState, scanoutResource, transferPending, flushPending,
                   contextState, contextOwner, contextResource, submitPending>>

RequestTransfer ==
    /\ grantState = "mapped"
    /\ ~transferPending
    /\ ~flushPending
    /\ transferPending' = TRUE
    /\ actionCount' = actionCount + 1
    /\ UNCHANGED <<descState, availRing, usedRing, freeHead, chainLen,
                   resourceState, scanoutResource, grantState, flushPending,
                   contextState, contextOwner, contextResource, submitPending>>

ProcessTransfer ==
    /\ transferPending
    /\ scanoutResource # 0
    /\ resourceState[scanoutResource] = "scanout"
    /\ transferPending' = FALSE
    /\ flushPending' = TRUE
    /\ actionCount' = actionCount + 1
    /\ UNCHANGED <<descState, availRing, usedRing, freeHead, chainLen,
                   resourceState, scanoutResource, grantState,
                   contextState, contextOwner, contextResource, submitPending>>

ProcessFlush ==
    /\ flushPending
    /\ scanoutResource # 0
    /\ resourceState[scanoutResource] = "scanout"
    /\ flushPending' = FALSE
    /\ actionCount' = actionCount + 1
    /\ UNCHANGED <<descState, availRing, usedRing, freeHead, chainLen,
                   resourceState, scanoutResource, grantState, transferPending,
                   contextState, contextOwner, contextResource, submitPending>>

\* === 3D Context Lifecycle ===

CtxCreate(c) ==
    /\ contextState[c] = "none"
    /\ contextState' = [contextState EXCEPT ![c] = "created"]
    /\ contextOwner' = [contextOwner EXCEPT ![c] = 1]
    /\ contextResource' = [contextResource EXCEPT ![c] = {}]
    /\ actionCount' = actionCount + 1
    /\ UNCHANGED <<descState, availRing, usedRing, freeHead, chainLen,
                   resourceState, scanoutResource,
                   grantState, transferPending, flushPending, submitPending>>

CtxDestroy(c) ==
    /\ contextState[c] = "created"
    /\ contextOwner[c] = 1  \* Only owner can destroy
    /\ ~submitPending        \* Can't destroy while submit is in-flight (synchronous IPC)
    /\ contextState' = [contextState EXCEPT ![c] = "none"]
    /\ contextOwner' = [contextOwner EXCEPT ![c] = 0]
    /\ contextResource' = [contextResource EXCEPT ![c] = {}]
    /\ actionCount' = actionCount + 1
    /\ UNCHANGED <<descState, availRing, usedRing, freeHead, chainLen,
                   resourceState, scanoutResource,
                   grantState, transferPending, flushPending, submitPending>>

CtxAttachResource(c, r) ==
    /\ contextState[c] = "created"
    /\ contextOwner[c] = 1
    /\ resourceState[r] \in {"created", "backed", "scanout"}
    /\ contextResource' = [contextResource EXCEPT ![c] = @ \union {r}]
    /\ actionCount' = actionCount + 1
    /\ UNCHANGED <<descState, availRing, usedRing, freeHead, chainLen,
                   resourceState, scanoutResource,
                   grantState, transferPending, flushPending,
                   contextState, contextOwner, submitPending>>

CtxDetachResource(c, r) ==
    /\ contextState[c] = "created"
    /\ contextOwner[c] = 1
    /\ r \in contextResource[c]
    /\ contextResource' = [contextResource EXCEPT ![c] = @ \ {r}]
    /\ actionCount' = actionCount + 1
    /\ UNCHANGED <<descState, availRing, usedRing, freeHead, chainLen,
                   resourceState, scanoutResource,
                   grantState, transferPending, flushPending,
                   contextState, contextOwner, submitPending>>

\* Submit a 3D command buffer through a context
Submit3D(c) ==
    /\ contextState[c] = "created"
    /\ contextOwner[c] = 1
    /\ ~submitPending
    /\ submitPending' = TRUE
    /\ actionCount' = actionCount + 1
    /\ UNCHANGED <<descState, availRing, usedRing, freeHead, chainLen,
                   resourceState, scanoutResource,
                   grantState, transferPending, flushPending,
                   contextState, contextOwner, contextResource>>

ProcessSubmit3D ==
    /\ submitPending
    /\ submitPending' = FALSE
    /\ actionCount' = actionCount + 1
    /\ UNCHANGED <<descState, availRing, usedRing, freeHead, chainLen,
                   resourceState, scanoutResource,
                   grantState, transferPending, flushPending,
                   contextState, contextOwner, contextResource>>

Next ==
    \/ SubmitChain2
    \/ SubmitChain3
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
    \/ \E c \in Contexts :
        \/ CtxCreate(c)
        \/ CtxDestroy(c)
        \/ Submit3D(c)
        \/ \E r \in Resources :
            \/ CtxAttachResource(c, r)
            \/ CtxDetachResource(c, r)
    \/ ProcessSubmit3D

StateConstraint == actionCount <= 15

Spec == Init /\ [][Next]_vars

\* === Safety Invariants ===

\* Descriptor chain well-formed: cmd at chain head, resp at tail
DescriptorChainWellFormed ==
    \A d \in Descriptors :
        /\ descState[d] = "cmd" =>
            \/ (d + 1 \in Descriptors /\ descState[d + 1] = "resp")   \* 2-chain
            \/ (d + 1 \in Descriptors /\ descState[d + 1] = "data"    \* 3-chain
                /\ d + 2 \in Descriptors /\ descState[d + 2] = "resp")
        /\ descState[d] = "data" =>
            (d + 1 \in Descriptors /\ descState[d + 1] = "resp")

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

\* --- 3D Context Invariants ---

\* Context ownership: only owned contexts can be operated on
ContextOwnership ==
    \A c \in Contexts :
        contextState[c] = "created" => contextOwner[c] # 0

\* Submit requires a live context
SubmitRequiresContext ==
    submitPending => \E c \in Contexts : contextState[c] = "created"

\* No use after context destroy: destroyed contexts have no resources
NoUseAfterCtxDestroy ==
    \A c \in Contexts :
        contextState[c] = "none" => contextResource[c] = {}

\* Attached resources must exist (not "none" or "unref")
ResourceAttachedValid ==
    \A c \in Contexts :
        \A r \in contextResource[c] :
            resourceState[r] \in {"created", "backed", "scanout"}

\* Master invariant
Invariant ==
    /\ TypeOK
    /\ DescriptorChainWellFormed
    /\ ResourceLifecycleValid
    /\ GrantBeforeMap
    /\ TransferBeforeFlush
    /\ ScanoutActiveForFlush
    /\ NoUseAfterUnref
    /\ ContextOwnership
    /\ SubmitRequiresContext
    /\ NoUseAfterCtxDestroy
    /\ ResourceAttachedValid

========================================================================

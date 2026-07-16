--------------------- MODULE MSIXConfiguration ---------------------
(**************************************************************************)
(* TLA+ Specification of MSI-X Configuration for Virtio Devices           *)
(*                                                                        *)
(* Models the MSI-X setup sequence between kernel and virtio device.       *)
(* The virtio spec requires QUEUE_MSIX_VECTOR to be the MSI-X table       *)
(* entry index (0, 1, 2, ...), NOT the CPU interrupt vector (48, 49, ...). *)
(*                                                                        *)
(* Bug: request_msix returns the CPU vector (e.g. 48). The driver passes  *)
(* this to setup_queue which writes it to QUEUE_MSIX_VECTOR. The device   *)
(* rejects it (returns 0xFFFF) because 48 >= table_size (typically 3).    *)
(*                                                                        *)
(* Fix: setup_queue must receive the table entry index (0), not the CPU   *)
(* vector. The driver already knows the table entry (it's the second      *)
(* argument to request_msix).                                             *)
(*                                                                        *)
(* Corresponds to:                                                        *)
(*   catalyst/src/msix.rs (configure_device_msix)                        *)
(*   catalyst/src/syscall/handler.rs (INFO_REQUEST_MSIX)                 *)
(*   libsynthos/src/virtio.rs (setup_queue, set_queue_msix_vector)       *)
(*   monomers/kbd-driver/src/main.rs (request_msix + setup_queue)        *)
(*   monomers/mouse-driver/src/main.rs (request_msix + setup_queue)      *)
(**************************************************************************)

EXTENDS Integers, TLC

CONSTANTS
    TableSize,       \* MSI-X table entries in the device (e.g. 3)
    CpuVectorBase    \* First allocated CPU vector (e.g. 48)

VARIABLES
    msixEnabled,     \* BOOLEAN: MSI-X enable bit set in Message Control
    tableWritten,    \* BOOLEAN: MSI-X table entry programmed
    queueVector,     \* Value written to QUEUE_MSIX_VECTOR (-1 = not set)
    accepted,        \* BOOLEAN: device accepted the queue vector
    cpuVector,       \* The allocated CPU interrupt vector
    tableEntry,      \* The MSI-X table entry index used
    actionCount

vars == <<msixEnabled, tableWritten, queueVector, accepted,
          cpuVector, tableEntry, actionCount>>

TypeOK ==
    /\ msixEnabled \in BOOLEAN
    /\ tableWritten \in BOOLEAN
    /\ queueVector \in -1..65535
    /\ accepted \in BOOLEAN
    /\ cpuVector \in 0..255
    /\ tableEntry \in 0..TableSize
    /\ actionCount \in Nat

Init ==
    /\ msixEnabled = FALSE
    /\ tableWritten = FALSE
    /\ queueVector = -1
    /\ accepted = FALSE
    /\ cpuVector = CpuVectorBase
    /\ tableEntry = 0
    /\ actionCount = 0

(**************************************************************************)
(* Actions                                                                *)
(**************************************************************************)

\* Kernel allocates a CPU vector and writes the MSI-X table entry
ConfigureMSIX ==
    /\ actionCount < 10
    /\ ~tableWritten
    /\ tableWritten' = TRUE
    /\ UNCHANGED <<msixEnabled, queueVector, accepted, cpuVector, tableEntry>>
    /\ actionCount' = actionCount + 1

\* Kernel enables MSI-X (sets bit 31 in Message Control)
EnableMSIX ==
    /\ actionCount < 10
    /\ tableWritten
    /\ ~msixEnabled
    /\ msixEnabled' = TRUE
    /\ UNCHANGED <<tableWritten, queueVector, accepted, cpuVector, tableEntry>>
    /\ actionCount' = actionCount + 1

\* Driver writes QUEUE_MSIX_VECTOR with the CORRECT value (table entry index)
SetQueueVectorCorrect ==
    /\ actionCount < 10
    /\ msixEnabled
    /\ queueVector = -1
    /\ queueVector' = tableEntry   \* Table entry index (0) — correct
    /\ accepted' = (tableEntry < TableSize)   \* Device accepts if in range
    /\ UNCHANGED <<msixEnabled, tableWritten, cpuVector, tableEntry>>
    /\ actionCount' = actionCount + 1

\* Driver writes QUEUE_MSIX_VECTOR with the WRONG value (CPU vector)
\* This is the bug path
SetQueueVectorBuggy ==
    /\ actionCount < 10
    /\ msixEnabled
    /\ queueVector = -1
    /\ queueVector' = cpuVector   \* CPU vector (48) — wrong!
    /\ accepted' = (cpuVector < TableSize)   \* Device rejects: 48 >= 3
    /\ UNCHANGED <<msixEnabled, tableWritten, cpuVector, tableEntry>>
    /\ actionCount' = actionCount + 1

(**************************************************************************)
(* Specification                                                          *)
(**************************************************************************)

\* Correct path: uses table entry index
NextCorrect ==
    \/ ConfigureMSIX
    \/ EnableMSIX
    \/ SetQueueVectorCorrect

\* Buggy path: uses CPU vector
NextBuggy ==
    \/ ConfigureMSIX
    \/ EnableMSIX
    \/ SetQueueVectorBuggy

SpecCorrect == Init /\ [][NextCorrect]_vars /\ WF_vars(NextCorrect)
SpecBuggy == Init /\ [][NextBuggy]_vars /\ WF_vars(NextBuggy)

(**************************************************************************)
(* Properties                                                             *)
(**************************************************************************)

\* INVARIANT: Queue vector is accepted when set correctly
\* Holds for SpecCorrect, VIOLATED for SpecBuggy
VectorAccepted ==
    queueVector >= 0 => accepted

\* INVARIANT: The device accepts if and only if the value < TableSize
AcceptanceCorrect ==
    queueVector >= 0 =>
        (accepted = (queueVector < TableSize))

\* INVARIANT: MSI-X must be enabled before setting queue vector
OrderingCorrect ==
    queueVector >= 0 => msixEnabled

====================================================================

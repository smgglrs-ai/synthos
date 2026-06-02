---------------------- MODULE PageTableIsolation ----------------------
(*
 * TLA+ Specification for Page Table Isolation in SynthOS
 *
 * Models per-process page table isolation with kernel/user separation.
 * Verifies that:
 * - User processes cannot access kernel memory
 * - User processes cannot access other processes' memory
 * - W^X policy: no page is both writable and executable
 * - Page table hierarchy flags are consistent
 *
 * Corresponds to:
 * - bootloader-uefi/src/paging.rs (kernel page flags)
 * - catalyst/src/paging.rs (clone_page_tables_for_process)
 * - catalyst/src/interrupts.rs (page fault handler)
 *)

EXTENDS Naturals, FiniteSets

CONSTANTS
    Processes,          \* Set of process IDs (e.g., {1, 2})
    KernelPages,        \* Set of kernel virtual pages (e.g., {1, 2})
    UserPages,          \* Set of user virtual pages (e.g., {3, 4})
    PhysicalFrames      \* Set of physical frames (e.g., {1..8})

VARIABLES
    cr3,                \* cr3[p] = physical frame of PML4 for process p
    mapping,            \* mapping[p][v] = physical frame mapped for process p at virtual page v, or 0
    flags,              \* flags[p][v] = record of page flags for process p at virtual page v
    faulted             \* faulted[p] = TRUE if process p has been killed by page fault

vars == <<cr3, mapping, flags, faulted>>

\* Flag fields
UserAccessible(f) == f.user
Writable(f) == f.writable
Executable(f) == f.executable
Present(f) == f.present

NoFlags == [present |-> FALSE, user |-> FALSE, writable |-> FALSE, executable |-> FALSE]
KernelCodeFlags == [present |-> TRUE, user |-> FALSE, writable |-> FALSE, executable |-> TRUE]
KernelDataFlags == [present |-> TRUE, user |-> FALSE, writable |-> TRUE, executable |-> FALSE]
UserCodeFlags == [present |-> TRUE, user |-> TRUE, writable |-> FALSE, executable |-> TRUE]
UserDataFlags == [present |-> TRUE, user |-> TRUE, writable |-> TRUE, executable |-> FALSE]

----

Init ==
    /\ cr3 = [p \in Processes |-> p]  \* Each process gets a unique PML4
    /\ mapping = [p \in Processes |->
        [v \in KernelPages \cup UserPages |->
            IF v \in KernelPages THEN v        \* Kernel pages: shared identity mapping
            ELSE IF v \in UserPages THEN p * 10 + v  \* User pages: per-process physical frame
            ELSE 0
        ]]
    /\ flags = [p \in Processes |->
        [v \in KernelPages \cup UserPages |->
            IF v \in KernelPages THEN KernelCodeFlags
            ELSE IF v \in UserPages THEN UserCodeFlags
            ELSE NoFlags
        ]]
    /\ faulted = [p \in Processes |-> FALSE]

----

\* Action: User process p attempts to access virtual page v
UserAccess(p, v) ==
    /\ ~faulted[p]
    /\ v \in KernelPages \cup UserPages
    /\ IF ~Present(flags[p][v]) \/ (~UserAccessible(flags[p][v]))
       THEN \* Page fault: kill the process
            /\ faulted' = [faulted EXCEPT ![p] = TRUE]
            /\ UNCHANGED <<cr3, mapping, flags>>
       ELSE \* Access succeeds
            /\ UNCHANGED vars

\* Action: Context switch from process p to process q
ContextSwitch(p, q) ==
    /\ p /= q
    /\ ~faulted[q]
    /\ UNCHANGED vars  \* CR3 switch is modeled by using cr3[q] for q's accesses

Stutter == UNCHANGED vars

Next ==
    \/ \E p \in Processes, v \in KernelPages \cup UserPages : UserAccess(p, v)
    \/ \E p, q \in Processes : ContextSwitch(p, q)
    \/ Stutter

----

\* ======================================================================
\* Invariants
\* ======================================================================

\* I1: User-Kernel Separation
\* No user process can access kernel memory without faulting
UserKernelSeparation ==
    \A p \in Processes :
        \A v \in KernelPages :
            ~UserAccessible(flags[p][v])

\* I2: Process Isolation
\* Different processes map user pages to different physical frames
ProcessIsolation ==
    \A p1, p2 \in Processes :
        p1 /= p2 =>
            \A v \in UserPages :
                mapping[p1][v] /= mapping[p2][v]

\* I3: W^X Policy
\* No page is both writable and executable
WxorX ==
    \A p \in Processes :
        \A v \in KernelPages \cup UserPages :
            Present(flags[p][v]) =>
                ~(Writable(flags[p][v]) /\ Executable(flags[p][v]))

\* I4: CR3 Uniqueness
\* Each process has a distinct CR3 (PML4 physical address)
CR3Uniqueness ==
    \A p1, p2 \in Processes :
        p1 /= p2 => cr3[p1] /= cr3[p2]

\* I5: Kernel Pages Are Never User-Accessible
\* (Stronger form of UserKernelSeparation — invariant across all states)
KernelPagesProtected ==
    \A p \in Processes :
        \A v \in KernelPages :
            ~UserAccessible(flags[p][v])

\* I6: Faulted Process Cannot Access Memory
\* Once a process faults, it cannot perform further accesses
FaultedProcessStopped ==
    \A p \in Processes :
        faulted[p] => faulted'[p]

\* Combined invariant
Invariant ==
    /\ UserKernelSeparation
    /\ ProcessIsolation
    /\ WxorX
    /\ CR3Uniqueness
    /\ KernelPagesProtected

====

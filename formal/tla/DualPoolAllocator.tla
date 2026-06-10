---------------------- MODULE DualPoolAllocator ----------------------
(**************************************************************************)
(* TLA+ Specification of the SynthOS Dual-Pool Frame Allocator           *)
(*                                                                        *)
(* Models the separation of physical page frames into two disjoint pools: *)
(*   - PT pool: frames used for page table structures                    *)
(*   - Data pool: frames used for code, stacks, and data                 *)
(*                                                                        *)
(* The central safety property is PoolDisjointness: no frame can be      *)
(* simultaneously owned by both pools. This prevents the Phase 24 bug    *)
(* where a freed PT frame was reused as a data frame while still serving *)
(* as an active page table for another process.                          *)
(*                                                                        *)
(* Design principle:                                                      *)
(*   Separation by construction — the pools manage non-overlapping frame *)
(*   sets, so cross-contamination is structurally impossible.            *)
(*                                                                        *)
(* Corresponds to Rust implementation:                                    *)
(*   catalyst/src/memory.rs                                              *)
(*     FRAME_ALLOCATOR / PT_FRAME_ALLOCATOR                              *)
(*     allocate_frame() / allocate_pt_frame()                            *)
(*     free_frame() / free_pt_frame()                                    *)
(*   catalyst/src/paging.rs                                              *)
(*     clone_page_tables_for_process() — allocates from PT pool          *)
(*     free_process_page_tables() — frees to PT pool                     *)
(*     CatalystFrameAllocator — x86_64 crate uses PT pool               *)
(*                                                                        *)
(* Author: SynthOS Research Project                                      *)
(* Version: Phase 24 Dual-Pool Frame Allocator                          *)
(**************************************************************************)

EXTENDS Naturals, FiniteSets, TLC

CONSTANTS
    Frames,         \* Total set of physical frame addresses
    PTPoolFrames,   \* Subset of Frames reserved for page tables
    MaxProcesses    \* Maximum concurrent processes

VARIABLES
    ptFree,         \* Set of free frames in the PT pool
    ptAllocated,    \* Function: process -> set of PT frames held
    dataFree,       \* Set of free frames in the data pool
    dataAllocated,  \* Function: process -> set of data frames held
    alive           \* Set of processes currently alive

vars == <<ptFree, ptAllocated, dataFree, dataAllocated, alive>>

Processes == 1..MaxProcesses
DataPoolFrames == Frames \ PTPoolFrames

(**************************************************************************)
(* Type Invariant                                                         *)
(**************************************************************************)

TypeOK ==
    /\ ptFree \subseteq PTPoolFrames
    /\ ptAllocated \in [Processes -> SUBSET PTPoolFrames]
    /\ dataFree \subseteq DataPoolFrames
    /\ dataAllocated \in [Processes -> SUBSET DataPoolFrames]
    /\ alive \subseteq Processes

(**************************************************************************)
(* Initial State                                                          *)
(*                                                                        *)
(* All PT frames are free in the PT pool; all data frames are free in    *)
(* the data pool. No processes are alive.                                *)
(**************************************************************************)

Init ==
    /\ ptFree = PTPoolFrames
    /\ ptAllocated = [p \in Processes |-> {}]
    /\ dataFree = DataPoolFrames
    /\ dataAllocated = [p \in Processes |-> {}]
    /\ alive = {}

(**************************************************************************)
(* Actions                                                                *)
(**************************************************************************)

\* Spawn a new process — allocates PT frames (PML4, PDPT, PD) and
\* data frames (code, stack) from their respective pools.
\* Corresponds to: clone_page_tables_for_process() + load_binary() +
\*                 allocate_user_stack()
Spawn(p, ptFrames, dFrames) ==
    /\ p \notin alive
    /\ ptFrames \subseteq ptFree
    /\ ptFrames # {}
    /\ dFrames \subseteq dataFree
    /\ dFrames # {}
    /\ alive' = alive \cup {p}
    /\ ptFree' = ptFree \ ptFrames
    /\ ptAllocated' = [ptAllocated EXCEPT ![p] = ptFrames]
    /\ dataFree' = dataFree \ dFrames
    /\ dataAllocated' = [dataAllocated EXCEPT ![p] = dFrames]

\* Allocate additional PT frame for a running process.
\* Corresponds to: x86_64 crate's map_to() allocating intermediate
\* page table frames via CatalystFrameAllocator.
AllocPT(p, f) ==
    /\ p \in alive
    /\ f \in ptFree
    /\ ptFree' = ptFree \ {f}
    /\ ptAllocated' = [ptAllocated EXCEPT ![p] = @ \cup {f}]
    /\ UNCHANGED <<dataFree, dataAllocated, alive>>

\* Allocate additional data frame for a running process.
\* Corresponds to: demand paging, heap growth, etc.
AllocData(p, f) ==
    /\ p \in alive
    /\ f \in dataFree
    /\ dataFree' = dataFree \ {f}
    /\ dataAllocated' = [dataAllocated EXCEPT ![p] = @ \cup {f}]
    /\ UNCHANGED <<ptFree, ptAllocated, alive>>

\* Exit a process — returns all PT frames to PT pool and all data
\* frames to data pool.
\* Corresponds to: free_process_page_tables() + free user stack frames
Exit(p) ==
    /\ p \in alive
    /\ alive' = alive \ {p}
    /\ ptFree' = ptFree \cup ptAllocated[p]
    /\ ptAllocated' = [ptAllocated EXCEPT ![p] = {}]
    /\ dataFree' = dataFree \cup dataAllocated[p]
    /\ dataAllocated' = [dataAllocated EXCEPT ![p] = {}]

(**************************************************************************)
(* Next-State Relation                                                    *)
(**************************************************************************)

Next ==
    \/ \E p \in Processes, pt \in SUBSET PTPoolFrames, d \in SUBSET DataPoolFrames :
        /\ Cardinality(pt) >= 1 /\ Cardinality(pt) <= 3
        /\ Cardinality(d) >= 1 /\ Cardinality(d) <= 3
        /\ Spawn(p, pt, d)
    \/ \E p \in Processes, f \in PTPoolFrames : AllocPT(p, f)
    \/ \E p \in Processes, f \in DataPoolFrames : AllocData(p, f)
    \/ \E p \in Processes : Exit(p)

Spec == Init /\ [][Next]_vars

(**************************************************************************)
(* Safety Invariants                                                      *)
(**************************************************************************)

\* POOL DISJOINTNESS:
\* No frame is simultaneously in both pools (free or allocated).
\* This is the central property — it makes PT/data collision impossible.
PoolDisjointness ==
    LET allPT == ptFree \cup UNION {ptAllocated[p] : p \in Processes}
        allData == dataFree \cup UNION {dataAllocated[p] : p \in Processes}
    IN allPT \cap allData = {}

\* TYPE PRESERVATION:
\* Every PT frame (free or allocated) came from PTPoolFrames.
\* Every data frame (free or allocated) came from DataPoolFrames.
TypePreservation ==
    /\ ptFree \subseteq PTPoolFrames
    /\ dataFree \subseteq DataPoolFrames
    /\ \A p \in Processes : ptAllocated[p] \subseteq PTPoolFrames
    /\ \A p \in Processes : dataAllocated[p] \subseteq DataPoolFrames

\* PT CONSERVATION:
\* Total PT frames (free + all allocated) is constant.
PTConservation ==
    Cardinality(ptFree) +
        Cardinality(UNION {ptAllocated[p] : p \in Processes})
        = Cardinality(PTPoolFrames)

\* DATA CONSERVATION:
\* Total data frames (free + all allocated) is constant.
DataConservation ==
    Cardinality(dataFree) +
        Cardinality(UNION {dataAllocated[p] : p \in Processes})
        = Cardinality(DataPoolFrames)

\* TOTAL CONSERVATION:
\* Every frame in the system is accounted for.
TotalConservation ==
    LET allPT == ptFree \cup UNION {ptAllocated[p] : p \in Processes}
        allData == dataFree \cup UNION {dataAllocated[p] : p \in Processes}
    IN allPT \cup allData = Frames

\* NO CROSS-CONTAMINATION:
\* A frame that is active as a PT for any live process can never be
\* returned by the data allocator. This is the property the Phase 24
\* bug violated.
NoCrossContamination ==
    \A p \in alive :
        /\ ptAllocated[p] \cap dataFree = {}
        /\ dataAllocated[p] \cap ptFree = {}

\* PROCESS ISOLATION:
\* No two live processes share PT or data frames.
ProcessIsolation ==
    \A p1, p2 \in alive :
        p1 # p2 =>
            /\ ptAllocated[p1] \cap ptAllocated[p2] = {}
            /\ dataAllocated[p1] \cap dataAllocated[p2] = {}

\* DEAD PROCESS CLEAN:
\* Dead processes hold no frames.
DeadProcessClean ==
    \A p \in Processes :
        p \notin alive => ptAllocated[p] = {} /\ dataAllocated[p] = {}

=============================================================================

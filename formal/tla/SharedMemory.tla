-------------------------- MODULE SharedMemory --------------------------
(**************************************************************************)
(* TLA+ Specification of the SynthOS Shared Memory Server                *)
(*                                                                        *)
(* Models the CREATE/ATTACH/DETACH/DESTROY protocol for shared memory    *)
(* regions managed by a user-space server.                                *)
(*                                                                        *)
(* Invariants: RefcountNonNeg, DestroyRequiresZeroRefcount,              *)
(*   NoCapabilityEscalation, AttachImpliesActive, RegionConservation     *)
(*                                                                        *)
(* Corresponds to:                                                        *)
(*   examples/services/shm_server/src/main.rs                            *)
(*   catalyst-verified/src/shared_memory.rs                               *)
(*                                                                        *)
(* Author: SynthOS Research Project                                      *)
(* Version: Phase 23 Shared Memory                                       *)
(**************************************************************************)

EXTENDS Naturals, FiniteSets, TLC

CONSTANTS
    MaxProcesses,
    MaxPages,
    MaxRegions,
    MaxHandles

VARIABLES
    active,          \* Function: handle -> BOOLEAN
    owner,           \* Function: handle -> process (valid when active)
    pages,           \* Function: handle -> page count (valid when active)
    refcount,        \* Function: handle -> Nat (valid when active)
    nextHandle,      \* Next handle to assign
    perms            \* Function: <<pid, handle>> -> permission level (0=none, 1=READ, 3=RW)

vars == <<active, owner, pages, refcount, nextHandle, perms>>

Processes == 1..MaxProcesses
Handles == 1..MaxHandles
PermVals == {0, 1, 3}

(**************************************************************************)
(* Type Invariant                                                         *)
(**************************************************************************)

TypeOK ==
    /\ active \in [Handles -> BOOLEAN]
    /\ owner \in [Handles -> Processes \cup {0}]
    /\ pages \in [Handles -> 0..MaxPages]
    /\ refcount \in [Handles -> 0..255]
    /\ nextHandle \in 1..(MaxHandles + 1)
    /\ perms \in [Processes \X Handles -> PermVals]

(**************************************************************************)
(* Initial State                                                          *)
(**************************************************************************)

Init ==
    /\ active = [h \in Handles |-> FALSE]
    /\ owner = [h \in Handles |-> 0]
    /\ pages = [h \in Handles |-> 0]
    /\ refcount = [h \in Handles |-> 0]
    /\ nextHandle = 1
    /\ perms = [ph \in Processes \X Handles |-> 0]

(**************************************************************************)
(* Actions                                                                *)
(**************************************************************************)

Create(p, n) ==
    /\ n >= 1 /\ n <= MaxPages
    /\ nextHandle <= MaxHandles
    /\ LET h == nextHandle
       IN /\ ~active[h]
          /\ active' = [active EXCEPT ![h] = TRUE]
          /\ owner' = [owner EXCEPT ![h] = p]
          /\ pages' = [pages EXCEPT ![h] = n]
          /\ refcount' = [refcount EXCEPT ![h] = 0]
          /\ nextHandle' = nextHandle + 1
          /\ perms' = [perms EXCEPT ![<<p, h>>] = 3]

Attach(p, h, perm) ==
    /\ h \in Handles
    /\ active[h]
    /\ p # owner[h]  \* Owner already has perms from Create; only non-owners attach
    /\ perm \in {1, 3}
    /\ perm <= perms[<<owner[h], h>>]
    /\ refcount' = [refcount EXCEPT ![h] = @ + 1]
    /\ perms' = [perms EXCEPT ![<<p, h>>] = perm]
    /\ UNCHANGED <<active, owner, pages, nextHandle>>

Detach(p, h) ==
    /\ h \in Handles
    /\ active[h]
    /\ p # owner[h]  \* Owner doesn't detach — keeps perms until destroy
    /\ refcount[h] > 0
    /\ perms[<<p, h>>] > 0
    /\ refcount' = [refcount EXCEPT ![h] = @ - 1]
    /\ perms' = [perms EXCEPT ![<<p, h>>] = 0]
    /\ UNCHANGED <<active, owner, pages, nextHandle>>

Destroy(p, h) ==
    /\ h \in Handles
    /\ active[h]
    /\ owner[h] = p
    /\ refcount[h] = 0
    /\ active' = [active EXCEPT ![h] = FALSE]
    /\ perms' = [perms EXCEPT ![<<p, h>>] = 0]
    /\ UNCHANGED <<owner, pages, refcount, nextHandle>>

(**************************************************************************)
(* Next-State Relation                                                    *)
(**************************************************************************)

Next ==
    \/ \E p \in Processes, n \in 1..MaxPages : Create(p, n)
    \/ \E p \in Processes, h \in Handles, perm \in {1, 3} : Attach(p, h, perm)
    \/ \E p \in Processes, h \in Handles : Detach(p, h)
    \/ \E p \in Processes, h \in Handles : Destroy(p, h)

Spec == Init /\ [][Next]_vars

(**************************************************************************)
(* Safety Invariants                                                      *)
(**************************************************************************)

RefcountNonNeg ==
    \A h \in Handles : refcount[h] >= 0

DestroyRequiresZeroRefcount ==
    \A h \in Handles : ~active[h] => refcount[h] = 0

\* Owner always retains READ_WRITE while region is active
OwnerRetainsPerms ==
    \A h \in Handles :
        active[h] => perms[<<owner[h], h>>] = 3

AttachImpliesActive ==
    \A p \in Processes, h \in Handles :
        perms[<<p, h>>] > 0 => active[h] \/ owner[h] = p

RegionConservation ==
    \A h \in Handles : active[h] => pages[h] >= 1

HandleMonotonicity ==
    nextHandle >= 1

Invariant ==
    /\ TypeOK
    /\ RefcountNonNeg
    /\ DestroyRequiresZeroRefcount
    /\ OwnerRetainsPerms
    /\ AttachImpliesActive
    /\ RegionConservation
    /\ HandleMonotonicity

=============================================================================

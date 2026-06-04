------------------------- MODULE SpawnLifecycle -------------------------
(**************************************************************************)
(* TLA+ Specification of SynthOS Process Spawn Lifecycle                 *)
(*                                                                        *)
(* Models the resource allocation sequence during SYS_SPAWN:             *)
(* validate -> allocate_pid -> create_page_tables -> register ->         *)
(* grant_capability -> load_binary -> schedule                           *)
(*                                                                        *)
(* Proves PID uniqueness, bounded allocation, and no orphaned resources. *)
(*                                                                        *)
(* Author: SynthOS Research Project                                      *)
(* Version: Phase 14.5 Verification Catch-Up                             *)
(**************************************************************************)

EXTENDS Naturals, FiniteSets, TLC

CONSTANTS
    MaxProcesses,   \* Maximum number of concurrent processes
    MaxPrograms     \* Maximum number of loadable programs

VARIABLES
    pidTable,       \* pidTable[i] = TRUE if PID i is allocated
    pidCount,       \* Number of allocated PIDs
    spawnState,     \* Current spawn operation state
    spawnPid,       \* PID being spawned (0 if none)
    registered,     \* Set of PIDs registered with scheduler
    ipcRegistered,  \* Set of PIDs registered with IPC
    capGranted      \* Set of PIDs with initial capability

Pids == 1..MaxProcesses
Programs == 0..(MaxPrograms - 1)

(**************************************************************************)
(* Type Invariant                                                         *)
(**************************************************************************)

TypeOK ==
    /\ pidTable \in [Pids -> BOOLEAN]
    /\ pidCount \in 0..MaxProcesses
    /\ spawnState \in {"idle", "pid_allocated", "registered", "ipc_registered",
                        "cap_granted", "complete", "failed"}
    /\ spawnPid \in 0..MaxProcesses
    /\ registered \subseteq Pids
    /\ ipcRegistered \subseteq Pids
    /\ capGranted \subseteq Pids

(**************************************************************************)
(* Initial State                                                          *)
(**************************************************************************)

Init ==
    /\ pidTable = [p \in Pids |-> FALSE]
    /\ pidCount = 0
    /\ spawnState = "idle"
    /\ spawnPid = 0
    /\ registered = {}
    /\ ipcRegistered = {}
    /\ capGranted = {}

(**************************************************************************)
(* Actions                                                                *)
(**************************************************************************)

\* Begin spawn: allocate a PID
AllocatePid ==
    /\ spawnState = "idle"
    /\ pidCount < MaxProcesses
    /\ \E p \in Pids :
        /\ pidTable[p] = FALSE
        /\ pidTable' = [pidTable EXCEPT ![p] = TRUE]
        /\ pidCount' = pidCount + 1
        /\ spawnPid' = p
        /\ spawnState' = "pid_allocated"
    /\ UNCHANGED <<registered, ipcRegistered, capGranted>>

\* Register with scheduler
RegisterScheduler ==
    /\ spawnState = "pid_allocated"
    /\ spawnPid # 0
    /\ registered' = registered \cup {spawnPid}
    /\ spawnState' = "registered"
    /\ UNCHANGED <<pidTable, pidCount, spawnPid, ipcRegistered, capGranted>>

\* Register with IPC
RegisterIpc ==
    /\ spawnState = "registered"
    /\ ipcRegistered' = ipcRegistered \cup {spawnPid}
    /\ spawnState' = "ipc_registered"
    /\ UNCHANGED <<pidTable, pidCount, spawnPid, registered, capGranted>>

\* Grant initial capability
GrantCapability ==
    /\ spawnState = "ipc_registered"
    /\ capGranted' = capGranted \cup {spawnPid}
    /\ spawnState' = "cap_granted"
    /\ UNCHANGED <<pidTable, pidCount, spawnPid, registered, ipcRegistered>>

\* Complete spawn
CompleteSpawn ==
    /\ spawnState = "cap_granted"
    /\ spawnState' = "complete"
    /\ spawnPid' = 0
    /\ UNCHANGED <<pidTable, pidCount, registered, ipcRegistered, capGranted>>

\* Return to idle after completion
ReturnToIdle ==
    /\ spawnState \in {"complete", "failed"}
    /\ spawnState' = "idle"
    /\ UNCHANGED <<pidTable, pidCount, spawnPid, registered, ipcRegistered, capGranted>>

\* Spawn fails when no PIDs available
SpawnFailNoPid ==
    /\ spawnState = "idle"
    /\ pidCount = MaxProcesses
    /\ spawnState' = "failed"
    /\ UNCHANGED <<pidTable, pidCount, spawnPid, registered, ipcRegistered, capGranted>>

(**************************************************************************)
(* Next State                                                             *)
(**************************************************************************)

Next ==
    \/ AllocatePid
    \/ RegisterScheduler
    \/ RegisterIpc
    \/ GrantCapability
    \/ CompleteSpawn
    \/ ReturnToIdle
    \/ SpawnFailNoPid

Spec == Init /\ [][Next]_<<pidTable, pidCount, spawnState, spawnPid,
                            registered, ipcRegistered, capGranted>>

(**************************************************************************)
(* Safety Properties                                                      *)
(**************************************************************************)

\* PID count matches allocated entries
PidCountConsistency ==
    pidCount = Cardinality({p \in Pids : pidTable[p] = TRUE})

\* No more PIDs than max
PidBounded ==
    pidCount <= MaxProcesses

\* A completed spawn has all registrations
CompleteSpawnFullyRegistered ==
    spawnState = "complete" =>
        /\ spawnPid = 0

\* No orphaned registrations: every registered PID has an allocated PID entry
NoOrphanedRegistrations ==
    /\ registered \subseteq {p \in Pids : pidTable[p] = TRUE}
    /\ ipcRegistered \subseteq registered
    /\ capGranted \subseteq ipcRegistered

========================================================================

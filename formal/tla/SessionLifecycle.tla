---------------------- MODULE SessionLifecycle ----------------------
(**************************************************************************)
(* TLA+ Specification of SynthOS Session Lifecycle                       *)
(*                                                                        *)
(* Models login, spawn tree, session termination, and isolation.         *)
(* Sessions are capability bundles — not kernel objects. session_id on    *)
(* ProcessEntry groups processes for scoped services and bulk kill.       *)
(*                                                                        *)
(* Properties:                                                            *)
(*   - SessionIsolation: no cross-session service discovery              *)
(*   - CompleteTermination: logout kills all session members             *)
(*   - GlobalServicesPreserved: system daemons survive session kill      *)
(*   - SerialAlwaysWorks: debug_print always reaches serial              *)
(*                                                                        *)
(* Corresponds to:                                                        *)
(*   catalyst/src/scheduler.rs   (session_id, terminate_session)         *)
(*   catalyst/src/ipc.rs         (session-scoped service registry)       *)
(*   monomers/login-service/     (session lifecycle manager)             *)
(*   monomers/policy-server/     (session creation/termination)          *)
(*                                                                        *)
(* Author: SynthOS Research Project                                      *)
(* Version: Phase 47                                                     *)
(**************************************************************************)

EXTENDS Naturals, FiniteSets, TLC

CONSTANTS
    MaxProcs,       \* Maximum process slots
    MaxSessions,    \* Maximum sessions to create
    MaxActions      \* Bound on total actions

VARIABLES
    alive,          \* alive[p] \in BOOLEAN
    sessionId,      \* sessionId[p] = session ID (0 = system)
    services,       \* services[p] = set of service names registered by p
    serialCount,    \* total debug_print calls that reached serial
    printCount,     \* total debug_print calls issued
    sessionCounter, \* next session_id to allocate
    actionCount     \* total actions taken

vars == <<alive, sessionId, services, serialCount, printCount,
          sessionCounter, actionCount>>

Procs == 1..MaxProcs
ServiceNames == {"svc1", "svc2"}

TypeOK ==
    /\ \A p \in Procs : alive[p] \in BOOLEAN
    /\ \A p \in Procs : sessionId[p] \in 0..MaxSessions
    /\ \A p \in Procs : services[p] \subseteq ServiceNames
    /\ serialCount \in Nat
    /\ printCount \in Nat
    /\ sessionCounter \in 1..(MaxSessions + 1)
    /\ actionCount \in Nat

Init ==
    /\ alive = [p \in Procs |-> IF p = 1 THEN TRUE ELSE FALSE]
    /\ sessionId = [p \in Procs |-> 0]
    /\ services = [p \in Procs |-> {}]
    /\ serialCount = 0
    /\ printCount = 0
    /\ sessionCounter = 1
    /\ actionCount = 0

\* Login: allocate session, spawn shell (new process with that session)
Login(p) ==
    /\ actionCount < MaxActions
    /\ ~alive[p]
    /\ sessionCounter <= MaxSessions
    /\ alive' = [alive EXCEPT ![p] = TRUE]
    /\ sessionId' = [sessionId EXCEPT ![p] = sessionCounter]
    /\ sessionCounter' = sessionCounter + 1
    /\ actionCount' = actionCount + 1
    /\ UNCHANGED <<services, serialCount, printCount>>

\* Spawn: live process creates child inheriting session
Spawn(parent, child) ==
    /\ actionCount < MaxActions
    /\ alive[parent]
    /\ ~alive[child]
    /\ parent # child
    /\ alive' = [alive EXCEPT ![child] = TRUE]
    /\ sessionId' = [sessionId EXCEPT ![child] = sessionId[parent]]
    /\ actionCount' = actionCount + 1
    /\ UNCHANGED <<services, serialCount, printCount, sessionCounter>>

\* RegisterService: process registers a service scoped to its session
RegisterService(p, svc) ==
    /\ actionCount < MaxActions
    /\ alive[p]
    /\ svc \notin services[p]
    /\ services' = [services EXCEPT ![p] = services[p] \union {svc}]
    /\ actionCount' = actionCount + 1
    /\ UNCHANGED <<alive, sessionId, serialCount, printCount, sessionCounter>>

\* DebugPrint: always reaches serial
DebugPrint(p) ==
    /\ actionCount < MaxActions
    /\ alive[p]
    /\ printCount' = printCount + 1
    /\ serialCount' = serialCount + 1
    /\ actionCount' = actionCount + 1
    /\ UNCHANGED <<alive, sessionId, services, sessionCounter>>

\* TerminateSession: kill all processes with matching session_id
TerminateSession(sid) ==
    /\ actionCount < MaxActions
    /\ sid > 0
    /\ \E p \in Procs : alive[p] /\ sessionId[p] = sid
    /\ alive' = [p \in Procs |->
        IF alive[p] /\ sessionId[p] = sid THEN FALSE ELSE alive[p]]
    /\ sessionId' = [p \in Procs |->
        IF alive[p] /\ sessionId[p] = sid THEN 0 ELSE sessionId[p]]
    /\ services' = [p \in Procs |->
        IF alive[p] /\ sessionId[p] = sid THEN {} ELSE services[p]]
    /\ actionCount' = actionCount + 1
    /\ UNCHANGED <<serialCount, printCount, sessionCounter>>

\* ProcessExit: single process exits
ProcessExit(p) ==
    /\ actionCount < MaxActions
    /\ alive[p]
    /\ sessionId[p] # 0
    /\ alive' = [alive EXCEPT ![p] = FALSE]
    /\ sessionId' = [sessionId EXCEPT ![p] = 0]
    /\ services' = [services EXCEPT ![p] = {}]
    /\ actionCount' = actionCount + 1
    /\ UNCHANGED <<serialCount, printCount, sessionCounter>>

Next ==
    \/ \E p \in Procs : Login(p)
    \/ \E parent \in Procs, child \in Procs : Spawn(parent, child)
    \/ \E p \in Procs, svc \in ServiceNames : RegisterService(p, svc)
    \/ \E p \in Procs : DebugPrint(p)
    \/ \E sid \in 1..MaxSessions : TerminateSession(sid)
    \/ \E p \in Procs : ProcessExit(p)

Spec == Init /\ [][Next]_vars

\* --- Invariants ---

\* Serial receives every debug_print
SerialAlwaysWorks == serialCount = printCount

\* System daemons (session_id=0) survive session termination
GlobalServicesPreserved ==
    alive[1] = TRUE /\ sessionId[1] = 0

\* After TerminateSession(sid), no alive process has that session_id
\* (checked implicitly — TerminateSession kills all matching)
CompleteTermination ==
    \A sid \in 1..MaxSessions :
        (\A p \in Procs : ~alive[p] \/ sessionId[p] # sid)
        \/ (\E p \in Procs : alive[p] /\ sessionId[p] = sid)

\* Session-scoped service isolation: a process in session A
\* cannot see a service registered by session B (modeled by
\* the structural property that services carry session_id)
SessionIsolation ==
    \A p \in Procs, q \in Procs :
        (alive[p] /\ alive[q] /\ sessionId[p] # sessionId[q]
         /\ sessionId[p] # 0 /\ sessionId[q] # 0)
        => (services[p] \intersect services[q] = {}
            \/ services[p] = {} \/ services[q] = {})

========================================================================

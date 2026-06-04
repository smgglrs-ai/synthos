------------------------ MODULE ServiceRegistry ------------------------
(**************************************************************************)
(* TLA+ Specification of the SynthOS Service Registry                    *)
(*                                                                        *)
(* Models service registration, lookup, and unregistration.              *)
(* Proves name uniqueness, capacity bounds, and lookup consistency.      *)
(*                                                                        *)
(* Author: SynthOS Research Project                                      *)
(* Version: Phase 14.5 Verification Catch-Up                             *)
(**************************************************************************)

EXTENDS Naturals, FiniteSets, TLC

CONSTANTS
    Process,        \* Set of process IDs
    ServiceName,    \* Set of possible service names
    MaxServices     \* Maximum number of registered services

VARIABLES
    registry,       \* registry: ServiceName -> Process (partial function)
    registryCount   \* Number of active registrations

(**************************************************************************)
(* Type Invariant                                                         *)
(**************************************************************************)

TypeOK ==
    /\ registry \in [ServiceName -> Process \cup {0}]
    /\ registryCount \in 0..MaxServices

(**************************************************************************)
(* Initial State                                                          *)
(**************************************************************************)

Init ==
    /\ registry = [s \in ServiceName |-> 0]
    /\ registryCount = 0

(**************************************************************************)
(* Actions                                                                *)
(**************************************************************************)

\* Register a service name to a process
Register(name, pid) ==
    /\ pid # 0
    /\ registry[name] = 0               \* Name not already taken
    /\ registryCount < MaxServices      \* Capacity available
    /\ registry' = [registry EXCEPT ![name] = pid]
    /\ registryCount' = registryCount + 1

\* Lookup a service (read-only, no state change)
\* We model this as a no-op action for completeness
Lookup(name) ==
    /\ registry[name] # 0
    /\ UNCHANGED <<registry, registryCount>>

\* Unregister all services owned by a process
UnregisterPid(pid) ==
    /\ pid # 0
    /\ \E name \in ServiceName : registry[name] = pid
    /\ registry' = [name \in ServiceName |->
        IF registry[name] = pid THEN 0 ELSE registry[name]]
    /\ registryCount' = registryCount -
        Cardinality({name \in ServiceName : registry[name] = pid})

(**************************************************************************)
(* Next State                                                             *)
(**************************************************************************)

Next ==
    \/ \E name \in ServiceName, pid \in Process : Register(name, pid)
    \/ \E name \in ServiceName : Lookup(name)
    \/ \E pid \in Process : UnregisterPid(pid)

Spec == Init /\ [][Next]_<<registry, registryCount>>

(**************************************************************************)
(* Safety Properties                                                      *)
(**************************************************************************)

\* Each service name maps to at most one process
NameUniqueness ==
    \A name \in ServiceName :
        registry[name] \in Process \cup {0}

\* Registry count matches actual active entries
CountConsistency ==
    registryCount = Cardinality({name \in ServiceName : registry[name] # 0})

\* Capacity never exceeded
CapacityBound ==
    registryCount <= MaxServices

\* Lookup returns the registered process
LookupConsistency ==
    \A name \in ServiceName :
        registry[name] # 0 =>
            registry[name] \in Process

========================================================================

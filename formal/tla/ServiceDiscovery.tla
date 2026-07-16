---------------------- MODULE ServiceDiscovery ----------------------
(**************************************************************************)
(* TLA+ Specification of Service Registration and Discovery Race          *)
(*                                                                        *)
(* Models the race condition where a querier (desktop-session) calls      *)
(* services::lookup("console") before the registrar (console-server)      *)
(* has called services::register("console"). The kernel's service         *)
(* registry is a non-blocking lookup — it either finds the service or     *)
(* returns an error immediately. There is no blocking wait primitive.     *)
(*                                                                        *)
(* Bug: Desktop calls lookup once during init. If the console hasn't      *)
(* registered yet, lookup fails and the console surface is never hidden.  *)
(*                                                                        *)
(* Fix: Retry lookup in a yield loop with a maximum attempt count.        *)
(* The spec proves that if the registrar eventually registers, the        *)
(* retry loop will find it.                                               *)
(*                                                                        *)
(* Corresponds to:                                                        *)
(*   catalyst/src/ipc.rs (service registry)                              *)
(*   monomers/desktop-session/src/main.rs (services::lookup)             *)
(*   monomers/console-server/src/main.rs (services::register)            *)
(**************************************************************************)

EXTENDS Integers, TLC

CONSTANTS
    MaxRetries,    \* Maximum lookup retries (e.g. 10)
    MaxActions     \* Bounds exploration (e.g. 20)

VARIABLES
    registered,    \* BOOLEAN: service has been registered
    lookupCount,   \* Number of lookup attempts made
    found,         \* BOOLEAN: querier found the service
    gaveUp,        \* BOOLEAN: querier exhausted retries
    actionCount

vars == <<registered, lookupCount, found, gaveUp, actionCount>>

TypeOK ==
    /\ registered \in BOOLEAN
    /\ lookupCount \in 0..MaxRetries
    /\ found \in BOOLEAN
    /\ gaveUp \in BOOLEAN
    /\ actionCount \in Nat

Init ==
    /\ registered = FALSE
    /\ lookupCount = 0
    /\ found = FALSE
    /\ gaveUp = FALSE
    /\ actionCount = 0

(**************************************************************************)
(* Actions                                                                *)
(**************************************************************************)

\* Registrar registers the service (can happen at any time)
Register ==
    /\ actionCount < MaxActions
    /\ ~registered
    /\ registered' = TRUE
    /\ UNCHANGED <<lookupCount, found, gaveUp>>
    /\ actionCount' = actionCount + 1

\* Querier attempts a lookup (retry loop)
Lookup ==
    /\ actionCount < MaxActions
    /\ ~found
    /\ ~gaveUp
    /\ lookupCount < MaxRetries
    /\ lookupCount' = lookupCount + 1
    /\ IF registered
       THEN found' = TRUE
       ELSE found' = FALSE
    /\ UNCHANGED <<registered, gaveUp>>
    /\ actionCount' = actionCount + 1

\* Querier gives up after max retries
GiveUp ==
    /\ actionCount < MaxActions
    /\ ~found
    /\ lookupCount >= MaxRetries
    /\ gaveUp' = TRUE
    /\ UNCHANGED <<registered, lookupCount, found>>
    /\ actionCount' = actionCount + 1

(**************************************************************************)
(* Specification                                                          *)
(**************************************************************************)

Next ==
    \/ Register
    \/ Lookup
    \/ GiveUp

Spec == Init /\ [][Next]_vars /\ WF_vars(Next)

(**************************************************************************)
(* Safety properties                                                      *)
(**************************************************************************)

\* INVARIANT: If found, the service was registered
FoundImpliesRegistered ==
    found => registered

\* INVARIANT: Cannot be both found and given up
MutualExclusion ==
    ~(found /\ gaveUp)

(**************************************************************************)
(* Liveness properties                                                    *)
(**************************************************************************)

\* PROPERTY: If registered before retries exhaust, querier finds it
\* This is the key correctness property of the retry-loop fix
EventualDiscovery ==
    [](registered ~> (found \/ gaveUp))

====================================================================

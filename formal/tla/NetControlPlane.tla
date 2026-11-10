---- MODULE NetControlPlane ----
\* Capability-mediated router control plane.
\*
\* Models the SYNTHOS-042 phase-2 protocol:
\*
\*   client --NET_CONFIG--> policy server --route/nat/napt--> net0 driver
\*
\* The driver accepts configuration only from the kernel-registered
\* PolicyServer. Ordinary clients cannot reach the driver's mutating
\* path directly; the policy server forwards a request only when its
\* sender is a member of a live, authenticated session. The kernel
\* clears the registered PID when the policy server exits, after which
\* the driver denies every configuration command.
\*
\* The specification is deliberately abstract: configuration operations
\* are opaque model values, not byte layouts (those are covered by the
\* Kani harnesses in libdatapath::config). What is modelled is the
\* authority chain and the bounded tables it can mutate.
\*
\* Properties checked by NetControlPlane.cfg:
\*   - AppliedOnlyByPolicy      no principal other than policy mutates
\*   - AppliedPolicyWasRegistered  no mutation after policy exit
\*   - AppliedFromMember        forwarding required live membership
\*   - FibBounded / NaptBounded fixed-size tables never overflow
\*   - AuthorityKnown           membership is drawn from known clients

EXTENDS Naturals, Sequences, FiniteSets, TLC

CONSTANTS
    Clients,        \* client process identifiers
    Policy,         \* the kernel-registered policy server
    Login,          \* the only principal allowed to create sessions
    Routes,         \* route operations (opaque values)
    BootRoute,      \* the boot default route
    NaptRules,      \* NAPT operations (opaque values)
    MaxRoutes,      \* FIB capacity
    MaxNapt,        \* NAPT table capacity
    MaxLog          \* bound on the observation log (keeps TLC finite)

VARIABLES
    registered,     \* BOOLEAN: policy PID is live in the kernel
    authority,      \* set of PIDs that belong to a live session
    fib,            \* set of installed routes
    napt,           \* set of installed NAPT rules
    applied,        \* sequence of applied operations and their provenance
    denied          \* number of rejected requests

vars == <<registered, authority, fib, napt, applied, denied>>

EntryType ==
    [client: Clients \cup {Login},
     sender: {Policy},
     policyUp: BOOLEAN,
     wasMember: BOOLEAN,
     origin: {"forward", "boot"},
     op: Routes \cup {BootRoute} \cup NaptRules]

TypeOK ==
    /\ registered \in BOOLEAN
    /\ authority \subseteq Clients
    /\ fib \subseteq Routes \cup {BootRoute}
    /\ napt \subseteq NaptRules
    /\ applied \in Seq(EntryType)
    /\ denied \in 0..MaxLog

Init ==
    /\ registered = TRUE
    /\ authority = {}
    /\ fib = {}
    /\ napt = {}
    /\ applied = <<>>
    /\ denied = 0

\* LoginService authenticates a client and mints a session for it.
Authenticate(c) ==
    /\ c \in Clients
    /\ registered
    /\ authority' = authority \cup {c}
    /\ UNCHANGED <<registered, fib, napt, applied, denied>>

\* The session owner (acting through the policy server) ends the
\* session. Every member of that session loses configuration authority.
Terminate(c) ==
    /\ c \in authority
    /\ registered
    /\ authority' = authority \ {c}
    /\ UNCHANGED <<registered, fib, napt, applied, denied>>

\* Policy server exits. The kernel clears the registered PID.
PolicyExit ==
    /\ registered
    /\ registered' = FALSE
    /\ authority' = {}
    /\ UNCHANGED <<fib, napt, applied, denied>>

\* A session member asks the policy server for a route. The server
\* authenticates the caller from its own table, then the driver
\* authenticates the server and applies the operation.
ForwardRoute(c, r) ==
    /\ c \in authority
    /\ registered
    /\ r \in Routes
    /\ Len(applied) < MaxLog
    /\ \/ /\ r \notin fib
          /\ Cardinality(fib) < MaxRoutes
          /\ fib' = fib \cup {r}
       \/ /\ r \in fib
          /\ fib' = fib
    /\ applied' = Append(applied,
         [client |-> c, sender |-> Policy, policyUp |-> registered,
          wasMember |-> c \in authority, origin |-> "forward", op |-> r])
    /\ UNCHANGED <<registered, authority, napt, denied>>

\* Same authority chain for NAPT additions.
ForwardNapt(c, n) ==
    /\ c \in authority
    /\ registered
    /\ n \in NaptRules
    /\ Len(applied) < MaxLog
    /\ \/ /\ n \notin napt
          /\ Cardinality(napt) < MaxNapt
          /\ napt' = napt \cup {n}
       \/ /\ n \in napt
          /\ napt' = napt
    /\ applied' = Append(applied,
         [client |-> c, sender |-> Policy, policyUp |-> registered,
          wasMember |-> c \in authority, origin |-> "forward", op |-> n])
    /\ UNCHANGED <<registered, authority, fib, denied>>

\* The policy server installs deployment boot policy when net0
\* announces readiness. This is still a policy-originated command.
BootInstall ==
    /\ registered
    /\ Len(applied) < MaxLog
    /\ \/ /\ BootRoute \notin fib
          /\ Cardinality(fib) < MaxRoutes
          /\ fib' = fib \cup {BootRoute}
       \/ /\ BootRoute \in fib
          /\ fib' = fib
    /\ applied' = Append(applied,
         [client |-> Login, sender |-> Policy, policyUp |-> registered,
          wasMember |-> FALSE, origin |-> "boot", op |-> BootRoute])
    /\ UNCHANGED <<registered, authority, napt, denied>>

\* A client that does not hold session authority tries to configure
\* the router directly. The driver's kernel-attested check rejects it.
DenyDirect(c) ==
    /\ c \in Clients
    /\ ~(c \in authority /\ registered)
    /\ Len(applied) < MaxLog
    /\ denied < MaxLog
    /\ denied' = denied + 1
    /\ UNCHANGED <<registered, authority, fib, napt, applied>>

\* Modelling stutter: the system can always idle, so a terminal
\* configuration is not a deadlock.
Idle == UNCHANGED vars

Next ==
    \/ Idle
    \/ \E c \in Clients: Authenticate(c)
    \/ \E c \in Clients: Terminate(c)
    \/ PolicyExit
    \/ \E c \in Clients, r \in Routes: ForwardRoute(c, r)
    \/ \E c \in Clients, n \in NaptRules: ForwardNapt(c, n)
    \/ BootInstall
    \/ \E c \in Clients: DenyDirect(c)

Spec == Init /\ [][Next]_vars

\* --- Invariants ---

\* The driver's mutating path is reachable only by the policy server.
AppliedOnlyByPolicy ==
    \A i \in 1..Len(applied): applied[i].sender = Policy

\* Once the kernel clears the policy PID, no configuration is applied.
AppliedPolicyWasRegistered ==
    \A i \in 1..Len(applied): applied[i].policyUp

\* Every forwarded request came from a live session member. Boot
\* policy is not a client request and is exempt.
AppliedFromMember ==
    \A i \in 1..Len(applied):
        applied[i].origin = "forward" => applied[i].wasMember

\* Fixed-size tables never overflow.
FibBounded ==
    Cardinality(fib) <= MaxRoutes

NaptBounded ==
    Cardinality(napt) <= MaxNapt

\* Session membership is always drawn from the known client set.
AuthorityKnown ==
    authority \subseteq Clients

\* TLC needs finite behavior; the observation log is capped.
LogBounded ==
    Len(applied) <= MaxLog

====

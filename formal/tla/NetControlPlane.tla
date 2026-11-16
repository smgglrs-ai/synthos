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
\*   - FibBounded / Fib6Bounded / NaptBounded / VlanBounded / TunnelBounded / VxlanBounded / Nat6Bounded / Srv6SidBounded  fixed-size tables never overflow
\*   - VrfSliceBounded          each VRF's slice stays within the table bound
\*   - FibPartitioned           the FIB is exactly the union of its VRF slices
\*   - AuthorityKnown           membership is drawn from known clients
\*
\* Per-VRF model: the configured route constants are partitioned into
\* `Routes0` and `Routes1`, one set per VRF, and the FIB is the disjoint
\* union of its per-VRF slices. Route identity includes the VRF: the
\* same destination prefix can appear once in each set, and deleting a
\* route from one slice cannot remove a route from the other (the
\* driver's Fib keys deletion by vrf/prefix too). The wire byte that
\* carries the VRF is represented by set membership; its byte-level
\* encoding is covered by Kani, not by this abstraction. The model has
\* two VRFs (the smallest set that can exhibit cross-VRF isolation).
\*
\* VLAN model: `VlanRules` is the set of `(port, vid)` membership
\* operations the control plane may install, and `vlan` is the installed
\* subset. Like NAPT, membership is a single global bounded table and
\* goes through the same authority chain as every other mutating
\* command. The table's fixed capacity is `MaxVlan`; the dataplane's
\* ingress/egress decisions are pure functions of this table and are
\* covered by Kani, so this specification only checks that VLAN state
\* can never exceed its bound or be mutated by an unauthorized sender.
\*
\* IPv6 model: `Routes6` is the set of IPv6 route operations (opaque
\* values — the 35-byte wire layout and the 128-bit prefix math are
\* covered by the Kani harnesses in libdatapath::config and
\* libdatapath::fib). The IPv6 FIB (`fib6`) is a separate bounded
\* table with its own capacity, mutated through the same authority
\* chain. Keeping it separate from `fib` models the driver's two
\* distinct tables: an operation on one can never overflow or delete
\* from the other.

EXTENDS Naturals, Sequences, FiniteSets, TLC

CONSTANTS
    Clients,        \* client process identifiers
    Policy,         \* the kernel-registered policy server
    Login,          \* the only principal allowed to create sessions
    Routes0,        \* routes in VRF 0
    Routes1,        \* routes in VRF 1
    BootRoute,      \* the boot default route (a member of Routes0)
    Routes6,        \* IPv6 route operations (opaque values)
    NaptRules,      \* NAPT operations (opaque values)
    VlanRules,      \* VLAN membership operations (opaque values)
    TunnelRules,    \* IP-in-IP tunnel operations (opaque values)
    VxlanRules,     \* VXLAN tunnel operations (opaque values)
    Nat6Rules,      \* IPv6 NAT operations (opaque values)
    Srv6Sids,       \* SRv6 local SIDs (opaque values)
    RedirectRules,  \* redirect steering rules (opaque values)
    MaxRoutes,      \* total FIB capacity
    MaxRoutes6,     \* IPv6 FIB capacity
    MaxNapt,        \* NAPT table capacity
    MaxVlan,        \* VLAN membership table capacity
    MaxTunnel,      \* tunnel table capacity
    MaxVxlan,       \* VXLAN table capacity
    MaxNat6,        \* IPv6 NAT table capacity
    MaxSrv6,        \* SRv6 SID table capacity
    MaxRedirect,    \* redirect table capacity
    MaxLog          \* bound on the observation log (keeps TLC finite)

VARIABLES
    registered,     \* BOOLEAN: policy PID is live in the kernel
    authority,      \* set of PIDs that belong to a live session
    fib,            \* set of installed routes
    fib6,           \* set of installed IPv6 routes
    napt,           \* set of installed NAPT rules
    vlan,           \* set of installed VLAN membership rules
    tunnel,         \* set of installed IP-in-IP tunnel rules
    vxlan,          \* set of installed VXLAN tunnel rules
    nat6,           \* set of installed IPv6 NAT rules
    srv6sids,       \* set of configured SRv6 local SIDs
    redirect,       \* set of installed redirect steering rules
    fibCore1,       \* per-core copy of the FIB (SYNTHOS-079 slice 3):
                    \* core 0 reads the authority directly; core 1
                    \* reads a copy refreshed by PropagateFib
    applied,        \* sequence of applied operations and their provenance
    denied          \* number of rejected requests

vars == <<registered, authority, fib, fib6, napt, vlan, tunnel, vxlan, nat6, srv6sids, redirect, fibCore1, applied, denied>>

VRFs == {0, 1}
VrfRoutes == <<Routes0, Routes1>>
Routes == Routes0 \cup Routes1

VrfOf(r) == IF r \in Routes0 THEN 0 ELSE 1

VrfSlice(v) == { r \in fib : r \in VrfRoutes[v + 1] }

EntryType ==
    [client: Clients \cup {Login},
     sender: {Policy},
     policyUp: BOOLEAN,
     wasMember: BOOLEAN,
     origin: {"forward", "boot"},
     op: Routes \cup {BootRoute} \cup Routes6 \cup NaptRules \cup VlanRules
     \cup TunnelRules \cup VxlanRules \cup Nat6Rules \cup Srv6Sids
     \cup RedirectRules]

TypeOK ==
    /\ registered \in BOOLEAN
    /\ authority \subseteq Clients
    /\ Routes0 \cap Routes1 = {}
    /\ BootRoute \in Routes0
    /\ fib \subseteq Routes
    /\ fibCore1 \subseteq Routes
    /\ fib6 \subseteq Routes6
    /\ napt \subseteq NaptRules
    /\ vlan \subseteq VlanRules
    /\ tunnel \subseteq TunnelRules
    /\ vxlan \subseteq VxlanRules
    /\ nat6 \subseteq Nat6Rules
    /\ srv6sids \subseteq Srv6Sids
    /\ redirect \subseteq RedirectRules
    /\ applied \in Seq(EntryType)
    /\ denied \in 0..MaxLog

Init ==
    /\ registered = TRUE
    /\ authority = {}
    /\ fib = {}
    /\ fib6 = {}
    /\ napt = {}
    /\ vlan = {}
    /\ tunnel = {}
    /\ vxlan = {}
    /\ nat6 = {}
    /\ srv6sids = {}
    /\ redirect = {}
    /\ fibCore1 = {}
    /\ applied = <<>>
    /\ denied = 0

\* LoginService authenticates a client and mints a session for it.
Authenticate(c) ==
    /\ c \in Clients
    /\ registered
    /\ authority' = authority \cup {c}
    /\ UNCHANGED <<registered, fib, fibCore1, fib6, napt, vlan, tunnel, vxlan, nat6, srv6sids, redirect, applied, denied>>

\* The session owner (acting through the policy server) ends the
\* session. Every member of that session loses configuration authority.
Terminate(c) ==
    /\ c \in authority
    /\ registered
    /\ authority' = authority \ {c}
    /\ UNCHANGED <<registered, fib, fibCore1, fib6, napt, vlan, tunnel, vxlan, nat6, srv6sids, redirect, applied, denied>>

\* Policy server exits. The kernel clears the registered PID.
PolicyExit ==
    /\ registered
    /\ registered' = FALSE
    /\ authority' = {}
    /\ UNCHANGED <<fib, fibCore1, fib6, napt, vlan, tunnel, vxlan, nat6, srv6sids, redirect, applied, denied>>

\* A session member asks the policy server for a route. The server
\* authenticates the caller from its own table, then the driver
\* authenticates the server and applies the operation. A route is
\* inserted into its own VRF slice, guarded by the shared table bound.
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
    /\ UNCHANGED <<registered, authority, fib6, napt, vlan, tunnel, vxlan, nat6, srv6sids, redirect, fibCore1, denied>>

\* Same authority chain for IPv6 route additions. The v6 table is a
\* distinct bounded table: an operation here never touches `fib`.
ForwardRoute6(c, r6) ==
    /\ c \in authority
    /\ registered
    /\ r6 \in Routes6
    /\ Len(applied) < MaxLog
    /\ \/ /\ r6 \notin fib6
          /\ Cardinality(fib6) < MaxRoutes6
          /\ fib6' = fib6 \cup {r6}
       \/ /\ r6 \in fib6
          /\ fib6' = fib6
    /\ applied' = Append(applied,
         [client |-> c, sender |-> Policy, policyUp |-> registered,
          wasMember |-> c \in authority, origin |-> "forward", op |-> r6])
    /\ UNCHANGED <<registered, authority, fib, fibCore1, napt, vlan, tunnel, vxlan, nat6, srv6sids, redirect, denied>>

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
    /\ UNCHANGED <<registered, authority, fib, fibCore1, fib6, vlan, tunnel, vxlan, nat6, srv6sids, redirect, denied>>

\* Same authority chain for VLAN membership changes.
ForwardVlan(c, w) ==
    /\ c \in authority
    /\ registered
    /\ w \in VlanRules
    /\ Len(applied) < MaxLog
    /\ \/ /\ w \notin vlan
          /\ Cardinality(vlan) < MaxVlan
          /\ vlan' = vlan \cup {w}
       \/ /\ w \in vlan
          /\ vlan' = vlan
    /\ applied' = Append(applied,
         [client |-> c, sender |-> Policy, policyUp |-> registered,
          wasMember |-> c \in authority, origin |-> "forward", op |-> w])
    /\ UNCHANGED <<registered, authority, fib, fibCore1, fib6, napt, tunnel, vxlan, nat6, srv6sids, redirect, denied>>

\* Same authority chain for IP-in-IP tunnel additions. Like the VLAN
\* table, a distinct bounded table mutated only through the authority
\* chain.
ForwardTunnel(c, t) ==
    /\ c \in authority
    /\ registered
    /\ t \in TunnelRules
    /\ Len(applied) < MaxLog
    /\ \/ /\ t \notin tunnel
          /\ Cardinality(tunnel) < MaxTunnel
          /\ tunnel' = tunnel \cup {t}
       \/ /\ t \in tunnel
          /\ tunnel' = tunnel
    /\ applied' = Append(applied,
         [client |-> c, sender |-> Policy, policyUp |-> registered,
          wasMember |-> c \in authority, origin |-> "forward", op |-> t])
    /\ UNCHANGED <<registered, authority, fib, fibCore1, fib6, napt, vlan, vxlan, nat6, srv6sids, redirect, denied>>

\* Same authority chain for VXLAN additions.
ForwardVxlan(c, x) ==
    /\ c \in authority
    /\ registered
    /\ x \in VxlanRules
    /\ Len(applied) < MaxLog
    /\ \/ /\ x \notin vxlan
          /\ Cardinality(vxlan) < MaxVxlan
          /\ vxlan' = vxlan \cup {x}
       \/ /\ x \in vxlan
          /\ vxlan' = vxlan
    /\ applied' = Append(applied,
         [client |-> c, sender |-> Policy, policyUp |-> registered,
          wasMember |-> c \in authority, origin |-> "forward", op |-> x])
    /\ UNCHANGED <<registered, authority, fib, fibCore1, fib6, napt, vlan, tunnel, nat6, srv6sids, redirect, denied>>

\* Same authority chain for IPv6 NAT additions.
ForwardNat6(c, m) ==
    /\ c \in authority
    /\ registered
    /\ m \in Nat6Rules
    /\ Len(applied) < MaxLog
    /\ \/ /\ m \notin nat6
          /\ Cardinality(nat6) < MaxNat6
          /\ nat6' = nat6 \cup {m}
       \/ /\ m \in nat6
          /\ nat6' = nat6
    /\ applied' = Append(applied,
         [client |-> c, sender |-> Policy, policyUp |-> registered,
          wasMember |-> c \in authority, origin |-> "forward", op |-> m])
    /\ UNCHANGED <<registered, authority, fib, fibCore1, fib6, napt, vlan, tunnel, vxlan, srv6sids, redirect, denied>>

\* Same authority chain for SRv6 local-SID configuration.
ForwardSrv6Sid(c, s) ==
    /\ c \in authority
    /\ registered
    /\ s \in Srv6Sids
    /\ Len(applied) < MaxLog
    /\ \/ /\ s \notin srv6sids
          /\ Cardinality(srv6sids) < MaxSrv6
          /\ srv6sids' = srv6sids \cup {s}
       \/ /\ s \in srv6sids
          /\ srv6sids' = srv6sids
    /\ applied' = Append(applied,
         [client |-> c, sender |-> Policy, policyUp |-> registered,
          wasMember |-> c \in authority, origin |-> "forward", op |-> s])
    /\ UNCHANGED <<registered, authority, fib, fibCore1, fib6, napt, vlan, tunnel, vxlan, nat6, redirect, denied>>

\* Same authority chain for redirect steering rules (SYNTHOS-079).
\* The redirect table is the runtime-configurable cross-connect: the
\* dataplane resolves verdicts through it, and it is mutated only
\* through the authority chain like every other table.
ForwardRedirect(c, d) ==
    /\ c \in authority
    /\ registered
    /\ d \in RedirectRules
    /\ Len(applied) < MaxLog
    /\ \/ /\ d \notin redirect
          /\ Cardinality(redirect) < MaxRedirect
          /\ redirect' = redirect \cup {d}
       \/ /\ d \in redirect
          /\ redirect' = redirect
    /\ applied' = Append(applied,
         [client |-> c, sender |-> Policy, policyUp |-> registered,
          wasMember |-> c \in authority, origin |-> "forward", op |-> d])
    /\ UNCHANGED <<registered, authority, fib, fibCore1, fib6, napt, vlan, tunnel, vxlan, nat6, srv6sids, denied>>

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
    /\ UNCHANGED <<registered, authority, napt, vlan, fib6, tunnel, vxlan, nat6, srv6sids, redirect, fibCore1, denied>>

\* Propagation of authority FIB state to the per-core copy
\* (SYNTHOS-079 slice 3). Core 0 reads the authority table directly;
\* core 1 reads a private copy refreshed by this action. The copy is
\* refreshed only from the authority — the single-writer discipline:
\* no core can inject configuration the policy chain did not apply,
\* and the copy can only ever lag, never diverge.
PropagateFib ==
    /\ fibCore1 # fib
    /\ fibCore1' = fib
    /\ UNCHANGED <<registered, authority, fib, fib6, napt, vlan, tunnel, vxlan, nat6, srv6sids, redirect, applied, denied>>

\* A client that does not hold session authority tries to configure
\* the router directly. The driver's kernel-attested check rejects it.
DenyDirect(c) ==    /\ c \in Clients
    /\ ~(c \in authority /\ registered)
    /\ Len(applied) < MaxLog
    /\ denied < MaxLog
    /\ denied' = denied + 1
    /\ UNCHANGED <<registered, authority, fib, fibCore1, fib6, napt, vlan, tunnel, vxlan, nat6, srv6sids, redirect, applied>>

\* Modelling stutter: the system can always idle, so a terminal
\* configuration is not a deadlock.
Idle == UNCHANGED vars

Next ==
    \/ Idle
    \/ \E c \in Clients: Authenticate(c)
    \/ \E c \in Clients: Terminate(c)
    \/ PolicyExit
    \/ \E c \in Clients, r \in Routes: ForwardRoute(c, r)
    \/ \E c \in Clients, r6 \in Routes6: ForwardRoute6(c, r6)
    \/ \E c \in Clients, n \in NaptRules: ForwardNapt(c, n)
    \/ \E c \in Clients, w \in VlanRules: ForwardVlan(c, w)
    \/ \E c \in Clients, t \in TunnelRules: ForwardTunnel(c, t)
    \/ \E c \in Clients, x \in VxlanRules: ForwardVxlan(c, x)
    \/ \E c \in Clients, m \in Nat6Rules: ForwardNat6(c, m)
    \/ \E c \in Clients, s \in Srv6Sids: ForwardSrv6Sid(c, s)
    \/ \E c \in Clients, d \in RedirectRules: ForwardRedirect(c, d)
    \/ PropagateFib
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

\* The IPv6 FIB is a fixed-size table, disjoint from the IPv4 FIB, and
\* never overflows.
Fib6Bounded ==
    Cardinality(fib6) <= MaxRoutes6

\* The VLAN membership table is fixed-size and never overflows.
VlanBounded ==
    Cardinality(vlan) <= MaxVlan

\* The IP-in-IP tunnel table is fixed-size and never overflows.
TunnelBounded ==
    Cardinality(tunnel) <= MaxTunnel

\* The VXLAN table is fixed-size and never overflows.
VxlanBounded ==
    Cardinality(vxlan) <= MaxVxlan

\* The IPv6 NAT table is fixed-size and never overflows.
Nat6Bounded ==
    Cardinality(nat6) <= MaxNat6

\* The SRv6 SID table is fixed-size and never overflows.
Srv6SidBounded ==
    Cardinality(srv6sids) <= MaxSrv6

\* The redirect table is fixed-size and never overflows.
RedirectBounded ==
    Cardinality(redirect) <= MaxRedirect

\* The per-core FIB copy is bounded by the same table capacity.
FibCopyBounded ==
    Cardinality(fibCore1) <= MaxRoutes

\* The per-core copy never contains a route the authority did not
\* install: propagation copies, cores never inject. This is the
\* single-writer property extended across the sharded dataplane.
FibCopyAuthorized ==
    fibCore1 \subseteq fib

\* Every installed route lives in a declared VRF — no route can be
\* stranded in a domain that the control wire cannot name.
FibVrfsKnown ==
    \A r \in fib: r \in Routes

\* The FIB is exactly the disjoint union of its VRF slices. This is the
\* partition property: adding or removing a route in one VRF changes
\* only that slice, never another's.
FibPartitioned ==
    /\ \A v \in VRFs: VrfSlice(v) \subseteq fib
    /\ fib = UNION { VrfSlice(v) : v \in VRFs }

\* Every VRF slice is bounded by the shared table capacity. The table
\* has one global bound; this restates it per slice so a slice can never
\* exceed the storage that physically exists for the FIB.
VrfSliceBounded ==
    \A v \in VRFs: Cardinality(VrfSlice(v)) <= MaxRoutes

\* Session membership is always drawn from the known client set.
AuthorityKnown ==
    authority \subseteq Clients

\* TLC needs finite behavior; the observation log is capped.
LogBounded ==
    Len(applied) <= MaxLog

====

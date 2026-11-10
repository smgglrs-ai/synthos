+++
title = "Networking"
weight = 50
+++

## Overview

The SynthOS network stack is a **verified graph router** running as a
user-space monomer. It is a functionally equivalent — not ported —
counterpart of DPDK grout's graph router, rebuilt on SynthOS pure
principles: explicit state everywhere, no I/O in the verified core, and
Kani proofs for every processing behavior. The full evaluation and design
rationale is in `docs/grout-evaluation.md` (SYNTHOS-042).

## Architecture

The stack has two layers with a strict boundary:

- **`libdatapath`** — the verified dataplane. A `no_std`, allocation-free
  library whose entire state (FIB, ARP cache, conntrack flow table, NAT
  and NAPT rules, counters) is owned by a `Router` struct. It performs no I/O:
  `Router::process(&mut frame)` rewrites the frame in place and returns a
  `RouterAction` (`Transmit`, `Local`, `ArpRequest`, `ArpReply`,
  `IcmpError`, `Drop`) telling the driver what to do. The verified core
  decides, the unverified shell acts.
- **`net-driver` monomer** — the shell. Owns the igb (Intel 82576) NIC,
  runs the smoltcp TCP stack for local connections, serves client rings
  over shared memory, and executes the actions the router returns.

## The graph

Node wiring is data; node behavior is a `match` (the `NodeSet` trait) —
no function pointers, no registration side effects, no globals. Every
path through the graph is ordinary control flow that Kani can check,
and execution is structurally bounded to 16 hops, so a mis-wired cycle
can never hang the router.

![Router datapath graph — RX through ARP or IPv4 input, NAT/NAPT, FIB lookup, forwarding rewrite, next-hop resolution, transmit; with local delivery and ICMP error paths](/img/router-graph.svg)

*(Source of truth: `libdatapath/src/router.rs :: build_graph`. The
ASCII version lives in the same file's doc comment; the behaviors are
pinned by the Kani harnesses below.)*

The node order is deliberate. Conntrack and NAT/NAPT run **before** the
FIB lookup so that an inbound NAPT packet is restored to its internal
destination before the forwarding decision; otherwise the lookup would
use the external address and pick the wrong next hop. Local delivery is
likewise decided only after translation, so return traffic addressed to
the router's external address is forwarded to the internal host instead
of being handed to the local stack.

## Verified behaviors

Kani harnesses in `libdatapath` prove, among others:

- Transit packets are forwarded with decremented TTL, a valid recomputed
  header checksum, and the next hop's MAC — and nothing else changed.
- Packets addressed to the host (and not part of a NAPT return flow) are
  delivered untouched (`Local`); a NAPT return packet whose external
  address is the host's own is first restored and then forwarded.
- TTL=1 produces a checksum-valid ICMP time-exceeded; a FIB miss produces
  destination-unreachable.
- An unknown next hop triggers an ARP request instead of a transmit.
- Corrupted (bad-checksum) transit packets are dropped and counted.
- Static 1:1 NAT rewrites the matching address and keeps both checksums
  valid; it is IP-only, so it is applied to fragments too.
- NAPT translates new outbound TCP/UDP flows to the external address with
  a conntrack-allocated port from the ephemeral range
  (`32768..=60998`), and return traffic is matched by the translated
  five-tuple, restored to the original endpoint, and then routed by the
  FIB using that restored destination. Port allocation is
  first-fit with a rotating cursor; two concurrent flows never share a
  `(external IP, port)` pair, and an exhausted range refuses the flow
  rather than colliding.
- NAPT checksum updates are incremental (RFC 1624), so translation is
  O(1) in payload size; a zero UDP checksum ("not computed") stays zero.
- A router configured with NAPT rules drops IPv4 fragments (their L4
  header is not usable) and counts them; a router with only IP-level
  static NAT still forwards fragments.
- ARP requests for the host's IP produce a well-formed reply; senders
  are learned into the cache.
- Longest-prefix match prefers the most specific route; a /0 default
  route matches everything; invalid prefixes match nothing.
- The graph terminates on cycles, unwired edges, and drop edges.

## Modules

| Module | Role |
|---|---|
| `graph` | wiring table + `NodeSet` dispatch, bounded execution |
| `router` | the MVP router assembling everything |
| `fib` | longest-prefix-match forwarding table |
| `ipv4` | parse, checksum, TTL forwarding rewrite |
| `arp` | MAC/IP cache, frame parse, request/reply builders |
| `conntrack` | 5-tuple flow table with state machine, NAT reservations, reverse lookup |
| `nat` | static 1:1 IP translation and NAPT with conntrack-allocated ports |
| `icmp_error` | RFC 792 error construction |
| `filter`, `rewrite`, `mirror`, `rate_limit` | general-purpose verified stages, explicit-state |

## Roadmap

Phase 2 adds a capability-mediated control plane (route/ARP/NAT/NAPT
configuration over IPC, replacing the compile-time default route),
per-VRF FIBs, and VLANs. NAPT itself is implemented: TCP/UDP port
translation with conntrack-allocated ephemeral ports. ICMP identifier
translation is a documented limitation (ICMP is IP-only translated
today), as is fragment handling under NAPT (fragments are dropped while
NAPT rules are configured). Phase 3 targets IPv6, tunneling, and hardware
checksum offload under bit-exactness equivalence proofs. See
`docs/grout-evaluation.md` for details.

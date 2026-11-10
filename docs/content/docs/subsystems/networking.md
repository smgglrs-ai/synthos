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
  rules, counters) is owned by a `Router` struct. It performs no I/O:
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

![Router datapath graph — RX through ARP or IPv4 input, FIB lookup, NAT, forwarding rewrite, next-hop resolution, transmit; with local delivery and ICMP error paths](/img/router-graph.svg)

*(Source of truth: `libdatapath/src/router.rs :: build_graph`. The
ASCII version lives in the same file's doc comment; the behaviors are
pinned by the Kani harnesses below.)*

## Verified behaviors

Kani harnesses in `libdatapath` prove, among others:

- Transit packets are forwarded with decremented TTL, a valid recomputed
  header checksum, and the next hop's MAC — and nothing else changed.
- Packets addressed to the host are delivered untouched (`Local`).
- TTL=1 produces a checksum-valid ICMP time-exceeded; a FIB miss produces
  destination-unreachable.
- An unknown next hop triggers an ARP request instead of a transmit.
- Corrupted (bad-checksum) transit packets are dropped and counted.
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
| `conntrack` | 5-tuple flow table with state machine |
| `nat` | 1:1 IP translation with checksum refresh |
| `icmp_error` | RFC 792 error construction |
| `filter`, `rewrite`, `mirror`, `rate_limit` | general-purpose verified stages, explicit-state |

## Roadmap

Phase 2 adds a capability-mediated control plane (route/ARP/NAT
configuration over IPC, replacing the compile-time default route), NAPT
with conntrack-allocated ports, per-VRF FIBs, and VLANs. Phase 3 targets
IPv6, tunneling, and hardware checksum offload under bit-exactness
equivalence proofs. See `docs/grout-evaluation.md` for details.

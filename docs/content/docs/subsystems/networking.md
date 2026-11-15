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
  library whose entire state (FIBs, VLAN membership, ARP and NDP caches,
  conntrack flow table, NAT and NAPT rules, counters) is owned by a
  `Router` struct.
  It performs no I/O: `Router::process(&mut frame)` (VRF 0) or
  `Router::process_frame_in_vrf(&mut buf, len, input_port, vrf)` rewrites
  the frame in place and returns a `RouterAction` (`Transmit`, `Local`,
  `ArpRequest`, `ArpReply`, `NdpRequest`, `NdpReply`, `IcmpError`,
  `Icmpv6Error`, `Drop`) telling the driver what to do. `Router::frame_len()` reports
  the logical length after a VLAN tag was added or removed. The verified
  core decides, the unverified shell acts.
- **`net-driver` monomer** — the shell. Owns the igb (Intel 82576) NIC,
  runs the smoltcp TCP stack for local connections, serves client rings
  over shared memory, and executes the actions the router returns.

## The graph

Node wiring is data; node behavior is a `match` (the `NodeSet` trait) —
no function pointers, no registration side effects, no globals. Every
path through the graph is ordinary control flow that Kani can check,
and execution is structurally bounded to 16 hops, so a mis-wired cycle
can never hang the router.

![Router datapath graph — RX through VLAN ingress (tag strip + membership check) to ARP, IPv4 (NAT/NAPT, FIB, TTL rewrite) or IPv6 (NDP, FIB6, hop-limit rewrite); both paths converge on VLAN egress (tag insert), next-hop resolution, transmit; with local delivery, NDP replies, and ICMP error paths](/img/router-graph.svg)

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

VLAN handling is the one place where the Ethernet frame changes length,
so it brackets the L3 pipeline: `VLAN_IN` classifies and strips the tag
before ARP/IP look at the frame, and `VLAN_OUT` re-inserts it after all
L3 rewrites. Every downstream node therefore still sees a plain frame
with its L3 header at offset 14, and the local stack never has to
understand 802.1Q.

The IPv6 path is a sibling of the IPv4 path, not a second pipeline:
after VLAN ingress the ethertype selects IPv4 (ARP, NAT/NAPT, FIB,
TTL rewrite) or IPv6 (NDP, FIB6, hop-limit rewrite); both converge on
the shared VLAN egress and next-hop resolution nodes, with the packet
metadata recording which FIB and which neighbor table to consult.

## IPv6 forwarding and NDP

Phase 3 adds the IPv6 dataplane slice:

- **`ipv6`** — parse of the fixed 40-byte header (version, payload
  length, next header, hop limit, addresses) and the forwarding
  rewrite: a pure hop-limit decrement, since IPv6 has no header
  checksum. Extension headers are not parsed — a router does not need
  them to forward — and frames whose next header after IPv6 is not
  directly ICMPv6 skip NDP processing. The module also provides the
  ICMPv6 pseudo-header checksum used by NDP.
- **`Fib6`** — a per-VRF longest-prefix-match table over 16-byte
  networks with prefixes `0..=128`, structurally identical to the IPv4
  FIB but a distinct table: an operation on one can never overflow or
  delete from the other. Route identity is `(vrf, network,
  prefix_len)`; a `/0` route is the default.
- **`ndp`** — the ARP counterpart for IPv6 (RFC 4861 slice): a
  `NeighborCache` keyed by 16-byte addresses, NS/NA parsing with ICMPv6
  checksum verification, solicited NA reply construction, and multicast
  NS request construction toward the solicited-node group
  (`ff02::1:ffXX:XXXX`, MAC `33:33:…`). Learned mappings come only from
  checksum-valid messages.
- **Router actions** — an NS for our address produces `NdpReply`; an
  unresolved IPv6 next hop produces `NdpRequest` (a multicast NS toward
  the next hop's solicited-node group, sent out the forwarding lookup's
  output port); both are VLAN-tagged on egress exactly like ARP frames.

Local delivery and NDP replies require a configured IPv6 address; a
router whose `our_ip6` is the unspecified address (`::`) still forwards
transit IPv6 traffic but neither delivers locally nor answers
solicitations. The driver currently boots with `::` until an address
configuration op exists on the control wire.

Two deliberate bounds on the generated errors, both counted rather
than silent: the quote is the original packet's IPv6 header plus 8
bytes (the ICMPv4 convention) rather than up to the 1280-byte IPv6
minimum MTU — a fixed quote keeps errors within the router's 128-byte
out buffer — and errors are suppressed entirely (drop + count) when
the router has no IPv6 address configured or the offending
destination was multicast (RFC 4443 §2.4 (e)). IPv6 NAT/NAPT does not
exist yet.


## VLAN handling

Membership is a fixed table of `(port, vid, mode)` rules:

- **Access** — the port carries that VLAN untagged. It may have at most
  one access VLAN, and untagged ingress is assigned to it.
- **Trunk** — the port carries that VLAN tagged; tagged ingress is
  accepted only for a trunk rule, and the tag is re-inserted on egress.

VIDs `1..=4094` are valid; `0` (priority tag) and `4095` (reserved) are
rejected by the decoder and by `VlanTable::add_rule`. A tagged frame is
stripped on ingress and its VID travels in the packet metadata; untagged
ingress on a port with an access rule is assigned that VID. On egress the
tag is inserted only when the output port carries the VLAN as a trunk,
sent untagged on an access port, and **dropped** when the output port has
no membership — a misconfigured port never leaks traffic into the
untagged domain. Generated frames obey the same rule for the port they
leave by: ARP replies and ICMP errors go back out the ingress port, while
an ARP request goes out the forwarding lookup's output port, so the
request is tagged for the link that can actually reach the next hop.

With no rules at all the router is not VLAN-configured: untagged frames
pass through exactly as before, and tagged frames are dropped because
there is no membership to validate them against. Adding a rule turns
filtering on. Priority code points are not modelled; tags are written
with PCP and DEI zero. `vlan_dropped` counts every L2 membership drop.

The dataplane API is `Router::process_frame_in_vrf(&mut buf, len,
input_port, vrf)`: `buf` is the whole receive buffer, `len` its logical
length, and the spare capacity is what allows egress to insert a tag.
`Router::process` and `process_in_vrf` remain the exact-length
convenience wrappers for traffic that is never tagged.

Locally originated frames built directly by the driver (`NET_CMD_IP_SEND`,
the smoltcp TCP path, and the ICMP echo reply) do not pass through the
router and are sent untagged; VLAN policy currently applies to
received/forwarded frames and to frames the verified core generates
(ARP, ICMP errors).

## IP-in-IP and VXLAN tunnels

Phase 3 adds both tunnel families, sharing one TUNNEL node and the
"destination rewrite before the FIB lookup" discipline:

- **`ipip`** (RFC 2003) — a `TunnelTable` of `(network/prefix, vrf) →
  endpoint` rules plus pure in-place encapsulation (prepend a
  20-byte outer IPv4 header: protocol 4, TTL 64, source `our_ip`,
  destination the endpoint, freshly computed checksum; the inner
  packet untouched per RFC 2003 §3.1) and decapsulation (strip the
  outer header; rejected for fragmented or option-bearing outer
  headers — there is no reassembly).
- **`vxlan`** (RFC 7348) — the L2 counterpart: a `VxlanTable` of
  `(vlan → vni, endpoint)` rules; encapsulation wraps the *entire
  Ethernet frame* in outer IPv4/UDP/VXLAN headers (destination port
  4789, zero UDP checksum as RFC 7348 permits for L2 tunnels, VNI in
  the 8-byte VXLAN header) and decapsulation hands the inner
  Ethernet frame back to **VLAN ingress**, re-classifying it exactly
  as if received — correct L2-tunnel semantics, with nesting bounded
  by the graph's hop limit. The outer frame egresses in the
  untagged (underlay) domain.
- **Placement** — the TUNNEL node sits between NAT and the FIB (IPIP
  rules by translated destination first, then VXLAN rules by the
  frame's VLAN); the FIB then routes the outer packet by ordinary
  LPM. An IP-in-IP packet addressed to the router is decapsulated at
  input and rejoins at the tunnel node (skipping NAT — documented
  limitation); a VXLAN packet addressed to us is decapsulated at
  input and rejoins at VLAN ingress.
- **Buffer discipline** — encapsulation needs spare capacity beyond
  the logical frame length (20 bytes for IPIP, 50 for VXLAN; the same
  mechanism as VLAN tag insertion), so it requires
  `Router::process_frame_in_vrf` with a buffer. Without room the
  packet is dropped and counted (`tunnel_dropped`) rather than
  forwarded toward the endpoint untranslated.
- **Control wire** — `TUNNEL_ADD/DEL` (`0x2A`/`0x2B`,
  `[network:4][prefix_len:1][endpoint:4][vrf:1]`) and
  `VXLAN_ADD/DEL` (`0x2C`/`0x2D`, `[vlan:2][vni:4][endpoint:4]`),
  canonical networks, VNI and VLAN bounds enforced by the decoder;
  the policy server forwards `0x20`–`0x2D`.

## IPv6 NAT

Phase 3 adds stateless 1:1 IPv6 address translation (NAT66), the
counterpart of the IPv4 static NAT:

- **`nat6`** — a `Nat6Table` of `(old_ip6, new_ip6, direction)` rules
  applied first-to-last on the v6 transit path. IPv6 has no header
  checksum, but the TCP/UDP/ICMPv6 checksums cover the pseudo-header
  addresses, so every translation updates them incrementally
  (RFC 1624, word by word over the 16-byte address) — O(1), no
  segment re-read. A zero UDP checksum ("not computed") is preserved.
  The mapping is invertible by construction: the reversed rule
  restores the original packet bit for bit, which is how return
  traffic works.
- **Placement** — a NAT6 node between IP6 input and FIB6, with the
  local-vs-forward decision made *after* translation (the IPv4
  discipline): a Dst rule can map an external address to the router's
  own or to an internal host. NDP messages never reach it — they are
  consumed at input as link-scoped traffic.
- **NAPT66 is deliberately absent** — port-based v6 translation is
  non-standard and RFC 5902 recommends against v6 NAT generally;
  stateless 1:1 keeps the mapping invertible without flow state.
- **Control wire** — `NAT6_ADD`/`NAT6_DEL` (`0x2E`/`0x2F`,
  `[old_ip6:16][new_ip6:16][direction:1]`, 33 bytes; identity rules
  rejected); the policy server forwards `0x20`–`0x2F`.

## SRv6

Phase 3 adds the SRv6 End behavior (RFC 8754 §4.1), the plain segment
endpoint:

- **`srv6`** — SRH parsing via the extension-header chain walk
  (`ipv6::walk_ext_headers` — hop-by-hop, routing, fragment, and
  destination-option headers are walked with a bounded iteration
  count, so a mis-formed chain is bounded degradation; the SRH need
  not sit directly after the fixed header), a `Srv6Table` of local
  SIDs with flavors, and the endpoint behaviors: **End** (RFC 8754
  §4.1 — decrement `segments_left`, set the destination to the next
  segment, continue; the rewritten destination is what NAT66 and the
  FIB6 then see) and **End.X** (RFC 8986 §4.2 — L3 cross-connect:
  after advancing the segment, forward out the SID's configured port
  toward the new segment, bypassing the FIB). Final segments
  (`segments_left == 0`) and packets without a matching SID are
  forwarded as received. NAT66 is extension-header aware: a
  translated packet's L4 checksum is updated at the true L4 position
  the walk reports, for the effective transport protocol.
- **Checksum discipline** — L4 checksums are deliberately NOT updated
  by End processing: they are computed by the source over the final
  destination and only become valid there; intermediate segment
  rewrites are invisible to them. The hop limit is left to the
  ordinary forwarding rewrite.
- **Control wire** — `SRV6_SID_ADD`/`SRV6_SID_DEL` (`0x30`/`0x31`,
  `[sid:16][flavor:1][port:1]`, 18 bytes, idempotent add; flavor 0 =
  End, 1 = End.X); the policy server forwards `0x20`–`0x31`.
- **Burst API** — `Router::process_burst` processes a receive-event's
  frames in one call (`&mut [&mut [u8]]`, per-frame lengths and
  actions), the grout-evaluation's "mechanical, verification-
  preserving extension": each frame is processed exactly as
  `process_frame_in_vrf` would (proven — the burst-equivalence
  harness compares a mixed burst against sequential processing,
  actions and bytes).

## Checksum offload equivalence

Phase 3 closes with the offload contract: the verified software
checksums define correctness, and hardware offload must reproduce
them bit for bit — the same discipline as the silicon accelerator's
dual-pipeline equivalence proofs.

- **`checksum_offload`** — a pure module where a
  [`ChecksumPlan`](policies: software) describes one checksum's
  hardware contract: accumulate the one's-complement sum of a region
  (the insert field's two bytes counting as zero) from a seed,
  complement, and insert. `hardware_model` is that discipline as a
  function, and the Kani harnesses prove it equals the software
  checksum for every class the dataplane computes: the IPv4 header
  checksum, ICMP messages, transport checksums over the v4 and v6
  pseudo-headers (the seed is the pseudo-header sum, exactly what NIC
  context descriptors derive from the IP header in place), and
  odd-length regions. Plans are validated (region within the frame,
  insert field inside the region) rather than mis-summed.
- **Driver** — `IgbNic::send_with_checksum` consumes a plan through
  the legacy TX descriptor's `css`/`cso` fields and the
  insert-checksum command bit, and the ICMP echo reply path is wired
  to it behind `ENABLE_TX_CHECKSUM_OFFLOAD` (default **off**: the
  software checksum stays authoritative until the descriptor
  semantics are validated on hardware). What the equivalence layer
  guarantees is that flipping the flag hands the hardware exactly the
  contract whose fulfillment reproduces the verified value.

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
  `(external IP, port)` pair, and an exhausted range drops the packet
  (counted as `napt_exhausted`) rather than colliding or forwarding an
  internal address untranslated.
- ICMP echo uses the same mechanism: the 16-bit echo identifier is
  treated as the NAPT demultiplexing key, translated outbound, and
  restored inbound along with the address. The ICMP checksum is updated
  incrementally. ICMP errors are still IP-only translated.
- NAPT checksum updates are incremental (RFC 1624), so translation is
  O(1) in payload size; a zero UDP checksum ("not computed") stays zero.
- A router configured with NAPT rules drops IPv4 fragments (their L4
  header is not usable) and counts them; a router with only IP-level
  static NAT still forwards fragments.
- ARP requests for the host's IP produce a well-formed reply; senders
  are learned into the cache.
- IPv6 transit packets are forwarded with a decremented hop limit and
  the next hop's MAC, with every other header byte untouched (there is
  no header checksum to fix); packets addressed to the router's IPv6
  address are delivered untouched. A FIB6 miss or a zero hop limit is
  counted and answered with a checksum-valid ICMPv6 destination
  unreachable or time exceeded quoting the original packet — unless
  the router has no IPv6 address (suppressed) or the offending
  destination was multicast (never answered, RFC 4443 §2.4 (e)).
- An NS for the router's address produces a checksum-valid solicited
  NA with the router's MAC, back to the requester (or multicast to the
  solicited-node group when the requester disclosed no link-layer
  address); an unresolved IPv6 next hop produces a multicast NS toward
  the next hop's solicited-node group. Senders are learned only from
  checksum-valid messages; a corrupted NS teaches the router nothing.
- IPv4 and IPv6 forwarding coexist on one router with separate FIBs
  and neighbor tables, and the VRF partition applies to both.
- Longest-prefix match prefers the most specific route; a /0 default
  route matches everything; invalid prefixes match nothing.
- The FIB is partitioned by VRF: a lookup only sees routes in the
  packet's VRF, so the same prefix may resolve differently (or be
  absent) in each domain. Deleting a route in one VRF leaves the same
  prefix in every other VRF intact, and out-of-range VRFs are empty
  domains rather than aliases.
- A VLAN tag round-trips exactly: stripping moves the payload left four
  bytes and restores the inner ethertype; inserting moves it right and
  writes the VID. Access and trunk rules are port-scoped, untagged
  ingress takes the port's access VLAN, tagged ingress needs a trunk
  rule, and an output port without membership drops instead of leaking.
  Generated ARP replies and ICMP errors are tagged for the ingress port,
  ARP requests for the next hop's output port. Priority/DEI bits are
  always zero.
- A tunnel rule matching the (possibly NAT-translated) destination
  wraps the packet in a valid outer IPv4 header (protocol 4, TTL 64,
  fresh checksum, inner packet verbatim) and the FIB routes the outer
  packet; without buffer room the packet is dropped and counted
  instead of leaking toward the endpoint. A protocol-4 packet
  addressed to the router is decapsulated and the inner packet
  forwarded by its own destination; a protocol-4 packet for someone
  else transits untouched. Tunnel rules are partitioned by VRF like
  routes.
- A VXLAN rule matching the frame's VLAN wraps the whole Ethernet
  frame — outer IPv4/UDP/VXLAN with the VNI, valid outer IP checksum,
  inner frame verbatim, egress in the untagged underlay — and the FIB
  routes the outer packet to the VTEP. A VXLAN packet addressed to
  the router is decapsulated and the inner frame re-classified from
  VLAN ingress and forwarded by its own destination.
- An IPv6 Src rule rewrites the source address and keeps the L4
  checksum valid; a Dst rule can make a packet local (the decision
  runs after translation) or restore an internal destination. The
  reversed rule restores the original packet bit for bit.
- An SRv6 packet whose destination is a configured local SID with
  segments left is End-processed (segments_left decremented,
  destination set to the next segment, L4 checksum bytes untouched)
  and routed by the rewritten destination; final segments and
  non-local SIDs forward as received.
- A checksum offload plan plus the hardware discipline (seeded
  one's-complement sum over the region, the insert field zeroed)
  reproduces the software checksum bit for bit — for the IPv4 header,
  ICMP messages, transport checksums over both pseudo-headers, and
  odd-length regions.
- The graph terminates on cycles, unwired edges, and drop edges.

## Modules

| Module | Role |
|---|---|
| `graph` | wiring table + `NodeSet` dispatch, bounded execution |
| `router` | the router assembling everything |
| `fib` | per-VRF longest-prefix-match forwarding tables (IPv4 `Fib`, IPv6 `Fib6`) |
| `vlan` | 802.1Q membership table, tag classify/strip/push |
| `ipv4` | parse, checksum, TTL forwarding rewrite |
| `ipv6` | fixed-header parse, ICMPv6 pseudo-header checksum, hop-limit forwarding rewrite |
| `arp` | MAC/IP cache, frame parse, request/reply builders |
| `ndp` | IPv6 neighbor cache, NS/NA parse with checksum verification, NA/NS builders |
| `conntrack` | 5-tuple flow table with state machine, NAT reservations, reverse lookup |
| `nat` | static 1:1 IP translation and NAPT with conntrack-allocated ports/ICMP ids |
| `nat6` | stateless 1:1 IPv6 address translation with incremental L4 checksum updates |
| `srv6` | SRv6 End behavior: SRH parse, local-SID table, segment advance |
| `checksum_offload` | hardware checksum contracts (plans + model) proven equivalent to the software checksums |
| `config` | pure decode of control-plane payloads, canonical-network validation, status bytes |
| `icmp_error` | RFC 792 error construction |
| `icmpv6_error` | RFC 4443 error construction (unreachable, time exceeded) with pseudo-header checksum |
| `ipip` | IP-in-IP tunnel rule table, in-place encapsulation/decapsulation |
| `vxlan` | VXLAN rule table, L2 encapsulation/decapsulation (RFC 7348) |
| `filter`, `rewrite`, `mirror`, `rate_limit` | general-purpose verified stages, explicit-state |

## Control plane

The router has no compile-time routing policy. Routes, static NAT rules,
NAPT rules, and VLAN membership are installed at runtime through a
capability-mediated IPC path:

```
session member ──NET_CONFIG──► policy server ──ROUTE/NAPT/NAT/VLAN──► net0
       ▲                            │                            │
       │                     SessionTable.is_member()            │
       │                            │                            ▼
       └──────── status byte ───────┴──────────────────── Router::apply_config
                                                                 │
                                          kernel-attested policy PID (0x38)
```

The authority chain has two independent checks:

1. **The policy server authenticates the client.** Only processes that
   are members of a live session may configure the router. Sessions are
   minted only for the `login` service; only the session creator may
   attach processes or terminate it; termination revokes every member.
2. **The driver authenticates the policy server.** `net0` asks the
   kernel for the registered PolicyServer PID
   (`INFO_GET_POLICY_SERVER_PID`, `0x38`) on every control message and
   denies anything else. The value is set by a privileged registration
   syscall and cleared when the policy server exits, so it cannot be
   squatted the way a first-come service name can.

The driver exposes `NetControl` (direct, policy-only) for the boot path
and `NetConfig` (mediated, session-gated) for ordinary clients. Both
live in `libsynthos::net`; neither is ambient authority.

### Command format

All integers are big-endian (matching the IPv4 fields). The first byte
is the opcode; the remaining bytes are the payload.

| Opcode | Name | Payload | Length |
|---|---|---|---|
| `0x20` | `ROUTE_ADD` | `network:4, prefix_len:1, next_hop:4, port:1, vrf:1` | 11 |
| `0x21` | `ROUTE_DEL` | same layout; `next_hop`/`port` ignored | 11 |
| `0x22` | `NAPT_ADD` | `internal_net:4, prefix_len:1, external_ip:4` | 9 |
| `0x23` | `NAPT_DEL` | same layout | 9 |
| `0x24` | `NAT_ADD` | `old_ip:4, new_ip:4, direction:1` | 9 |
| `0x25` | `NAT_DEL` | same layout | 9 |
| `0x26` | `VLAN_ADD` | `port:1, vid:2, mode:1` | 4 |
| `0x27` | `VLAN_DEL` | same layout; `mode` ignored | 4 |
| `0x28` | `ROUTE6_ADD` | `network:16, prefix_len:1, next_hop:16, port:1, vrf:1` | 35 |
| `0x29` | `ROUTE6_DEL` | same layout; `next_hop`/`port` ignored | 35 |
| `0x2A` | `TUNNEL_ADD` | `network:4, prefix_len:1, endpoint:4, vrf:1` | 10 |
| `0x2B` | `TUNNEL_DEL` | same layout; `endpoint` ignored | 10 |
| `0x2C` | `VXLAN_ADD` | `vlan:2, vni:4, endpoint:4` | 10 |
| `0x2D` | `VXLAN_DEL` | same layout; `endpoint` ignored | 10 |
| `0x2E` | `NAT6_ADD` | `old_ip6:16, new_ip6:16, direction:1` | 33 |
| `0x2F` | `NAT6_DEL` | same layout | 33 |
| `0x30` | `SRV6_SID_ADD` | `sid:16, flavor:1, port:1` | 18 |
| `0x31` | `SRV6_SID_DEL` | same layout; `flavor`/`port` ignored | 18 |

`direction` is `0` for source NAT and `1` for destination NAT. Route
and NAPT networks must be canonical: every bit below `prefix_len` is
zero. A non-canonical network is rejected instead of normalized, so a
client cannot install a prefix that is invisible to deletion. This
applies to IPv6 routes too (prefixes `0..=128`). `vrf`
selects the routing domain (`0..15`); it is part of route identity, so
`ROUTE_DEL`/`ROUTE6_DEL` remove only the matching prefix in that VRF.
Values at or
above the bound are rejected as malformed. For VLAN rules, `mode` is `0`
for access (untagged) and `1` for trunk (tagged); identity is
`(port, vid)`, so `VLAN_DEL` ignores `mode`. VIDs `1..=4094` are
accepted, and reserved or unknown values are rejected as malformed.

The reply is one status byte. Codes `0`--`4` are produced by the
driver; code `5` is added by the policy server on the mediated path so
a broker-side failure is never mistaken for a full table.

| Status | Meaning |
|---|---|
| `0` | applied |
| `1` | denied (not the policy server, or not a session member) |
| `2` | table full |
| `3` | rule to delete not found |
| `4` | malformed payload (short, bad prefix, non-canonical network, bad direction) |
| `5` | unavailable (policy server could not reach `net0`) |

The policy server forwards only the configuration opcodes above
(`0x20`–`0x31`); it is a configuration broker, not a general proxy for
`net0`.

### Boot policy

`net-driver` starts with an empty FIB. After registering `net0` it sends
`NET_EVENT_READY` (`0xA1`) to the kernel-registered policy server, which
installs the deployment default route. The gateway (`10.0.2.2` in the
development image) is policy-server state, not a driver constant. If no
policy server is registered, the router simply has no routes.

### Verification

The payload decoder, the canonical-network check, the table mutations,
the VRF partition, the VLAN table semantics, and the status mapping are
pure functions in `libdatapath::config`, `libdatapath::vlan`, and
`Router::apply_config`, covered by Kani harnesses (decode round-trips,
malformed rejection, VRF bounds and isolation, delete-match semantics,
table-full reporting, tag round-trip, one-access-VLAN-per-port, and
ingress/egress membership). The session table and the sender predicate
are pure state in `libsynthos::policy` and are likewise Kani-checked. The protocol-level authority chain —
policy-only application, live-membership forwarding, post-exit denial,
bounded per-VRF slices, and a bounded VLAN table — is model-checked in
`formal/tla/NetControlPlane.tla`; the state/action mapping is documented
in `formal/refinement/net-control-refinement.md`.

## Roadmap

Phase 2 is complete: route/NAPT/NAT/VLAN configuration over mediated
IPC, boot policy owned by the policy server, no compile-time default
route in the driver, route lookups partitioned by VRF, 802.1Q access and
trunk handling at the L2 boundary, and NAPT with TCP/UDP port and ICMP
echo identifier translation from conntrack-allocated ephemeral keys.
NAT/NAPT/ARP state is currently global rather than per-VRF (a documented
limitation: overlapping addresses in different VRFs would share
translation state). ICMP error
payloads remain IP-only translated, and fragments are dropped while NAPT
rules are configured.

Phase 3 is complete: IPv6 forwarding (FIB6, NDP, hop-limit rewrite),
ICMPv6 error generation (unreachable, time-exceeded, with suppression
rules), IP-in-IP tunnels (encapsulation before the FIB, decapsulation
at input), VXLAN (L2 encapsulation with re-classification at ingress),
stateless IPv6 NAT (1:1 translation with incremental L4 checksum
updates), the SRv6 End behavior (SRH parsing, local-SID gating,
segment advance), and the checksum-offload equivalence layer — all
configured over the mediated control plane where configuration
exists. The performance options the grout evaluation framed as
conditional (burst API, multi-queue, and actually enabling the
offload path) remain deliberately not-taken without profiling
justification; the correctness work they would need is already in
place. See `docs/grout-evaluation.md` for details.

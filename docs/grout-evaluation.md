# Grout Evaluation: A Verified Graph Router for SynthOS

**Status:** Implemented (MVP) — SYNTHOS-042
**Date:** 2026-11-10
**Reference:** https://github.com/DPDK/grout

## Summary

DPDK grout is a production-grade graph router: 9 modules (infra, ip, ip6, l2,
l4, dhcp, policy, ipip, srv6), connection tracking for stateful NAT, per-VRF
FIB routing, VXLAN/IP-in-IP/SRv6 tunneling, a control plane over a Unix socket
API with an FRR plugin, and hardware offload hooks — 22M+ pkt/s at 59.5
cycles/pkt in their benchmarks. It is also ~entirely unverified C.

This evaluation concludes that SynthOS should **not port grout, and not wrap
it** — it should build a functionally equivalent dataplane on `libdatapath`,
following SynthOS pure principles. The differentiator is the thesis of the
project: grout's correctness argument is "it has been tested hard"; ours is
"it is machine-checked." This document records the evaluation, the design
decisions, the MVP and its NAPT dataplane slice that are now implemented
and Kani-proven, and the phased path to functional parity.

## Why not port grout

1. **Axiom 1 (Provability).** A port inherits 30k+ lines of unverified C and
   forecloses verification. The eBPF verifier comparison applies: grout's
   graph dispatch, FIB, and conntrack are exactly the class of code where a
   Kani-proven equivalent is novel.
2. **Axiom 2 (Minimalism).** grout assumes DPDK: hugepages, a POSIX userspace,
   a C toolchain, and rte_graph's runtime node registration. None of that can
   run on SynthOS, and linking it in would balloon the TCB.
3. **Axiom 3 (Capabilities).** grout's control plane (Unix socket + CLI +
   FRR) presumes ambient authority. A SynthOS router's control plane must be
   capability-mediated IPC like every other service.
4. **License is not the issue** (Apache-2.0 is compatible); the architecture is.

## What "functionally equivalent" means here

Not line-for-line feature parity — grout is years of production work. The
equivalence target is the *core forwarding architecture*:

| grout concept | SynthOS equivalent | Status |
|---|---|---|
| `rte_graph` nodes + typed edges | `libdatapath::graph`: wiring-as-data + `NodeSet` dispatch | ✅ implemented |
| Node registration (C callbacks) | Enum-dispatch `match` in `Router` — no fn pointers, no `dyn` | ✅ implemented |
| IPv4 forwarding (FIB, TTL, checksum) | `fib` (longest-prefix match), `ipv4` (rewrite) | ✅ implemented |
| ARP input/output | `arp` (cache, parse, builders) | ✅ implemented |
| Conntrack (5-tuple flow table) | `conntrack` (flow table + state machine) | ✅ carried forward, on the transit path |
| NAT | 1:1 static translation plus NAPT with conntrack-allocated ports/ICMP ids (v4); stateless 1:1 NAT66 (v6) | ✅ implemented (v4 TCP/UDP/ICMP echo; v6 1:1 with incremental checksums) |
| ICMP error generation | `icmp_error` (RFC 792) | ✅ implemented |
| IPv6 forwarding (FIB, hop limit) | `ipv6` + `fib::Fib6` (fixed-header parse, per-VRF 128-bit LPM, hop-limit rewrite) | ✅ implemented (phase 3 slice 1) |
| IPv6 neighbor discovery | `ndp` (neighbor cache, NS/NA with ICMPv6 checksum, solicited NA replies, multicast NS) | ✅ implemented (phase 3 slice 1) |
| IPv6 ICMPv6 error generation | `icmpv6_error` (RFC 4443 unreachable + time exceeded, pseudo-header checksum, multicast suppression) | ✅ implemented (phase 3 slice 2) |
| IPv6 NAT/NAPT | — | ⬜ later phase-3 slice |
| Per-VRF FIB | `fib` with `Route.vrf`, `lookup(ip, vrf)`, per-VRF slice bounds | ✅ implemented |
| NAPT (port/identifier translation) | `nat::NaptTable` + conntrack reservations | ✅ implemented (TCP/UDP; ICMP echo ids) |
| IPv6, tunnels (VXLAN/IPIP/SRv6) | IPv6 forwarding + NDP + ICMPv6 errors; IPIP + VXLAN tunnels; SRv6 End + End.X with extension-header chains | ✅ implemented |
| Control plane (Unix socket/FRR) | capability-mediated IPC commands | ✅ implemented (session-gated policy broker) |
| Hardware offload hooks | igb descriptors already carry some | ⬜ phase 3 |
| Burst processing (rte_graph sched) | `Router::process_burst`, proven burst-equals-sequential | ✅ implemented (see Q3) |

## The four key questions from the ticket

### Q1: Can grout's graph model map to SynthOS's monomer architecture?

Yes, cleanly — with one deliberate inversion. grout's graph is *runtime
configurable* (nodes registered and wired by C code at startup). The SynthOS
pure model makes **wiring data and behavior code**:

- The `Graph` struct holds only an edge table (`wire(from, edge, to)`).
- Node behavior is dispatched through the `NodeSet` trait, implemented as a
  `match` over node ids in `Router`. No function pointers, no `dyn`, no
  registration side effects — every path through the graph is visible to
  Kani as ordinary control flow.
- Termination is structural: `run` caps execution at `MAX_NODES` hops, so a
  mis-wired cycle is a bounded degradation, never a hang (Kani-proven:
  `verify_cycle_terminates`).

The router runs inside the net-driver monomer today, which matches Axiom 2:
forwarding is a service, not kernel code.

### Q2: What is the minimum viable verified router?

**IPv4 forward + NAT + ARP**, extended with NAPT in phase 2 — exactly what
the ticket proposed, and what is now implemented in
`libdatapath/src/router.rs`:

```text
           ┌─ ARP ──► (learn / reply / local)
RX ──► VLAN_IN ─┤
                └─ IP_INPUT ──► NAT/NAPT ──► FIB ──► FWD ──► VLAN_OUT ──► ARP_OUT ──► Transmit
                                   │           │       │
                                   │           │       └─ TTL <= 1 ──► ERROR
                                   │           └─ miss ─────────────► ERROR
                                   └─ dst = us ──► Local
```

`VLAN_IN` strips and validates an 802.1Q tag before any L3 node runs, and
`VLAN_OUT` re-inserts it after all L3 rewrites, so the rest of the graph
always sees the L3 header at the usual offset.

Purity contract (the part that makes it verifiable):

- All state — FIB, VLAN membership, ARP cache, conntrack, NAT/NAPT
  rules, counters — is owned by the `Router` struct. The old `static mut`
  slot registries (`CHAIN_SLOTS`, `NAT_SLOTS`, hook statics, …) are gone;
  every processing element in libdatapath is now an explicit-state struct.
- The router performs **no I/O**. `Router::process` (or
  `Router::process_frame_in_vrf` when the frame may carry a VLAN tag)
  returns a `RouterAction` (`Transmit`, `Local`, `ArpRequest`, `ArpReply`,
  `IcmpError`, `Drop`); the driver executes it. The verified core decides, the unverified
  shell acts — the same separation `catalyst-verified` uses against the
  kernel.

Kani harnesses cover the end-to-end behaviors: transit packets are forwarded
with decremented TTL and valid checksums, local packets are delivered
untouched, TTL=1 produces a checksum-valid ICMP time exceeded, FIB misses
produce destination unreachable, unknown next hops produce ARP requests,
corrupted transit packets are dropped and counted, and ARP requests/replies
are learned and answered (see `router.rs` verification module).

### NAPT: the phase-2 dataplane slice

NAPT reuses the same explicit-state discipline rather than adding a second
pipeline. `nat::NaptTable` holds the rules (internal prefix → external IP)
and a rotating cursor over the ephemeral range `32768..=60998`. A new
outbound TCP/UDP flow is matched against the rules first-fit, a free
`(external IP, port)` pair is allocated by scanning the conntrack
reservations, the flow is recorded in both directions, and the frame is
translated. Return traffic is matched by the translated five-tuple and
restored from the original key stored in the flow table. ICMP echo uses
the same allocator and table: the 16-bit echo identifier is the
demultiplexing key, and the reverse entry is explicit because the reply
carries the translated identifier rather than a swapped port.

Three properties are worth calling out:

- **Translation before lookup.** NAT/NAPT runs before the FIB, and local
  delivery is decided after it. An inbound return packet is addressed to
  the external (router) address; only after restoring the internal
  destination can the FIB pick the correct next hop, or the packet be
  recognised as local.
- **O(1) checksums.** Address and port/identifier rewrites update the IPv4
  and L4 checksums incrementally (RFC 1624), so cost does not scale with
  payload size. A zero UDP checksum is preserved as "not computed".
- **Finite, collision-free allocation.** The allocator skips reserved
  keys and wraps once; an exhausted range drops the packet (counted as
  `napt_exhausted`) instead of reusing a live translation or forwarding an
  internal address untranslated. Kani checks uniqueness, exhaustion, and
  the drop path on the bounded (Kani-sized) range.

Known limits, all deliberate: ICMP error payloads are not
identifier-translated (they embed another packet and keep IP-only static
NAT), and a router with NAPT rules drops IPv4 fragments (non-initial
fragments have no usable L4 header) while counting them; IP-only static
NAT remains fragment-safe.

### Per-VRF FIB: the phase-2 routing partition

The FIB is one array of `Route` records, but route identity is
`(vrf, network, prefix_len)`: `Fib::lookup(ip, vrf)` only considers
routes whose `vrf` matches, and `Fib::remove_route` only deletes the
matching prefix in the named VRF. `Router::process_in_vrf(frame, vrf)`
carries the domain in `PacketMeta.vrf` to `node_fib`; `Router::process`
is exactly VRF 0. The control wire appends a VRF byte to route payloads,
and both the decoder and `Fib::add_route` reject values outside
`0..MAX_VRFS`, so a route cannot be stranded in a domain no packet can
name.

The partition is structural, not a convention: the Kani harnesses show
that the same prefix in two VRFs resolves to different next hops,
deleting one leaves the other untouched, and an out-of-range VRF is an
empty domain. `NetControlPlane.tla` models the FIB as the disjoint union
of its VRF slices, with each slice bounded by the shared table capacity.

Deliberate limit: NAT/NAPT/ARP state (and the conntrack key) is still
global. Overlapping internal address space in two VRFs would share
translation state; making translation keys VRF-aware is the next step
if overlapping domains are deployed. The driver itself still classifies
all received frames into VRF 0 until an interface-to-VRF policy exists.

### Q3: Burst processing vs SynthOS IPC — rings or shared memory?

**Measured (SynthOS VM, QEMU 10.2 igb emulation): the verified router
core forwards the IPv4 transit path at ~4.5–5.6M pkt/s (≈4000
virtual TSC per packet; `scripts/bench-net-router.sh`, TSC calibrated
against the scheduler tick).** This is emulator-relative — QEMU's TSC
is virtualization-derived, so it bounds the emulated dataplane, not
bare metal — but it is the profiling baseline this section called
for: the verified core is not the bottleneck at VM scale, and the
burst API (`process_burst`, proven burst-equals-sequential) is in
place if a real-hardware profile ever demands batching.

**Per-frame for now, by choice, and it is not the bottleneck it seems.**
grout's burst model exists to amortize per-packet overhead across 32-64
packet bursts inside a single `rte_graph_run` call. In SynthOS the RX loop
already drains the NIC ring in a tight `while let Some(pkt) = nic.recv(...)`
loop inside one IRQ event — that *is* a burst, assembled by the hardware
ring rather than by the scheduler. The net-driver already has shared-memory
client rings (`ring.rs`, `shm_create` + capability-granted pages), so
burst hand-off to clients does not cross the kernel per packet either.

What remains genuinely open is multi-core scaling (grout runs one graph
clone per lcore; the XDP-informed design for our version — redirect
verdict, per-core table sharding, hardware metadata at the hook — is
captured in SYNTHOS-079). The redirect verdict and the hardware
metadata hook are now implemented (SYNTHOS-079 slices 1-2: the NIC's
RSS hash lands in PacketMeta, and a control-plane-mutable hash-class
table cross-connects matching frames out a configured port — the
runtime-configurable generalization of End.X); per-core sharding is
the remaining slice. The SynthOS answer will be one router instance per
net-driver process or per core, sharing nothing — which is also the only
answer compatible with proving the dataplane. A `process_burst` API over
`&mut [&mut [u8]]` is a mechanical, verification-preserving extension when
profiling justifies it. The RX-side prerequisite is no longer
hardware-blocked: QEMU's igb model implements multi-queue RX and RSS
(it was built for DPDK driver testing), and SYNTHOS-079 slice 1 drives
two queues with validated steering and per-queue MSI-X delivery; what
still needs real hardware is timing-honest benchmarking and final
descriptor-semantics confirmation.

### Q4: What NIC features does grout need that igb doesn't provide?

For the MVP: none. IPv4 forwarding needs only RX/TX descriptors, which igb
(82576) provides. The gaps appear later:

| Feature | igb status | Impact |
|---|---|---|
| RX/TX checksum offload | 82576 supports it; equivalence layer done; QEMU's igb model does NOT implement the legacy insert-checksum bit (measured: wire checksum stays zero) | verified plans + hardware model prove the contract reproduces the software checksums; the driver path (`send_with_checksum`) is wired behind a default-off flag — enabling it requires validation on real 82576 hardware, which the emulator demonstrably cannot substitute for |
| VLAN offload | supported by hardware, unexposed | software 802.1Q handling done and verified; offload is a future optimization behind the same equivalence discipline |
| Multiqueue / RSS | 82576 has queues; 2 driven with RSS steering | implemented and validated against QEMU's igb model (SYNTHOS-079 slice 1): MRQC/RETA/RSSRK programming, Toeplitz hashing with the hash landing in the descriptor writeback, per-queue MSI-X vectors; per-core instances are the follow-up |
| SR-IOV / VFIO-style passthrough | N/A on 82576 in our setup | phase 3+, likely a different NIC |

The pure-principles answer to offload is unchanged from the display stack:
the *verified software path* defines correctness, hardware offload is an
optimization that must reproduce it (the same bit-exactness discipline as
the silicon accelerator's dual-pipeline equivalence proofs).

## Phased roadmap

- **Phase 1 — MVP (done, this change):** purified libdatapath (no `static
  mut`, no fn-pointer registries anywhere), graph + `NodeSet`, IPv4
  forwarding with LPM FIB, ARP, conntrack + 1:1 NAT, ICMP errors, router
  wired into the net-driver monomer, full Kani coverage.
- **Phase 2 — control plane, NAPT, per-VRF FIB, and VLAN (done):** NAPT
  is implemented — TCP/UDP source translation and ICMP echo identifier
  translation with conntrack-allocated ephemeral keys, reverse-flow
  restoration, incremental checksums, exhaustion drops, and a verified
  fragment policy. The control plane is also implemented: route/NAPT/NAT/
  VLAN commands arrive over IPC, the policy server is the sole
  kernel-attested configuration authority, ordinary clients are gated on
  live session membership, and boot routing policy lives in the policy
  server rather than in the driver. Route lookups are partitioned per
  VRF, with the VRF carried on the control wire and in packet metadata.
  802.1Q access/trunk membership brackets the L3 pipeline: ingress
  classifies and strips the tag, egress re-inserts it after all L3 work,
  and unconfigured routers keep the pre-VLAN untagged passthrough. The
  payload decoder, table mutations, VRF isolation, and VLAN table are
  Kani-checked, and the authority chain, per-VRF FIB partition, and
  bounded VLAN table are model-checked in
  `formal/tla/NetControlPlane.tla`.
- **Phase 3 — scale and parity (done):** IPv6 (slice 1: fixed-header
  parse, per-VRF 128-bit LPM FIB6, hop-limit rewrite, NDP with
  checksum-verified NS/NA learning, solicited NA replies, multicast NS
  for unresolved next hops, ROUTE6 over the mediated control plane,
  dual-stack coexistence; slice 2: ICMPv6 destination-unreachable
  and time-exceeded errors quoting the original packet, suppressed for
  multicast destinations and unconfigured routers), IP-in-IP (slice 3:
  tunnel rule table, encapsulation as a destination rewrite before the
  FIB, decapsulation at input for protocol-4 packets addressed to us,
  nested tunnels bounded by the graph hop limit, TUNNEL control ops;
  slice 4: VXLAN — (vlan → vni, endpoint) rules, whole-frame L2
  encapsulation in outer IPv4/UDP/VXLAN (port 4789, zero UDP checksum,
  VNI header), decapsulation re-entering at VLAN ingress so the inner
  frame is re-classified, outer egress in the untagged underlay; slice
  5: NAT66 — stateless 1:1 v6 address translation with RFC 1624
  incremental L4 checksum updates (TCP/UDP/ICMPv6; zero UDP checksums
  preserved), a NAT6 node between IP6 input and FIB6 with the
  local-vs-forward decision after translation, NAPT66 deliberately
  absent as non-standard; slice 6: SRv6 End — SRH parsing, local-SID
  gating, segment advance with the final-destination L4 checksum
  discipline), the checksum-offload equivalence layer (slice 7:
  verified plans + a pure hardware model, proven bit-equal to every
  software checksum class), and slice 8 closing the open items: SRv6
  extension-header chains (bounded walk of hop-by-hop/routing/
  fragment/dest-opts, SRH located anywhere in the chain, NAT66
  checksum updates at the true L4 offset), SRv6 End.X (segment
  advance + cross-connect bypassing the FIB), the burst API
  (`Router::process_burst`, proven burst-equals-sequential), and the
  offload wiring behind a default-off flag. The VM-scale benchmark
  (`scripts/bench-net-router.sh`) measured the verified core at
  ~4.5-5.6M pkt/s under QEMU TCG and settled the offload question
  against the emulator: QEMU's igb model does not implement the
  legacy insert-checksum descriptor bit, so offload enablement
  requires real 82576 hardware. RX multi-queue is no longer in that
  hardware-blocked set: SYNTHOS-079 slice 1 implemented and validated
  it against the emulator (two queues, RSS steering, per-queue MSI-X;
  `scripts/test-net-multiqueue.sh`). What remains open is
  hardware-dependent and tracked elsewhere: offload enablement
  (SYNTHOS-071 bring-up class), multi-core scaling (SYNTHOS-079), and
  the comparison against grout's published numbers on identical bare
  metal.

## What we keep from grout (ideas, not code)

- The graph model itself: nodes with typed edges, one packet's walk is
  short and cache-friendly.
- The input/output feature split (validation and lookup at input; TTL,
  checksum, and L2 rewrite at output).
- Per-VRF isolation as a first-class dimension of the FIB.
- Their benchmark discipline: cycles-per-packet is the metric we should
  report next to proof coverage.

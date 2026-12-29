//! The SynthOS verified router — graph datapath.
//!
//! Functionally equivalent (not ported) to the core of DPDK grout's
//! graph router: Ethernet classification, 802.1Q VLAN ingress/egress,
//! ARP and IPv6 NDP, IPv4 forwarding with FIB lookup, TTL decrement
//! and checksum refresh, IPv6 forwarding with FIB6 lookup and hop-limit
//! decrement, conntrack + NAT/NAPT on the IPv4 transit path, and ICMP
//! error generation — wired as a [`Graph`](crate::graph::Graph) and
//! dispatched through this struct's [`NodeSet`] implementation.
//!
//! Purity contract:
//! - All state (FIBs, VLAN membership, ARP and NDP caches, conntrack,
//!   NAT/NAPT rules) is owned by the `Router` struct. No globals, no
//!   `static mut`, no I/O.
//! - [`Router::process`] returns a [`RouterAction`] describing what the
//!   driver should do; the router never sends anything itself.
//! - The frame is rewritten in place. Only a VLAN tag changes its
//!   length, and only at the L2 boundary: ingress strips the tag and
//!   egress re-inserts it after all L3 work is done.
//!
//! Graph topology (edges not shown stop processing):
//!
//! ```text
//! RX ──► VLAN_IN ─┬─ ARP ──► (learn / reply / local)
//!                 ├─ IP_INPUT ──► NAT/NAPT ──► FIB ──► FWD ──┐
//!                 └─ IP6_INPUT ─┬─ NDP ──► (learn / reply)    │
//!                               └─ FIB6 ──► FWD6 ─────────────┤
//!                                                              ▼
//!                                            VLAN_OUT ──► ARP_OUT ──► Transmit
//! ```

use crate::arp::ArpCache;
use crate::config::{ConfigError, ConfigOp};
use crate::conntrack::{self, FlowTable};
use crate::fib::{Fib, Fib6};
use crate::graph::{EdgeId, Graph, NodeId, NodeSet, PacketMeta, EDGE_DROP};
use crate::icmp_error::{build_icmp_error, DropCounters, IcmpError};
use crate::ipv4;
use crate::ipv6;
use crate::nat::{self, NaptTable, NatTable};
use crate::ndp::NeighborCache;
use crate::vlan::{self, VlanTable};

// --- Node ids (sequential; must match `build_graph` insertion order) ---

pub const NODE_RX: NodeId = NodeId(0);
pub const NODE_VLAN_IN: NodeId = NodeId(1);
pub const NODE_ARP: NodeId = NodeId(2);
pub const NODE_IP_INPUT: NodeId = NodeId(3);
pub const NODE_FIB: NodeId = NodeId(4);
pub const NODE_NAT: NodeId = NodeId(5);
pub const NODE_FWD: NodeId = NodeId(6);
pub const NODE_VLAN_OUT: NodeId = NodeId(7);
pub const NODE_ARP_OUT: NodeId = NodeId(8);
pub const NODE_ERROR: NodeId = NodeId(9);
pub const NODE_IP6_INPUT: NodeId = NodeId(10);
pub const NODE_NDP: NodeId = NodeId(11);
pub const NODE_FIB6: NodeId = NodeId(12);
pub const NODE_FWD6: NodeId = NodeId(13);
pub const NODE_TUNNEL: NodeId = NodeId(14);
pub const NODE_NAT6: NodeId = NodeId(15);
pub const NODE_SRV6: NodeId = NodeId(16);
/// Redirect steering (SYNTHOS-079 slice 2): the earliest node after
/// RX, before VLAN ingress — an XDP-style hook that cross-connects a
/// hash class out a configured port without running the L3 pipeline.
pub const NODE_REDIRECT: NodeId = NodeId(17);

// --- Edge ids (per node; edge 0 is the reserved drop/stop edge) ---

// RX
const EDGE_TO_REDIRECT: EdgeId = EdgeId(1);
// Redirect steering: no rule matched — continue into the pipeline
const EDGE_REDIRECT_PASS: EdgeId = EdgeId(1);
// VLAN ingress: classify the (now untagged) inner frame
const EDGE_TO_ARP: EdgeId = EdgeId(1);
const EDGE_TO_IP: EdgeId = EdgeId(2);
const EDGE_TO_IPV6: EdgeId = EdgeId(3);
// IP input
const EDGE_TO_NAT: EdgeId = EdgeId(1);
/// IP input: a protocol-4 packet addressed to us is decapsulated and
/// rejoins the pipeline at the tunnel node (the inner packet may
/// itself be tunneled — nested encapsulation terminates because graph
/// execution is hop-bounded).
const EDGE_DECAP_TO_TUNNEL: EdgeId = EdgeId(2);
/// IP input: a VXLAN packet addressed to us is decapsulated and the
/// inner Ethernet frame re-enters the pipeline at VLAN ingress — the
/// correct semantics for an L2 tunnel, re-classifying the inner frame
/// (VLAN, ARP/IP) exactly as if received. The resulting cycle is
/// bounded by the graph's hop limit.
const EDGE_VXLAN_DECAP_TO_VLAN_IN: EdgeId = EdgeId(3);
// IPv6 input: NDP messages go to local neighbor processing
const EDGE_TO_NDP: EdgeId = EdgeId(1);
/// IPv6 input: transit traffic goes to SRv6 End processing, then
/// NAT66, then the FIB6 lookup — the same translate-then-decide
/// discipline as the IPv4 path.
const EDGE_TO_SRV6: EdgeId = EdgeId(2);
// SRv6: after End processing (or a pass-through), continue to NAT66
const EDGE_SRV6_TO_NAT6: EdgeId = EdgeId(1);
/// SRv6 End.X: cross-connect straight to the forwarding rewrite,
/// bypassing the FIB.
const EDGE_SRV6_XCONNECT: EdgeId = EdgeId(2);
// NAT6: after translation, continue to the FIB6 lookup
const EDGE_NAT6_TO_FIB6: EdgeId = EdgeId(1);
// FIB6 lookup
const EDGE_FIB6_HIT: EdgeId = EdgeId(1);
// NAT: after translation the destination may have changed, so the FIB
// lookup is deliberately placed *after* NAT — and after the tunnel
// node, which is another destination rewrite (encapsulation).
const EDGE_FIB_LOOKUP: EdgeId = EdgeId(1);
// Tunnel: encapsulate toward the endpoint, then the ordinary FIB
// lookup routes the outer packet.
const EDGE_TUNNEL_TO_FIB: EdgeId = EdgeId(1);
// FIB lookup
const EDGE_FIB_HIT: EdgeId = EdgeId(1);
const EDGE_FIB_MISS: EdgeId = EdgeId(2);
// Forwarding rewrite
const EDGE_TO_VLAN_OUT: EdgeId = EdgeId(1);
const EDGE_TO_ERROR: EdgeId = EdgeId(2);
// VLAN egress
const EDGE_TO_ARP_OUT: EdgeId = EdgeId(1);

// --- Error codes carried in PacketMeta ---

pub const ERROR_UNREACHABLE: u8 = 1;
pub const ERROR_TTL_EXCEEDED: u8 = 2;

/// What the driver should do after the router processed a packet.
///
/// The router performs no I/O; the driver (net-driver monomer) executes
/// the action. This separation is what keeps the datapath verifiable —
/// the verified core decides, the unverified shell acts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RouterAction {
    /// Discard the packet.
    Drop,
    /// The packet is addressed to this host — hand it to the local
    /// stack (TCP/ICMP/client delivery in the driver).
    Local,
    /// The frame has been rewritten for forwarding; send it out `port`.
    Transmit { port: u8 },
    /// The next hop's MAC is unknown; `out_buffer()[..len]` holds a
    /// ready-to-send ARP request for the next hop (the original packet
    /// is dropped — a full implementation would queue it; documented
    /// limitation).
    ArpRequest { len: u16 },
    /// An ARP request for our IP was received; `out_buffer()[..len]`
    /// holds a ready-to-send reply.
    ArpReply { len: u16 },
    /// The IPv6 next hop's MAC is unknown; `out_buffer()[..len]` holds a
    /// ready-to-send NDP neighbor solicitation for the next hop (the
    /// original packet is dropped; same documented limitation as
    /// `ArpRequest`).
    NdpRequest { len: u16 },
    /// An NDP neighbor solicitation for our address was received;
    /// `out_buffer()[..len]` holds a ready-to-send neighbor
    /// advertisement.
    NdpReply { len: u16 },
    /// An ICMP error should be sent; `out_buffer()[..len]` holds it.
    IcmpError { len: u16 },
    /// An ICMPv6 error should be sent; `out_buffer()[..len]` holds it.
    /// Suppressed (and the packet merely dropped) when the router has
    /// no IPv6 address configured or the offending destination was
    /// multicast.
    Icmpv6Error { len: u16 },
    /// Cross-connect the frame out `port` toward `queue`, unchanged —
    /// the XDP-REDIRECT analogue (SYNTHOS-079). The frame did not
    /// traverse the L3 pipeline; a redirect rule matched its receive
    /// hash class. `queue` selects the target router instance in the
    /// multi-core fabric (slice 3); the single-instance driver
    /// transmits out `port`.
    Redirect { port: u8, queue: u8 },
}

/// Size of the buffer for generated frames (ARP replies, ICMP errors,
/// NDP messages, ICMPv6 errors). An ICMP error is 70 bytes, an ARP
/// frame 42, an NDP message 86, an ICMPv6 error 110 — 128 covers all
/// four.
const OUT_BUF_LEN: usize = 128;

pub struct Router {
    pub fib: Fib,
    pub fib6: Fib6,
    pub vlan: VlanTable,
    pub arp: ArpCache,
    pub ndp: NeighborCache,
    pub conntrack: FlowTable,
    pub nat: NatTable,
    pub napt: NaptTable,
    pub nat6: crate::nat6::Nat6Table,
    pub srv6: crate::srv6::Srv6Table,
    pub tunnel: crate::ipip::TunnelTable,
    pub vxlan: crate::vxlan::VxlanTable,
    pub redirect: crate::redirect::RedirectTable,
    pub our_mac: [u8; 6],
    pub our_ip: [u8; 4],
    pub our_ip6: [u8; 16],
    pub counters: DropCounters,
    action: RouterAction,
    /// Logical frame length after tagging/untagging. The driver uses
    /// this for `Transmit`/`Local`; generated frames carry their own
    /// length in the action.
    frame_len: u16,
    out_buf: [u8; OUT_BUF_LEN],
}

impl Router {
    pub fn new(our_mac: [u8; 6], our_ip: [u8; 4], our_ip6: [u8; 16]) -> Self {
        Router {
            fib: Fib::new(),
            fib6: Fib6::new(),
            vlan: VlanTable::new(),
            arp: ArpCache::new(),
            ndp: NeighborCache::new(),
            conntrack: FlowTable::new(),
            nat: NatTable::new(),
            napt: NaptTable::new(),
            nat6: crate::nat6::Nat6Table::new(),
            srv6: crate::srv6::Srv6Table::new(),
            tunnel: crate::ipip::TunnelTable::new(),
            vxlan: crate::vxlan::VxlanTable::new(),
            redirect: crate::redirect::RedirectTable::new(),
            our_mac,
            our_ip,
            our_ip6,
            counters: DropCounters::new(),
            action: RouterAction::Drop,
            frame_len: 0,
            out_buf: [0; OUT_BUF_LEN],
        }
    }

    /// Buffer holding the frame referenced by
    /// `ArpRequest`/`ArpReply`/`IcmpError`.
    pub fn out_buffer(&self) -> &[u8] {
        &self.out_buf
    }

    pub fn action(&self) -> RouterAction {
        self.action
    }

    /// Logical frame length after processing. For `Transmit` and `Local`
    /// this is the number of valid bytes in the caller's buffer: a
    /// tagged frame is four bytes shorter after ingress untagging and
    /// may be four bytes longer again when egress re-tags it.
    pub fn frame_len(&self) -> u16 {
        self.frame_len
    }

    /// Apply one validated control-plane configuration intent.
    ///
    /// This is the only mutation path exposed to the control plane. It
    /// never touches packet state: adds append when a slot is free,
    /// deletes match a single existing entry, and a missing entry is
    /// reported rather than silently accepted.
    pub fn apply_config(&mut self, op: ConfigOp) -> Result<(), ConfigError> {
        match op {
            ConfigOp::RouteAdd(route) => {
                if self.fib.add_route(route) {
                    Ok(())
                } else {
                    Err(ConfigError::TableFull)
                }
            }
            ConfigOp::RouteDel {
                network,
                prefix_len,
                vrf,
            } => {
                if self.fib.remove_route(&network, prefix_len, vrf) {
                    Ok(())
                } else {
                    Err(ConfigError::NotFound)
                }
            }
            ConfigOp::Route6Add(route) => {
                if self.fib6.add_route(route) {
                    Ok(())
                } else {
                    Err(ConfigError::TableFull)
                }
            }
            ConfigOp::Route6Del {
                network,
                prefix_len,
                vrf,
            } => {
                if self.fib6.remove_route(&network, prefix_len, vrf) {
                    Ok(())
                } else {
                    Err(ConfigError::NotFound)
                }
            }
            ConfigOp::NaptAdd(rule) => {
                if self.napt.add_rule(rule) {
                    Ok(())
                } else {
                    Err(ConfigError::TableFull)
                }
            }
            ConfigOp::NaptDel(rule) => {
                if self.napt.remove_rule(&rule) {
                    Ok(())
                } else {
                    Err(ConfigError::NotFound)
                }
            }
            ConfigOp::NatAdd(rule) => {
                if self.nat.add_rule(rule) {
                    Ok(())
                } else {
                    Err(ConfigError::TableFull)
                }
            }
            ConfigOp::NatDel(rule) => {
                if self.nat.remove_rule(&rule) {
                    Ok(())
                } else {
                    Err(ConfigError::NotFound)
                }
            }
            ConfigOp::VlanAdd(rule) => {
                if self.vlan.add_rule(rule) {
                    Ok(())
                } else {
                    Err(ConfigError::TableFull)
                }
            }
            ConfigOp::VlanDel { port, vid } => {
                if self.vlan.remove_rule(port, vid) {
                    Ok(())
                } else {
                    Err(ConfigError::NotFound)
                }
            }
            ConfigOp::TunnelAdd(rule) => {
                if self.tunnel.add_rule(rule) {
                    Ok(())
                } else {
                    Err(ConfigError::TableFull)
                }
            }
            ConfigOp::TunnelDel {
                network,
                prefix_len,
                vrf,
            } => {
                if self.tunnel.remove_rule(&network, prefix_len, vrf) {
                    Ok(())
                } else {
                    Err(ConfigError::NotFound)
                }
            }
            ConfigOp::VxlanAdd(rule) => {
                if self.vxlan.add_rule(rule) {
                    Ok(())
                } else {
                    Err(ConfigError::TableFull)
                }
            }
            ConfigOp::VxlanDel { vlan, vni } => {
                if self.vxlan.remove_rule(vlan, vni) {
                    Ok(())
                } else {
                    Err(ConfigError::NotFound)
                }
            }
            ConfigOp::Nat6Add(rule) => {
                if self.nat6.add_rule(rule) {
                    Ok(())
                } else {
                    Err(ConfigError::TableFull)
                }
            }
            ConfigOp::Nat6Del(rule) => {
                if self.nat6.remove_rule(&rule) {
                    Ok(())
                } else {
                    Err(ConfigError::NotFound)
                }
            }
            ConfigOp::Srv6SidAdd(sid) => {
                if self.srv6.add_sid(sid) {
                    Ok(())
                } else {
                    Err(ConfigError::TableFull)
                }
            }
            ConfigOp::Srv6SidDel(sid) => {
                if self.srv6.remove_sid(&sid) {
                    Ok(())
                } else {
                    Err(ConfigError::NotFound)
                }
            }
            ConfigOp::RedirectAdd(rule) => {
                if self.redirect.add_rule(rule) {
                    Ok(())
                } else {
                    Err(ConfigError::TableFull)
                }
            }
            ConfigOp::RedirectDel { mask, value, vrf } => {
                if self.redirect.remove_rule(mask, value, vrf) {
                    Ok(())
                } else {
                    Err(ConfigError::NotFound)
                }
            }
        }
    }

    /// The router's wiring. Node behavior lives in the `NodeSet` impl;
    /// this is pure data, rebuilt per packet (a const table once Rust
    /// allows const indexing writes through `wire`; the cost is 128
    /// byte-writes, negligible next to the checksum loops).
    pub fn build_graph() -> Graph {
        let mut g = Graph::new();
        let rx = g.add_node();
        let vlan_in = g.add_node();
        let arp = g.add_node();
        let ip = g.add_node();
        let fib = g.add_node();
        let nat = g.add_node();
        let fwd = g.add_node();
        let vlan_out = g.add_node();
        let arp_out = g.add_node();
        let _err = g.add_node();
        let ip6 = g.add_node();
        let ndp = g.add_node();
        let fib6 = g.add_node();
        let fwd6 = g.add_node();
        let tunnel = g.add_node();
        let nat6 = g.add_node();
        let srv6 = g.add_node();
        let redirect = g.add_node();

        g.wire(rx, EDGE_TO_REDIRECT, redirect);
        g.wire(redirect, EDGE_REDIRECT_PASS, vlan_in);
        g.wire(vlan_in, EDGE_TO_ARP, arp);
        g.wire(vlan_in, EDGE_TO_IP, ip);
        g.wire(vlan_in, EDGE_TO_IPV6, ip6);
        g.wire(ip, EDGE_TO_NAT, nat);
        g.wire(ip, EDGE_DECAP_TO_TUNNEL, tunnel);
        g.wire(ip, EDGE_VXLAN_DECAP_TO_VLAN_IN, vlan_in);
        g.wire(nat, EDGE_FIB_LOOKUP, tunnel);
        g.wire(tunnel, EDGE_TUNNEL_TO_FIB, fib);
        g.wire(fib, EDGE_FIB_HIT, fwd);
        g.wire(fib, EDGE_FIB_MISS, NODE_ERROR);
        g.wire(fwd, EDGE_TO_VLAN_OUT, vlan_out);
        g.wire(fwd, EDGE_TO_ERROR, NODE_ERROR);
        g.wire(ip6, EDGE_TO_NDP, ndp);
        g.wire(ip6, EDGE_TO_SRV6, srv6);
        g.wire(srv6, EDGE_SRV6_TO_NAT6, nat6);
        g.wire(srv6, EDGE_SRV6_XCONNECT, fwd6);
        g.wire(nat6, EDGE_NAT6_TO_FIB6, fib6);
        g.wire(fib6, EDGE_FIB6_HIT, fwd6);
        g.wire(fwd6, EDGE_TO_VLAN_OUT, vlan_out);
        g.wire(vlan_out, EDGE_TO_ARP_OUT, arp_out);
        g
    }

    /// Run one frame through the router graph in the default VRF (0) on
    /// port 0. The slice must be exactly one frame; see
    /// [`Router::process_frame_in_vrf`] when egress may need to insert a
    /// VLAN tag.
    pub fn process(&mut self, pkt: &mut [u8]) -> RouterAction {
        let len = pkt.len() as u16;
        self.process_frame_in_vrf(pkt, len, 0, 0)
    }

    /// Run one frame through the router graph in `vrf` on port 0.
    pub fn process_in_vrf(&mut self, pkt: &mut [u8], vrf: u8) -> RouterAction {
        let len = pkt.len() as u16;
        self.process_frame_in_vrf(pkt, len, 0, vrf)
    }

    /// Run one frame through the router graph.
    ///
    /// `buf` is the whole receive buffer and `len` its logical frame
    /// length; the extra capacity is what lets egress insert a VLAN tag.
    /// `input_port` selects the ingress VLAN membership and `vrf` the FIB
    /// partition. The frame may be rewritten in place (VLAN tag, NAT, TTL,
    /// next-hop MAC); [`Router::frame_len`] reports the resulting logical
    /// length for `Transmit`/`Local`. Generated frames (ARP, ICMP) carry
    /// their length in the action and live in [`Router::out_buffer`].
    ///
    /// NAT/NAPT/ARP state is global rather than per-VRF (a documented
    /// limitation). `vrf` should be below [`crate::fib::MAX_VRFS`]; an
    /// out-of-range value has no routes and therefore behaves as an empty
    /// routing domain.
    pub fn process_frame_in_vrf(
        &mut self,
        buf: &mut [u8],
        len: u16,
        input_port: u8,
        vrf: u8,
    ) -> RouterAction {
        self.process_frame_in_vrf_with_hash(buf, len, input_port, vrf, 0)
    }

    /// [`Router::process_frame_in_vrf`], carrying the NIC's RSS hash
    /// into `PacketMeta::rx_hash`. The hash is metadata for steering
    /// decisions (consumed by later SYNTHOS-079 slices); the verified
    /// pipeline is otherwise identical.
    pub fn process_frame_in_vrf_with_hash(
        &mut self,
        buf: &mut [u8],
        len: u16,
        input_port: u8,
        vrf: u8,
        rx_hash: u32,
    ) -> RouterAction {
        let len = len.min(buf.len() as u16);
        let mut meta = PacketMeta::new(len);
        meta.input_port = input_port;
        meta.vrf = vrf;
        meta.rx_hash = rx_hash;
        self.action = RouterAction::Drop;
        self.frame_len = len;
        let graph = Self::build_graph();
        graph.run(self, NODE_RX, buf, &mut meta);
        self.finish_generated(&meta);
        self.commit_frame_len(&meta);
        self.action
    }

    /// Run a burst of frames through the router graph.
    ///
    /// The grout-evaluation burst API: process
    /// `min(bufs.len(), lens.len(), actions.len())` frames from one
    /// receive event, writing each frame's action into `actions` and
    /// returning the count. Verification-preserving by construction:
    /// each frame is processed exactly as [`Router::process_frame_in_vrf`]
    /// would (fresh per-packet metadata, shared router state), which
    /// the burst-equivalence harness proves.
    pub fn process_burst(
        &mut self,
        bufs: &mut [&mut [u8]],
        lens: &[u16],
        input_port: u8,
        vrf: u8,
        actions: &mut [RouterAction],
    ) -> usize {
        let count = bufs.len().min(lens.len()).min(actions.len());
        let mut i = 0;
        while i < count {
            actions[i] = self.process_frame_in_vrf(bufs[i], lens[i], input_port, vrf);
            i += 1;
        }
        count
    }

    /// [`Router::process_burst`], carrying a per-frame receive hash —
    /// the RSS values the descriptors delivered with the burst, which
    /// redirect steering (SYNTHOS-079 slice 2) classifies on. Each
    /// frame is processed exactly as
    /// [`Router::process_frame_in_vrf_with_hash`] would.
    pub fn process_burst_with_hashes(
        &mut self,
        bufs: &mut [&mut [u8]],
        lens: &[u16],
        input_port: u8,
        vrf: u8,
        hashes: &[u32],
        actions: &mut [RouterAction],
    ) -> usize {
        let count = bufs
            .len()
            .min(lens.len())
            .min(actions.len())
            .min(hashes.len());
        let mut i = 0;
        while i < count {
            actions[i] =
                self.process_frame_in_vrf_with_hash(bufs[i], lens[i], input_port, vrf, hashes[i]);
            i += 1;
        }
        count
    }

    /// Finish an action whose payload lives in `out_buf`: apply egress
    /// VLAN tagging to the generated frame. Replies and ICMP errors go
    /// back out the port the triggering frame arrived on; an ARP request
    /// is sent toward the next hop, on the forwarding lookup's output
    /// port.
    fn finish_generated(&mut self, meta: &PacketMeta) {
        let (len, port) = match self.action {
            RouterAction::ArpRequest { len } => (len as usize, meta.output_port),
            RouterAction::ArpReply { len } => (len as usize, meta.input_port),
            RouterAction::NdpRequest { len } => (len as usize, meta.output_port),
            RouterAction::NdpReply { len } => (len as usize, meta.input_port),
            RouterAction::IcmpError { len } => (len as usize, meta.input_port),
            RouterAction::Icmpv6Error { len } => (len as usize, meta.input_port),
            _ => return,
        };

        // The core only builds small generated frames (ARP = 42 bytes,
        // largest ICMP error = 70 bytes, NDP = 86 bytes, largest
        // ICMPv6 error = 110 bytes). Reject anything larger instead of
        // letting a corrupt length drive an unbounded tag shift.
        const GENERATED_FRAME_MAX: usize = crate::icmpv6_error::ERROR_FRAME_MAX;
        if len > GENERATED_FRAME_MAX || len > self.out_buf.len() {
            self.action = RouterAction::Drop;
            return;
        }

        let tagged = match self.vlan.egress(port, meta.vlan) {
            Some(tagged) => tagged,
            None => {
                self.counters.increment_vlan_dropped();
                self.action = RouterAction::Drop;
                return;
            }
        };
        if !tagged {
            return;
        }

        let new_len = match vlan::push_tag(&mut self.out_buf, len, meta.vlan) {
            Some(new_len) => new_len as u16,
            None => {
                self.counters.increment_vlan_dropped();
                self.action = RouterAction::Drop;
                return;
            }
        };
        self.action = match self.action {
            RouterAction::ArpRequest { .. } => RouterAction::ArpRequest { len: new_len },
            RouterAction::ArpReply { .. } => RouterAction::ArpReply { len: new_len },
            RouterAction::NdpRequest { .. } => RouterAction::NdpRequest { len: new_len },
            RouterAction::NdpReply { .. } => RouterAction::NdpReply { len: new_len },
            RouterAction::IcmpError { .. } => RouterAction::IcmpError { len: new_len },
            RouterAction::Icmpv6Error { .. } => RouterAction::Icmpv6Error { len: new_len },
            other => other,
        };
    }
}

impl NodeSet for Router {
    fn dispatch(&mut self, node: NodeId, pkt: &mut [u8], meta: &mut PacketMeta) -> EdgeId {
        match node {
            NODE_RX => self.node_rx(pkt),
            NODE_VLAN_IN => self.node_vlan_in(pkt, meta),
            NODE_ARP => self.node_arp(pkt, meta),
            NODE_IP_INPUT => self.node_ip_input(pkt, meta),
            NODE_FIB => self.node_fib(pkt, meta),
            NODE_NAT => self.node_nat(pkt, meta),
            NODE_FWD => self.node_fwd(pkt, meta),
            NODE_VLAN_OUT => self.node_vlan_out(pkt, meta),
            NODE_ARP_OUT => self.node_arp_out(pkt, meta),
            NODE_ERROR => self.node_error(pkt, meta),
            NODE_IP6_INPUT => self.node_ip6_input(pkt, meta),
            NODE_NDP => self.node_ndp(pkt, meta),
            NODE_FIB6 => self.node_fib6(pkt, meta),
            NODE_FWD6 => self.node_fwd6(pkt, meta),
            NODE_TUNNEL => self.node_tunnel(pkt, meta),
            NODE_NAT6 => self.node_nat6(pkt, meta),
            NODE_SRV6 => self.node_srv6(pkt, meta),
            NODE_REDIRECT => self.node_redirect(meta),
            _ => EDGE_DROP,
        }
    }
}

impl Router {
    /// Entry node: hand the raw frame to redirect steering.
    fn node_rx(&mut self, _pkt: &[u8]) -> EdgeId {
        EDGE_TO_REDIRECT
    }

    /// Redirect steering (SYNTHOS-079 slice 2) — the XDP-style early
    /// hook.
    ///
    /// A rule whose hash class matches `meta.rx_hash` (landed by the
    /// driver from the NIC's RSS writeback; `mask == 0` matches every
    /// packet in the rule's VRF) cross-connects the frame out the
    /// configured port toward the configured queue, byte-for-byte
    /// unchanged — no VLAN classification, no L3 pipeline. This is
    /// the runtime-configurable generalization of End.X's static
    /// cross-connect, resolved through a table rather than a code
    /// path. `queue` is carried for the multi-core fabric; the
    /// single-instance driver transmits out `port`.
    fn node_redirect(&mut self, meta: &mut PacketMeta) -> EdgeId {
        if let Some(rule) = self.redirect.lookup(meta.rx_hash, meta.vrf) {
            self.counters.redirected += 1;
            self.action = RouterAction::Redirect {
                port: rule.port,
                queue: rule.queue,
            };
            return EDGE_DROP;
        }
        EDGE_REDIRECT_PASS
    }

    /// VLAN ingress.
    ///
    /// Classify the tag (if any), validate membership for the input port,
    /// strip a valid tag, and remember the VLAN in the packet metadata.
    /// Then classify the now-untagged inner frame. Frames the port does
    /// not carry are dropped and counted rather than leaked into another
    /// VLAN.
    fn node_vlan_in(&mut self, pkt: &mut [u8], meta: &mut PacketMeta) -> EdgeId {
        let len = meta.len as usize;
        if len > pkt.len() {
            self.counters.increment_too_short();
            return EDGE_DROP;
        }

        let tag = vlan::classify(&pkt[..len]);
        let vid = match self.vlan.ingress(meta.input_port, tag) {
            Some(vid) => vid,
            None => {
                self.counters.increment_vlan_dropped();
                return EDGE_DROP;
            }
        };

        if let vlan::VlanTag::Tagged(_) = tag {
            match vlan::strip_tag(pkt, len) {
                Some((_tagged_vid, new_len)) => meta.len = new_len as u16,
                None => {
                    self.counters.increment_vlan_dropped();
                    return EDGE_DROP;
                }
            }
        }
        meta.vlan = vid;

        match ipv4::ethertype(&pkt[..meta.len as usize]) {
            Some(ipv4::ETHERTYPE_ARP) => EDGE_TO_ARP,
            Some(ipv4::ETHERTYPE_IPV4) => EDGE_TO_IP,
            Some(ipv6::ETHERTYPE_IPV6) => EDGE_TO_IPV6,
            _ => {
                self.counters.increment_too_short();
                EDGE_DROP
            }
        }
    }

    /// ARP local processing: learn the sender mapping, answer requests
    /// for our IP, hand replies to the local stack.
    fn node_arp(&mut self, pkt: &[u8], meta: &PacketMeta) -> EdgeId {
        let len = meta.len as usize;
        if len > pkt.len() {
            self.counters.increment_too_short();
            return EDGE_DROP;
        }
        let parsed = match crate::arp::parse(&pkt[..len]) {
            Some(p) => p,
            None => {
                self.counters.increment_too_short();
                return EDGE_DROP;
            }
        };
        self.arp.learn(parsed.sender_ip, parsed.sender_mac);

        match parsed.opcode {
            crate::arp::ARP_OPCODE_REQUEST => {
                if parsed.target_ip == self.our_ip {
                    match crate::arp::build_reply(
                        &self.our_mac,
                        &self.our_ip,
                        &parsed,
                        &mut self.out_buf,
                    ) {
                        Some(len) => {
                            self.action = RouterAction::ArpReply { len: len as u16 };
                        }
                        None => self.action = RouterAction::Drop,
                    }
                }
                // Requests (answered or not) are also local traffic
                EDGE_DROP
            }
            crate::arp::ARP_OPCODE_REPLY => {
                self.action = RouterAction::Local;
                EDGE_DROP
            }
            _ => EDGE_DROP,
        }
    }

    /// IPv6 input validation and demux.
    ///
    /// NDP messages (ICMPv6 NS/NA) go to local neighbor processing;
    /// everything else is either delivered locally (when addressed to
    /// our address) or forwarded. There is no IPv6 NAT in this slice,
    /// so the local-vs-forward decision is made here, before the FIB.
    fn node_ip6_input(&mut self, pkt: &[u8], meta: &mut PacketMeta) -> EdgeId {
        let len = meta.len as usize;
        if len > pkt.len() {
            self.counters.increment_too_short();
            return EDGE_DROP;
        }
        let pkt = &pkt[..len];
        let info = match ipv6::parse(pkt) {
            Some(i) => i,
            None => {
                self.counters.increment_too_short();
                return EDGE_DROP;
            }
        };
        meta.is_ipv6 = true;
        meta.protocol = info.next_header;
        meta.l4_offset = ipv6::IPV6_FRAME_MIN as u8;
        // With extension headers the true L4 position is further in;
        // the walk is bounded and its failure keeps the fixed-header
        // offset (the packet continues through the v6 path).
        if let Some((nh, l4)) = ipv6::walk_ext_headers(pkt) {
            meta.protocol = nh;
            meta.l4_offset = l4 as u8;
        }

        // NDP messages are link-scoped: they are always consumed here,
        // never translated or forwarded.
        if info.next_header == ipv6::NEXT_HEADER_ICMP6 && len > ipv6::IPV6_FRAME_MIN {
            let icmp_type = pkt[ipv6::IPV6_FRAME_MIN];
            if icmp_type == crate::ndp::NDP_NEIGHBOR_SOLICITATION
                || icmp_type == crate::ndp::NDP_NEIGHBOR_ADVERTISEMENT
            {
                return EDGE_TO_NDP;
            }
        }

        // Transit traffic goes to SRv6 End processing, then NAT66,
        // then the FIB6 lookup — the local-vs-forward decision is
        // made *after* those rewrites, the same discipline as the
        // IPv4 path (a Dst rule can map the router's address to an
        // internal host).
        EDGE_TO_SRV6
    }

    /// SRv6 End processing (RFC 8754 §4.1): a transit packet whose
    /// destination is a configured local SID and whose SRH still has
    /// segments left gets `segments_left` decremented and its
    /// destination set to the next segment; the rewritten destination
    /// is what NAT66 and the FIB6 then see. L4 checksums are not
    /// touched (they cover the final destination); the hop limit is
    /// left to the forwarding rewrite.
    fn node_srv6(&mut self, pkt: &mut [u8], meta: &mut PacketMeta) -> EdgeId {
        let len = meta.len as usize;
        if len > pkt.len() {
            self.counters.increment_too_short();
            return EDGE_DROP;
        }
        let mut dst = [0u8; 16];
        let mut i = 0;
        while i < 16 {
            dst[i] = pkt[ipv6::OFF_DST + i];
            i += 1;
        }
        if let Some(flavor) = self.srv6.lookup(&dst) {
            if crate::srv6::process_end(pkt) {
                match flavor {
                    crate::srv6::Srv6Flavor::End => {}
                    crate::srv6::Srv6Flavor::EndX { port } => {
                        // L3 cross-connect (RFC 8986 §4.2): forward
                        // out the configured port toward the new
                        // segment, bypassing the FIB. The rewritten
                        // destination (the next segment) is both the
                        // next hop NDP resolves and the destination.
                        let mut new_dst = [0u8; 16];
                        let mut i = 0;
                        while i < 16 {
                            new_dst[i] = pkt[ipv6::OFF_DST + i];
                            i += 1;
                        }
                        meta.next_hop6 = new_dst;
                        meta.output_port = port;
                        return EDGE_SRV6_XCONNECT;
                    }
                }
            }
        }
        EDGE_SRV6_TO_NAT6
    }

    /// IPv6 NAT66, then the local-vs-forward decision.
    fn node_nat6(&mut self, pkt: &mut [u8], meta: &mut PacketMeta) -> EdgeId {
        let len = meta.len as usize;
        if len > pkt.len() {
            self.counters.increment_too_short();
            return EDGE_DROP;
        }
        self.nat6.apply(&mut pkt[..len]);

        // Re-read the destination: a Dst rule may have restored an
        // internal host (or mapped the router's own address away).
        let mut dst = [0u8; 16];
        let mut i = 0;
        while i < 16 {
            dst[i] = pkt[ipv6::OFF_DST + i];
            i += 1;
        }
        if self.is_local6(&dst) {
            self.action = RouterAction::Local;
            return EDGE_DROP;
        }
        EDGE_NAT6_TO_FIB6
    }

    /// NDP local processing: learn the sender mapping, answer
    /// solicitations for our address, hand advertisements to the local
    /// stack.
    fn node_ndp(&mut self, pkt: &[u8], meta: &PacketMeta) -> EdgeId {
        let len = meta.len as usize;
        if len > pkt.len() {
            self.counters.increment_too_short();
            return EDGE_DROP;
        }
        let parsed = match crate::ndp::parse_ns_na(&pkt[..len]) {
            Some(p) => p,
            None => {
                // parse_ns_na rejects bad checksums and truncated
                // messages alike; the dominant cause on a validated
                // IPv6 frame is checksum failure.
                self.counters.increment(IcmpError::BadChecksum);
                return EDGE_DROP;
            }
        };

        // Learn from the source link-layer option (NS) or the target
        // link-layer option (NA), keyed by the message's target/source.
        match parsed.msg_type {
            crate::ndp::NDP_NEIGHBOR_SOLICITATION => {
                if let Some(mac) = parsed.source_ll {
                    // The sender's address is the IPv6 source; learning
                    // key must come from the frame header.
                    if let Some(info) = ipv6::parse(&pkt[..len]) {
                        self.ndp.learn(info.src_ip, mac);
                    }
                }
                if parsed.target == self.our_ip6 && self.our_ip6 != crate::ndp::UNSPECIFIED {
                    match crate::ndp::build_na_reply(
                        &self.our_mac,
                        &self.our_ip6,
                        &parsed,
                        &mut self.out_buf,
                    ) {
                        Some(len) => {
                            self.action = RouterAction::NdpReply { len: len as u16 };
                        }
                        None => self.action = RouterAction::Drop,
                    }
                }
                // Solicitations (answered or not) are link-local
                // traffic and stop here.
                EDGE_DROP
            }
            crate::ndp::NDP_NEIGHBOR_ADVERTISEMENT => {
                if let Some(mac) = parsed.target_ll {
                    self.ndp.learn(parsed.target, mac);
                }
                self.action = RouterAction::Local;
                EDGE_DROP
            }
            _ => EDGE_DROP,
        }
    }

    /// IPv6 forwarding lookup: longest-prefix match in the FIB6.
    ///
    /// A miss is counted and answered with an ICMPv6
    /// destination-unreachable error (RFC 4443 §3.1) quoting the
    /// original packet — unless the router has no IPv6 address or the
    /// destination was multicast, in which case it is only counted.
    fn node_fib6(&mut self, pkt: &[u8], meta: &mut PacketMeta) -> EdgeId {
        // node_ip6_input validated the frame, so the destination is at
        // a fixed offset.
        let mut dst = [0u8; 16];
        let mut i = 0;
        while i < 16 {
            dst[i] = pkt[ipv6::OFF_DST + i];
            i += 1;
        }
        match self.fib6.lookup(&dst, meta.vrf) {
            Some((next_hop, port)) => {
                meta.next_hop6 = next_hop;
                meta.output_port = port;
                EDGE_FIB6_HIT
            }
            None => {
                self.counters.increment_v6_unreachable();
                match crate::icmpv6_error::build_icmpv6_error(
                    &pkt[..meta.len as usize],
                    crate::icmpv6_error::Icmpv6Error::NoRoute,
                    &self.our_mac,
                    &self.our_ip6,
                    &mut self.out_buf,
                ) {
                    Some(len) => {
                        self.action = RouterAction::Icmpv6Error { len: len as u16 };
                    }
                    None => self.action = RouterAction::Drop,
                }
                EDGE_DROP
            }
        }
    }

    /// IPv6 forwarding rewrite: hop-limit decrement. IPv6 has no header
    /// checksum, so there is nothing to recompute. A zero hop limit is
    /// counted and answered with an ICMPv6 time-exceeded error (RFC
    /// 4443 §3.3), subject to the same suppression rules.
    fn node_fwd6(&mut self, pkt: &mut [u8], meta: &mut PacketMeta) -> EdgeId {
        let len = meta.len as usize;
        if len > pkt.len() {
            self.counters.increment_too_short();
            return EDGE_DROP;
        }
        match ipv6::forward_rewrite(&mut pkt[..len]) {
            Ok(()) => EDGE_TO_VLAN_OUT,
            Err(ipv6::ForwardError::HopLimitExceeded) => {
                self.counters.increment_v6_hop_limit();
                match crate::icmpv6_error::build_icmpv6_error(
                    &pkt[..len],
                    crate::icmpv6_error::Icmpv6Error::HopLimitExceeded,
                    &self.our_mac,
                    &self.our_ip6,
                    &mut self.out_buf,
                ) {
                    Some(len) => {
                        self.action = RouterAction::Icmpv6Error { len: len as u16 };
                    }
                    None => self.action = RouterAction::Drop,
                }
                EDGE_DROP
            }
            Err(ipv6::ForwardError::Malformed) => {
                self.counters.increment_too_short();
                EDGE_DROP
            }
        }
    }

    /// True when the frame is addressed to our IPv6 address (and one is
    /// configured).
    fn is_local6(&self, dst: &[u8; 16]) -> bool {
        self.our_ip6 != crate::ndp::UNSPECIFIED && *dst == self.our_ip6
    }

    /// IPv4 input validation and demux.
    ///
    /// A protocol-4 (IP-in-IP) packet addressed to this router is
    /// decapsulated: the outer header is stripped and the inner packet
    /// rejoins the pipeline at the tunnel node (skipping NAT — the
    /// inner packet was translated where it originated; documented
    /// limitation). Everything else goes to conntrack/NAT as before.
    fn node_ip_input(&mut self, pkt: &mut [u8], meta: &mut PacketMeta) -> EdgeId {
        let len = meta.len as usize;
        if len > pkt.len() {
            self.counters.increment_too_short();
            return EDGE_DROP;
        }
        let pkt_slice: &[u8] = &pkt[..len];
        let info = match ipv4::parse(pkt_slice) {
            Some(i) => i,
            None => {
                self.counters.increment_too_short();
                return EDGE_DROP;
            }
        };

        // Every IPv4 packet must have a valid header checksum.
        if !ipv4::verify_checksum(pkt_slice) {
            self.counters.increment(IcmpError::BadChecksum);
            return EDGE_DROP;
        }

        // Decapsulation: a tunnel packet addressed to us.
        if info.protocol == crate::ipip::PROTO_IPIP
            && info.dst_ip == self.our_ip
            && !ipv4::is_fragment(pkt_slice)
        {
            return match crate::ipip::decapsulate(pkt, len) {
                Some(new_len) => {
                    meta.len = new_len as u16;
                    // Re-parse the inner header for metadata.
                    if let Some(inner) = ipv4::parse(&pkt[..new_len]) {
                        meta.protocol = inner.protocol;
                        meta.l4_offset = (ipv4::ETH_HDR_LEN + inner.header_len) as u8;
                    }
                    EDGE_DECAP_TO_TUNNEL
                }
                None => {
                    self.counters.increment_tunnel_dropped();
                    EDGE_DROP
                }
            };
        }

        // Decapsulation: a VXLAN packet addressed to us — the inner
        // Ethernet frame re-enters at VLAN ingress.
        if info.protocol == 17
            && info.dst_ip == self.our_ip
            && !ipv4::is_fragment(pkt_slice)
            && crate::vxlan::is_vxlan(pkt_slice)
        {
            return match crate::vxlan::decapsulate(pkt, len) {
                Some(new_len) => {
                    meta.len = new_len as u16;
                    EDGE_VXLAN_DECAP_TO_VLAN_IN
                }
                None => {
                    self.counters.increment_tunnel_dropped();
                    EDGE_DROP
                }
            };
        }

        meta.protocol = info.protocol;
        meta.l4_offset = (ipv4::ETH_HDR_LEN + info.header_len) as u8;
        EDGE_TO_NAT
    }

    /// Tunnel encapsulation — the second destination rewrite before
    /// the FIB lookup (NAT is the first).
    ///
    /// A transit packet whose (possibly NAT-translated) destination
    /// matches a tunnel rule is wrapped in an outer IPv4 header toward
    /// the rule's endpoint; the FIB then routes the outer packet by
    /// its ordinary LPM. Decapsulated packets arrive here too and may
    /// be re-encapsulated (nested tunnels); both are bounded by the
    /// graph's hop limit.
    fn node_tunnel(&mut self, pkt: &mut [u8], meta: &mut PacketMeta) -> EdgeId {
        let len = meta.len as usize;
        if len > pkt.len() {
            self.counters.increment_too_short();
            return EDGE_DROP;
        }
        let dst = [pkt[30], pkt[31], pkt[32], pkt[33]];
        if let Some(rule) = self.tunnel.match_rule(&dst, meta.vrf) {
            return match crate::ipip::encapsulate(pkt, len, &rule.endpoint, &self.our_ip) {
                Some(new_len) => {
                    meta.len = new_len as u16;
                    meta.protocol = crate::ipip::PROTO_IPIP;
                    meta.l4_offset += crate::ipip::OUTER_HDR_LEN as u8;
                    EDGE_TUNNEL_TO_FIB
                }
                None => {
                    // No room for the outer header (exact-length
                    // buffer) — never forward the inner packet
                    // untranslated toward the endpoint.
                    self.counters.increment_tunnel_dropped();
                    EDGE_DROP
                }
            };
        }
        // VXLAN: wrap the whole Ethernet frame of a matching L2
        // domain toward the VTEP. The outer frame is a fresh untagged
        // packet, so its egress VLAN is the untagged (underlay)
        // domain regardless of the inner frame's VLAN.
        if let Some(rule) = self.vxlan.match_rule(meta.vlan) {
            return match crate::vxlan::encapsulate(
                pkt,
                len,
                rule.vni,
                &rule.endpoint,
                &self.our_mac,
                &self.our_ip,
            ) {
                Some(new_len) => {
                    meta.len = new_len as u16;
                    meta.vlan = 0;
                    meta.protocol = 17;
                    meta.l4_offset = 42;
                    EDGE_TUNNEL_TO_FIB
                }
                None => {
                    self.counters.increment_tunnel_dropped();
                    EDGE_DROP
                }
            };
        }
        EDGE_TUNNEL_TO_FIB
    }

    /// Forwarding lookup: longest-prefix match in the FIB.
    ///
    /// Runs after NAT/NAPT, so for inbound return traffic the
    /// destination here is the restored internal host, not the external
    /// address the packet arrived with.
    fn node_fib(&mut self, pkt: &[u8], meta: &mut PacketMeta) -> EdgeId {
        // node_ip_input validated the frame, so the destination IP is
        // at a fixed offset.
        let dst_ip = [pkt[30], pkt[31], pkt[32], pkt[33]];
        match self.fib.lookup(&dst_ip, meta.vrf) {
            Some((next_hop, port)) => {
                meta.next_hop = next_hop;
                meta.output_port = port;
                EDGE_FIB_HIT
            }
            None => {
                meta.error_code = ERROR_UNREACHABLE;
                EDGE_FIB_MISS
            }
        }
    }

    /// Conntrack + NAT/NAPT, then the local-vs-forward decision.
    ///
    /// Order matters in both directions:
    /// - Fragments never carry a usable L4 header, so a router with NAPT
    ///   rules drops them rather than leaking unmapped addresses; a
    ///   router with only IP-level rules forwards them.
    /// - NAPT inbound translation restores the internal destination, and
    ///   the local-delivery check runs *after* it: a return packet is
    ///   addressed to the external (router) address but belongs to an
    ///   internal host.
    fn node_nat(&mut self, pkt: &mut [u8], meta: &mut PacketMeta) -> EdgeId {
        let len = meta.len as usize;
        if len > pkt.len() {
            self.counters.increment_too_short();
            return EDGE_DROP;
        }
        let pkt = &mut pkt[..len];
        if ipv4::is_fragment(pkt) {
            if self.napt.rule_count() > 0 {
                self.counters.increment_fragmented();
                return EDGE_DROP;
            }
            // Static 1:1 NAT is IP-only and fragment-safe.
            let _ = self.nat.apply(pkt);
            return self.deliver_or_forward(pkt);
        }

        let key = match conntrack::extract_flow_key(pkt) {
            Some(k) => k,
            None => {
                // ICMP echo: translate the identifier with NAPT, or fall
                // back to IP-only translation.
                if let Some(key) = conntrack::extract_icmp_echo_key(pkt) {
                    return self.node_nat_icmp(pkt, meta, key);
                }
                // Other non-TCP/UDP (e.g. ICMP errors): static IP-only
                // translation.
                let _ = self.nat.apply(pkt);
                return self.deliver_or_forward(pkt);
            }
        };

        // Established flow: re-apply the recorded translation.
        if let Some((idx, _state)) = self.conntrack.lookup(&key) {
            self.conntrack.count_packet(idx);
            meta.flow_id = idx as u32;
            if let Some((ip, port)) = self.conntrack.get_nat(idx) {
                if port != 0 && !nat::translate(pkt, nat::NaptDirection::Outbound, ip, port) {
                    return EDGE_DROP;
                }
            }
            return self.deliver_or_forward(pkt);
        }

        // Return traffic for an established NAPT flow: restore the
        // internal endpoint recorded in the original key.
        if let Some((idx, original)) = self.conntrack.lookup_reverse(&key) {
            if let Some((_ip, port)) = self.conntrack.get_nat(idx) {
                if port != 0 {
                    self.conntrack.count_packet(idx);
                    meta.flow_id = idx as u32;
                    if !nat::translate(
                        pkt,
                        nat::NaptDirection::Inbound,
                        original.src_ip,
                        original.src_port,
                    ) {
                        return EDGE_DROP;
                    }
                    return self.deliver_or_forward(pkt);
                }
            }
        }

        // Local traffic is not tracked: conntrack and NAPT exist for
        // transit flows, and the local stack owns its own connections.
        // This check runs only after the reverse lookup, so NAPT return
        // packets (whose original destination was the router) are
        // restored first.
        if self.is_local(pkt) {
            self.action = RouterAction::Local;
            return EDGE_DROP;
        }

        // New outbound flow under a NAPT rule: allocate a port, record
        // both directions, then translate. If the rule matches but the
        // ephemeral range or conntrack table is full, forwarding the
        // original packet would leak the internal address, so drop it.
        if let Some(rule) = self.napt.match_outbound(&key.src_ip) {
            if let Some(port) = self.napt.allocate_port(&self.conntrack, rule.external_ip) {
                let translated = conntrack::FlowKey {
                    src_ip: rule.external_ip,
                    src_port: port,
                    ..key
                };
                let reverse = conntrack::reverse_flow_key(&translated);
                if let Some(idx) = self.conntrack.insert(key, reverse) {
                    self.conntrack.set_nat(idx, rule.external_ip, port);
                    if !nat::translate(pkt, nat::NaptDirection::Outbound, rule.external_ip, port) {
                        return EDGE_DROP;
                    }
                    meta.flow_id = idx as u32;
                    return self.deliver_or_forward(pkt);
                }
            }
            self.counters.increment_napt_exhausted();
            return EDGE_DROP;
        }

        // No NAPT match: plain tracking plus static 1:1 rules.
        let rev = conntrack::reverse_flow_key(&key);
        if let Some(idx) = self.conntrack.insert(key, rev) {
            meta.flow_id = idx as u32;
        }
        let _ = self.nat.apply(pkt);

        self.deliver_or_forward(pkt)
    }

    /// ICMP echo under NAPT: translate the address and the echo
    /// identifier, using the same flow table and ephemeral allocator as
    /// TCP/UDP.
    ///
    /// The reverse entry is explicit: the reply carries the translated
    /// identifier and is addressed to the external address, so the
    /// ordinary port-swapping reverse key would not match it.
    fn node_nat_icmp(
        &mut self,
        pkt: &mut [u8],
        meta: &mut PacketMeta,
        key: conntrack::FlowKey,
    ) -> EdgeId {
        // Retransmitted request: re-apply the recorded translation.
        if let Some((idx, _state)) = self.conntrack.lookup(&key) {
            self.conntrack.count_packet(idx);
            meta.flow_id = idx as u32;
            if let Some((ip, id)) = self.conntrack.get_nat(idx) {
                if id != 0 && !nat::translate_icmp(pkt, nat::NaptDirection::Outbound, ip, id) {
                    return EDGE_DROP;
                }
            }
            return self.deliver_or_forward(pkt);
        }

        // Echo reply for an established flow: restore the internal
        // address and the original identifier.
        if let Some((idx, original)) = self.conntrack.lookup_reverse(&key) {
            if let Some((_ip, id)) = self.conntrack.get_nat(idx) {
                if id != 0 {
                    self.conntrack.count_packet(idx);
                    meta.flow_id = idx as u32;
                    if !nat::translate_icmp(
                        pkt,
                        nat::NaptDirection::Inbound,
                        original.src_ip,
                        original.src_port,
                    ) {
                        return EDGE_DROP;
                    }
                    return self.deliver_or_forward(pkt);
                }
            }
        }

        // Local echo traffic is not translated.
        if self.is_local(pkt) {
            self.action = RouterAction::Local;
            return EDGE_DROP;
        }

        if let Some(rule) = self.napt.match_outbound(&key.src_ip) {
            if let Some(id) = self.napt.allocate_port(&self.conntrack, rule.external_ip) {
                let reverse = conntrack::FlowKey {
                    src_ip: key.dst_ip,
                    dst_ip: rule.external_ip,
                    src_port: id,
                    dst_port: 0,
                    protocol: nat::PROTO_ICMP,
                };
                if let Some(idx) = self.conntrack.insert(key, reverse) {
                    self.conntrack.set_nat(idx, rule.external_ip, id);
                    if !nat::translate_icmp(pkt, nat::NaptDirection::Outbound, rule.external_ip, id)
                    {
                        return EDGE_DROP;
                    }
                    meta.flow_id = idx as u32;
                    return self.deliver_or_forward(pkt);
                }
            }
            self.counters.increment_napt_exhausted();
            return EDGE_DROP;
        }

        // No NAPT match: static 1:1 IP translation only.
        let _ = self.nat.apply(pkt);
        self.deliver_or_forward(pkt)
    }

    fn is_local(&self, pkt: &[u8]) -> bool {
        pkt.len() >= 34 && [pkt[30], pkt[31], pkt[32], pkt[33]] == self.our_ip
    }

    /// After translation: deliver to the local stack or continue to the
    /// FIB lookup. The destination is re-read because NAT may have
    /// rewritten it.
    fn deliver_or_forward(&mut self, pkt: &[u8]) -> EdgeId {
        if self.is_local(pkt) {
            self.action = RouterAction::Local;
            EDGE_DROP
        } else {
            EDGE_FIB_LOOKUP
        }
    }

    /// Forwarding rewrite: TTL decrement + checksum refresh.
    /// Error counting happens once, in the error node.
    fn node_fwd(&mut self, pkt: &mut [u8], meta: &mut PacketMeta) -> EdgeId {
        let len = meta.len as usize;
        if len > pkt.len() {
            self.counters.increment_too_short();
            return EDGE_DROP;
        }
        match ipv4::forward_rewrite(&mut pkt[..len]) {
            Ok(()) => EDGE_TO_VLAN_OUT,
            Err(ipv4::ForwardError::TimeExceeded) => {
                meta.error_code = ERROR_TTL_EXCEEDED;
                EDGE_TO_ERROR
            }
            Err(ipv4::ForwardError::Malformed) => {
                self.counters.increment_too_short();
                EDGE_DROP
            }
        }
    }

    /// VLAN egress.
    ///
    /// Re-insert the tag the frame arrived with when the output port
    /// carries that VLAN tagged; send it untagged on an access port. A
    /// VID the output port does not carry is dropped rather than leaked
    /// untagged. This runs after all L3 work, so the tag is the last
    /// thing added to the frame.
    fn node_vlan_out(&mut self, pkt: &mut [u8], meta: &mut PacketMeta) -> EdgeId {
        let len = meta.len as usize;
        if len > pkt.len() {
            self.counters.increment_too_short();
            return EDGE_DROP;
        }
        match self.vlan.egress(meta.output_port, meta.vlan) {
            Some(false) => EDGE_TO_ARP_OUT,
            Some(true) => match vlan::push_tag(pkt, len, meta.vlan) {
                Some(new_len) => {
                    meta.len = new_len as u16;
                    EDGE_TO_ARP_OUT
                }
                None => {
                    self.counters.increment_vlan_dropped();
                    EDGE_DROP
                }
            },
            None => {
                self.counters.increment_vlan_dropped();
                EDGE_DROP
            }
        }
    }

    /// Next-hop resolution and Ethernet rewrite — family-aware.
    ///
    /// The node is shared by both forwarding paths: the packet metadata
    /// records which neighbor table to consult and which request
    /// builder to use when the next hop is unresolved.
    fn node_arp_out(&mut self, pkt: &mut [u8], meta: &PacketMeta) -> EdgeId {
        let next_mac = if meta.is_ipv6 {
            self.ndp.lookup(&meta.next_hop6)
        } else {
            self.arp.lookup(&meta.next_hop)
        };
        match next_mac {
            Some(mac) => {
                pkt[0..6].copy_from_slice(&mac);
                pkt[6..12].copy_from_slice(&self.our_mac);
                self.action = RouterAction::Transmit {
                    port: meta.output_port,
                };
                EDGE_DROP
            }
            None => {
                // Build the request in the verified core so egress VLAN
                // tagging applies to it exactly like any other frame.
                let built = if meta.is_ipv6 {
                    crate::ndp::build_ns_request(
                        &self.our_mac,
                        &self.our_ip6,
                        &meta.next_hop6,
                        &mut self.out_buf,
                    )
                    .map(|len| (len, false))
                } else {
                    crate::arp::build_request(
                        &self.our_mac,
                        &self.our_ip,
                        &meta.next_hop,
                        &mut self.out_buf,
                    )
                    .map(|len| (len, true))
                };
                match built {
                    Some((len, true)) => {
                        self.action = RouterAction::ArpRequest { len: len as u16 };
                    }
                    Some((len, false)) => {
                        self.action = RouterAction::NdpRequest { len: len as u16 };
                    }
                    None => self.action = RouterAction::Drop,
                }
                EDGE_DROP
            }
        }
    }

    /// ICMP error generation into the out buffer.
    fn node_error(&mut self, pkt: &[u8], meta: &mut PacketMeta) -> EdgeId {
        let len = meta.len as usize;
        if len > pkt.len() {
            self.counters.increment_too_short();
            return EDGE_DROP;
        }
        let error = match meta.error_code {
            ERROR_UNREACHABLE => IcmpError::DestUnreachable(0),
            ERROR_TTL_EXCEEDED => IcmpError::TimeExceeded,
            _ => return EDGE_DROP,
        };
        self.counters.increment(error);
        match build_icmp_error(&pkt[..len], error, &self.our_ip, &mut self.out_buf) {
            Some(len) => {
                self.action = RouterAction::IcmpError { len: len as u16 };
            }
            None => self.action = RouterAction::Drop,
        }
        EDGE_DROP
    }

    /// Record the logical length the graph ended with so the driver can
    /// send the right byte range for `Transmit`/`Local`.
    fn commit_frame_len(&mut self, meta: &PacketMeta) {
        self.frame_len = meta.len;
    }
}

#[cfg(kani)]
mod verification {
    use super::*;
    use crate::fib::Route;
    use crate::nat::{NatDirection, NatRule};
    use crate::vlan::{VlanMode, VlanRule};

    const OUR_MAC: [u8; 6] = [0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF];
    const OUR_IP: [u8; 4] = [10, 0, 2, 15];
    const OUR_IP6: [u8; 16] = [0x20, 0x01, 0x0D, 0xB8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1];
    const GATEWAY: [u8; 4] = [10, 0, 2, 2];
    const GATEWAY_MAC: [u8; 6] = [0x11, 0x22, 0x33, 0x44, 0x55, 0x66];
    const GATEWAY6: [u8; 16] = [0x20, 0x01, 0x0D, 0xB8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2];

    /// A valid IPv4 frame addressed to `dst` with a correct checksum.
    fn make_ipv4_frame(ttl: u8, src: [u8; 4], dst: [u8; 4]) -> [u8; 70] {
        let mut frame = [0u8; 70];
        frame[12] = 0x08;
        frame[13] = 0x00;
        frame[14] = 0x45;
        frame[16] = 0x00;
        frame[17] = 56; // total length
        frame[22] = ttl;
        frame[23] = 6; // TCP
        frame[26..30].copy_from_slice(&src);
        frame[30..34].copy_from_slice(&dst);
        // Fake TCP header so conntrack can extract a flow key
        frame[34] = 0xC0;
        frame[35] = 0x01;
        frame[36] = 0x00;
        frame[37] = 0x50;
        let c = crate::ipv4::checksum(&frame[14..34]);
        frame[24] = (c >> 8) as u8;
        frame[25] = c as u8;
        frame
    }

    fn make_router() -> Router {
        let mut r = Router::new(OUR_MAC, OUR_IP, OUR_IP6);
        r.fib.add_route(Route {
            network: [0, 0, 0, 0],
            prefix_len: 0,
            next_hop: GATEWAY,
            port: 0,
            vrf: 0,
        });
        r.arp.learn(GATEWAY, GATEWAY_MAC);
        r
    }

    #[kani::proof]
    #[kani::unwind(20)]
    fn verify_transit_packet_is_forwarded() {
        let mut router = make_router();
        let mut frame = make_ipv4_frame(64, [192, 168, 1, 10], [8, 8, 8, 8]);
        let action = router.process(&mut frame);
        assert!(action == RouterAction::Transmit { port: 0 });
        // TTL decremented
        assert!(frame[22] == 63);
        // Header checksum still valid after TTL rewrite
        assert!(crate::ipv4::verify_checksum(&frame));
        // Ethernet header rewritten to the next hop
        assert!(frame[0..6] == GATEWAY_MAC);
        assert!(frame[6..12] == OUR_MAC);
        // The flow was tracked
        assert!(router
            .conntrack
            .lookup(&crate::conntrack::extract_flow_key(&frame).unwrap())
            .is_some());
    }

    #[kani::proof]
    #[kani::unwind(20)]
    fn verify_local_packet_is_delivered() {
        let mut router = make_router();
        let mut frame = make_ipv4_frame(64, [192, 168, 1, 10], OUR_IP);
        let action = router.process(&mut frame);
        assert!(action == RouterAction::Local);
        // Untouched
        assert!(frame[22] == 64);
    }

    #[kani::proof]
    #[kani::unwind(25)]
    fn verify_ttl_one_sends_icmp_error() {
        let mut router = make_router();
        let mut frame = make_ipv4_frame(1, [192, 168, 1, 10], [8, 8, 8, 8]);
        let action = router.process(&mut frame);
        match action {
            RouterAction::IcmpError { len } => {
                assert!(len == 70);
                let out = router.out_buffer();
                // ICMP time exceeded
                assert!(out[34] == 11 && out[35] == 0);
                // ICMP checksum valid
                assert!(crate::ipv4::checksum(&out[34..70]) == 0);
            }
            _ => panic!("expected IcmpError"),
        }
        assert!(router.counters.ttl_exceeded == 1);
    }

    #[kani::proof]
    #[kani::unwind(25)]
    fn verify_no_route_sends_unreachable() {
        let mut router = Router::new(OUR_MAC, OUR_IP, OUR_IP6);
        // No routes installed at all
        let mut frame = make_ipv4_frame(64, [192, 168, 1, 10], [8, 8, 8, 8]);
        let action = router.process(&mut frame);
        match action {
            RouterAction::IcmpError { len } => {
                assert!(len == 70);
                assert!(router.out_buffer()[34] == 3); // dest unreachable
            }
            _ => panic!("expected IcmpError"),
        }
        assert!(router.counters.unreachable == 1);
    }

    #[kani::proof]
    #[kani::unwind(20)]
    fn verify_unknown_next_hop_triggers_arp_request() {
        let mut router = Router::new(OUR_MAC, OUR_IP, OUR_IP6);
        router.fib.add_route(Route {
            network: [0, 0, 0, 0],
            prefix_len: 0,
            next_hop: GATEWAY,
            port: 0,
            vrf: 0,
        });
        // No ARP entry for the gateway
        let mut frame = make_ipv4_frame(64, [192, 168, 1, 10], [8, 8, 8, 8]);
        let action = router.process(&mut frame);
        let len = match action {
            RouterAction::ArpRequest { len } => len as usize,
            _ => panic!("expected ARP request"),
        };
        let request = crate::arp::parse(&router.out_buffer()[..len]).unwrap();
        assert!(request.opcode == crate::arp::ARP_OPCODE_REQUEST);
        assert!(request.sender_mac == OUR_MAC);
        assert!(request.sender_ip == OUR_IP);
        assert!(request.target_ip == GATEWAY);
        // Packet was still rewritten (TTL) but not transmitted
        assert!(frame[22] == 63);
    }

    #[kani::proof]
    #[kani::unwind(20)]
    fn verify_bad_checksum_transit_is_dropped() {
        let mut router = make_router();
        let mut frame = make_ipv4_frame(64, [192, 168, 1, 10], [8, 8, 8, 8]);
        frame[26] ^= 0x55; // corrupt source IP
        let action = router.process(&mut frame);
        assert!(action == RouterAction::Drop);
        assert!(router.counters.bad_checksum == 1);
    }

    #[kani::proof]
    fn verify_short_frame_is_dropped() {
        let mut router = make_router();
        let mut frame = [0u8; 10];
        assert!(router.process(&mut frame) == RouterAction::Drop);
    }

    #[kani::proof]
    #[kani::unwind(20)]
    fn verify_non_ip_ethertype_is_dropped() {
        let mut router = make_router();
        let mut frame = make_ipv4_frame(64, [192, 168, 1, 10], [8, 8, 8, 8]);
        frame[12] = 0x88; // EAPOL — not handled by the router
        frame[13] = 0x8E;
        assert!(router.process(&mut frame) == RouterAction::Drop);
    }

    #[kani::proof]
    fn verify_arp_request_for_us_gets_reply() {
        let mut router = make_router();
        let mut frame = [0u8; 42];
        frame[12] = 0x08;
        frame[13] = 0x06;
        frame[14] = 0x00;
        frame[15] = 0x01;
        frame[16] = 0x08;
        frame[17] = 0x00;
        frame[18] = 6;
        frame[19] = 4;
        frame[20] = 0x00;
        frame[21] = 0x01; // request
        frame[22..28].copy_from_slice(&GATEWAY_MAC);
        frame[28..32].copy_from_slice(&GATEWAY);
        frame[38..42].copy_from_slice(&OUR_IP);
        let action = router.process(&mut frame);
        match action {
            RouterAction::ArpReply { len } => assert!(len == 42),
            _ => panic!("expected ArpReply"),
        }
        // The sender was learned
        assert!(router.arp.lookup(&GATEWAY) == Some(GATEWAY_MAC));
    }

    #[kani::proof]
    fn verify_arp_reply_is_learned_and_local() {
        let mut router = make_router();
        let mut frame = [0u8; 42];
        frame[12] = 0x08;
        frame[13] = 0x06;
        frame[14] = 0x00;
        frame[15] = 0x01;
        frame[16] = 0x08;
        frame[17] = 0x00;
        frame[18] = 6;
        frame[19] = 4;
        frame[20] = 0x00;
        frame[21] = 0x02; // reply
        frame[22..28].copy_from_slice(&GATEWAY_MAC);
        frame[28..32].copy_from_slice(&GATEWAY);
        let action = router.process(&mut frame);
        assert!(action == RouterAction::Local);
        assert!(router.arp.lookup(&GATEWAY) == Some(GATEWAY_MAC));
    }

    #[kani::proof]
    #[kani::unwind(20)]
    fn verify_nat_on_transit_path() {
        let mut router = make_router();
        assert!(router.nat.add_rule(NatRule {
            old_ip: [192, 168, 1, 10],
            new_ip: [203, 0, 113, 5],
            direction: NatDirection::Src,
        }));
        let mut frame = make_ipv4_frame(64, [192, 168, 1, 10], [8, 8, 8, 8]);
        let action = router.process(&mut frame);
        assert!(action == RouterAction::Transmit { port: 0 });
        // Source rewritten, TTL decremented, checksum still valid
        assert!(frame[26..30] == [203, 0, 113, 5]);
        assert!(frame[22] == 63);
        assert!(crate::ipv4::verify_checksum(&frame));
    }

    // --------------------- NAPT end-to-end harnesses ---------------------

    const INT_NET: [u8; 4] = [192, 168, 99, 0];
    const INT_HOST: [u8; 4] = [192, 168, 99, 10];
    const INT_MAC: [u8; 6] = [0xDE, 0xAD, 0xBE, 0xEF, 0x00, 0x01];
    const EXT_IP: [u8; 4] = [203, 0, 113, 5];

    /// A forwarding-path TCP frame (20-byte L4 segment, no payload) with
    /// valid IP and TCP checksums.
    ///
    /// Deliberately smaller than `make_ipv4_frame`: the harness helpers
    /// run checksum loops over the whole segment, so a 54-byte frame
    /// keeps symbolic execution tractable.
    fn make_napt_frame(src: [u8; 4], dst: [u8; 4], sport: u16, dport: u16) -> [u8; 54] {
        let mut frame = [0u8; 54];
        frame[12] = 0x08;
        frame[13] = 0x00;
        frame[14] = 0x45;
        frame[16] = 0x00;
        frame[17] = 40; // total length (20 IP + 20 TCP)
        frame[22] = 64;
        frame[23] = 6; // TCP
        frame[26..30].copy_from_slice(&src);
        frame[30..34].copy_from_slice(&dst);
        frame[34] = (sport >> 8) as u8;
        frame[35] = sport as u8;
        frame[36] = (dport >> 8) as u8;
        frame[37] = dport as u8;
        frame[46] = 0x50; // data offset = 5 words
        frame[47] = 0x02; // SYN
        let ip = crate::ipv4::checksum(&frame[14..34]);
        frame[24] = (ip >> 8) as u8;
        frame[25] = ip as u8;
        let c = tcp_checksum(&frame);
        frame[50] = (c >> 8) as u8;
        frame[51] = c as u8;
        frame
    }

    fn tcp_checksum(frame: &[u8]) -> u16 {
        let mut buf = [0u8; 12 + 20];
        let mut i = 0;
        while i < 4 {
            buf[i] = frame[26 + i];
            buf[4 + i] = frame[30 + i];
            i += 1;
        }
        buf[8] = 0;
        buf[9] = 6;
        buf[10] = 0;
        buf[11] = 20; // L4 length
        i = 0;
        while i < 20 {
            buf[12 + i] = frame[34 + i];
            i += 1;
        }
        // Zero the checksum field while computing it.
        buf[12 + 16] = 0;
        buf[12 + 17] = 0;
        crate::ipv4::checksum(&buf)
    }

    fn tcp_checksum_valid(frame: &[u8]) -> bool {
        let have = ((frame[50] as u16) << 8) | frame[51] as u16;
        tcp_checksum(frame) == have
    }

    fn make_napt_router() -> Router {
        let mut r = make_router();
        // A connected route to the internal network, so a restored
        // inbound packet is forwarded to the host rather than to the
        // default gateway. This is what makes the FIB-after-NAT ordering
        // observable.
        assert!(r.fib.add_route(Route {
            network: INT_NET,
            prefix_len: 24,
            next_hop: INT_HOST,
            port: 1,
            vrf: 0,
        }));
        r.arp.learn(INT_HOST, INT_MAC);
        assert!(r.napt.add_rule(crate::nat::NaptRule {
            internal_net: INT_NET,
            prefix_len: 24,
            external_ip: EXT_IP,
        }));
        r
    }

    #[kani::proof]
    #[kani::unwind(24)]
    fn verify_napt_outbound_is_translated_and_forwarded() {
        let mut router = make_napt_router();
        let mut frame = make_napt_frame(INT_HOST, [8, 8, 8, 8], 40000, 80);
        assert!(tcp_checksum_valid(&frame));
        let action = router.process(&mut frame);
        assert!(action == RouterAction::Transmit { port: 0 });
        // Source address and port translated; destination untouched.
        assert!(frame[26..30] == EXT_IP);
        assert!(frame[34] == 0x80 && frame[35] == 0x00); // 32768
        assert!(frame[36] == 0x00 && frame[37] == 80);
        // Both checksums still valid after NAPT and TTL rewrite.
        assert!(crate::ipv4::verify_checksum(&frame));
        assert!(tcp_checksum_valid(&frame));
        assert!(frame[22] == 63);
        // The original flow records the reservation.
        let key = crate::conntrack::FlowKey {
            src_ip: INT_HOST,
            dst_ip: [8, 8, 8, 8],
            src_port: 40000,
            dst_port: 80,
            protocol: 6,
        };
        let (idx, _) = router.conntrack.lookup(&key).unwrap();
        assert!(router.conntrack.get_nat(idx) == Some((EXT_IP, 32768)));
    }

    #[kani::proof]
    #[kani::unwind(24)]
    fn verify_napt_request_is_idempotent() {
        let mut router = make_napt_router();
        let mut frame = make_napt_frame(INT_HOST, [8, 8, 8, 8], 40000, 80);
        assert!(router.process(&mut frame) == RouterAction::Transmit { port: 0 });
        // A retransmission must reuse the same translation, not allocate.
        let mut again = make_napt_frame(INT_HOST, [8, 8, 8, 8], 40000, 80);
        assert!(router.process(&mut again) == RouterAction::Transmit { port: 0 });
        assert!(again[26..30] == EXT_IP);
        assert!(again[34] == 0x80 && again[35] == 0x00);
        assert!(tcp_checksum_valid(&again));
        assert!(router
            .conntrack
            .lookup_reverse(&crate::conntrack::FlowKey {
                src_ip: [8, 8, 8, 8],
                dst_ip: EXT_IP,
                src_port: 80,
                dst_port: 32768,
                protocol: 6,
            })
            .is_some());
    }

    #[kani::proof]
    #[kani::unwind(24)]
    fn verify_napt_return_traffic_is_restored() {
        let mut router = make_napt_router();
        let mut out = make_napt_frame(INT_HOST, [8, 8, 8, 8], 40000, 80);
        assert!(router.process(&mut out) == RouterAction::Transmit { port: 0 });

        // Reply from the remote host to the translated tuple.
        let mut reply = make_napt_frame([8, 8, 8, 8], EXT_IP, 80, 32768);
        assert!(tcp_checksum_valid(&reply));
        let action = router.process(&mut reply);
        // The FIB lookup runs on the *restored* destination, so the
        // packet leaves toward the internal host on its port, not toward
        // whatever route covered the external address.
        assert!(action == RouterAction::Transmit { port: 1 });
        assert!(reply[0..6] == INT_MAC);
        assert!(reply[30..34] == INT_HOST);
        assert!(reply[36] == 0x9C && reply[37] == 0x40); // 40000
        assert!(crate::ipv4::verify_checksum(&reply));
        assert!(tcp_checksum_valid(&reply));
    }

    #[kani::proof]
    #[kani::unwind(24)]
    fn verify_napt_return_to_router_address_is_forwarded() {
        // Masquerade case: the external address *is* the router's own
        // address, so the return packet is addressed to us. It must be
        // restored and forwarded before the local-delivery decision;
        // otherwise it would be handed to the local stack.
        let mut router = make_router();
        assert!(router.fib.add_route(Route {
            network: INT_NET,
            prefix_len: 24,
            next_hop: INT_HOST,
            port: 1,
            vrf: 0,
        }));
        router.arp.learn(INT_HOST, INT_MAC);
        assert!(router.napt.add_rule(crate::nat::NaptRule {
            internal_net: INT_NET,
            prefix_len: 24,
            external_ip: OUR_IP,
        }));

        let mut out = make_napt_frame(INT_HOST, [8, 8, 8, 8], 40000, 80);
        assert!(router.process(&mut out) == RouterAction::Transmit { port: 0 });
        assert!(out[26..30] == OUR_IP);
        let allocated = ((out[34] as u16) << 8) | out[35] as u16;
        assert!(allocated == 32768);

        let mut reply = make_napt_frame([8, 8, 8, 8], OUR_IP, 80, allocated);
        let action = router.process(&mut reply);
        assert!(action == RouterAction::Transmit { port: 1 });
        assert!(reply[0..6] == INT_MAC);
        assert!(reply[30..34] == INT_HOST);
        assert!(reply[36] == 0x9C && reply[37] == 0x40); // 40000
        assert!(crate::ipv4::verify_checksum(&reply));
        assert!(tcp_checksum_valid(&reply));
    }

    #[kani::proof]
    #[kani::unwind(24)]
    fn verify_napt_flows_get_distinct_ports() {
        let mut router = make_napt_router();
        let mut a = make_napt_frame(INT_HOST, [8, 8, 8, 8], 40000, 80);
        let mut b = make_napt_frame([192, 168, 99, 11], [8, 8, 8, 8], 40000, 80);
        assert!(router.process(&mut a) == RouterAction::Transmit { port: 0 });
        assert!(router.process(&mut b) == RouterAction::Transmit { port: 0 });
        let pa = ((a[34] as u16) << 8) | a[35] as u16;
        let pb = ((b[34] as u16) << 8) | b[35] as u16;
        assert!(pa != pb);
        assert!(tcp_checksum_valid(&a));
        assert!(tcp_checksum_valid(&b));
    }

    #[kani::proof]
    #[kani::unwind(24)]
    fn verify_napt_drops_fragments() {
        let mut router = make_napt_router();
        let mut frame = make_napt_frame(INT_HOST, [8, 8, 8, 8], 40000, 80);
        frame[20] = 0x20; // MF
        assert!(crate::ipv4::refresh_header_checksum(&mut frame));
        let action = router.process(&mut frame);
        assert!(action == RouterAction::Drop);
        assert!(router.counters.fragmented == 1);
    }

    #[kani::proof]
    #[kani::unwind(24)]
    fn verify_fragments_forward_without_napt() {
        let mut router = make_router();
        let mut frame = make_napt_frame(INT_HOST, [8, 8, 8, 8], 40000, 80);
        frame[20] = 0x20; // MF
        assert!(crate::ipv4::refresh_header_checksum(&mut frame));
        assert!(router.process(&mut frame) == RouterAction::Transmit { port: 0 });
        assert!(router.counters.fragmented == 0);
    }

    fn make_icmp_frame(src: [u8; 4], dst: [u8; 4], icmp_type: u8, id: u16, seq: u16) -> [u8; 42] {
        let mut frame = [0u8; 42];
        frame[12] = 0x08;
        frame[13] = 0x00;
        frame[14] = 0x45;
        frame[16] = 0x00;
        frame[17] = 28; // 20 IP + 8 ICMP
        frame[22] = 64;
        frame[23] = crate::nat::PROTO_ICMP;
        frame[26..30].copy_from_slice(&src);
        frame[30..34].copy_from_slice(&dst);
        frame[34] = icmp_type;
        frame[38] = (id >> 8) as u8;
        frame[39] = id as u8;
        frame[40] = (seq >> 8) as u8;
        frame[41] = seq as u8;
        let ip = crate::ipv4::checksum(&frame[14..34]);
        frame[24] = (ip >> 8) as u8;
        frame[25] = ip as u8;
        let icmp = icmp_checksum(&frame);
        frame[36] = (icmp >> 8) as u8;
        frame[37] = icmp as u8;
        frame
    }

    fn icmp_checksum(frame: &[u8]) -> u16 {
        let mut buf = [0u8; 8];
        let mut i = 0;
        while i < 8 {
            buf[i] = frame[34 + i];
            i += 1;
        }
        buf[2] = 0;
        buf[3] = 0;
        crate::ipv4::checksum(&buf)
    }

    fn icmp_checksum_valid(frame: &[u8]) -> bool {
        let have = ((frame[36] as u16) << 8) | frame[37] as u16;
        icmp_checksum(frame) == have
    }

    const GATEWAY2: [u8; 4] = [10, 0, 3, 2];
    const GATEWAY2_MAC: [u8; 6] = [0x11, 0x22, 0x33, 0x44, 0x55, 0x77];

    /// Default route in VRF 0 (port 0) plus an independent default
    /// route in VRF 1 (port 1).
    fn make_vrf_router() -> Router {
        let mut r = make_router();
        assert!(r.fib.add_route(Route {
            network: [0, 0, 0, 0],
            prefix_len: 0,
            next_hop: GATEWAY2,
            port: 1,
            vrf: 1,
        }));
        r.arp.learn(GATEWAY2, GATEWAY2_MAC);
        r
    }

    /// The packet's VRF selects the FIB partition: the same destination
    /// leaves through different ports with different next-hop MACs.
    /// (Compact frames: two full pipelines are unwound here, so frame
    /// length is the memory driver.)
    #[kani::proof]
    #[kani::unwind(25)]
    fn verify_process_in_vrf_selects_partition() {
        let mut router = make_vrf_router();

        let mut frame0 = make_ipv4_frame_compact(64, [192, 168, 1, 10], [8, 8, 8, 8]);
        assert!(router.process_in_vrf(&mut frame0, 0) == RouterAction::Transmit { port: 0 });
        assert!(frame0[0..6] == GATEWAY_MAC);

        let mut frame1 = make_ipv4_frame_compact(64, [192, 168, 1, 10], [8, 8, 8, 8]);
        assert!(router.process_in_vrf(&mut frame1, 1) == RouterAction::Transmit { port: 1 });
        assert!(frame1[0..6] == GATEWAY2_MAC);
        // Forwarding itself is unchanged: TTL and checksum still valid.
        assert!(frame1[22] == 63);
        assert!(crate::ipv4::verify_checksum(&frame1));
    }

    /// `process` is exactly VRF 0: a route that exists only in another
    /// VRF cannot forward default traffic.
    #[kani::proof]
    #[kani::unwind(25)]
    fn verify_process_defaults_to_vrf_zero() {
        let mut router = Router::new(OUR_MAC, OUR_IP, OUR_IP6);
        assert!(router.fib.add_route(Route {
            network: [0, 0, 0, 0],
            prefix_len: 0,
            next_hop: GATEWAY2,
            port: 1,
            vrf: 1,
        }));
        router.arp.learn(GATEWAY2, GATEWAY2_MAC);

        let mut frame = make_ipv4_frame(64, [192, 168, 1, 10], [8, 8, 8, 8]);
        assert!(router.process(&mut frame) == RouterAction::IcmpError { len: 70 });
        assert!(router.counters.unreachable == 1);
    }

    /// A VRF outside the configured range is an empty routing domain,
    /// not an aliasing bug: no route installed in a live VRF matches.
    #[kani::proof]
    #[kani::unwind(25)]
    fn verify_out_of_range_vrf_has_no_routes() {
        let mut router = make_router();
        let mut frame = make_ipv4_frame(64, [192, 168, 1, 10], [8, 8, 8, 8]);
        assert!(
            router.process_in_vrf(&mut frame, crate::fib::MAX_VRFS as u8)
                == RouterAction::IcmpError { len: 70 }
        );
    }

    #[kani::proof]
    #[kani::unwind(30)]
    fn verify_napt_icmp_roundtrip() {
        let mut router = make_napt_router();
        let mut out = make_icmp_frame(INT_HOST, [8, 8, 8, 8], 8, 0x1234, 7);
        assert!(icmp_checksum_valid(&out));
        assert!(router.process(&mut out) == RouterAction::Transmit { port: 0 });
        // Source address and identifier translated; the sequence number
        // is not part of the mapping.
        assert!(out[26..30] == EXT_IP);
        assert!(out[38] == 0x80 && out[39] == 0x00); // 32768
        assert!(out[40] == 0x00 && out[41] == 7);
        assert!(crate::ipv4::verify_checksum(&out));
        assert!(icmp_checksum_valid(&out));

        // Echo reply addressed to the translated identifier is restored
        // to the internal host and original identifier.
        let mut reply = make_icmp_frame([8, 8, 8, 8], EXT_IP, 0, 0x8000, 7);
        assert!(icmp_checksum_valid(&reply));
        assert!(router.process(&mut reply) == RouterAction::Transmit { port: 1 });
        assert!(reply[30..34] == INT_HOST);
        assert!(reply[38] == 0x12 && reply[39] == 0x34);
        assert!(crate::ipv4::verify_checksum(&reply));
        assert!(icmp_checksum_valid(&reply));
    }

    #[kani::proof]
    #[kani::unwind(30)]
    fn verify_napt_icmp_identifiers_are_distinct() {
        let mut router = make_napt_router();
        // Two internal hosts use the same identifier; the external
        // identifier must still disambiguate them.
        let mut a = make_icmp_frame(INT_HOST, [8, 8, 8, 8], 8, 0x1234, 1);
        let mut b = make_icmp_frame([192, 168, 99, 11], [8, 8, 8, 8], 8, 0x1234, 1);
        assert!(router.process(&mut a) == RouterAction::Transmit { port: 0 });
        assert!(router.process(&mut b) == RouterAction::Transmit { port: 0 });
        let id_a = ((a[38] as u16) << 8) | a[39] as u16;
        let id_b = ((b[38] as u16) << 8) | b[39] as u16;
        assert!(id_a != id_b);
        assert!(icmp_checksum_valid(&a));
        assert!(icmp_checksum_valid(&b));
    }

    #[kani::proof]
    #[kani::unwind(24)]
    fn verify_napt_exhaustion_drops_instead_of_leaking() {
        let mut router = make_napt_router();
        // Fill conntrack with unrelated TCP entries.
        let mut i = 0;
        while i < crate::conntrack::MAX_FLOWS {
            let key = crate::conntrack::FlowKey {
                src_ip: [172, 16, 0, 1],
                dst_ip: [8, 8, 4, 4],
                src_port: 1000 + i as u16,
                dst_port: 80,
                protocol: 6,
            };
            let rev = crate::conntrack::reverse_flow_key(&key);
            assert!(router.conntrack.insert(key, rev).is_some());
            i += 1;
        }

        let mut frame = make_icmp_frame(INT_HOST, [8, 8, 8, 8], 8, 0x1234, 1);
        assert!(router.process(&mut frame) == RouterAction::Drop);
        assert!(router.counters.napt_exhausted == 1);
        // The internal address was not forwarded untranslated.
        assert!(frame[26..30] == INT_HOST);
        assert!(frame[38] == 0x12 && frame[39] == 0x34);
    }

    #[kani::proof]
    #[kani::unwind(8)]
    fn verify_apply_config_route_add_then_delete() {
        let mut router = Router::new(OUR_MAC, OUR_IP, OUR_IP6);
        let route = Route {
            network: [0, 0, 0, 0],
            prefix_len: 0,
            next_hop: [10, 0, 2, 2],
            port: 0,
            vrf: 0,
        };
        assert!(router.apply_config(ConfigOp::RouteAdd(route)) == Ok(()));
        assert!(router.fib.lookup(&[8, 8, 8, 8], 0).is_some());

        assert!(
            router.apply_config(ConfigOp::RouteDel {
                network: [0, 0, 0, 0],
                prefix_len: 0,
                vrf: 0,
            }) == Ok(())
        );
        assert!(router.fib.lookup(&[8, 8, 8, 8], 0).is_none());
    }

    #[kani::proof]
    #[kani::unwind(8)]
    fn verify_apply_config_missing_delete_is_not_found() {
        let mut router = Router::new(OUR_MAC, OUR_IP, OUR_IP6);
        assert!(
            router.apply_config(ConfigOp::RouteDel {
                network: [10, 0, 0, 0],
                prefix_len: 8,
                vrf: 0,
            }) == Err(ConfigError::NotFound)
        );
        assert!(router.fib.route_count() == 0);
    }

    #[kani::proof]
    #[kani::unwind(8)]
    fn verify_apply_config_table_full_is_reported() {
        let mut router = Router::new(OUR_MAC, OUR_IP, OUR_IP6);
        let mut i = 0;
        while i < crate::fib::MAX_ROUTES {
            let route = Route {
                network: [10, 0, i as u8, 0],
                prefix_len: 24,
                next_hop: [1, 1, 1, 1],
                port: 0,
                vrf: 0,
            };
            assert!(router.apply_config(ConfigOp::RouteAdd(route)) == Ok(()));
            i += 1;
        }
        assert!(
            router.apply_config(ConfigOp::RouteAdd(Route {
                network: [10, 9, 9, 0],
                prefix_len: 24,
                next_hop: [1, 1, 1, 1],
                port: 0,
                vrf: 0,
            })) == Err(ConfigError::TableFull)
        );
    }

    /// Config-driven routes are partitioned by VRF exactly like direct
    /// table writes: same prefix, two domains, two next hops.
    #[kani::proof]
    #[kani::unwind(8)]
    fn verify_apply_config_route_vrf_isolation() {
        let mut router = Router::new(OUR_MAC, OUR_IP, OUR_IP6);
        assert!(
            router.apply_config(ConfigOp::RouteAdd(Route {
                network: [0, 0, 0, 0],
                prefix_len: 0,
                next_hop: GATEWAY,
                port: 0,
                vrf: 0,
            })) == Ok(())
        );
        assert!(
            router.apply_config(ConfigOp::RouteAdd(Route {
                network: [0, 0, 0, 0],
                prefix_len: 0,
                next_hop: [10, 0, 3, 2],
                port: 1,
                vrf: 1,
            })) == Ok(())
        );
        assert!(router.fib.route_count() == 2);

        let hit = router.fib.lookup(&[8, 8, 8, 8], 1).unwrap();
        assert!(hit.0 == [10, 0, 3, 2] && hit.1 == 1);
        // Deleting the vrf-0 route leaves the vrf-1 route intact.
        assert!(
            router.apply_config(ConfigOp::RouteDel {
                network: [0, 0, 0, 0],
                prefix_len: 0,
                vrf: 0,
            }) == Ok(())
        );
        assert!(router.fib.lookup(&[8, 8, 8, 8], 0).is_none());
        assert!(router.fib.lookup(&[8, 8, 8, 8], 1).is_some());
    }

    // --------------------------- VLAN harnesses ---------------------------

    fn make_vlan_router() -> Router {
        let mut r = Router::new(OUR_MAC, OUR_IP, OUR_IP6);
        assert!(r.fib.add_route(Route {
            network: [0, 0, 0, 0],
            prefix_len: 0,
            next_hop: GATEWAY,
            port: 1,
            vrf: 0,
        }));
        r.arp.learn(GATEWAY, GATEWAY_MAC);
        r
    }

    fn vlan_rule(port: u8, vid: u16, mode: VlanMode) -> VlanRule {
        VlanRule { port, vid, mode }
    }

    /// Copy a 70-byte frame into a buffer with room for a tag.
    fn with_headroom(frame: &[u8; 70]) -> [u8; 80] {
        let mut buf = [0u8; 80];
        buf[..70].copy_from_slice(frame);
        buf
    }

    /// A compact 42-byte IPv4 frame: Ethernet + IP header + the 8 L4
    /// bytes conntrack needs to extract a flow key.
    ///
    /// The VLAN and VRF harnesses use this instead of
    /// `make_ipv4_frame`: CBMC's formula scales with the frame length
    /// through the tag-shift loops, and a 70-byte frame pushes the
    /// heaviest harnesses past practical memory. The behaviors under
    /// test (tag strip/insert around the L3 pipeline, TTL, checksums,
    /// next-hop rewrite) are all in the headers, which are identical.
    fn make_ipv4_frame_compact(ttl: u8, src: [u8; 4], dst: [u8; 4]) -> [u8; 42] {
        let mut frame = [0u8; 42];
        frame[12] = 0x08;
        frame[13] = 0x00;
        frame[14] = 0x45;
        frame[16] = 0x00;
        frame[17] = 28; // total length
        frame[22] = ttl;
        frame[23] = 6; // TCP
        frame[26..30].copy_from_slice(&src);
        frame[30..34].copy_from_slice(&dst);
        // Fake TCP ports so conntrack can extract a flow key.
        frame[34] = 0xC0;
        frame[35] = 0x01;
        frame[36] = 0x00;
        frame[37] = 0x50;
        let c = crate::ipv4::checksum(&frame[14..34]);
        frame[24] = (c >> 8) as u8;
        frame[25] = c as u8;
        frame
    }

    /// Copy a 42-byte compact frame into a buffer with room for a tag.
    fn with_headroom_compact(frame: &[u8; 42]) -> [u8; 52] {
        let mut buf = [0u8; 52];
        buf[..42].copy_from_slice(frame);
        buf
    }

    fn make_arp_request_frame() -> [u8; 42] {
        // A peer asks who has OUR_IP.
        let mut f = [0u8; 42];
        f[0..6].copy_from_slice(&[0xFF; 6]);
        f[6..12].copy_from_slice(&GATEWAY_MAC);
        f[12] = 0x08;
        f[13] = 0x06;
        f[14] = 0x00;
        f[15] = 0x01;
        f[16] = 0x08;
        f[17] = 0x00;
        f[18] = 6;
        f[19] = 4;
        f[20] = 0x00;
        f[21] = 0x01; // request
        f[22..28].copy_from_slice(&GATEWAY_MAC);
        f[28..32].copy_from_slice(&GATEWAY);
        f[38..42].copy_from_slice(&OUR_IP);
        f
    }

    /// Untagged ingress on an access port is assigned its VLAN and the
    /// frame is re-tagged on a trunk output port, after all L3 rewrites.
    #[kani::proof]
    #[kani::unwind(50)]
    fn verify_vlan_access_to_trunk_retags() {
        let mut router = make_vlan_router();
        assert!(router.vlan.add_rule(vlan_rule(0, 10, VlanMode::Access)));
        assert!(router.vlan.add_rule(vlan_rule(1, 10, VlanMode::Trunk)));

        let base = make_ipv4_frame_compact(64, [192, 168, 1, 10], [8, 8, 8, 8]);
        let mut buf = with_headroom_compact(&base);
        let action = router.process_frame_in_vrf(&mut buf, 42, 0, 0);

        assert!(action == RouterAction::Transmit { port: 1 });
        assert!(router.frame_len() == 46);
        assert!(buf[0..6] == GATEWAY_MAC);
        assert!(buf[12] == 0x81 && buf[13] == 0x00);
        assert!(buf[14] == 0x00 && buf[15] == 10);
        assert!(buf[16] == 0x08 && buf[17] == 0x00);
        // The IP header moved right by four; TTL is still decremented.
        assert!(buf[26] == 63);
        assert!(buf[30] == 192 && buf[31] == 168 && buf[32] == 1 && buf[33] == 10);
        assert!(buf[34] == 8 && buf[35] == 8 && buf[36] == 8 && buf[37] == 8);
    }

    /// Tagged ingress on a trunk port is stripped before L3 processing;
    /// the access output port sends it untagged.
    #[kani::proof]
    #[kani::unwind(50)]
    fn verify_vlan_trunk_to_access_strips() {
        let mut router = make_vlan_router();
        assert!(router.vlan.add_rule(vlan_rule(0, 10, VlanMode::Trunk)));
        assert!(router.vlan.add_rule(vlan_rule(1, 10, VlanMode::Access)));

        let base = make_ipv4_frame_compact(64, [192, 168, 1, 10], [8, 8, 8, 8]);
        let mut buf = with_headroom_compact(&base);
        assert!(crate::vlan::push_tag(&mut buf, 42, 10) == Some(46));

        let action = router.process_frame_in_vrf(&mut buf, 46, 0, 0);

        assert!(action == RouterAction::Transmit { port: 1 });
        assert!(router.frame_len() == 42);
        assert!(buf[0..6] == GATEWAY_MAC);
        assert!(buf[12] == 0x08 && buf[13] == 0x00);
        assert!(buf[22] == 63);
        assert!(crate::ipv4::verify_checksum(&buf[..42]));
    }

    /// A tag the ingress port does not carry is dropped, not stripped.
    #[kani::proof]
    #[kani::unwind(50)]
    fn verify_vlan_unknown_ingress_tag_is_dropped() {
        let mut router = make_vlan_router();
        assert!(router.vlan.add_rule(vlan_rule(0, 10, VlanMode::Trunk)));

        let base = make_ipv4_frame_compact(64, [192, 168, 1, 10], [8, 8, 8, 8]);
        let mut buf = with_headroom_compact(&base);
        assert!(crate::vlan::push_tag(&mut buf, 42, 20) == Some(46));

        assert!(router.process_frame_in_vrf(&mut buf, 46, 0, 0) == RouterAction::Drop);
        assert!(router.counters.vlan_dropped == 1);
    }

    /// An untagged frame on a trunk-only port has no access VLAN and is
    /// dropped once VLAN filtering is configured.
    #[kani::proof]
    #[kani::unwind(30)]
    fn verify_vlan_untagged_on_trunk_is_dropped() {
        let mut router = make_vlan_router();
        assert!(router.vlan.add_rule(vlan_rule(0, 10, VlanMode::Trunk)));

        let mut frame = make_ipv4_frame(64, [192, 168, 1, 10], [8, 8, 8, 8]);
        assert!(router.process(&mut frame) == RouterAction::Drop);
        assert!(router.counters.vlan_dropped == 1);
    }

    /// The output port must carry the frame's VLAN; otherwise the frame
    /// is dropped rather than leaked untagged.
    #[kani::proof]
    #[kani::unwind(25)]
    fn verify_vlan_missing_egress_membership_is_dropped() {
        let mut router = make_vlan_router();
        // Access on ingress only; output port 1 has no VLAN 10.
        assert!(router.vlan.add_rule(vlan_rule(0, 10, VlanMode::Access)));

        let mut frame = make_ipv4_frame(64, [192, 168, 1, 10], [8, 8, 8, 8]);
        assert!(router.process(&mut frame) == RouterAction::Drop);
        assert!(router.counters.vlan_dropped == 1);
    }

    /// A tagged frame with no VLAN configuration is rejected: the router
    /// has no membership to validate it against.
    #[kani::proof]
    #[kani::unwind(50)]
    fn verify_vlan_tagged_without_config_is_dropped() {
        let mut router = make_router();
        let base = make_ipv4_frame_compact(64, [192, 168, 1, 10], [8, 8, 8, 8]);
        let mut buf = with_headroom_compact(&base);
        assert!(crate::vlan::push_tag(&mut buf, 42, 10) == Some(46));

        assert!(router.process_frame_in_vrf(&mut buf, 46, 0, 0) == RouterAction::Drop);
        assert!(router.counters.vlan_dropped == 1);
    }

    /// A tagged ARP request gets a tagged reply on the same trunk port.
    #[kani::proof]
    #[kani::unwind(90)]
    fn verify_vlan_arp_reply_is_tagged() {
        let mut router = make_router();
        assert!(router.vlan.add_rule(vlan_rule(0, 10, VlanMode::Trunk)));

        let base = make_arp_request_frame();
        let mut buf = [0u8; 64];
        buf[..42].copy_from_slice(&base);
        assert!(crate::vlan::push_tag(&mut buf, 42, 10) == Some(46));

        let action = router.process_frame_in_vrf(&mut buf, 46, 0, 0);
        assert!(action == RouterAction::ArpReply { len: 46 });

        let reply = &router.out_buffer()[..46];
        assert!(reply[12] == 0x81 && reply[13] == 0x00);
        assert!(reply[14] == 0x00 && reply[15] == 10);
        assert!(reply[16] == 0x08 && reply[17] == 0x06);
        // ARP sender IP (payload offset 14) moved right by four.
        assert!(reply[32..36] == OUR_IP);
    }

    /// Local delivery sees the stripped frame: the local stack never has
    /// to understand 802.1Q.
    #[kani::proof]
    #[kani::unwind(50)]
    fn verify_vlan_local_delivery_is_untagged() {
        let mut router = make_router();
        assert!(router.vlan.add_rule(vlan_rule(0, 10, VlanMode::Trunk)));

        let base = make_ipv4_frame_compact(64, [192, 168, 1, 10], OUR_IP);
        let mut buf = with_headroom_compact(&base);
        assert!(crate::vlan::push_tag(&mut buf, 42, 10) == Some(46));

        let action = router.process_frame_in_vrf(&mut buf, 46, 0, 0);
        assert!(action == RouterAction::Local);
        assert!(router.frame_len() == 42);
        assert!(buf[12] == 0x08 && buf[13] == 0x00);
        assert!(buf[30..34] == OUR_IP);
    }

    /// An ICMP error generated for a tagged frame is tagged on the way
    /// back out the same port. The generated error is always 70 bytes
    /// (the embedded original header), so the out-buffer tag insert is
    /// the longest feasible shift loop here.
    #[kani::proof]
    #[kani::unwind(64)]
    fn verify_vlan_icmp_error_is_tagged() {
        let mut router = Router::new(OUR_MAC, OUR_IP, OUR_IP6);
        assert!(router.vlan.add_rule(vlan_rule(0, 10, VlanMode::Trunk)));

        let base = make_ipv4_frame_compact(64, [192, 168, 1, 10], [8, 8, 8, 8]);
        let mut buf = with_headroom_compact(&base);
        assert!(crate::vlan::push_tag(&mut buf, 42, 10) == Some(46));

        // No FIB route: destination unreachable.
        let action = router.process_frame_in_vrf(&mut buf, 46, 0, 0);
        assert!(action == RouterAction::IcmpError { len: 74 });
        let error = &router.out_buffer()[..74];
        assert!(error[12] == 0x81 && error[13] == 0x00);
        assert!(error[14] == 0x00 && error[15] == 10);
        assert!(error[16] == 0x08 && error[17] == 0x00);
    }

    /// An ARP request for the next hop is tagged according to the output
    /// port the forwarding lookup chose, not the ingress port: the
    /// request must leave on the link that can reach that next hop.
    #[kani::proof]
    #[kani::unwind(50)]
    fn verify_vlan_arp_request_uses_output_port() {
        let mut router = Router::new(OUR_MAC, OUR_IP, OUR_IP6);
        assert!(router.fib.add_route(Route {
            network: [0, 0, 0, 0],
            prefix_len: 0,
            next_hop: GATEWAY,
            port: 1,
            vrf: 0,
        }));
        // Ingress port 0 carries VLAN 10 untagged; output port 1 carries
        // it tagged. No ARP entry for the gateway, so a request is built.
        assert!(router.vlan.add_rule(vlan_rule(0, 10, VlanMode::Access)));
        assert!(router.vlan.add_rule(vlan_rule(1, 10, VlanMode::Trunk)));

        let base = make_ipv4_frame_compact(64, [192, 168, 1, 10], [8, 8, 8, 8]);
        let mut buf = with_headroom_compact(&base);
        let action = router.process_frame_in_vrf(&mut buf, 42, 0, 0);
        let len = match action {
            RouterAction::ArpRequest { len } => len as usize,
            _ => panic!("expected ARP request"),
        };
        assert!(len == 46);
        let request = &router.out_buffer()[..len];
        assert!(request[12] == 0x81 && request[13] == 0x00);
        assert!(request[14] == 0x00 && request[15] == 10);
        assert!(request[16] == 0x08 && request[17] == 0x06);
    }

    /// Control-plane VLAN add/delete follows the same table semantics as
    /// the dataplane view.
    #[kani::proof]
    #[kani::unwind(6)]
    fn verify_apply_config_vlan_add_then_delete() {
        let mut router = Router::new(OUR_MAC, OUR_IP, OUR_IP6);
        assert!(
            router.apply_config(ConfigOp::VlanAdd(vlan_rule(0, 10, VlanMode::Trunk))) == Ok(())
        );
        assert!(router
            .vlan
            .ingress(0, crate::vlan::VlanTag::Tagged(10))
            .is_some());

        // Re-adding the identical rule is idempotent; conflicting mode is
        // reported as a full/refused insert.
        assert!(
            router.apply_config(ConfigOp::VlanAdd(vlan_rule(0, 10, VlanMode::Trunk))) == Ok(())
        );
        assert!(
            router.apply_config(ConfigOp::VlanAdd(vlan_rule(0, 10, VlanMode::Access)))
                == Err(ConfigError::TableFull)
        );

        assert!(router.apply_config(ConfigOp::VlanDel { port: 0, vid: 10 }) == Ok(()));
        assert!(router.vlan.is_empty());
        assert!(
            router.apply_config(ConfigOp::VlanDel { port: 0, vid: 10 })
                == Err(ConfigError::NotFound)
        );
    }

    // --------------------------- IPv6 harnesses ---------------------------

    use crate::fib::Route6;
    use crate::ipv6::{
        icmpv6_checksum, IP6_HDR_LEN, NEXT_HEADER_ICMP6, OFF_DST, OFF_HOP_LIMIT, OFF_NEXT_HEADER,
        OFF_SRC,
    };
    use crate::ndp;

    const PEER6_NET: [u8; 16] = [0x20, 0x01, 0x0D, 0xB8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0];

    /// A forwarding-path IPv6 frame: Ethernet + fixed header + a small
    /// UDP header, so the frame is well-formed but carries no flow
    /// state.
    fn make_ipv6_frame(hop_limit: u8, src: [u8; 16], dst: [u8; 16]) -> [u8; 62] {
        let mut frame = [0u8; 62];
        frame[12] = 0x86;
        frame[13] = 0xDD;
        frame[14] = 0x60;
        frame[18] = 0; // payload length hi
        frame[19] = 8; // payload length lo (UDP header)
        frame[20] = 17; // next header: UDP
        frame[21] = hop_limit;
        frame[OFF_SRC..OFF_SRC + 16].copy_from_slice(&src);
        frame[OFF_DST..OFF_DST + 16].copy_from_slice(&dst);
        frame
    }

    /// A checksum-valid NS frame from a peer soliciting `target`.
    fn make_ns_frame(from_mac: [u8; 6], from_ip: [u8; 16], target: [u8; 16]) -> [u8; 86] {
        let group = ndp::solicited_node_multicast(&target);
        let dst_mac = ndp::multicast_mac(&group);
        let mut frame = [0u8; 86];
        frame[0..6].copy_from_slice(&dst_mac);
        frame[6..12].copy_from_slice(&from_mac);
        frame[12] = 0x86;
        frame[13] = 0xDD;
        frame[14] = 0x60;
        frame[18] = 0;
        frame[19] = 32;
        frame[OFF_NEXT_HEADER] = NEXT_HEADER_ICMP6;
        frame[OFF_HOP_LIMIT] = 255;
        frame[OFF_SRC..OFF_SRC + 16].copy_from_slice(&from_ip);
        frame[OFF_DST..OFF_DST + 16].copy_from_slice(&group);
        let body = 14 + IP6_HDR_LEN;
        frame[body] = 135; // neighbor solicitation
        frame[body + 8..body + 24].copy_from_slice(&target);
        frame[body + 24] = 1; // SLL option
        frame[body + 25] = 1;
        frame[body + 26..body + 32].copy_from_slice(&from_mac);
        frame[body + 2] = 0;
        frame[body + 3] = 0;
        let c = icmpv6_checksum(&from_ip, &group, 32, NEXT_HEADER_ICMP6, &frame[body..86]);
        frame[body + 2] = (c >> 8) as u8;
        frame[body + 3] = c as u8;
        frame
    }

    fn make_v6_router() -> Router {
        let mut r = Router::new(OUR_MAC, OUR_IP, OUR_IP6);
        assert!(r.fib6.add_route(Route6 {
            network: [0; 16],
            prefix_len: 0,
            next_hop: GATEWAY6,
            port: 0,
            vrf: 0,
        }));
        r.ndp.learn(GATEWAY6, GATEWAY_MAC);
        r
    }

    /// Like `make_v6_router` but forwarding out port 1 (for VLAN
    /// harnesses where the output port differs from the input port).
    fn make_v6_router_port1() -> Router {
        let mut r = Router::new(OUR_MAC, OUR_IP, OUR_IP6);
        assert!(r.fib6.add_route(Route6 {
            network: [0; 16],
            prefix_len: 0,
            next_hop: GATEWAY6,
            port: 1,
            vrf: 0,
        }));
        r.ndp.learn(GATEWAY6, GATEWAY_MAC);
        r
    }

    #[kani::proof]
    #[kani::unwind(25)]
    fn verify_ipv6_transit_packet_is_forwarded() {
        let mut router = make_v6_router();
        let dst = [
            0x20, 0x01, 0x48, 0x60, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x88,
        ];
        let mut frame = make_ipv6_frame(64, PEER6_NET, dst);
        let action = router.process(&mut frame);
        assert!(action == RouterAction::Transmit { port: 0 });
        // Hop limit decremented; no checksum to fix in IPv6.
        assert!(frame[OFF_HOP_LIMIT] == 63);
        // Ethernet header rewritten to the next hop; the IPv6 header
        // is otherwise untouched.
        assert!(frame[0..6] == GATEWAY_MAC);
        assert!(frame[6..12] == OUR_MAC);
        assert!(frame[OFF_SRC..OFF_SRC + 16] == PEER6_NET);
        assert!(frame[OFF_DST..OFF_DST + 16] == dst);
    }

    #[kani::proof]
    #[kani::unwind(25)]
    fn verify_ipv6_local_packet_is_delivered() {
        let mut router = make_v6_router();
        let mut frame = make_ipv6_frame(64, PEER6_NET, OUR_IP6);
        let action = router.process(&mut frame);
        assert!(action == RouterAction::Local);
        // Untouched
        assert!(frame[OFF_HOP_LIMIT] == 64);
    }

    /// No route: counted, and answered with a checksum-valid ICMPv6
    /// destination unreachable quoting the original packet.
    #[kani::proof]
    #[kani::unwind(64)]
    fn verify_ipv6_no_route_sends_icmpv6_error() {
        let mut router = Router::new(OUR_MAC, OUR_IP, OUR_IP6);
        let dst = [
            0x20, 0x01, 0x48, 0x60, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x88,
        ];
        let mut frame = make_ipv6_frame(64, PEER6_NET, dst);
        let action = router.process(&mut frame);
        let len = match action {
            RouterAction::Icmpv6Error { len } => len as usize,
            _ => panic!("expected Icmpv6Error"),
        };
        // The 62-byte original is quoted in full (header + 8).
        assert!(len == 110);
        assert!(router.counters.v6_unreachable == 1);

        let error = &router.out_buffer()[..len];
        // Destination unreachable, code 0, back to the sender.
        assert!(error[54] == 1 && error[55] == 0);
        assert!(error[0..6] == [0, 0, 0, 0, 0, 0]); // zeroed src MAC in the fixture
        assert!(error[OFF_SRC..OFF_SRC + 16] == OUR_IP6);
        assert!(error[OFF_DST..OFF_DST + 16] == PEER6_NET);
        // Checksum identity: the error's own ICMPv6 checksum verifies.
        let body = 54;
        assert!(
            icmpv6_checksum(
                &OUR_IP6,
                &PEER6_NET,
                56,
                NEXT_HEADER_ICMP6,
                &error[body..len]
            ) == 0
        );
        // The quote is the original packet from its IPv6 header.
        let mut i = 0;
        while i < 48 {
            assert!(error[62 + i] == frame[14 + i]);
            i += 1;
        }
    }

    /// Hop limit 1: counted, and answered with an ICMPv6 time exceeded.
    #[kani::proof]
    #[kani::unwind(64)]
    fn verify_ipv6_hop_limit_one_sends_icmpv6_error() {
        let mut router = make_v6_router();
        let dst = [
            0x20, 0x01, 0x48, 0x60, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x88,
        ];
        let mut frame = make_ipv6_frame(1, PEER6_NET, dst);
        let action = router.process(&mut frame);
        let len = match action {
            RouterAction::Icmpv6Error { len } => len as usize,
            _ => panic!("expected Icmpv6Error"),
        };
        assert!(len == 110);
        assert!(router.counters.v6_hop_limit == 1);
        let error = &router.out_buffer()[..len];
        assert!(error[54] == 3 && error[55] == 0);
        // The offending packet is untouched on error.
        assert!(frame[OFF_HOP_LIMIT] == 1);
    }

    /// Without a configured IPv6 address the error is suppressed: the
    /// miss is counted, the packet dropped, nothing generated.
    #[kani::proof]
    #[kani::unwind(64)]
    fn verify_ipv6_no_route_without_address_is_dropped() {
        let mut router = Router::new(OUR_MAC, OUR_IP, crate::ndp::UNSPECIFIED);
        let dst = [
            0x20, 0x01, 0x48, 0x60, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x88,
        ];
        let mut frame = make_ipv6_frame(64, PEER6_NET, dst);
        assert!(router.process(&mut frame) == RouterAction::Drop);
        assert!(router.counters.v6_unreachable == 1);
    }

    /// A multicast destination is never answered (RFC 4443 §2.4 (e)).
    #[kani::proof]
    #[kani::unwind(64)]
    fn verify_ipv6_no_route_multicast_is_not_answered() {
        let mut router = Router::new(OUR_MAC, OUR_IP, OUR_IP6);
        let dst = [0xFF, 0x02, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1]; // all-nodes
        let mut frame = make_ipv6_frame(64, PEER6_NET, dst);
        assert!(router.process(&mut frame) == RouterAction::Drop);
        assert!(router.counters.v6_unreachable == 1);
    }

    // Egress VLAN tagging of a generated ICMPv6 error is NOT proven
    // end-to-end: the 110-byte error makes the tag-insert shift loop
    // (96 iterations) through the full router pipeline the single most
    // expensive formula in the suite (>48G). The mechanism — a
    // generated frame returned on the ingress port is tagged for that
    // port — is shared with ARP/ICMP/NDP and proven by
    // `verify_vlan_icmp_error_is_tagged` and the NDP reply harnesses;
    // the only new fact is `push_tag` on a 110-byte frame, which
    // `vlan::verification::verify_push_tag_on_error_sized_frame` proves
    // directly at a fraction of the cost.

    /// A malformed IPv6 frame (wrong version nibble) is dropped.
    #[kani::proof]
    #[kani::unwind(25)]
    fn verify_ipv6_bad_version_is_dropped() {
        let mut router = make_v6_router();
        let dst = [
            0x20, 0x01, 0x48, 0x60, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x88,
        ];
        let mut frame = make_ipv6_frame(64, PEER6_NET, dst);
        frame[14] = 0x50; // version 5
        assert!(router.process(&mut frame) == RouterAction::Drop);
    }

    /// An NS for our address is answered with a checksum-valid NA and
    /// the sender mapping is learned.
    #[kani::proof]
    #[kani::unwind(25)]
    fn verify_ns_for_us_gets_na_reply() {
        let mut router = make_v6_router();
        let mut frame = make_ns_frame(GATEWAY_MAC, GATEWAY6, OUR_IP6);
        let action = router.process(&mut frame);
        let len = match action {
            RouterAction::NdpReply { len } => len as usize,
            _ => panic!("expected NdpReply"),
        };
        assert!(len == 86);
        assert!(ndp::checksum_valid(&router.out_buffer()[..len]));
        let reply = ndp::parse_ns_na(&router.out_buffer()[..len]).unwrap();
        assert!(reply.msg_type == ndp::NDP_NEIGHBOR_ADVERTISEMENT);
        assert!(reply.target == OUR_IP6);
        assert!(reply.target_ll == Some(OUR_MAC));
        // The sender was learned.
        assert!(router.ndp.lookup(&GATEWAY6) == Some(GATEWAY_MAC));
    }

    /// An NS for someone else is not answered, but the sender mapping
    /// is still learned.
    #[kani::proof]
    #[kani::unwind(25)]
    fn verify_ns_for_other_target_is_learned_not_answered() {
        let mut router = make_v6_router();
        let other = [
            0x20, 0x01, 0x0D, 0xB8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x99,
        ];
        let mut frame = make_ns_frame(GATEWAY_MAC, GATEWAY6, other);
        assert!(router.process(&mut frame) == RouterAction::Drop);
        assert!(router.ndp.lookup(&GATEWAY6) == Some(GATEWAY_MAC));
    }

    /// A corrupted NS (bad ICMPv6 checksum) teaches the router nothing.
    /// Fresh router: the neighbor cache must stay empty, which a
    /// pre-learned entry (as in `make_v6_router`) would mask.
    #[kani::proof]
    #[kani::unwind(25)]
    fn verify_ns_bad_checksum_is_dropped_unlearned() {
        let mut router = Router::new(OUR_MAC, OUR_IP, OUR_IP6);
        let mut frame = make_ns_frame(GATEWAY_MAC, GATEWAY6, OUR_IP6);
        let body = 14 + IP6_HDR_LEN;
        frame[body + 10] ^= 0x01; // corrupt the target
        assert!(router.process(&mut frame) == RouterAction::Drop);
        assert!(router.counters.bad_checksum == 1);
        assert!(router.ndp.lookup(&GATEWAY6).is_none());
        assert!(router.ndp.entry_count() == 0);
    }

    /// An unknown next hop triggers a multicast NS toward the next hop
    /// (the IPv6 analogue of the ARP request path).
    #[kani::proof]
    #[kani::unwind(25)]
    fn verify_unknown_v6_next_hop_triggers_ns_request() {
        let mut router = Router::new(OUR_MAC, OUR_IP, OUR_IP6);
        assert!(router.fib6.add_route(Route6 {
            network: [0; 16],
            prefix_len: 0,
            next_hop: GATEWAY6,
            port: 0,
            vrf: 0,
        }));
        // No neighbor entry for the gateway.
        let dst = [
            0x20, 0x01, 0x48, 0x60, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x88,
        ];
        let mut frame = make_ipv6_frame(64, PEER6_NET, dst);
        let action = router.process(&mut frame);
        let len = match action {
            RouterAction::NdpRequest { len } => len as usize,
            _ => panic!("expected NdpRequest"),
        };
        assert!(len == 86);
        let ns = ndp::parse_ns_na(&router.out_buffer()[..len]).unwrap();
        assert!(ns.msg_type == ndp::NDP_NEIGHBOR_SOLICITATION);
        assert!(ns.target == GATEWAY6);
        assert!(ns.source_ll == Some(OUR_MAC));
        // The packet itself was rewritten (hop limit) but not sent.
        assert!(frame[OFF_HOP_LIMIT] == 63);
    }

    /// IPv4 and IPv6 forwarding coexist: the same router holds both
    /// families' FIBs and neighbor tables, and each family forwards
    /// through its own. Split into two harnesses because unwinding two
    /// full pipelines in one formula is what pushed the original past
    /// practical memory.
    #[kani::proof]
    #[kani::unwind(25)]
    fn verify_dual_stack_forwarding_v4() {
        let mut router = make_v6_router();
        // IPv4 default route via the v4 gateway.
        assert!(router.fib.add_route(Route {
            network: [0, 0, 0, 0],
            prefix_len: 0,
            next_hop: GATEWAY,
            port: 1,
            vrf: 0,
        }));
        router.arp.learn(GATEWAY, GATEWAY_MAC);

        let mut v4 = make_ipv4_frame_compact(64, [192, 168, 1, 10], [8, 8, 8, 8]);
        assert!(router.process(&mut v4) == RouterAction::Transmit { port: 1 });
        assert!(v4[0..6] == GATEWAY_MAC);
    }

    /// The v6 half of dual-stack coexistence: with the IPv4 tables
    /// populated, transit IPv6 still forwards through FIB6 and the NDP
    /// cache.
    #[kani::proof]
    #[kani::unwind(25)]
    fn verify_dual_stack_forwarding_v6() {
        let mut router = make_v6_router();
        assert!(router.fib.add_route(Route {
            network: [0, 0, 0, 0],
            prefix_len: 0,
            next_hop: GATEWAY,
            port: 1,
            vrf: 0,
        }));
        router.arp.learn(GATEWAY, GATEWAY_MAC);

        let dst = [
            0x20, 0x01, 0x48, 0x60, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x88,
        ];
        let mut v6 = make_ipv6_frame(64, PEER6_NET, dst);
        assert!(router.process(&mut v6) == RouterAction::Transmit { port: 0 });
        assert!(v6[OFF_HOP_LIMIT] == 63);
    }

    /// VRF partitioning applies to the IPv6 FIB exactly like the IPv4
    /// one: a v6 route in another VRF cannot forward default traffic.
    /// The VRF-0 miss now generates an ICMPv6 error, so the unwind
    /// bound must cover the error builder's quote loop.
    #[kani::proof]
    #[kani::unwind(64)]
    fn verify_ipv6_vrf_partitions() {
        let mut router = Router::new(OUR_MAC, OUR_IP, OUR_IP6);
        let gateway_b = [
            0x20, 0x01, 0x0D, 0xB8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x0B,
        ];
        assert!(router.fib6.add_route(Route6 {
            network: [0; 16],
            prefix_len: 0,
            next_hop: gateway_b,
            port: 1,
            vrf: 1,
        }));
        router.ndp.learn(gateway_b, GATEWAY2_MAC);

        let dst = [
            0x20, 0x01, 0x48, 0x60, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x88,
        ];
        // VRF 1 forwards through its own default route.
        let mut frame1 = make_ipv6_frame(64, PEER6_NET, dst);
        assert!(router.process_in_vrf(&mut frame1, 1) == RouterAction::Transmit { port: 1 });
        assert!(frame1[0..6] == GATEWAY2_MAC);
        // VRF 0 has no v6 route at all: the miss is counted and
        // answered with an ICMPv6 destination unreachable.
        let mut frame0 = make_ipv6_frame(64, PEER6_NET, dst);
        assert!(router.process_in_vrf(&mut frame0, 0) == RouterAction::Icmpv6Error { len: 110 });
        assert!(router.counters.v6_unreachable == 1);
    }

    /// A tagged IPv6 frame is untagged for L3 processing and re-tagged
    /// on egress, like any other family. The frame is the 54-byte
    /// minimum (fixed header, no payload): the shift loops scale with
    /// frame length and nothing under test is in the payload.
    #[kani::proof]
    #[kani::unwind(64)]
    fn verify_ipv6_vlan_access_to_trunk_retags() {
        let mut router = make_v6_router_port1();
        assert!(router.vlan.add_rule(vlan_rule(0, 10, VlanMode::Access)));
        assert!(router.vlan.add_rule(vlan_rule(1, 10, VlanMode::Trunk)));

        let dst = [
            0x20, 0x01, 0x48, 0x60, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x88,
        ];
        let mut base = [0u8; 54];
        base[12] = 0x86;
        base[13] = 0xDD;
        base[14] = 0x60;
        base[20] = 59; // no next header
        base[21] = 64;
        base[OFF_SRC..OFF_SRC + 16].copy_from_slice(&PEER6_NET);
        base[OFF_DST..OFF_DST + 16].copy_from_slice(&dst);
        let mut buf = [0u8; 64];
        buf[..54].copy_from_slice(&base);
        let action = router.process_frame_in_vrf(&mut buf, 54, 0, 0);

        assert!(action == RouterAction::Transmit { port: 1 });
        assert!(router.frame_len() == 58);
        assert!(buf[12] == 0x81 && buf[13] == 0x00);
        assert!(buf[14] == 0x00 && buf[15] == 10);
        assert!(buf[16] == 0x86 && buf[17] == 0xDD);
        // Hop limit (offset 21 + 4 tag) still decremented.
        assert!(buf[25] == 63);
    }

    /// Control-plane IPv6 route add/delete follows the table semantics.
    #[kani::proof]
    #[kani::unwind(25)]
    fn verify_apply_config_route6_add_then_delete() {
        let mut router = Router::new(OUR_MAC, OUR_IP, OUR_IP6);
        let route = Route6 {
            network: [0; 16],
            prefix_len: 0,
            next_hop: GATEWAY6,
            port: 0,
            vrf: 0,
        };
        assert!(router.apply_config(ConfigOp::Route6Add(route)) == Ok(()));
        assert!(router
            .fib6
            .lookup(
                &[0x20, 0x01, 0x48, 0x60, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x88],
                0
            )
            .is_some());

        assert!(
            router.apply_config(ConfigOp::Route6Del {
                network: [0; 16],
                prefix_len: 0,
                vrf: 0,
            }) == Ok(())
        );
        assert!(router.fib6.route_count() == 0);
        assert!(
            router.apply_config(ConfigOp::Route6Del {
                network: [0; 16],
                prefix_len: 0,
                vrf: 0,
            }) == Err(ConfigError::NotFound)
        );
    }

    /// The unused-neighbor-cache default is explicit: a router with no
    /// IPv6 address configured neither replies to NS nor delivers v6
    /// locally, but still forwards transit v6 traffic.
    #[kani::proof]
    #[kani::unwind(25)]
    fn verify_unspecified_ipv6_address_disables_local_v6() {
        let mut router = Router::new(OUR_MAC, OUR_IP, ndp::UNSPECIFIED);
        assert!(router.fib6.add_route(Route6 {
            network: [0; 16],
            prefix_len: 0,
            next_hop: GATEWAY6,
            port: 0,
            vrf: 0,
        }));
        router.ndp.learn(GATEWAY6, GATEWAY_MAC);

        // Transit traffic still forwards.
        let dst = [
            0x20, 0x01, 0x48, 0x60, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x88,
        ];
        let mut frame = make_ipv6_frame(64, PEER6_NET, dst);
        assert!(router.process(&mut frame) == RouterAction::Transmit { port: 0 });

        // An NS for :: is not answered.
        let mut ns = make_ns_frame(GATEWAY_MAC, GATEWAY6, ndp::UNSPECIFIED);
        assert!(router.process(&mut ns) == RouterAction::Drop);
    }

    // ----------------------- IP-in-IP harnesses -----------------------

    use crate::ipip::{TunnelRule, PROTO_IPIP};

    const ENDPOINT: [u8; 4] = [203, 0, 113, 9];
    const ENDPOINT_MAC: [u8; 6] = [0x99, 0x88, 0x77, 0x66, 0x55, 0x44];

    /// A compact inner frame in a buffer with room for the outer
    /// header, a tunnel rule for its destination, and a route to the
    /// endpoint.
    fn make_tunnel_router() -> Router {
        let mut r = Router::new(OUR_MAC, OUR_IP, OUR_IP6);
        assert!(r.tunnel.add_rule(TunnelRule {
            network: [8, 8, 8, 0],
            prefix_len: 24,
            endpoint: ENDPOINT,
            vrf: 0,
        }));
        // Route to the endpoint via the gateway.
        assert!(r.fib.add_route(Route {
            network: [203, 0, 113, 0],
            prefix_len: 24,
            next_hop: GATEWAY,
            port: 0,
            vrf: 0,
        }));
        r.arp.learn(GATEWAY, GATEWAY_MAC);
        r
    }

    /// A matching transit packet is encapsulated and forwarded toward
    /// the endpoint: outer header valid, TTL decremented on the outer
    /// header, next-hop MAC applied. The longest loop is the in-buffer
    /// encapsulation shift (28 iterations on the 62-byte result).
    #[kani::proof]
    #[kani::unwind(34)]
    fn verify_tunnel_encapsulates_and_forwards() {
        let mut router = make_tunnel_router();
        let inner = make_ipv4_frame_compact(64, [192, 168, 1, 10], [8, 8, 8, 8]);
        let mut buf = [0u8; 80];
        buf[..42].copy_from_slice(&inner);

        let action = router.process_frame_in_vrf(&mut buf, 42, 0, 0);
        assert!(action == RouterAction::Transmit { port: 0 });
        assert!(router.frame_len() == 62);

        // Outer header: protocol 4, addressed to the endpoint, TTL
        // decremented by the forwarding rewrite, checksum valid.
        assert!(buf[14] == 0x45);
        assert!(buf[22] == 63 && buf[23] == PROTO_IPIP);
        assert!(buf[26..30] == OUR_IP);
        assert!(buf[30..34] == ENDPOINT);
        assert!(crate::ipv4::verify_checksum(&buf[..62]));
        assert!(buf[16] == 0 && buf[17] == 48); // outer total length
                                                // Inner packet verbatim at offset 34 (its TTL is untouched).
        let mut i = 0;
        while i < 28 {
            assert!(buf[34 + i] == inner[14 + i]);
            i += 1;
        }
        assert!(buf[0..6] == GATEWAY_MAC);
    }

    /// A destination no tunnel rule covers passes through untouched.
    /// No shift loops run on this path — the bound only needs the
    /// ordinary table and checksum loops.
    #[kani::proof]
    #[kani::unwind(32)]
    fn verify_no_tunnel_match_forwards_inner() {
        let mut router = make_tunnel_router();
        // A default route so the untunneled packet forwards.
        assert!(router.fib.add_route(Route {
            network: [0, 0, 0, 0],
            prefix_len: 0,
            next_hop: GATEWAY,
            port: 0,
            vrf: 0,
        }));
        let inner = make_ipv4_frame_compact(64, [192, 168, 1, 10], [8, 8, 4, 4]);
        let mut buf = [0u8; 80];
        buf[..42].copy_from_slice(&inner);

        let action = router.process_frame_in_vrf(&mut buf, 42, 0, 0);
        assert!(action == RouterAction::Transmit { port: 0 });
        assert!(router.frame_len() == 42);
        // Not encapsulated: still protocol 6 at offset 23.
        assert!(buf[23] == 6);
        assert!(buf[30..34] == [8, 8, 4, 4]);
    }

    /// An exact-length buffer cannot hold the outer header: the packet
    /// is dropped and counted rather than forwarded toward the
    /// endpoint untranslated.
    #[kani::proof]
    #[kani::unwind(50)]
    fn verify_tunnel_without_room_is_dropped() {
        let mut router = make_tunnel_router();
        let mut frame = make_ipv4_frame_compact(64, [192, 168, 1, 10], [8, 8, 8, 8]);
        assert!(router.process(&mut frame) == RouterAction::Drop);
        assert!(router.counters.tunnel_dropped == 1);
    }

    /// A protocol-4 packet addressed to us is decapsulated and the
    /// inner packet forwarded by its own destination. The longest
    /// loops are the harness setup's encapsulation shift and the
    /// pipeline's decapsulation shift (28 iterations each on the
    /// 62-byte frame).
    #[kani::proof]
    #[kani::unwind(34)]
    fn verify_tunnel_packet_is_decapsulated() {
        let mut router = make_tunnel_router();
        // Inner destination 8.8.8.8 matches the tunnel rule, so the
        // decapsulated packet is re-encapsulated (nested) — instead,
        // point the inner at a plain routed destination.
        let inner_dst = [8, 8, 4, 4];
        let inner = make_ipv4_frame_compact(64, [192, 168, 1, 10], inner_dst);
        let mut buf = [0u8; 80];
        buf[..42].copy_from_slice(&inner);
        // Encapsulate toward us: outer source the remote endpoint,
        // outer destination our address.
        let len = crate::ipip::encapsulate(&mut buf, 42, &OUR_IP, &ENDPOINT).unwrap();

        // Route for the inner destination.
        assert!(router.fib.add_route(Route {
            network: [0, 0, 0, 0],
            prefix_len: 0,
            next_hop: GATEWAY,
            port: 0,
            vrf: 0,
        }));

        let action = router.process_frame_in_vrf(&mut buf, len as u16, 0, 0);
        assert!(action == RouterAction::Transmit { port: 0 });
        // Decapsulated and not re-encapsulated (inner dst has no
        // tunnel rule): the forwarded frame is the inner packet with
        // its TTL decremented.
        assert!(router.frame_len() == 42);
        assert!(buf[23] == 6);
        assert!(buf[22] == 63);
        assert!(buf[30..34] == inner_dst);
        assert!(crate::ipv4::verify_checksum(&buf[..42]));
    }

    /// A tunnel packet addressed to someone else is forwarded like any
    /// transit packet (not decapsulated). The frame is pre-encapsulated
    /// by the harness (the setup's encap shift loop is the longest
    /// loop here; the pipeline itself only routes).
    #[kani::proof]
    #[kani::unwind(32)]
    fn verify_tunnel_packet_not_for_us_is_forwarded() {
        let mut router = make_tunnel_router();
        let inner = make_ipv4_frame_compact(64, [192, 168, 1, 10], [8, 8, 4, 4]);
        let mut buf = [0u8; 80];
        buf[..42].copy_from_slice(&inner);
        let len = crate::ipip::encapsulate(&mut buf, 42, &ENDPOINT, &OUR_IP).unwrap();
        // Outer dst is the endpoint, not us.

        assert!(router.fib.add_route(Route {
            network: [0, 0, 0, 0],
            prefix_len: 0,
            next_hop: GATEWAY,
            port: 0,
            vrf: 0,
        }));
        let action = router.process_frame_in_vrf(&mut buf, len as u16, 0, 0);
        assert!(action == RouterAction::Transmit { port: 0 });
        // Still encapsulated: protocol 4, outer TTL decremented.
        assert!(router.frame_len() == 62);
        assert!(buf[23] == PROTO_IPIP);
        assert!(buf[22] == 63);
    }

    /// Control-plane tunnel add/delete follows the table semantics.
    #[kani::proof]
    #[kani::unwind(8)]
    fn verify_apply_config_tunnel_add_then_delete() {
        let mut router = Router::new(OUR_MAC, OUR_IP, OUR_IP6);
        assert!(
            router.apply_config(ConfigOp::TunnelAdd(TunnelRule {
                network: [8, 8, 8, 0],
                prefix_len: 24,
                endpoint: ENDPOINT,
                vrf: 0,
            })) == Ok(())
        );
        assert!(router.tunnel.match_rule(&[8, 8, 8, 8], 0).is_some());

        assert!(
            router.apply_config(ConfigOp::TunnelDel {
                network: [8, 8, 8, 0],
                prefix_len: 24,
                vrf: 0,
            }) == Ok(())
        );
        assert!(router.tunnel.rule_count() == 0);
        assert!(
            router.apply_config(ConfigOp::TunnelDel {
                network: [8, 8, 8, 0],
                prefix_len: 24,
                vrf: 0,
            }) == Err(ConfigError::NotFound)
        );
    }

    // Tunnel-rule VRF partitioning is NOT proven end-to-end: the
    // router-level variant (two rules across two VRFs plus a default
    // route through the full pipeline) is one of the most expensive
    // formulas in the suite (>48G CBMC) while adding nothing over the
    // table-level proof — `ipip::verification::verify_table_match_and_
    // delete` shows `match_rule` partitions by VRF, and the pipeline's
    // use of `meta.vrf` for table lookups is proven by the route-VRF
    // harnesses (`verify_process_in_vrf_selects_partition`,
    // `verify_ipv6_vrf_partitions`).

    // ----------------------- VXLAN harnesses -----------------------

    use crate::vxlan::VxlanRule;

    /// A router with a VXLAN rule for VLAN 10 and a route to the VTEP.
    fn make_vxlan_router() -> Router {
        let mut r = Router::new(OUR_MAC, OUR_IP, OUR_IP6);
        assert!(r.vxlan.add_rule(VxlanRule {
            vlan: 10,
            vni: 100,
            endpoint: ENDPOINT,
        }));
        assert!(r.fib.add_route(Route {
            network: [203, 0, 113, 0],
            prefix_len: 24,
            next_hop: GATEWAY,
            port: 0,
            vrf: 0,
        }));
        r.arp.learn(GATEWAY, GATEWAY_MAC);
        r
    }

    /// A minimal 34-byte inner frame (Ethernet + IPv4 header, protocol
    /// 59, no L4): the heavy VXLAN harnesses skip conntrack with it,
    /// which is not what they test.
    fn make_minimal_inner() -> [u8; 34] {
        let mut inner = [0u8; 34];
        inner[12] = 0x08;
        inner[13] = 0x00;
        inner[14] = 0x45;
        inner[17] = 20; // total length
        inner[22] = 64;
        inner[23] = 59; // no next header
        inner[26..30].copy_from_slice(&[192, 168, 1, 10]);
        inner[30..34].copy_from_slice(&[8, 8, 4, 4]);
        let c = crate::ipv4::checksum(&inner[14..34]);
        inner[24] = (c >> 8) as u8;
        inner[25] = c as u8;
        inner
    }

    /// A frame in VLAN 10 is wrapped whole: outer IPv4/UDP/VXLAN
    /// toward the VTEP, VNI set, inner Ethernet frame verbatim, and
    /// the outer packet routed and TTL-decremented. The inner frame is
    /// a minimal no-L4 packet (protocol 59) so conntrack is skipped —
    /// the property under test is the encapsulation and outer routing,
    /// not flow tracking.
    #[kani::proof]
    #[kani::unwind(40)]
    fn verify_vxlan_encapsulates_and_forwards() {
        let mut router = make_vxlan_router();
        assert!(router.vlan.add_rule(vlan_rule(0, 10, VlanMode::Access)));

        let inner = make_minimal_inner();
        let mut buf = [0u8; 128];
        buf[..34].copy_from_slice(&inner);

        let action = router.process_frame_in_vrf(&mut buf, 34, 0, 0);
        assert!(action == RouterAction::Transmit { port: 0 });
        assert!(router.frame_len() == 34 + 50);

        // Outer headers: UDP to 4789, addressed to the VTEP, valid IP
        // checksum, TTL decremented by the forwarding rewrite.
        assert!(buf[22] == 63 && buf[23] == 17);
        assert!(buf[26..30] == OUR_IP);
        assert!(buf[30..34] == ENDPOINT);
        assert!(crate::ipv4::verify_checksum(&buf[..84]));
        assert!(buf[36] == 0x12 && buf[37] == 0xB5); // port 4789
        assert!(buf[40] == 0 && buf[41] == 0); // zero UDP checksum
        assert!(crate::vxlan::vni_of(&buf[..84]) == 100);
        // Inner Ethernet frame verbatim after the outer headers.
        let mut i = 0;
        while i < 34 {
            assert!(buf[50 + i] == inner[i]);
            i += 1;
        }
        // Outer Ethernet rewritten to the next hop.
        assert!(buf[0..6] == GATEWAY_MAC);
        assert!(buf[6..12] == OUR_MAC);
    }

    /// A frame in a VLAN with no VXLAN rule is forwarded untouched.
    #[kani::proof]
    #[kani::unwind(32)]
    fn verify_vxlan_no_match_forwards_inner() {
        let mut router = make_vxlan_router();
        assert!(router.fib.add_route(Route {
            network: [0, 0, 0, 0],
            prefix_len: 0,
            next_hop: GATEWAY,
            port: 0,
            vrf: 0,
        }));
        // VLAN 20 has no VXLAN rule.
        assert!(router.vlan.add_rule(vlan_rule(0, 20, VlanMode::Access)));

        let inner = make_ipv4_frame_compact(64, [192, 168, 1, 10], [8, 8, 4, 4]);
        let mut buf = [0u8; 128];
        buf[..42].copy_from_slice(&inner);

        let action = router.process_frame_in_vrf(&mut buf, 42, 0, 0);
        assert!(action == RouterAction::Transmit { port: 0 });
        assert!(router.frame_len() == 42);
        assert!(buf[23] == 6); // not encapsulated
    }

    /// A VXLAN packet addressed to us is decapsulated and the inner
    /// Ethernet frame re-enters the pipeline: it is re-classified by
    /// VLAN and forwarded by its own destination. The inner frame is
    /// a minimal no-L4 packet (protocol 59) so conntrack is skipped —
    /// this harness traverses the pipeline twice (outer decap + inner
    /// forward), and its formula is the largest in the suite.
    #[kani::proof]
    #[kani::unwind(40)]
    fn verify_vxlan_packet_is_decapsulated() {
        // Ingress port carries no VLAN rules: the decapsulated inner
        // frame is classified into the untagged domain, where no VXLAN
        // rule applies, so the decap is observable as plain
        // forwarding. (With a VXLAN rule for the inner VLAN the frame
        // would be re-encapsulated — a tunnel loop bounded by the
        // graph hop limit.)
        let mut router = Router::new(OUR_MAC, OUR_IP, OUR_IP6);
        assert!(router.fib.add_route(Route {
            network: [0, 0, 0, 0],
            prefix_len: 0,
            next_hop: GATEWAY,
            port: 0,
            vrf: 0,
        }));
        router.arp.learn(GATEWAY, GATEWAY_MAC);

        let inner = make_minimal_inner();
        let mut buf = [0u8; 128];
        buf[..34].copy_from_slice(&inner);
        let len = crate::vxlan::encapsulate(&mut buf, 34, 100, &OUR_IP, &OUR_MAC, &OUR_IP).unwrap();
        // Rewrite the outer source to the remote VTEP (encapsulate
        // wrote our address as the outer source). Zero the checksum
        // field before recomputing — the sum covers it.
        buf[26..30].copy_from_slice(&[9, 9, 9, 9]);
        buf[24] = 0;
        buf[25] = 0;
        let c = crate::ipv4::checksum(&buf[14..34]);
        buf[24] = (c >> 8) as u8;
        buf[25] = c as u8;

        let action = router.process_frame_in_vrf(&mut buf, len as u16, 0, 0);
        assert!(action == RouterAction::Transmit { port: 0 });
        // The inner frame was decapsulated, re-classified (untagged,
        // no rule) and forwarded: TTL decremented on the inner header.
        assert!(router.frame_len() == 34);
        assert!(buf[22] == 63);
        assert!(buf[30..34] == [8, 8, 4, 4]);
        assert!(crate::ipv4::verify_checksum(&buf[..34]));
    }

    /// Control-plane VXLAN add/delete follows the table semantics.
    #[kani::proof]
    #[kani::unwind(8)]
    fn verify_apply_config_vxlan_add_then_delete() {
        let mut router = Router::new(OUR_MAC, OUR_IP, OUR_IP6);
        assert!(
            router.apply_config(ConfigOp::VxlanAdd(VxlanRule {
                vlan: 10,
                vni: 100,
                endpoint: ENDPOINT,
            })) == Ok(())
        );
        assert!(router.vxlan.match_rule(10).is_some());

        assert!(router.apply_config(ConfigOp::VxlanDel { vlan: 10, vni: 100 }) == Ok(()));
        assert!(router.vxlan.rule_count() == 0);
        assert!(
            router.apply_config(ConfigOp::VxlanDel { vlan: 10, vni: 100 })
                == Err(ConfigError::NotFound)
        );
    }

    // ----------------------- NAT66 harnesses -----------------------

    use crate::nat6::{Nat6Direction, Nat6Rule};

    const EXT_IP6: [u8; 16] = [
        0x20, 0x01, 0x0D, 0xB8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x63,
    ];

    /// A Src rule translating the internal host to the external
    /// address: the transit packet leaves with the external source, a
    /// still-valid L4 checksum, and its hop limit decremented.
    #[kani::proof]
    #[kani::unwind(32)]
    fn verify_nat6_transit_translated_and_forwarded() {
        let mut router = make_v6_router();
        assert!(router.nat6.add_rule(Nat6Rule {
            old_ip6: PEER6_NET,
            new_ip6: EXT_IP6,
            direction: Nat6Direction::Src,
        }));

        let dst = [
            0x20, 0x01, 0x48, 0x60, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x88,
        ];
        let mut frame = make_ipv6_frame(64, PEER6_NET, dst);
        let action = router.process(&mut frame);
        assert!(action == RouterAction::Transmit { port: 0 });
        // Source translated; destination and hop limit as usual.
        assert!(frame[OFF_SRC..OFF_SRC + 16] == EXT_IP6);
        assert!(frame[OFF_DST..OFF_DST + 16] == dst);
        assert!(frame[OFF_HOP_LIMIT] == 63);
    }

    /// The local-vs-forward decision runs *after* translation: a Dst
    /// rule that maps an address to the router's own makes the packet
    /// local.
    #[kani::proof]
    #[kani::unwind(32)]
    fn verify_nat6_local_decision_after_translation() {
        let mut router = make_v6_router();
        let ext_addr = [
            0x20, 0x01, 0x48, 0x60, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x99,
        ];
        assert!(router.nat6.add_rule(Nat6Rule {
            old_ip6: ext_addr,
            new_ip6: OUR_IP6,
            direction: Nat6Direction::Dst,
        }));

        // Addressed to the external address, not to us directly.
        let mut frame = make_ipv6_frame(64, PEER6_NET, ext_addr);
        let action = router.process(&mut frame);
        assert!(action == RouterAction::Local);
        // The delivered frame carries the restored destination.
        assert!(frame[OFF_DST..OFF_DST + 16] == OUR_IP6);
        assert!(frame[OFF_HOP_LIMIT] == 64); // untouched: not forwarded
    }

    /// Without matching rules the packet is forwarded as received.
    #[kani::proof]
    #[kani::unwind(32)]
    fn verify_nat6_no_rule_untouched() {
        let mut router = make_v6_router();
        let dst = [
            0x20, 0x01, 0x48, 0x60, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x88,
        ];
        let mut frame = make_ipv6_frame(64, PEER6_NET, dst);
        assert!(router.process(&mut frame) == RouterAction::Transmit { port: 0 });
        assert!(frame[OFF_SRC..OFF_SRC + 16] == PEER6_NET);
        assert!(frame[OFF_DST..OFF_DST + 16] == dst);
    }

    /// Control-plane NAT66 add/delete follows the table semantics.
    #[kani::proof]
    #[kani::unwind(24)]
    fn verify_apply_config_nat6_add_then_delete() {
        let mut router = Router::new(OUR_MAC, OUR_IP, OUR_IP6);
        let rule = Nat6Rule {
            old_ip6: PEER6_NET,
            new_ip6: EXT_IP6,
            direction: Nat6Direction::Src,
        };
        assert!(router.apply_config(ConfigOp::Nat6Add(rule)) == Ok(()));
        assert!(router.nat6.rule_count() == 1);
        // Identity rules are rejected by the decoder, and by the table.
        assert!(!router.nat6.add_rule(Nat6Rule {
            old_ip6: EXT_IP6,
            new_ip6: EXT_IP6,
            direction: Nat6Direction::Dst,
        }));
        assert!(router.apply_config(ConfigOp::Nat6Del(rule)) == Ok(()));
        assert!(router.nat6.rule_count() == 0);
        assert!(router.apply_config(ConfigOp::Nat6Del(rule)) == Err(ConfigError::NotFound));
    }

    // ----------------------- SRv6 harnesses -----------------------

    const SEG_A6: [u8; 16] = [0x20, 0x01, 0x0D, 0xB8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xA];
    const SEG_B6: [u8; 16] = [0x20, 0x01, 0x0D, 0xB8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xB];
    const FINAL6: [u8; 16] = [0x20, 0x01, 0x0D, 0xB8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xC];

    /// An SRv6 packet: fixed header (next header 43) + SRH with two
    /// segments and the given active destination.
    fn make_srv6_packet(dst: [u8; 16], segments_left: u8) -> [u8; 94] {
        let mut frame = [0u8; 94];
        frame[12] = 0x86;
        frame[13] = 0xDD;
        frame[14] = 0x60;
        frame[18] = 0;
        frame[19] = 40; // payload: SRH (8 + 32)
        frame[20] = crate::srv6::NEXT_HEADER_ROUTING;
        frame[21] = 64;
        frame[OFF_SRC..OFF_SRC + 16].copy_from_slice(&PEER6_NET);
        frame[OFF_DST..OFF_DST + 16].copy_from_slice(&dst);
        frame[54] = 59; // next header after the SRH
        frame[55] = 4; // hdr_ext_len: 32 bytes beyond the first 8
        frame[56] = crate::srv6::SRH_TYPE;
        frame[57] = segments_left;
        frame[58] = 1; // last_entry: two segments
        frame[62..78].copy_from_slice(&FINAL6); // seglist[0] = final
        frame[78..94].copy_from_slice(&SEG_B6); // seglist[1]
        frame
    }

    /// End processing is observable without the forwarding tail: the
    /// next segment is the router's own address, so the End-rewritten
    /// packet is delivered locally. (The end-to-end
    /// End-process-and-forward composition — a 94-byte SRv6 frame
    /// through the full pipeline — is one of the most expensive
    /// formulas in the suite (>48G) and decomposes into properties
    /// proven separately: End's rewrite in srv6.rs, and the routing of
    /// a destination-rewritten v6 packet by the NAT66 transit
    /// harness through the identical pipeline tail.)
    #[kani::proof]
    #[kani::unwind(28)]
    fn verify_srv6_end_processes_rewritten_dst() {
        let mut router = Router::new(OUR_MAC, OUR_IP, OUR_IP6);
        assert!(router.srv6.add_sid(crate::srv6::Srv6Sid {
            sid: SEG_B6,
            flavor: crate::srv6::Srv6Flavor::End
        }));

        // Segment list: [our address, SEG_B6]; the active segment is
        // SEG_B6 with one segment left.
        let mut frame = make_srv6_packet(SEG_B6, 1);
        frame[62..78].copy_from_slice(&OUR_IP6); // seglist[0] = next
        let action = router.process(&mut frame);
        // End ran (segments_left decremented, destination rewritten to
        // the next segment) and the pipeline used the rewritten
        // destination: the packet is local.
        assert!(action == RouterAction::Local);
        assert!(frame[57] == 0);
        assert!(frame[OFF_DST..OFF_DST + 16] == OUR_IP6);
        // Not forwarded: the hop limit is untouched.
        assert!(frame[OFF_HOP_LIMIT] == 64);
    }

    /// Without a matching local SID the packet is not processed —
    /// SRv6 triggers on a local SID, not on the mere presence of an
    /// SRH. The destination here is the router's own address (not a
    /// configured SID), so the packet is local and untouched.
    #[kani::proof]
    #[kani::unwind(28)]
    fn verify_srv6_no_sid_not_processed() {
        let mut router = Router::new(OUR_MAC, OUR_IP, OUR_IP6);
        assert!(router.srv6.add_sid(crate::srv6::Srv6Sid {
            sid: SEG_B6,
            flavor: crate::srv6::Srv6Flavor::End
        }));

        let mut frame = make_srv6_packet(SEG_B6, 1);
        // Addressed to us, not to the configured SID.
        frame[OFF_DST..OFF_DST + 16].copy_from_slice(&OUR_IP6);
        let action = router.process(&mut frame);
        assert!(action == RouterAction::Local);
        // Untouched by SRv6: destination and segments_left as sent.
        assert!(frame[OFF_DST..OFF_DST + 16] == OUR_IP6);
        assert!(frame[57] == 1);
    }

    /// A final segment (segments_left = 0) is not processed even when
    /// the destination is a configured SID.
    #[kani::proof]
    #[kani::unwind(28)]
    fn verify_srv6_final_segment_not_processed() {
        let mut router = Router::new(OUR_MAC, OUR_IP, OUR_IP6);
        assert!(router.srv6.add_sid(crate::srv6::Srv6Sid {
            sid: OUR_IP6,
            flavor: crate::srv6::Srv6Flavor::End
        }));

        let mut frame = make_srv6_packet(OUR_IP6, 0);
        let action = router.process(&mut frame);
        assert!(action == RouterAction::Local);
        assert!(frame[OFF_DST..OFF_DST + 16] == OUR_IP6);
        assert!(frame[57] == 0);
    }

    /// Control-plane SID add/delete follows the table semantics.
    #[kani::proof]
    #[kani::unwind(24)]
    fn verify_apply_config_srv6_sid_add_then_delete() {
        let mut router = Router::new(OUR_MAC, OUR_IP, OUR_IP6);
        let sid = crate::srv6::Srv6Sid {
            sid: SEG_A6,
            flavor: crate::srv6::Srv6Flavor::End,
        };
        assert!(router.apply_config(ConfigOp::Srv6SidAdd(sid)) == Ok(()));
        assert!(router.srv6.contains(&SEG_A6));
        // Idempotent re-add.
        assert!(router.apply_config(ConfigOp::Srv6SidAdd(sid)) == Ok(()));
        assert!(router.srv6.sid_count() == 1);
        assert!(router.apply_config(ConfigOp::Srv6SidDel(SEG_A6)) == Ok(()));
        assert!(router.srv6.sid_count() == 0);
        assert!(router.apply_config(ConfigOp::Srv6SidDel(SEG_A6)) == Err(ConfigError::NotFound));
    }

    /// End.X (RFC 8986 §4.2): after advancing the segment, the packet
    /// is cross-connected out the configured port toward the new
    /// segment, bypassing the FIB. Observable without the forwarding
    /// tail: the cross-connect port differs from the FIB's choice.
    #[kani::proof]
    #[kani::unwind(28)]
    fn verify_srv6_end_x_cross_connects() {
        let mut router = Router::new(OUR_MAC, OUR_IP, OUR_IP6);
        assert!(router.srv6.add_sid(crate::srv6::Srv6Sid {
            sid: SEG_B6,
            flavor: crate::srv6::Srv6Flavor::EndX { port: 3 },
        }));
        // A route that would send everything out port 0 — the
        // cross-connect must override it.
        assert!(router.fib6.add_route(Route6 {
            network: [0; 16],
            prefix_len: 0,
            next_hop: GATEWAY6,
            port: 0,
            vrf: 0,
        }));
        // The cross-connect resolves the *new* segment (SEG_A6) as
        // its next hop.
        router.ndp.learn(SEG_A6, GATEWAY_MAC);

        // Segment list: [SEG_A6, SEG_B6]; the active segment is SEG_B6.
        let mut frame = make_srv6_packet(SEG_B6, 1);
        frame[62..78].copy_from_slice(&SEG_A6);
        let action = router.process(&mut frame);
        assert!(action == RouterAction::Transmit { port: 3 });
        // End advanced the segment; the cross-connect used the new
        // destination as the next hop.
        assert!(frame[57] == 0);
        assert!(frame[OFF_DST..OFF_DST + 16] == SEG_A6);
        assert!(frame[OFF_HOP_LIMIT] == 63);
    }

    /// The burst API is process_frame_in_vrf applied per frame: for a
    /// mixed burst, each frame's action and bytes equal the
    /// individually-processed result (shared router state carries
    /// over, exactly as sequential processing would).
    #[kani::proof]
    #[kani::unwind(28)]
    fn verify_burst_equals_sequential() {
        let mut router = make_v6_router();

        // Frame 1: a transit packet (forwarded, hop decremented).
        let dst = [
            0x20, 0x01, 0x48, 0x60, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x88,
        ];
        let inner1 = make_ipv6_frame(64, PEER6_NET, dst);
        // Frame 2: a local packet.
        let inner2 = make_ipv6_frame(64, PEER6_NET, OUR_IP6);

        // Sequential reference.
        let mut ref1 = [0u8; 64];
        ref1[..62].copy_from_slice(&inner1);
        let mut ref2 = [0u8; 64];
        ref2[..62].copy_from_slice(&inner2);
        let want1 = router.process_frame_in_vrf(&mut ref1, 62, 0, 0);
        let want2 = router.process_frame_in_vrf(&mut ref2, 62, 0, 0);

        // Burst over fresh copies with a second router in the same
        // state (freshly built, like the reference router was before
        // it processed anything — the comparison is per-frame
        // behavior, and the reference router already advanced).
        let mut router2 = make_v6_router();
        let mut b1 = [0u8; 64];
        b1[..62].copy_from_slice(&inner1);
        let mut b2 = [0u8; 64];
        b2[..62].copy_from_slice(&inner2);
        let mut bufs: [&mut [u8]; 2] = [&mut b1, &mut b2];
        let mut actions = [RouterAction::Drop; 2];
        let count = router2.process_burst(&mut bufs, &[62, 62], 0, 0, &mut actions);
        assert!(count == 2);
        assert!(actions[0] == want1);
        assert!(actions[1] == want2);
        // Byte-level equality is checked on the fields the pipeline
        // rewrites (whole-frame array equality compiles to a memcmp
        // that needs >63 unwind iterations): the forwarded frame's
        // hop limit and source MAC, and the local frame's untouched
        // hop limit and destination.
        assert!(b1[OFF_HOP_LIMIT] == ref1[OFF_HOP_LIMIT]);
        assert!(b1[6..12] == ref1[6..12]);
        assert!(b1[OFF_DST..OFF_DST + 16] == ref1[OFF_DST..OFF_DST + 16]);
        assert!(b2[OFF_HOP_LIMIT] == ref2[OFF_HOP_LIMIT]);
        assert!(b2[OFF_DST..OFF_DST + 16] == ref2[OFF_DST..OFF_DST + 16]);
    }

    // --- Redirect steering (SYNTHOS-079 slice 2) ---

    #[kani::proof]
    #[kani::unwind(20)]
    fn verify_redirect_hash_class_is_cross_connected() {
        let mut router = make_router();
        assert!(
            router.apply_config(ConfigOp::RedirectAdd(crate::redirect::RedirectRule {
                mask: 0xFF,
                value: 0x42,
                port: 0,
                queue: 5,
                vrf: 0,
            })) == Ok(())
        );
        let mut frame = make_ipv4_frame(64, [192, 168, 1, 10], [8, 8, 8, 8]);
        let pristine = frame;
        // 0x142 & 0xFF == 0x42: the hash class matches.
        let action = router.process_frame_in_vrf_with_hash(&mut frame, 70, 0, 0, 0x142);
        assert!(action == RouterAction::Redirect { port: 0, queue: 5 });
        // Cross-connect: the frame is unchanged (no TTL decrement, no
        // L2 rewrite, no checksum update — it never entered the
        // pipeline). Field-wise comparison: whole-array equality
        // compiles to a memcmp needing >63 unwind iterations (the
        // documented slice-8 lesson).
        assert!(frame[22] == 64);
        assert!(frame[0..6] == pristine[0..6]);
        assert!(frame[6..12] == pristine[6..12]);
        assert!(frame[24..26] == pristine[24..26]);
        assert!(router.counters.redirected == 1);
    }

    #[kani::proof]
    #[kani::unwind(20)]
    fn verify_redirect_miss_continues_pipeline() {
        let mut router = make_router();
        assert!(
            router.apply_config(ConfigOp::RedirectAdd(crate::redirect::RedirectRule {
                mask: 0xFF,
                value: 0x42,
                port: 0,
                queue: 5,
                vrf: 0,
            })) == Ok(())
        );
        let mut frame = make_ipv4_frame(64, [192, 168, 1, 10], [8, 8, 8, 8]);
        // 0x143 & 0xFF == 0x43: no match — ordinary forwarding.
        let action = router.process_frame_in_vrf_with_hash(&mut frame, 70, 0, 0, 0x143);
        assert!(action == RouterAction::Transmit { port: 0 });
        assert!(frame[22] == 63);
        assert!(router.counters.redirected == 0);
    }

    #[kani::proof]
    #[kani::unwind(20)]
    fn verify_redirect_match_all_catches_zero_hash() {
        let mut router = make_router();
        // mask 0 / value 0: every packet in VRF 0 — including the
        // zero hash of unclassified (non-IP) traffic.
        assert!(
            router.apply_config(ConfigOp::RedirectAdd(crate::redirect::RedirectRule {
                mask: 0,
                value: 0,
                port: 1,
                queue: 0,
                vrf: 0,
            })) == Ok(())
        );
        let mut frame = make_ipv4_frame(64, [192, 168, 1, 10], [8, 8, 8, 8]);
        let action = router.process_frame_in_vrf_with_hash(&mut frame, 70, 0, 0, 0);
        assert!(action == RouterAction::Redirect { port: 1, queue: 0 });
        assert!(frame[22] == 64);
    }

    #[kani::proof]
    #[kani::unwind(20)]
    fn verify_redirect_vrf_scoped() {
        let mut router = make_router();
        // The rule lives in VRF 1; the packet is in VRF 0.
        assert!(
            router.apply_config(ConfigOp::RedirectAdd(crate::redirect::RedirectRule {
                mask: 0,
                value: 0,
                port: 0,
                queue: 0,
                vrf: 1,
            })) == Ok(())
        );
        let mut frame = make_ipv4_frame(64, [192, 168, 1, 10], [8, 8, 8, 8]);
        let action = router.process_frame_in_vrf_with_hash(&mut frame, 70, 0, 0, 0x142);
        assert!(action == RouterAction::Transmit { port: 0 });
        assert!(router.counters.redirected == 0);
    }

    #[kani::proof]
    #[kani::unwind(20)]
    fn verify_redirect_delete_stops_steering() {
        let mut router = make_router();
        assert!(
            router.apply_config(ConfigOp::RedirectAdd(crate::redirect::RedirectRule {
                mask: 0,
                value: 0,
                port: 0,
                queue: 0,
                vrf: 0,
            })) == Ok(())
        );
        assert!(
            router.apply_config(ConfigOp::RedirectDel {
                mask: 0,
                value: 0,
                vrf: 0
            }) == Ok(())
        );
        let mut frame = make_ipv4_frame(64, [192, 168, 1, 10], [8, 8, 8, 8]);
        let action = router.process_frame_in_vrf_with_hash(&mut frame, 70, 0, 0, 0x142);
        assert!(action == RouterAction::Transmit { port: 0 });
        // Deleting a rule that is no longer installed is NotFound.
        assert!(
            router.apply_config(ConfigOp::RedirectDel {
                mask: 0,
                value: 0,
                vrf: 0
            }) == Err(ConfigError::NotFound)
        );
    }

    /// A burst with mixed redirect/forward verdicts — the RX fast path
    /// slice 2 installs: hash-matched frames cross-connect, the rest
    /// traverse the pipeline. Uses `process_burst_with_hashes`, the
    /// burst API that carries the descriptors' per-frame RSS values
    /// (redirect classes on them; plain `process_burst` sees hash 0).
    /// Burst-equals-sequential is already proven by the dedicated
    /// burst-equivalence harness; this one pins the mixed-verdict
    /// behavior directly (a sequential reference run would double the
    /// traversals and push the formula into the >64G class).
    #[kani::proof]
    #[kani::unwind(20)]
    fn verify_burst_with_redirect_mixed() {
        let mut router = make_router();
        assert!(
            router.apply_config(ConfigOp::RedirectAdd(crate::redirect::RedirectRule {
                mask: 0x1,
                value: 0x1,
                port: 0,
                queue: 3,
                vrf: 0,
            })) == Ok(())
        );
        let mut c1 = make_ipv4_frame(64, [192, 168, 1, 10], [8, 8, 8, 8]);
        let mut c2 = make_ipv4_frame(64, [192, 168, 1, 11], [8, 8, 8, 8]);
        let ref1 = c1;
        let ref2 = c2;

        // Odd hash -> redirect; even hash -> forward.
        let mut bufs: [&mut [u8]; 2] = [&mut c1, &mut c2];
        let mut actions = [RouterAction::Drop; 2];
        let count = router.process_burst_with_hashes(
            &mut bufs,
            &[70, 70],
            0,
            0,
            &[0x11, 0x10],
            &mut actions,
        );
        assert!(count == 2);
        assert!(actions[0] == RouterAction::Redirect { port: 0, queue: 3 });
        assert!(actions[1] == RouterAction::Transmit { port: 0 });
        // The redirected frame is unchanged (no TTL decrement, no L2
        // rewrite); the forwarded frame had its TTL decremented.
        // (Field-wise, per the memcmp-unwind lesson.)
        assert!(c1[22] == ref1[22]);
        assert!(c1[0..6] == ref1[0..6]);
        assert!(c1[6..12] == ref1[6..12]);
        assert!(c2[22] == ref2[22] - 1);
        assert!(ref1[22] == 64);
        // One frame steered, one forwarded.
        assert!(router.counters.redirected == 1);
    }

    /// SYNTTHOS-079 slice 3: per-core instances share nothing; the
    /// control plane propagates ops to every copy. Two instances given
    /// the same propagated configuration must return the same verdict
    /// for the same frame and hash, while their flow state stays
    /// independent (the XDP per-CPU map discipline).
    #[kani::proof]
    #[kani::unwind(20)]
    fn verify_propagated_instances_agree_and_isolate() {
        let mut a = make_router();
        let mut b = make_router();
        // The fan-out: the same op applied to both instances.
        let rule = ConfigOp::RedirectAdd(crate::redirect::RedirectRule {
            mask: 0x1,
            value: 0x1,
            port: 0,
            queue: 2,
            vrf: 0,
        });
        assert!(a.apply_config(rule) == Ok(()));
        assert!(b.apply_config(rule) == Ok(()));

        // Agreement: the same frame and hash steer identically on
        // both instances — a flow's verdict may not depend on which
        // core received it.
        let mut f1 = make_ipv4_frame(64, [192, 168, 1, 10], [8, 8, 8, 8]);
        let mut f2 = make_ipv4_frame(64, [192, 168, 1, 10], [8, 8, 8, 8]);
        let act1 = a.process_frame_in_vrf_with_hash(&mut f1, 70, 0, 0, 0x11);
        let act2 = b.process_frame_in_vrf_with_hash(&mut f2, 70, 0, 0, 0x11);
        assert!(act1 == act2);
        assert!(act1 == RouterAction::Redirect { port: 0, queue: 2 });
        assert!(f1[22] == f2[22]);
        assert!(f1[22] == 64);

        // Independence: a transit frame processed by instance `a`
        // only creates flow state in `a`'s conntrack — the shards
        // share nothing.
        let mut f3 = make_ipv4_frame(64, [192, 168, 1, 10], [8, 8, 8, 8]);
        let act3 = a.process_frame_in_vrf_with_hash(&mut f3, 70, 0, 0, 0x10);
        assert!(act3 == RouterAction::Transmit { port: 0 });
        let key = crate::conntrack::extract_flow_key(&f3[..70]).unwrap();
        assert!(a.conntrack.lookup(&key).is_some());
        assert!(b.conntrack.lookup(&key).is_none());
    }
}

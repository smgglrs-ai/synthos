//! The SynthOS verified router — MVP graph datapath.
//!
//! Functionally equivalent (not ported) to the core of DPDK grout's
//! graph router: Ethernet classification, 802.1Q VLAN ingress/egress,
//! ARP, IPv4 forwarding with FIB lookup, TTL decrement and checksum
//! refresh, conntrack + NAT/NAPT on the transit path, and ICMP error
//! generation — wired as a [`Graph`](crate::graph::Graph) and dispatched
//! through this struct's [`NodeSet`] implementation.
//!
//! Purity contract:
//! - All state (FIB, VLAN membership, ARP cache, conntrack, NAT/NAPT
//!   rules) is owned by the `Router` struct. No globals, no `static mut`,
//!   no I/O.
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
//!                 └─ IP_INPUT ──► NAT/NAPT ──► FIB ──► FWD ──► VLAN_OUT ──► ARP_OUT ──► Transmit
//!                                   │           │       │
//!                                   │           │       └─ TTL <= 1 ──► ERROR
//!                                   │           └─ miss ─────────────► ERROR
//!                                   └─ dst = us ──► Local
//! ```

use crate::conntrack::{self, FlowTable};
use crate::fib::Fib;
use crate::config::{ConfigError, ConfigOp};
use crate::graph::{EdgeId, Graph, NodeId, NodeSet, PacketMeta, EDGE_DROP};
use crate::icmp_error::{build_icmp_error, DropCounters, IcmpError};
use crate::arp::ArpCache;
use crate::nat::{self, NatTable, NaptTable};
use crate::ipv4;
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

// --- Edge ids (per node; edge 0 is the reserved drop/stop edge) ---

// RX
const EDGE_TO_VLAN: EdgeId = EdgeId(1);
// VLAN ingress: classify the (now untagged) inner frame
const EDGE_TO_ARP: EdgeId = EdgeId(1);
const EDGE_TO_IP: EdgeId = EdgeId(2);
// IP input
const EDGE_TO_NAT: EdgeId = EdgeId(1);
// NAT: after translation the destination may have changed, so the FIB
// lookup is deliberately placed *after* NAT.
const EDGE_FIB_LOOKUP: EdgeId = EdgeId(1);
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
    /// An ICMP error should be sent; `out_buffer()[..len]` holds it.
    IcmpError { len: u16 },
}

/// Size of the buffer for generated frames (ARP replies, ICMP errors).
/// An ICMP error is 70 bytes, an ARP reply 42 — 128 covers both.
const OUT_BUF_LEN: usize = 128;

pub struct Router {
    pub fib: Fib,
    pub vlan: VlanTable,
    pub arp: ArpCache,
    pub conntrack: FlowTable,
    pub nat: NatTable,
    pub napt: NaptTable,
    pub our_mac: [u8; 6],
    pub our_ip: [u8; 4],
    pub counters: DropCounters,
    action: RouterAction,
    /// Logical frame length after tagging/untagging. The driver uses
    /// this for `Transmit`/`Local`; generated frames carry their own
    /// length in the action.
    frame_len: u16,
    out_buf: [u8; OUT_BUF_LEN],
}

impl Router {
    pub fn new(our_mac: [u8; 6], our_ip: [u8; 4]) -> Self {
        Router {
            fib: Fib::new(),
            vlan: VlanTable::new(),
            arp: ArpCache::new(),
            conntrack: FlowTable::new(),
            nat: NatTable::new(),
            napt: NaptTable::new(),
            our_mac,
            our_ip,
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

        g.wire(rx, EDGE_TO_VLAN, vlan_in);
        g.wire(vlan_in, EDGE_TO_ARP, arp);
        g.wire(vlan_in, EDGE_TO_IP, ip);
        g.wire(ip, EDGE_TO_NAT, nat);
        g.wire(nat, EDGE_FIB_LOOKUP, fib);
        g.wire(fib, EDGE_FIB_HIT, fwd);
        g.wire(fib, EDGE_FIB_MISS, NODE_ERROR);
        g.wire(fwd, EDGE_TO_VLAN_OUT, vlan_out);
        g.wire(fwd, EDGE_TO_ERROR, NODE_ERROR);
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
        let len = len.min(buf.len() as u16);
        let mut meta = PacketMeta::new(len);
        meta.input_port = input_port;
        meta.vrf = vrf;
        self.action = RouterAction::Drop;
        self.frame_len = len;
        let graph = Self::build_graph();
        graph.run(self, NODE_RX, buf, &mut meta);
        self.finish_generated(&meta);
        self.commit_frame_len(&meta);
        self.action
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
            RouterAction::IcmpError { len } => (len as usize, meta.input_port),
            _ => return,
        };

        // The core only builds small generated frames (ARP = 42 bytes,
        // largest ICMP error = 70 bytes). Reject anything larger instead
        // of letting a corrupt length drive an unbounded tag shift.
        const GENERATED_FRAME_MAX: usize = 96;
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
            RouterAction::IcmpError { .. } => RouterAction::IcmpError { len: new_len },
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
            _ => EDGE_DROP,
        }
    }
}

impl Router {
    /// Entry node: hand the raw frame to VLAN ingress classification.
    fn node_rx(&mut self, _pkt: &[u8]) -> EdgeId {
        EDGE_TO_VLAN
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

    /// IPv4 input validation.
    ///
    /// Local delivery is decided *after* NAT: a NAPT return packet is
    /// addressed to the external (router) address, so it must be
    /// translated back to the internal host before the destination is
    /// compared with `our_ip`.
    fn node_ip_input(&mut self, pkt: &[u8], meta: &mut PacketMeta) -> EdgeId {
        let len = meta.len as usize;
        if len > pkt.len() {
            self.counters.increment_too_short();
            return EDGE_DROP;
        }
        let pkt = &pkt[..len];
        let info = match ipv4::parse(pkt) {
            Some(i) => i,
            None => {
                self.counters.increment_too_short();
                return EDGE_DROP;
            }
        };
        meta.protocol = info.protocol;
        meta.l4_offset = (ipv4::ETH_HDR_LEN + info.header_len) as u8;

        // Every IPv4 packet must have a valid header checksum.
        if !ipv4::verify_checksum(pkt) {
            self.counters.increment(IcmpError::BadChecksum);
            return EDGE_DROP;
        }

        EDGE_TO_NAT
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
                if port != 0
                    && !nat::translate(pkt, nat::NaptDirection::Outbound, ip, port)
                {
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
                    if !nat::translate(
                        pkt,
                        nat::NaptDirection::Outbound,
                        rule.external_ip,
                        port,
                    ) {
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
                if id != 0
                    && !nat::translate_icmp(pkt, nat::NaptDirection::Outbound, ip, id)
                {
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
                    if !nat::translate_icmp(
                        pkt,
                        nat::NaptDirection::Outbound,
                        rule.external_ip,
                        id,
                    ) {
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

    /// Next-hop resolution and Ethernet rewrite.
    fn node_arp_out(&mut self, pkt: &mut [u8], meta: &mut PacketMeta) -> EdgeId {
        match self.arp.lookup(&meta.next_hop) {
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
                match crate::arp::build_request(
                    &self.our_mac,
                    &self.our_ip,
                    &meta.next_hop,
                    &mut self.out_buf,
                ) {
                    Some(len) => {
                        self.action = RouterAction::ArpRequest { len: len as u16 };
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
    const GATEWAY: [u8; 4] = [10, 0, 2, 2];
    const GATEWAY_MAC: [u8; 6] = [0x11, 0x22, 0x33, 0x44, 0x55, 0x66];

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
        let mut r = Router::new(OUR_MAC, OUR_IP);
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
        assert!(router.conntrack.lookup(&crate::conntrack::extract_flow_key(&frame).unwrap()).is_some());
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
        let mut router = Router::new(OUR_MAC, OUR_IP);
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
        let mut router = Router::new(OUR_MAC, OUR_IP);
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
        frame[12] = 0x86; // IPv6 — not handled by the MVP
        frame[13] = 0xDD;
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
        assert!(router.conntrack.lookup_reverse(&crate::conntrack::FlowKey {
            src_ip: [8, 8, 8, 8],
            dst_ip: EXT_IP,
            src_port: 80,
            dst_port: 32768,
            protocol: 6,
        }).is_some());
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

    fn make_icmp_frame(
        src: [u8; 4],
        dst: [u8; 4],
        icmp_type: u8,
        id: u16,
        seq: u16,
    ) -> [u8; 42] {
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
    #[kani::proof]
    #[kani::unwind(20)]
    fn verify_process_in_vrf_selects_partition() {
        let mut router = make_vrf_router();

        let mut frame0 = make_ipv4_frame(64, [192, 168, 1, 10], [8, 8, 8, 8]);
        assert!(router.process_in_vrf(&mut frame0, 0) == RouterAction::Transmit { port: 0 });
        assert!(frame0[0..6] == GATEWAY_MAC);

        let mut frame1 = make_ipv4_frame(64, [192, 168, 1, 10], [8, 8, 8, 8]);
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
        let mut router = Router::new(OUR_MAC, OUR_IP);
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
        let mut router = Router::new(OUR_MAC, OUR_IP);
        let route = Route {
            network: [0, 0, 0, 0],
            prefix_len: 0,
            next_hop: [10, 0, 2, 2],
            port: 0,
            vrf: 0,
        };
        assert!(router.apply_config(ConfigOp::RouteAdd(route)) == Ok(()));
        assert!(router.fib.lookup(&[8, 8, 8, 8], 0).is_some());

        assert!(router.apply_config(ConfigOp::RouteDel {
            network: [0, 0, 0, 0],
            prefix_len: 0,
            vrf: 0,
        }) == Ok(()));
        assert!(router.fib.lookup(&[8, 8, 8, 8], 0).is_none());
    }

    #[kani::proof]
    #[kani::unwind(8)]
    fn verify_apply_config_missing_delete_is_not_found() {
        let mut router = Router::new(OUR_MAC, OUR_IP);
        assert!(router.apply_config(ConfigOp::RouteDel {
            network: [10, 0, 0, 0],
            prefix_len: 8,
            vrf: 0,
        }) == Err(ConfigError::NotFound));
        assert!(router.fib.route_count() == 0);
    }

    #[kani::proof]
    #[kani::unwind(8)]
    fn verify_apply_config_table_full_is_reported() {
        let mut router = Router::new(OUR_MAC, OUR_IP);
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
        assert!(router.apply_config(ConfigOp::RouteAdd(Route {
            network: [10, 9, 9, 0],
            prefix_len: 24,
            next_hop: [1, 1, 1, 1],
            port: 0,
            vrf: 0,
        })) == Err(ConfigError::TableFull));
    }

    /// Config-driven routes are partitioned by VRF exactly like direct
    /// table writes: same prefix, two domains, two next hops.
    #[kani::proof]
    #[kani::unwind(8)]
    fn verify_apply_config_route_vrf_isolation() {
        let mut router = Router::new(OUR_MAC, OUR_IP);
        assert!(router.apply_config(ConfigOp::RouteAdd(Route {
            network: [0, 0, 0, 0],
            prefix_len: 0,
            next_hop: GATEWAY,
            port: 0,
            vrf: 0,
        })) == Ok(()));
        assert!(router.apply_config(ConfigOp::RouteAdd(Route {
            network: [0, 0, 0, 0],
            prefix_len: 0,
            next_hop: [10, 0, 3, 2],
            port: 1,
            vrf: 1,
        })) == Ok(()));
        assert!(router.fib.route_count() == 2);

        let hit = router.fib.lookup(&[8, 8, 8, 8], 1).unwrap();
        assert!(hit.0 == [10, 0, 3, 2] && hit.1 == 1);
        // Deleting the vrf-0 route leaves the vrf-1 route intact.
        assert!(router.apply_config(ConfigOp::RouteDel {
            network: [0, 0, 0, 0],
            prefix_len: 0,
            vrf: 0,
        }) == Ok(()));
        assert!(router.fib.lookup(&[8, 8, 8, 8], 0).is_none());
        assert!(router.fib.lookup(&[8, 8, 8, 8], 1).is_some());
    }

    // --------------------------- VLAN harnesses ---------------------------

    fn make_vlan_router() -> Router {
        let mut r = Router::new(OUR_MAC, OUR_IP);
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
    #[kani::unwind(90)]
    fn verify_vlan_access_to_trunk_retags() {
        let mut router = make_vlan_router();
        assert!(router.vlan.add_rule(vlan_rule(0, 10, VlanMode::Access)));
        assert!(router.vlan.add_rule(vlan_rule(1, 10, VlanMode::Trunk)));

        let base = make_ipv4_frame(64, [192, 168, 1, 10], [8, 8, 8, 8]);
        let mut buf = with_headroom(&base);
        let action = router.process_frame_in_vrf(&mut buf, 70, 0, 0);

        assert!(action == RouterAction::Transmit { port: 1 });
        assert!(router.frame_len() == 74);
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
    #[kani::unwind(90)]
    fn verify_vlan_trunk_to_access_strips() {
        let mut router = make_vlan_router();
        assert!(router.vlan.add_rule(vlan_rule(0, 10, VlanMode::Trunk)));
        assert!(router.vlan.add_rule(vlan_rule(1, 10, VlanMode::Access)));

        let base = make_ipv4_frame(64, [192, 168, 1, 10], [8, 8, 8, 8]);
        let mut buf = with_headroom(&base);
        assert!(crate::vlan::push_tag(&mut buf, 70, 10) == Some(74));

        let action = router.process_frame_in_vrf(&mut buf, 74, 0, 0);

        assert!(action == RouterAction::Transmit { port: 1 });
        assert!(router.frame_len() == 70);
        assert!(buf[0..6] == GATEWAY_MAC);
        assert!(buf[12] == 0x08 && buf[13] == 0x00);
        assert!(buf[22] == 63);
        assert!(crate::ipv4::verify_checksum(&buf[..70]));
    }

    /// A tag the ingress port does not carry is dropped, not stripped.
    #[kani::proof]
    #[kani::unwind(90)]
    fn verify_vlan_unknown_ingress_tag_is_dropped() {
        let mut router = make_vlan_router();
        assert!(router.vlan.add_rule(vlan_rule(0, 10, VlanMode::Trunk)));

        let base = make_ipv4_frame(64, [192, 168, 1, 10], [8, 8, 8, 8]);
        let mut buf = with_headroom(&base);
        assert!(crate::vlan::push_tag(&mut buf, 70, 20) == Some(74));

        assert!(router.process_frame_in_vrf(&mut buf, 74, 0, 0) == RouterAction::Drop);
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
    #[kani::unwind(40)]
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
    #[kani::unwind(90)]
    fn verify_vlan_tagged_without_config_is_dropped() {
        let mut router = make_router();
        let base = make_ipv4_frame(64, [192, 168, 1, 10], [8, 8, 8, 8]);
        let mut buf = with_headroom(&base);
        assert!(crate::vlan::push_tag(&mut buf, 70, 10) == Some(74));

        assert!(router.process_frame_in_vrf(&mut buf, 74, 0, 0) == RouterAction::Drop);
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
    #[kani::unwind(90)]
    fn verify_vlan_local_delivery_is_untagged() {
        let mut router = make_router();
        assert!(router.vlan.add_rule(vlan_rule(0, 10, VlanMode::Trunk)));

        let base = make_ipv4_frame(64, [192, 168, 1, 10], OUR_IP);
        let mut buf = with_headroom(&base);
        assert!(crate::vlan::push_tag(&mut buf, 70, 10) == Some(74));

        let action = router.process_frame_in_vrf(&mut buf, 74, 0, 0);
        assert!(action == RouterAction::Local);
        assert!(router.frame_len() == 70);
        assert!(buf[12] == 0x08 && buf[13] == 0x00);
        assert!(buf[30..34] == OUR_IP);
    }

    /// An ICMP error generated for a tagged frame is tagged on the way
    /// back out the same port.
    #[kani::proof]
    #[kani::unwind(90)]
    fn verify_vlan_icmp_error_is_tagged() {
        let mut router = Router::new(OUR_MAC, OUR_IP);
        assert!(router.vlan.add_rule(vlan_rule(0, 10, VlanMode::Trunk)));

        let base = make_ipv4_frame(64, [192, 168, 1, 10], [8, 8, 8, 8]);
        let mut buf = with_headroom(&base);
        assert!(crate::vlan::push_tag(&mut buf, 70, 10) == Some(74));

        // No FIB route: destination unreachable.
        let action = router.process_frame_in_vrf(&mut buf, 74, 0, 0);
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
    #[kani::unwind(90)]
    fn verify_vlan_arp_request_uses_output_port() {
        let mut router = Router::new(OUR_MAC, OUR_IP);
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

        let base = make_ipv4_frame(64, [192, 168, 1, 10], [8, 8, 8, 8]);
        let mut buf = with_headroom(&base);
        let action = router.process_frame_in_vrf(&mut buf, 70, 0, 0);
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
        let mut router = Router::new(OUR_MAC, OUR_IP);
        assert!(router.apply_config(ConfigOp::VlanAdd(vlan_rule(
            0,
            10,
            VlanMode::Trunk
        ))) == Ok(()));
        assert!(router.vlan.ingress(0, crate::vlan::VlanTag::Tagged(10)).is_some());

        // Re-adding the identical rule is idempotent; conflicting mode is
        // reported as a full/refused insert.
        assert!(router.apply_config(ConfigOp::VlanAdd(vlan_rule(
            0,
            10,
            VlanMode::Trunk
        ))) == Ok(()));
        assert!(router.apply_config(ConfigOp::VlanAdd(vlan_rule(
            0,
            10,
            VlanMode::Access
        ))) == Err(ConfigError::TableFull));

        assert!(router.apply_config(ConfigOp::VlanDel { port: 0, vid: 10 }) == Ok(()));
        assert!(router.vlan.is_empty());
        assert!(router.apply_config(ConfigOp::VlanDel { port: 0, vid: 10 })
            == Err(ConfigError::NotFound));
    }
}

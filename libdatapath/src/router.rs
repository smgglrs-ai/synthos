//! The SynthOS verified router — MVP graph datapath.
//!
//! Functionally equivalent (not ported) to the core of DPDK grout's
//! graph router: Ethernet classification, ARP, IPv4 forwarding with
//! FIB lookup, TTL decrement and checksum refresh, conntrack + NAT on
//! the transit path, and ICMP error generation — wired as a
//! [`Graph`](crate::graph::Graph) and dispatched through this struct's
//! [`NodeSet`] implementation.
//!
//! Purity contract:
//! - All state (FIB, ARP cache, conntrack, NAT rules) is owned by the
//!   `Router` struct. No globals, no `static mut`, no I/O.
//! - [`Router::process`] returns a [`RouterAction`] describing what the
//!   driver should do; the router never sends anything itself.
//! - The frame is only ever rewritten in place; its length never
//!   changes on the MVP path (no encapsulation).
//!
//! Graph topology (edges not shown stop processing):
//!
//! ```text
//!            ┌─ ARP ──► (learn / reply / local)
//! RX ────────┤
//!            └─ IP_INPUT ──► FIB ──► NAT ──► FWD ──► ARP_OUT ──► Transmit
//!                 │           │                        │
//!                 │           └─ miss ──► ERROR ◄──────┘ (TTL exceeded)
//!                 └─ our IP ──► Local
//! ```

use crate::conntrack::{self, FlowTable};
use crate::fib::Fib;
use crate::graph::{EdgeId, Graph, NodeId, NodeSet, PacketMeta, EDGE_DROP, EDGE_PASS};
use crate::icmp_error::{build_icmp_error, DropCounters, IcmpError};
use crate::arp::ArpCache;
use crate::nat::NatTable;
use crate::ipv4;

// --- Node ids (sequential; must match `build_graph` insertion order) ---

pub const NODE_RX: NodeId = NodeId(0);
pub const NODE_ARP: NodeId = NodeId(1);
pub const NODE_IP_INPUT: NodeId = NodeId(2);
pub const NODE_FIB: NodeId = NodeId(3);
pub const NODE_NAT: NodeId = NodeId(4);
pub const NODE_FWD: NodeId = NodeId(5);
pub const NODE_ARP_OUT: NodeId = NodeId(6);
pub const NODE_ERROR: NodeId = NodeId(7);

// --- Edge ids (per node; edge 0 is the reserved drop/stop edge) ---

// RX
const EDGE_TO_ARP: EdgeId = EdgeId(1);
const EDGE_TO_IP: EdgeId = EdgeId(2);
// IP input
const EDGE_TO_FIB: EdgeId = EdgeId(1);
const EDGE_TO_ERROR: EdgeId = EdgeId(2);
// FIB lookup
const EDGE_FIB_HIT: EdgeId = EdgeId(1);
const EDGE_FIB_MISS: EdgeId = EdgeId(2);
// Forwarding rewrite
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
    /// The next hop's MAC is unknown; the driver should send an ARP
    /// request for `target` (the original packet is dropped — a full
    /// implementation would queue it; documented limitation).
    ArpRequest { target: [u8; 4] },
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
    pub arp: ArpCache,
    pub conntrack: FlowTable,
    pub nat: NatTable,
    pub our_mac: [u8; 6],
    pub our_ip: [u8; 4],
    pub counters: DropCounters,
    action: RouterAction,
    out_buf: [u8; OUT_BUF_LEN],
}

impl Router {
    pub fn new(our_mac: [u8; 6], our_ip: [u8; 4]) -> Self {
        Router {
            fib: Fib::new(),
            arp: ArpCache::new(),
            conntrack: FlowTable::new(),
            nat: NatTable::new(),
            our_mac,
            our_ip,
            counters: DropCounters::new(),
            action: RouterAction::Drop,
            out_buf: [0; OUT_BUF_LEN],
        }
    }

    /// Buffer holding the frame referenced by `ArpReply`/`IcmpError`.
    pub fn out_buffer(&self) -> &[u8] {
        &self.out_buf
    }

    pub fn action(&self) -> RouterAction {
        self.action
    }

    /// The router's wiring. Node behavior lives in the `NodeSet` impl;
    /// this is pure data, rebuilt per packet (a const table once Rust
    /// allows const indexing writes through `wire`; the cost is 128
    /// byte-writes, negligible next to the checksum loops).
    pub fn build_graph() -> Graph {
        let mut g = Graph::new();
        let rx = g.add_node();
        let arp = g.add_node();
        let ip = g.add_node();
        let fib = g.add_node();
        let nat = g.add_node();
        let fwd = g.add_node();
        let arp_out = g.add_node();
        let _err = g.add_node();

        g.wire(rx, EDGE_TO_ARP, arp);
        g.wire(rx, EDGE_TO_IP, ip);
        g.wire(ip, EDGE_TO_FIB, fib);
        g.wire(ip, EDGE_TO_ERROR, NODE_ERROR);
        g.wire(fib, EDGE_FIB_HIT, nat);
        g.wire(fib, EDGE_FIB_MISS, NODE_ERROR);
        g.wire(nat, EDGE_PASS, fwd);
        g.wire(fwd, EDGE_TO_ARP_OUT, arp_out);
        g.wire(fwd, EDGE_TO_ERROR, NODE_ERROR);
        g
    }

    /// Run one frame through the router graph.
    ///
    /// The frame may be rewritten in place (NAT, TTL, next-hop MAC);
    /// its length never changes. The returned action tells the driver
    /// what to do with the frame and with `out_buffer()`.
    pub fn process(&mut self, pkt: &mut [u8]) -> RouterAction {
        let mut meta = PacketMeta::new(pkt.len() as u16);
        self.action = RouterAction::Drop;
        let graph = Self::build_graph();
        graph.run(self, NODE_RX, pkt, &mut meta);
        self.action
    }
}

impl NodeSet for Router {
    fn dispatch(&mut self, node: NodeId, pkt: &mut [u8], meta: &mut PacketMeta) -> EdgeId {
        match node {
            NODE_RX => self.node_rx(pkt),
            NODE_ARP => self.node_arp(pkt),
            NODE_IP_INPUT => self.node_ip_input(pkt, meta),
            NODE_FIB => self.node_fib(pkt, meta),
            NODE_NAT => self.node_nat(pkt, meta),
            NODE_FWD => self.node_fwd(pkt, meta),
            NODE_ARP_OUT => self.node_arp_out(pkt, meta),
            NODE_ERROR => self.node_error(pkt, meta),
            _ => EDGE_DROP,
        }
    }
}

impl Router {
    /// Ethernet classification: ARP and IPv4 continue, everything else
    /// (including runts) is dropped.
    fn node_rx(&mut self, pkt: &[u8]) -> EdgeId {
        match ipv4::ethertype(pkt) {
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
    fn node_arp(&mut self, pkt: &[u8]) -> EdgeId {
        let parsed = match crate::arp::parse(pkt) {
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

    /// IPv4 input validation and local delivery decision.
    fn node_ip_input(&mut self, pkt: &[u8], meta: &mut PacketMeta) -> EdgeId {
        let info = match ipv4::parse(pkt) {
            Some(i) => i,
            None => {
                self.counters.increment_too_short();
                return EDGE_DROP;
            }
        };
        meta.protocol = info.protocol;
        meta.l4_offset = (ipv4::ETH_HDR_LEN + info.header_len) as u8;

        // Addressed to us → local delivery (the local stack, smoltcp,
        // validates the checksum itself).
        if info.dst_ip == self.our_ip {
            self.action = RouterAction::Local;
            return EDGE_DROP;
        }

        // Transit traffic must have a valid header checksum.
        if !ipv4::verify_checksum(pkt) {
            self.counters.increment(IcmpError::BadChecksum);
            return EDGE_DROP;
        }

        EDGE_TO_FIB
    }

    /// Forwarding lookup: longest-prefix match in the FIB.
    fn node_fib(&mut self, pkt: &[u8], meta: &mut PacketMeta) -> EdgeId {
        // node_ip_input validated the frame, so the destination IP is
        // at a fixed offset.
        let dst_ip = [pkt[30], pkt[31], pkt[32], pkt[33]];
        match self.fib.lookup(&dst_ip) {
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

    /// Conntrack + NAT on the transit path.
    fn node_nat(&mut self, pkt: &mut [u8], meta: &mut PacketMeta) -> EdgeId {
        // Track the flow (5-tuple, TCP/UDP only)
        if let Some(key) = conntrack::extract_flow_key(pkt) {
            match self.conntrack.lookup(&key) {
                Some((idx, _state)) => {
                    self.conntrack.count_packet(idx);
                    meta.flow_id = idx as u32;
                }
                None => {
                    let rev = conntrack::reverse_flow_key(&key);
                    if let Some(idx) = self.conntrack.insert(key, rev) {
                        meta.flow_id = idx as u32;
                    }
                }
            }
        }

        // Apply any matching NAT translation (in place + checksum)
        let _ = self.nat.apply(pkt);

        EDGE_PASS
    }

    /// Forwarding rewrite: TTL decrement + checksum refresh.
    /// Error counting happens once, in the error node.
    fn node_fwd(&mut self, pkt: &mut [u8], meta: &mut PacketMeta) -> EdgeId {
        match ipv4::forward_rewrite(pkt) {
            Ok(()) => EDGE_TO_ARP_OUT,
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
                self.action = RouterAction::ArpRequest {
                    target: meta.next_hop,
                };
                EDGE_DROP
            }
        }
    }

    /// ICMP error generation into the out buffer.
    fn node_error(&mut self, pkt: &[u8], meta: &mut PacketMeta) -> EdgeId {
        let error = match meta.error_code {
            ERROR_UNREACHABLE => IcmpError::DestUnreachable(0),
            ERROR_TTL_EXCEEDED => IcmpError::TimeExceeded,
            _ => return EDGE_DROP,
        };
        self.counters.increment(error);
        match build_icmp_error(pkt, error, &self.our_ip, &mut self.out_buf) {
            Some(len) => {
                self.action = RouterAction::IcmpError { len: len as u16 };
            }
            None => self.action = RouterAction::Drop,
        }
        EDGE_DROP
    }
}

#[cfg(kani)]
mod verification {
    use super::*;
    use crate::fib::Route;
    use crate::nat::{NatDirection, NatRule};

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
        });
        // No ARP entry for the gateway
        let mut frame = make_ipv4_frame(64, [192, 168, 1, 10], [8, 8, 8, 8]);
        let action = router.process(&mut frame);
        assert!(action == RouterAction::ArpRequest { target: GATEWAY });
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
}

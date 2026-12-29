//! Packet-processing graph — SynthOS pure equivalent of rte_graph.
//!
//! Grout (DPDK) models a router as nodes connected by typed edges, with
//! burst processing dispatched through registered C callbacks. The pure
//! SynthOS model keeps the *graph as data* but replaces callback
//! registration with the [`NodeSet`] trait: node behavior is a `match` in
//! the implementing struct, so dispatch is a plain enum-style branch that
//! Kani can reason about, with no function pointers and no global state.
//!
//! Termination is structural: `run` executes at most `MAX_NODES` hops,
//! so even a mis-wired cyclic graph returns.

/// Identifies one outgoing edge of a node. Edge 0 is reserved as the
/// drop/stop edge; nodes pick their own edge numbering.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EdgeId(pub u8);

/// The drop/stop edge. A node returning this ends packet processing.
pub const EDGE_DROP: EdgeId = EdgeId(0);

/// Generic "continue" edge shared by single-exit nodes.
pub const EDGE_PASS: EdgeId = EdgeId(1);

/// Identifies a node within a graph.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NodeId(pub u8);

/// Per-packet metadata flowing alongside the frame through the graph.
///
/// Nodes read and enrich this instead of re-parsing the frame at every
/// step (the packet-processing analogue of grout's `rte_mbuf` fields).
#[derive(Debug, Clone, Copy)]
pub struct PacketMeta {
    pub len: u16,
    pub input_port: u8,
    /// Output port chosen by the forwarding lookup.
    pub output_port: u8,
    pub l3_offset: u8,
    pub l4_offset: u8,
    pub protocol: u8,
    pub flags: u8,
    pub error_code: u8,
    pub flow_id: u32,
    /// Next-hop IP chosen by the forwarding lookup (IPv4).
    pub next_hop: [u8; 4],
    /// Next-hop IP chosen by the forwarding lookup (IPv6).
    pub next_hop6: [u8; 16],
    /// True while the frame is on the IPv6 path; selects which FIB and
    /// neighbor table the shared downstream nodes consult.
    pub is_ipv6: bool,
    /// Virtual routing domain this packet is classified into. Route
    /// lookup is restricted to this VRF; 0 is the default.
    pub vrf: u8,
    /// 802.1Q VLAN the frame belongs to; 0 means the untagged domain
    /// (an unconfigured router, or a port with no access VLAN).
    pub vlan: u16,
    /// The NIC's receive-side hashing (RSS) value for this frame, as
    /// landed by the driver from the descriptor writeback. Zero when
    /// the hardware did not classify the frame (non-IP traffic, or a
    /// NIC without RSS). Steering decisions should consume this
    /// instead of re-parsing the header — "metadata in, not parsing
    /// in" (SYNTHOS-079).
    pub rx_hash: u32,
}

impl PacketMeta {
    pub const fn new(len: u16) -> Self {
        PacketMeta {
            len,
            input_port: 0,
            output_port: 0,
            l3_offset: 14,
            l4_offset: 34,
            protocol: 0,
            flags: 0,
            error_code: 0,
            flow_id: 0,
            next_hop: [0; 4],
            next_hop6: [0; 16],
            is_ipv6: false,
            vrf: 0,
            vlan: 0,
            rx_hash: 0,
        }
    }
}

/// A collection of node behaviors, dispatched by node id.
///
/// Implementations are expected to be a `match` over the node id —
/// this is the pure, verifiable replacement for grout's node
/// registration callbacks.
pub trait NodeSet {
    fn dispatch(&mut self, node: NodeId, pkt: &mut [u8], meta: &mut PacketMeta) -> EdgeId;
}

const MAX_NODES: usize = 24;
const MAX_EDGES_PER_NODE: usize = 8;

/// The wiring table: which node follows which edge of which node.
///
/// The graph owns no behavior — behavior lives in the [`NodeSet`]. This
/// separation mirrors the SynthOS principle that *policy is data,
/// mechanism is code*: wiring is configuration, checked and applied
/// before the datapath runs.
pub struct Graph {
    edges: [[Option<NodeId>; MAX_EDGES_PER_NODE]; MAX_NODES],
    node_count: u8,
}

impl Graph {
    pub const fn new() -> Self {
        Graph {
            edges: [[None; MAX_EDGES_PER_NODE]; MAX_NODES],
            node_count: 0,
        }
    }

    /// Reserve a node id. Ids are handed out sequentially from 0.
    pub fn add_node(&mut self) -> NodeId {
        let id = self.node_count;
        if (id as usize) < MAX_NODES {
            self.node_count += 1;
        }
        NodeId(id)
    }

    pub fn node_count(&self) -> u8 {
        self.node_count
    }

    /// Wire `edge` of node `from` to node `to`. Fails (returns false) on
    /// out-of-range ids or wiring to a node that was never added.
    pub fn wire(&mut self, from: NodeId, edge: EdgeId, to: NodeId) -> bool {
        let from_idx = from.0 as usize;
        let edge_idx = edge.0 as usize;
        if from_idx >= MAX_NODES
            || edge_idx >= MAX_EDGES_PER_NODE
            || to.0 as usize >= self.node_count as usize
        {
            return false;
        }
        let row = &mut self.edges[from_idx];
        row[edge_idx] = Some(to);
        true
    }

    /// Run a packet through the graph starting at `entry`.
    ///
    /// Terminates after at most `MAX_NODES` hops regardless of wiring,
    /// including cycles. Processing also stops when a node returns
    /// [`EDGE_DROP`] or selects an unwired edge — the caller observes
    /// the effect through `meta` and the node set's own state.
    pub fn run<N: NodeSet>(
        &self,
        ns: &mut N,
        entry: NodeId,
        pkt: &mut [u8],
        meta: &mut PacketMeta,
    ) {
        let mut current = entry;
        let mut hops = 0u8;

        while hops < MAX_NODES as u8 {
            if current.0 >= self.node_count {
                return;
            }

            let edge = ns.dispatch(current, pkt, meta);

            if edge == EDGE_DROP {
                return;
            }

            let edge_idx = edge.0 as usize;
            if edge_idx >= MAX_EDGES_PER_NODE {
                return;
            }

            match self.edges[current.0 as usize][edge_idx] {
                Some(next) => current = next,
                None => return,
            }

            hops += 1;
        }
    }
}

impl Default for Graph {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(kani)]
mod verification {
    use super::*;

    /// A node set whose behavior is selected by a mode field — this is
    /// exactly how the router dispatches (match on node id).
    struct TestSet {
        mode: u8,
        dispatches: u8,
    }

    impl NodeSet for TestSet {
        fn dispatch(&mut self, node: NodeId, _pkt: &mut [u8], _meta: &mut PacketMeta) -> EdgeId {
            self.dispatches += 1;
            match self.mode {
                0 => EDGE_DROP,
                1 => EDGE_PASS,
                2 => EdgeId(7), // out-of-range edge
                _ => EdgeId(2), // in range but unwired
            }
        }
    }

    fn wire_three(g: &mut Graph) -> (NodeId, NodeId, NodeId) {
        let a = g.add_node();
        let b = g.add_node();
        let c = g.add_node();
        g.wire(a, EDGE_PASS, b);
        g.wire(b, EDGE_PASS, c);
        (a, b, c)
    }

    #[kani::proof]
    fn verify_graph_terminates() {
        let mut g = Graph::new();
        let (a, _b, _c) = wire_three(&mut g);
        let mut ns = TestSet {
            mode: 1,
            dispatches: 0,
        };
        let mut pkt = [0u8; 32];
        let mut meta = PacketMeta::new(32);
        g.run(&mut ns, a, &mut pkt, &mut meta);
        assert!(ns.dispatches == 3);
    }

    #[kani::proof]
    fn verify_drop_edge_stops() {
        let mut g = Graph::new();
        let (a, b, _c) = wire_three(&mut g);
        let mut ns = TestSet {
            mode: 0,
            dispatches: 0,
        };
        let mut pkt = [0u8; 32];
        let mut meta = PacketMeta::new(32);
        g.run(&mut ns, a, &mut pkt, &mut meta);
        assert!(ns.dispatches == 1);
        // b was never dispatched even though wired
        assert!(b.0 == 1);
    }

    #[kani::proof]
    fn verify_unwired_edge_stops() {
        let mut g = Graph::new();
        let a = g.add_node();
        // Edge 2 is in range but not wired — should stop after one dispatch
        let mut ns = TestSet {
            mode: 3,
            dispatches: 0,
        };
        let mut pkt = [0u8; 32];
        let mut meta = PacketMeta::new(32);
        g.run(&mut ns, a, &mut pkt, &mut meta);
        assert!(ns.dispatches == 1);
    }

    #[kani::proof]
    fn verify_out_of_range_edge_stops() {
        let mut g = Graph::new();
        let a = g.add_node();
        let mut ns = TestSet {
            mode: 2,
            dispatches: 0,
        };
        let mut pkt = [0u8; 32];
        let mut meta = PacketMeta::new(32);
        g.run(&mut ns, a, &mut pkt, &mut meta);
        assert!(ns.dispatches == 1);
    }

    #[kani::proof]
    #[kani::unwind(18)]
    fn verify_cycle_terminates() {
        let mut g = Graph::new();
        let a = g.add_node();
        let b = g.add_node();
        // Create a cycle: a→b→a
        g.wire(a, EDGE_PASS, b);
        g.wire(b, EDGE_PASS, a);
        let mut ns = TestSet {
            mode: 1,
            dispatches: 0,
        };
        let mut pkt = [0u8; 32];
        let mut meta = PacketMeta::new(32);
        g.run(&mut ns, a, &mut pkt, &mut meta);
        // Should terminate due to max hops (16), not loop forever
        assert!(ns.dispatches == 16);
    }

    #[kani::proof]
    fn verify_wire_rejects_unknown_target() {
        let mut g = Graph::new();
        let a = g.add_node();
        // Node 5 was never added
        assert!(!g.wire(a, EDGE_PASS, NodeId(5)));
        assert!(g.wire(a, EDGE_PASS, NodeId(0)));
    }

    #[kani::proof]
    fn verify_entry_beyond_count_stops() {
        let mut g = Graph::new();
        let _a = g.add_node();
        let mut ns = TestSet {
            mode: 1,
            dispatches: 0,
        };
        let mut pkt = [0u8; 32];
        let mut meta = PacketMeta::new(32);
        g.run(&mut ns, NodeId(9), &mut pkt, &mut meta);
        assert!(ns.dispatches == 0);
    }

    #[kani::proof]
    fn verify_meta_preserved_on_drop() {
        let mut g = Graph::new();
        let a = g.add_node();
        let mut ns = TestSet {
            mode: 0,
            dispatches: 0,
        };
        let mut pkt = [0u8; 32];
        let mut meta = PacketMeta::new(32);
        meta.input_port = 7;
        meta.protocol = 6;
        g.run(&mut ns, a, &mut pkt, &mut meta);
        assert!(meta.input_port == 7);
        assert!(meta.protocol == 6);
    }
}

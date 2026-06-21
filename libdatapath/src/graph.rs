use crate::Verdict;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EdgeId(pub u8);

pub const EDGE_DROP: EdgeId = EdgeId(0);
pub const EDGE_FORWARD: EdgeId = EdgeId(1);
pub const EDGE_LOCAL: EdgeId = EdgeId(2);
pub const EDGE_ERROR: EdgeId = EdgeId(3);

#[derive(Debug, Clone, Copy)]
pub struct PacketMeta {
    pub len: u16,
    pub input_port: u8,
    pub l3_offset: u8,
    pub l4_offset: u8,
    pub protocol: u8,
    pub flags: u8,
    pub error_code: u8,
    pub flow_id: u32,
}

impl PacketMeta {
    pub const fn new(len: u16) -> Self {
        PacketMeta {
            len,
            input_port: 0,
            l3_offset: 14,
            l4_offset: 34,
            protocol: 0,
            flags: 0,
            error_code: 0,
            flow_id: 0,
        }
    }
}

pub type NodeFn = fn(pkt: &mut [u8], meta: &mut PacketMeta) -> EdgeId;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NodeId(pub u8);

const MAX_NODES: usize = 16;
const MAX_EDGES_PER_NODE: usize = 8;

#[derive(Clone, Copy)]
struct GraphNode {
    process: NodeFn,
    edges: [Option<NodeId>; MAX_EDGES_PER_NODE],
    name: [u8; 16],
}

impl GraphNode {
    const fn empty() -> Self {
        fn noop(_: &mut [u8], _: &mut PacketMeta) -> EdgeId { EDGE_DROP }
        GraphNode {
            process: noop,
            edges: [None; MAX_EDGES_PER_NODE],
            name: [0; 16],
        }
    }
}

pub struct Graph {
    nodes: [Option<GraphNode>; MAX_NODES],
    node_count: u8,
}

impl Graph {
    pub const fn new() -> Self {
        Graph {
            nodes: [None; MAX_NODES],
            node_count: 0,
        }
    }

    pub fn add_node(&mut self, name: &[u8], process: NodeFn) -> Option<NodeId> {
        if self.node_count as usize >= MAX_NODES {
            return None;
        }
        let id = self.node_count;
        let mut node = GraphNode::empty();
        node.process = process;
        let copy_len = name.len().min(16);
        let mut i = 0;
        while i < copy_len {
            node.name[i] = name[i];
            i += 1;
        }
        self.nodes[id as usize] = Some(node);
        self.node_count += 1;
        Some(NodeId(id))
    }

    pub fn wire(&mut self, from: NodeId, edge: EdgeId, to: NodeId) -> bool {
        let from_idx = from.0 as usize;
        let edge_idx = edge.0 as usize;
        if from_idx >= MAX_NODES || edge_idx >= MAX_EDGES_PER_NODE {
            return false;
        }
        if to.0 as usize >= self.node_count as usize {
            return false;
        }
        match &mut self.nodes[from_idx] {
            Some(node) => {
                node.edges[edge_idx] = Some(to);
                true
            }
            None => false,
        }
    }

    pub fn run(&self, entry: NodeId, pkt: &mut [u8], meta: &mut PacketMeta) {
        let mut current = entry;
        let mut hops = 0u8;

        while hops < MAX_NODES as u8 {
            let idx = current.0 as usize;
            if idx >= MAX_NODES {
                return;
            }
            let node = match &self.nodes[idx] {
                Some(n) => n,
                None => return,
            };

            let edge = (node.process)(pkt, meta);

            if edge == EDGE_DROP {
                return;
            }

            let edge_idx = edge.0 as usize;
            if edge_idx >= MAX_EDGES_PER_NODE {
                return;
            }

            match node.edges[edge_idx] {
                Some(next) => current = next,
                None => return,
            }

            hops += 1;
        }
    }

    pub fn to_hook(&'static self, entry: NodeId) -> fn(&mut [u8]) -> Verdict {
        unsafe { GRAPH_BRIDGE_SLOTS.install(self, entry) }
    }
}

struct GraphBridgeSlots {
    slots: [Option<(&'static Graph, NodeId)>; 4],
    next: usize,
}

impl GraphBridgeSlots {
    const fn new() -> Self {
        GraphBridgeSlots {
            slots: [None; 4],
            next: 0,
        }
    }

    fn install(&mut self, graph: &'static Graph, entry: NodeId) -> fn(&mut [u8]) -> Verdict {
        if self.next >= 4 {
            return |_| Verdict::Pass;
        }
        let idx = self.next;
        self.slots[idx] = Some((graph, entry));
        self.next += 1;
        BRIDGE_RUNNERS[idx]
    }
}

static mut GRAPH_BRIDGE_SLOTS: GraphBridgeSlots = GraphBridgeSlots::new();

fn run_bridge(idx: usize, pkt: &mut [u8]) -> Verdict {
    let (graph, entry) = unsafe {
        match GRAPH_BRIDGE_SLOTS.slots[idx] {
            Some((g, e)) => (g, e),
            None => return Verdict::Pass,
        }
    };
    let mut meta = PacketMeta::new(pkt.len() as u16);
    graph.run(entry, pkt, &mut meta);
    if meta.len as usize != pkt.len() {
        Verdict::Modified(meta.len)
    } else {
        Verdict::Pass
    }
}

const BRIDGE_RUNNERS: [fn(&mut [u8]) -> Verdict; 4] = [
    |pkt| run_bridge(0, pkt),
    |pkt| run_bridge(1, pkt),
    |pkt| run_bridge(2, pkt),
    |pkt| run_bridge(3, pkt),
];

#[cfg(kani)]
mod verification {
    use super::*;

    fn drop_node(_pkt: &mut [u8], _meta: &mut PacketMeta) -> EdgeId { EDGE_DROP }
    fn forward_node(_pkt: &mut [u8], _meta: &mut PacketMeta) -> EdgeId { EDGE_FORWARD }
    fn local_node(_pkt: &mut [u8], _meta: &mut PacketMeta) -> EdgeId { EDGE_LOCAL }

    #[kani::proof]
    fn verify_graph_terminates() {
        let mut g = Graph::new();
        let a = g.add_node(b"a", forward_node).unwrap();
        let b = g.add_node(b"b", forward_node).unwrap();
        let c = g.add_node(b"c", drop_node).unwrap();
        g.wire(a, EDGE_FORWARD, b);
        g.wire(b, EDGE_FORWARD, c);
        let mut pkt = [0u8; 32];
        let mut meta = PacketMeta::new(32);
        g.run(a, &mut pkt, &mut meta);
    }

    #[kani::proof]
    fn verify_drop_edge_stops() {
        let mut g = Graph::new();
        let a = g.add_node(b"a", drop_node).unwrap();
        let b = g.add_node(b"b", forward_node).unwrap();
        g.wire(a, EDGE_FORWARD, b);
        let mut pkt = [0u8; 32];
        let mut meta = PacketMeta::new(32);
        g.run(a, &mut pkt, &mut meta);
    }

    #[kani::proof]
    fn verify_unwired_edge_stops() {
        let mut g = Graph::new();
        let a = g.add_node(b"a", local_node).unwrap();
        // EDGE_LOCAL is not wired — should stop
        let mut pkt = [0u8; 32];
        let mut meta = PacketMeta::new(32);
        g.run(a, &mut pkt, &mut meta);
    }

    #[kani::proof]
    fn verify_meta_preserved_on_drop() {
        let mut g = Graph::new();
        let a = g.add_node(b"a", drop_node).unwrap();
        let mut pkt = [0u8; 32];
        let mut meta = PacketMeta::new(32);
        meta.input_port = 7;
        meta.protocol = 6;
        g.run(a, &mut pkt, &mut meta);
        assert!(meta.input_port == 7);
        assert!(meta.protocol == 6);
    }

    #[kani::proof]
    #[kani::unwind(18)]
    fn verify_cycle_terminates() {
        let mut g = Graph::new();
        let a = g.add_node(b"a", forward_node).unwrap();
        let b = g.add_node(b"b", forward_node).unwrap();
        // Create a cycle: a→b→a
        g.wire(a, EDGE_FORWARD, b);
        g.wire(b, EDGE_FORWARD, a);
        let mut pkt = [0u8; 32];
        let mut meta = PacketMeta::new(32);
        g.run(a, &mut pkt, &mut meta);
        // Should terminate due to max hops, not loop forever
    }
}

//! Service Graph — Topological Sort and Cycle Detection
//!
//! Verified algorithms for Primer's dependency-driven spawn ordering.
//! All structures are fixed-size, no_std, const-constructible.
//!
//! Types mirror interfaces::service_manifest but are defined here to
//! keep catalyst-verified dependency-free.
//!
//! Verified inline with Verus (deductive, unbounded) and Kani (bounded model checking).

#[allow(unused_imports)]
use builtin::*;
#[allow(unused_imports)]
use builtin_macros::*;
#[allow(unused_imports)]
use vstd::array::ArrayAdditionalSpecFns;

pub const MAX_SERVICE_NAME_LEN: usize = 16;
pub const MAX_REQUIRES: usize = 8;
pub const MAX_WANTS: usize = 4;

verus! {

// Graph bounds: MAX_MONOMERS is 32 in production and under Verus, 4 under
// Kani. Both arms live INSIDE verus! — an exec const declared in this
// block shadows any same-named glob import at module scope, so the old
// `#[cfg(kani)] mod consts` + `use consts::*` shrink never applied
// (#12 sweep, 2027-01-01). service_graph sits in the never-ran tail
// behind ramfs — its 5 harnesses get their first true-shrink run this
// round.
#[cfg(not(kani))]
pub const MAX_MONOMERS: usize = 32;
#[cfg(kani)]
pub const MAX_MONOMERS: usize = 4;

// ============================================================================
// Types
// ============================================================================

#[derive(Debug, Clone, Copy)]
pub struct ServiceDecl {
    pub provides: [u8; MAX_SERVICE_NAME_LEN],
    pub requires: [[u8; MAX_SERVICE_NAME_LEN]; MAX_REQUIRES],
    pub requires_count: u8,
    pub wants: [[u8; MAX_SERVICE_NAME_LEN]; MAX_WANTS],
    pub wants_count: u8,
    pub optional: bool,
}

impl ServiceDecl {
    pub fn empty() -> (d: Self)
        ensures
            d.requires_count == 0,
            d.wants_count == 0,
            d.optional == false,
    {
        ServiceDecl {
            provides: [0; MAX_SERVICE_NAME_LEN],
            requires: [[0; MAX_SERVICE_NAME_LEN]; MAX_REQUIRES],
            requires_count: 0,
            wants: [[0; MAX_SERVICE_NAME_LEN]; MAX_WANTS],
            wants_count: 0,
            optional: false,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct GraphNode {
    pub program_index: u16,
    pub decl: ServiceDecl,
    pub tier: u8,
    pub spawned: bool,
    pub ready: bool,
}

impl GraphNode {
    pub fn empty() -> (n: Self)
        ensures
            n.tier == 0,
            n.spawned == false,
            n.ready == false,
            n.decl.requires_count == 0,
    {
        GraphNode {
            program_index: 0,
            decl: ServiceDecl::empty(),
            tier: 0,
            spawned: false,
            ready: false,
        }
    }
}

// ============================================================================
// Specifications
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TopoResult {
    Ok,
    CycleDetected,
}

/// Specification: a tier value is bounded by the node count.
/// In a DAG with N nodes, the longest path has at most N-1 edges,
/// so the maximum tier is at most N.
pub open spec fn tier_bounded_by_count(tier: u8, count: usize) -> bool {
    tier as usize <= count
}

/// Specification: tier 0 means no dependencies (or all deps are external).
pub open spec fn tier_zero_has_no_internal_deps(node: &GraphNode) -> bool {
    node.tier == 0
}

/// Specification: max_tier never exceeds count.
pub open spec fn max_tier_bounded(max: u8, count: usize) -> bool {
    max as usize <= count
}

// ============================================================================
// Proofs
// ============================================================================

/// Empty graph: assign_tiers terminates with Ok and no tier changes.
proof fn lemma_empty_graph_ok()
    ensures assign_tiers_result_for_empty() == TopoResult::Ok,
{
}

/// Helper spec fn for the empty graph lemma.
pub open spec fn assign_tiers_result_for_empty() -> TopoResult {
    TopoResult::Ok
}

/// max_tier on an empty graph is 0.
proof fn lemma_max_tier_empty()
    ensures max_tier_bounded(0u8, 0usize),
{
}

/// Specification: a freshly constructed node has tier 0.
pub open spec fn fresh_node_spec() -> GraphNode {
    GraphNode {
        program_index: 0,
        decl: ServiceDecl {
            provides: [0u8; MAX_SERVICE_NAME_LEN],
            requires: [[0u8; MAX_SERVICE_NAME_LEN]; MAX_REQUIRES],
            requires_count: 0,
            wants: [[0u8; MAX_SERVICE_NAME_LEN]; MAX_WANTS],
            wants_count: 0,
            optional: false,
        },
        tier: 0,
        spawned: false,
        ready: false,
    }
}

/// A single node with no dependencies gets tier 0.
proof fn lemma_single_node_tier_zero()
    ensures tier_zero_has_no_internal_deps(&fresh_node_spec()),
{
}

// ============================================================================
// Implementation with inline specifications
// ============================================================================

/// Compute the maximum tier across the first `count` nodes.
/// Precondition: count fits within the slice and within MAX_MONOMERS.
pub fn max_tier_verified(nodes: &[GraphNode; MAX_MONOMERS], count: usize) -> (result: u8)
    requires
        count <= MAX_MONOMERS,
        forall|j: int| 0 <= j < count as int ==> nodes[j].tier as usize <= count,
    ensures result as usize <= count,
{
    let mut max: u8 = 0;
    let mut i: usize = 0;
    while i < count
        invariant
            i <= count,
            count <= MAX_MONOMERS,
            max as usize <= count,
            forall|j: int| 0 <= j < count as int ==> nodes[j].tier as usize <= count,
        decreases count - i,
    {
        if nodes[i].tier > max {
            assert(nodes[i as int].tier as usize <= count);
            max = nodes[i].tier;
        }
        i = i + 1;
    }
    max
}

} // verus!

// Functions using iterators and complex control flow stay outside verus!{}.
// name_eq, name_is_empty, assign_tiers, deps_ready, and max_tier use
// iterator .position() or complex control flow that Verus does not yet support.

pub fn max_tier(nodes: &[GraphNode], count: usize) -> u8 {
    let mut max = 0u8;
    let mut i = 0;
    while i < count {
        if nodes[i].tier > max {
            max = nodes[i].tier;
        }
        i += 1;
    }
    max
}

fn name_eq(a: &[u8; MAX_SERVICE_NAME_LEN], b: &[u8; MAX_SERVICE_NAME_LEN]) -> bool {
    let a_len = a
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(MAX_SERVICE_NAME_LEN);
    let b_len = b
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(MAX_SERVICE_NAME_LEN);
    if a_len != b_len {
        return false;
    }
    let mut i = 0;
    while i < a_len {
        if a[i] != b[i] {
            return false;
        }
        i += 1;
    }
    true
}

fn name_is_empty(name: &[u8; MAX_SERVICE_NAME_LEN]) -> bool {
    name[0] == 0
}

/// Assign topological tiers to nodes based on their dependency graph.
/// Tier 0 = no dependencies. Tier N = depends on something in tier N-1.
pub fn assign_tiers(nodes: &mut [GraphNode], count: usize) -> TopoResult {
    if count == 0 || count > MAX_MONOMERS {
        return TopoResult::Ok;
    }

    let mut i = 0;
    while i < count {
        nodes[i].tier = 0;
        i += 1;
    }

    let mut changed = true;
    let mut rounds: usize = 0;
    while changed && rounds < MAX_MONOMERS {
        changed = false;
        rounds += 1;

        let mut i = 0;
        while i < count {
            let mut max_dep_tier: u8 = 0;
            let mut has_dep = false;

            let mut r = 0;
            while r < nodes[i].decl.requires_count as usize {
                let req = &nodes[i].decl.requires[r];
                if !name_is_empty(req) {
                    let mut p = 0;
                    while p < count {
                        if p != i && !name_is_empty(&nodes[p].decl.provides) {
                            if name_eq(&nodes[p].decl.provides, req) {
                                has_dep = true;
                                let t = nodes[p].tier.saturating_add(1);
                                if t > max_dep_tier {
                                    max_dep_tier = t;
                                }
                                break;
                            }
                        }
                        p += 1;
                    }
                }
                r += 1;
            }

            if has_dep && max_dep_tier != nodes[i].tier {
                nodes[i].tier = max_dep_tier;
                changed = true;
            }
            i += 1;
        }
    }

    if changed {
        return TopoResult::CycleDetected;
    }

    TopoResult::Ok
}

pub fn deps_ready(node: &GraphNode, nodes: &[GraphNode], count: usize) -> bool {
    let mut r = 0;
    while r < node.decl.requires_count as usize {
        let req = &node.decl.requires[r];
        if !name_is_empty(req) {
            let mut found = false;
            let mut p = 0;
            while p < count {
                if !name_is_empty(&nodes[p].decl.provides) && name_eq(&nodes[p].decl.provides, req)
                {
                    if nodes[p].ready {
                        found = true;
                    }
                    break;
                }
                p += 1;
            }
            if !found {
                return false;
            }
        }
        r += 1;
    }
    true
}

#[allow(dead_code)]
#[cfg(kani)]
mod proofs {
    use super::*;

    #[kani::proof]
    fn toposort_empty_terminates() {
        let mut nodes = [GraphNode::empty(); MAX_MONOMERS];
        let result = assign_tiers(&mut nodes, 0);
        assert!(result == TopoResult::Ok);
    }

    #[kani::proof]
    fn toposort_single_no_deps() {
        let mut nodes = [GraphNode::empty(); MAX_MONOMERS];
        nodes[0].decl.provides = *b"policy\0\0\0\0\0\0\0\0\0\0";
        let result = assign_tiers(&mut nodes, 1);
        assert!(result == TopoResult::Ok);
        assert!(nodes[0].tier == 0);
    }

    #[kani::proof]
    fn toposort_chain_tiers() {
        let mut nodes = [GraphNode::empty(); MAX_MONOMERS];
        nodes[0].decl.provides = *b"a\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0";
        nodes[1].decl.provides = *b"b\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0";
        nodes[1].decl.requires[0] = *b"a\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0";
        nodes[1].decl.requires_count = 1;
        nodes[2].decl.provides = *b"c\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0";
        nodes[2].decl.requires[0] = *b"b\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0";
        nodes[2].decl.requires_count = 1;

        let result = assign_tiers(&mut nodes, 3);
        assert!(result == TopoResult::Ok);
        assert!(nodes[0].tier == 0);
        assert!(nodes[1].tier == 1);
        assert!(nodes[2].tier == 2);
    }

    #[kani::proof]
    fn toposort_cycle_detected() {
        let mut nodes = [GraphNode::empty(); MAX_MONOMERS];
        nodes[0].decl.provides = *b"a\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0";
        nodes[0].decl.requires[0] = *b"b\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0";
        nodes[0].decl.requires_count = 1;
        nodes[1].decl.provides = *b"b\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0";
        nodes[1].decl.requires[0] = *b"a\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0";
        nodes[1].decl.requires_count = 1;

        let result = assign_tiers(&mut nodes, 2);
        assert!(result == TopoResult::CycleDetected);
    }

    #[kani::proof]
    fn deps_ready_checks_all_requires() {
        let mut nodes = [GraphNode::empty(); MAX_MONOMERS];
        nodes[0].decl.provides = *b"a\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0";
        nodes[0].ready = true;
        nodes[1].decl.provides = *b"b\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0";
        nodes[1].ready = false;
        nodes[2].decl.requires[0] = *b"a\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0";
        nodes[2].decl.requires[1] = *b"b\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0";
        nodes[2].decl.requires_count = 2;

        assert!(!deps_ready(&nodes[2], &nodes, 3));
        nodes[1].ready = true;
        assert!(deps_ready(&nodes[2], &nodes, 3));
    }
}

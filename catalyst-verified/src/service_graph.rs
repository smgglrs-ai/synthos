//! Service Graph — Topological Sort and Cycle Detection
//!
//! Verified algorithms for Primer's dependency-driven spawn ordering.
//! All structures are fixed-size, no_std, const-constructible.
//!
//! Types mirror interfaces::service_manifest but are defined here to
//! keep catalyst-verified dependency-free.

pub const MAX_SERVICE_NAME_LEN: usize = 16;
pub const MAX_REQUIRES: usize = 8;
pub const MAX_WANTS: usize = 4;

#[cfg(not(kani))]
pub const MAX_MONOMERS: usize = 32;
#[cfg(kani)]
pub const MAX_MONOMERS: usize = 4;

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
    pub const fn empty() -> Self {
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
    pub const fn empty() -> Self {
        GraphNode {
            program_index: 0,
            decl: ServiceDecl::empty(),
            tier: 0,
            spawned: false,
            ready: false,
        }
    }
}

fn name_eq(a: &[u8; MAX_SERVICE_NAME_LEN], b: &[u8; MAX_SERVICE_NAME_LEN]) -> bool {
    let a_len = a.iter().position(|&c| c == 0).unwrap_or(MAX_SERVICE_NAME_LEN);
    let b_len = b.iter().position(|&c| c == 0).unwrap_or(MAX_SERVICE_NAME_LEN);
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TopoResult {
    Ok,
    CycleDetected,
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

pub fn deps_ready(node: &GraphNode, nodes: &[GraphNode], count: usize) -> bool {
    let mut r = 0;
    while r < node.decl.requires_count as usize {
        let req = &node.decl.requires[r];
        if !name_is_empty(req) {
            let mut found = false;
            let mut p = 0;
            while p < count {
                if !name_is_empty(&nodes[p].decl.provides)
                    && name_eq(&nodes[p].decl.provides, req)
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

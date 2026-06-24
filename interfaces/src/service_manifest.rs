//! Service Manifest — Monomer Dependency Declarations
//!
//! Extends the Polymer manifest TOML format with a [service] section
//! that declares what service a monomer provides and what services it
//! depends on. Primer reads these to build a dependency DAG and spawn
//! monomers in parallel topological order.
//!
//! TOML format:
//!   [service]
//!   provides = "blk0"
//!   requires = ["policy"]
//!   wants = ["net0"]
//!   optional = false
//!
//! Corresponds to: examples/init/primer/src/main.rs
//! TLA+ spec:      formal/tla/ServiceGraph.tla
//! Design doc:     docs/design/display-architecture.md

/// Maximum service name length (matches kernel service registry).
pub const MAX_SERVICE_NAME_LEN: usize = 16;

/// Maximum number of required dependencies.
pub const MAX_REQUIRES: usize = 8;

/// Maximum number of optional dependencies (wants).
pub const MAX_WANTS: usize = 4;

/// Maximum number of monomers Primer can manage.
#[cfg(not(kani))]
pub const MAX_MONOMERS: usize = 32;
#[cfg(kani)]
pub const MAX_MONOMERS: usize = 4;

/// Service declaration parsed from a Polymer manifest's [service] section.
#[derive(Debug, Clone, Copy)]
pub struct ServiceDecl {
    /// Service name this monomer provides (e.g., "blk0", "display").
    /// Zero-terminated. Empty = monomer provides no service.
    pub provides: [u8; MAX_SERVICE_NAME_LEN],

    /// Services that must be running before this monomer spawns.
    /// Zero-terminated entries. Empty entries = unused slots.
    pub requires: [[u8; MAX_SERVICE_NAME_LEN]; MAX_REQUIRES],

    /// Number of active entries in requires.
    pub requires_count: u8,

    /// Services to wait for if available, but don't block boot.
    pub wants: [[u8; MAX_SERVICE_NAME_LEN]; MAX_WANTS],

    /// Number of active entries in wants.
    pub wants_count: u8,

    /// If false, boot fails when this monomer fails to start.
    /// If true, boot continues without it.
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

    pub fn provides_name(&self) -> &[u8] {
        let len = self
            .provides
            .iter()
            .position(|&b| b == 0)
            .unwrap_or(MAX_SERVICE_NAME_LEN);
        &self.provides[..len]
    }

    pub fn has_provides(&self) -> bool {
        self.provides[0] != 0
    }
}

/// Node in Primer's dependency graph.
#[derive(Debug, Clone, Copy)]
pub struct GraphNode {
    /// Index into the program table (boot image or disk).
    pub program_index: u16,

    /// Parsed service declaration.
    pub decl: ServiceDecl,

    /// Topological tier (0 = no dependencies, higher = deeper in DAG).
    pub tier: u8,

    /// Whether this monomer has been spawned.
    pub spawned: bool,

    /// Whether the provided service is ready (registered in kernel).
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

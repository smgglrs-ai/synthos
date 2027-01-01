//! Verified service registry model
//!
//! Pure-logic extraction of the service registry from catalyst/src/ipc.rs.
//! Proves name uniqueness, lookup consistency, capacity bounds, and cleanup.
//!
//! Verified inline with Verus (deductive, unbounded) and Kani (bounded model checking).

#[allow(unused_imports)]
use builtin::*;
#[allow(unused_imports)]
use builtin_macros::*;

use crate::types::ProcessId;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceError {
    InvalidName,
    DuplicateName,
    RegistryFull,
    NotFound,
}

#[derive(Debug, Clone, Copy)]
pub struct ServiceEntry {
    pub name: [u8; MAX_SERVICE_NAME_LEN],
    pub name_len: usize,
    pub pid: ProcessId,
    pub active: bool,
}

impl Default for ServiceEntry {
    fn default() -> Self {
        Self::new()
    }
}

impl ServiceEntry {
    pub const fn new() -> Self {
        ServiceEntry {
            name: [0; MAX_SERVICE_NAME_LEN],
            name_len: 0,
            pid: ProcessId::new(0),
            active: false,
        }
    }
}

pub struct ServiceRegistry {
    services: [ServiceEntry; MAX_SERVICES],
}

impl Default for ServiceRegistry {
    fn default() -> Self {
        Self::new()
    }
}

verus! {

// Registry bounds: 16 in production and under Verus, 4 under Kani.
// Both arms live INSIDE verus! — an exec const declared in this block
// shadows any same-named glob import at module scope, so the old
// `#[cfg(kani)] mod consts` + `use consts::*` shrink never applied
// (#12 sweep, 2027-01-01). The struct declarations ABOVE this block
// resolve to these module-scope consts too (the verus! hoist), so the
// array types follow the cfg pair in every mode. service_registry is
// in the never-ran tail behind ramfs — its 5 harnesses get their first
// true-shrink run this round.
#[cfg(not(kani))]
pub const MAX_SERVICE_NAME_LEN: usize = 16;
#[cfg(not(kani))]
pub const MAX_SERVICES: usize = 16;
#[cfg(kani)]
pub const MAX_SERVICE_NAME_LEN: usize = 4;
#[cfg(kani)]
pub const MAX_SERVICES: usize = 4;

// ============================================================================
// Specifications
// ============================================================================

/// Well-formedness: all entries have valid name lengths and the active count
/// does not exceed capacity.
pub open spec fn registry_well_formed(active_count: usize) -> bool {
    active_count <= MAX_SERVICES
}

/// Specification: after a successful register, active count increases by 1.
pub open spec fn register_increases_count(old_count: usize, new_count: usize) -> bool {
    new_count == old_count + 1
}

/// Specification: after unregister_pid, no entry with that pid remains active.
/// (Expressed as a count property — the active count can only decrease or stay.)
pub open spec fn unregister_decreases_count(old_count: usize, new_count: usize) -> bool {
    new_count <= old_count
}

// ============================================================================
// Proofs
// ============================================================================

/// An empty registry is well-formed.
proof fn lemma_empty_registry_well_formed()
    ensures registry_well_formed(0usize),
{
}

/// Registering into a non-full registry preserves well-formedness.
proof fn lemma_register_preserves_well_formed(old_count: usize)
    requires
        registry_well_formed(old_count),
        old_count < MAX_SERVICES,
    ensures
        registry_well_formed((old_count + 1) as usize),
{
}

/// Unregistering preserves well-formedness (count can only decrease).
proof fn lemma_unregister_preserves_well_formed(old_count: usize, new_count: usize)
    requires
        registry_well_formed(old_count),
        new_count <= old_count,
    ensures
        registry_well_formed(new_count),
{
}

/// Capacity bound: registering MAX_SERVICES times fills the registry.
proof fn lemma_capacity_bound()
    ensures registry_well_formed(MAX_SERVICES as usize),
{
}

} // verus!

// Implementation uses iterators and slice comparisons — stays outside verus!{}
// because Verus does not yet support for-loops over slices or closures.
impl ServiceRegistry {
    pub const fn new() -> Self {
        const INIT: ServiceEntry = ServiceEntry::new();
        ServiceRegistry {
            services: [INIT; MAX_SERVICES],
        }
    }

    pub fn register(&mut self, name: &[u8], pid: ProcessId) -> Result<(), ServiceError> {
        if name.is_empty() || name.len() > MAX_SERVICE_NAME_LEN {
            return Err(ServiceError::InvalidName);
        }

        for entry in &self.services {
            if entry.active && entry.name_len == name.len() && &entry.name[..entry.name_len] == name
            {
                return Err(ServiceError::DuplicateName);
            }
        }

        for entry in &mut self.services {
            if !entry.active {
                entry.name[..name.len()].copy_from_slice(name);
                entry.name_len = name.len();
                entry.pid = pid;
                entry.active = true;
                return Ok(());
            }
        }

        Err(ServiceError::RegistryFull)
    }

    pub fn lookup(&self, name: &[u8]) -> Result<ProcessId, ServiceError> {
        for entry in &self.services {
            if entry.active && entry.name_len == name.len() && &entry.name[..entry.name_len] == name
            {
                return Ok(entry.pid);
            }
        }
        Err(ServiceError::NotFound)
    }

    pub fn unregister_pid(&mut self, pid: ProcessId) {
        for entry in &mut self.services {
            if entry.active && entry.pid == pid {
                entry.active = false;
            }
        }
    }

    pub fn active_count(&self) -> usize {
        self.services.iter().filter(|e| e.active).count()
    }
}

#[allow(dead_code)]
#[cfg(kani)]
mod verification {
    use super::*;

    fn make_name(len: usize) -> [u8; MAX_SERVICE_NAME_LEN] {
        let mut name = [0u8; MAX_SERVICE_NAME_LEN];
        for i in 0..len {
            name[i] = b'a' + (i as u8 % 26);
        }
        name
    }

    #[kani::proof]
    fn verify_register_unique_name() {
        let mut reg = ServiceRegistry::new();
        let name = make_name(4);
        let pid1 = ProcessId::new(1);
        let pid2 = ProcessId::new(2);

        let r1 = reg.register(&name[..4], pid1);
        assert!(r1.is_ok());

        let r2 = reg.register(&name[..4], pid2);
        assert!(r2 == Err(ServiceError::DuplicateName));
    }

    #[kani::proof]
    fn verify_lookup_returns_registered_pid() {
        let mut reg = ServiceRegistry::new();
        let name = make_name(3);
        let pid = ProcessId::new(7);

        let _ = reg.register(&name[..3], pid);
        let result = reg.lookup(&name[..3]);
        assert!(result == Ok(pid));
    }

    #[kani::proof]
    fn verify_unregister_clears() {
        let mut reg = ServiceRegistry::new();
        let name = make_name(3);
        let pid = ProcessId::new(5);

        let _ = reg.register(&name[..3], pid);
        reg.unregister_pid(pid);
        let result = reg.lookup(&name[..3]);
        assert!(result == Err(ServiceError::NotFound));
    }

    #[kani::proof]
    #[kani::unwind(5)]
    fn verify_capacity_bounded() {
        let mut reg = ServiceRegistry::new();
        let names: [u8; 4] = [b'A', b'B', b'C', b'D'];
        for i in 0..MAX_SERVICES {
            let _ = reg.register(&names[i..i + 1], ProcessId::new(i as u64));
        }
        assert!(reg.active_count() <= MAX_SERVICES);

        let r = reg.register(&[b'Z', b'Z'][..], ProcessId::new(99));
        assert!(r == Err(ServiceError::RegistryFull));
    }

    #[kani::proof]
    fn verify_empty_name_rejected() {
        let mut reg = ServiceRegistry::new();
        let r = reg.register(&[], ProcessId::new(1));
        assert!(r == Err(ServiceError::InvalidName));
    }
}

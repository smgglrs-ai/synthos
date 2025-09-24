//! Capability-based security subsystem
//!
//! Implements the unforgeable authorization tokens that form the basis
//! of all security in SynthOS. No operation can be performed without
//! an appropriate capability.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::vec::Vec;
use interfaces::{Capability, Rights, ObjectId, ProcessId};
use spin::Mutex;
use sha2::{Sha256, Digest};
use crate::println;

/// Global capability authority that manages all capabilities
static CAPABILITY_AUTHORITY: Mutex<CapabilityAuthority> = Mutex::new(CapabilityAuthority::new());

/// Cryptographic key for signing capabilities (in real system, this would be in secure storage)
const CAPABILITY_SIGNING_KEY: [u8; 32] = [0x42; 32]; // Placeholder

/// Central authority for managing capabilities
pub struct CapabilityAuthority {
    /// Mapping from object IDs to their owning process
    object_owners: BTreeMap<ObjectId, ProcessId>,
    /// Active capabilities by process
    process_capabilities: BTreeMap<ProcessId, Vec<Capability>>,
    /// Object metadata
    object_registry: BTreeMap<ObjectId, ObjectMetadata>,
    /// Next available object ID
    next_object_id: u64,
}

/// Metadata about an object in the system
#[derive(Debug, Clone)]
pub struct ObjectMetadata {
    pub id: ObjectId,
    pub owner: ProcessId,
    pub object_type: ObjectType,
    pub creation_time: u64, // Simplified timestamp
}

/// Types of objects that can have capabilities
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ObjectType {
    Memory,
    File,
    Network,
    Device,
    Process,
    Service,
}

/// Capability management errors
#[derive(Debug)]
pub enum CapabilityError {
    InvalidToken,
    InsufficientRights,
    ObjectNotFound,
    UnauthorizedDelegation,
    InvalidObjectType,
    CryptographicFailure,
}

impl CapabilityAuthority {
    pub const fn new() -> Self {
        Self {
            object_owners: BTreeMap::new(),
            process_capabilities: BTreeMap::new(),
            object_registry: BTreeMap::new(),
            next_object_id: 1,
        }
    }

    /// Create a new object and return its initial capability
    pub fn create_object(
        &mut self,
        owner: ProcessId,
        object_type: ObjectType,
    ) -> Result<(ObjectId, Capability), CapabilityError> {
        let object_id = ObjectId(self.next_object_id);
        self.next_object_id += 1;

        // Create object metadata
        let metadata = ObjectMetadata {
            id: object_id,
            owner,
            object_type,
            creation_time: 0, // Would use real timestamp
        };

        // Register the object
        self.object_owners.insert(object_id, owner);
        self.object_registry.insert(object_id, metadata);

        // Create initial capability with full rights
        let rights = Rights {
            read: true,
            write: true,
            execute: true,
            delegate: true,
        };

        let capability = self.mint_capability(object_id, rights)?;

        // Grant to owner
        self.grant_capability_to_process(owner, capability.clone())?;

        Ok((object_id, capability))
    }

    /// Mint a new capability for an object
    pub fn mint_capability(
        &self,
        object_id: ObjectId,
        rights: Rights,
    ) -> Result<Capability, CapabilityError> {
        // Verify object exists
        if !self.object_registry.contains_key(&object_id) {
            return Err(CapabilityError::ObjectNotFound);
        }

        // Generate cryptographic token
        let token = self.generate_capability_token(object_id, rights)?;

        Ok(Capability {
            token,
            rights,
            object_id,
        })
    }

    /// Verify that a capability is valid and has the required rights
    pub fn verify_capability(
        &self,
        capability: &Capability,
        required_rights: Rights,
    ) -> Result<(), CapabilityError> {
        // Verify cryptographic signature
        if !self.verify_capability_token(capability)? {
            return Err(CapabilityError::InvalidToken);
        }

        // Verify object exists
        if !self.object_registry.contains_key(&capability.object_id) {
            return Err(CapabilityError::ObjectNotFound);
        }

        // Check rights
        if !has_sufficient_rights(capability.rights, required_rights) {
            return Err(CapabilityError::InsufficientRights);
        }

        Ok(())
    }

    /// Delegate a capability to another process
    pub fn delegate_capability(
        &mut self,
        granter: ProcessId,
        grantee: ProcessId,
        source_capability: &Capability,
        delegated_rights: Rights,
    ) -> Result<Capability, CapabilityError> {
        // Verify granter has the source capability with delegate rights
        if !self.process_has_capability(granter, source_capability) {
            return Err(CapabilityError::UnauthorizedDelegation);
        }

        if !source_capability.rights.delegate {
            return Err(CapabilityError::InsufficientRights);
        }

        // Delegated rights cannot exceed source rights
        if !has_sufficient_rights(source_capability.rights, delegated_rights) {
            return Err(CapabilityError::InsufficientRights);
        }

        // Create new capability with reduced rights
        let new_capability = self.mint_capability(source_capability.object_id, delegated_rights)?;

        // Grant to grantee
        self.grant_capability_to_process(grantee, new_capability.clone())?;

        Ok(new_capability)
    }

    /// Grant a capability to a process
    fn grant_capability_to_process(
        &mut self,
        process: ProcessId,
        capability: Capability,
    ) -> Result<(), CapabilityError> {
        self.process_capabilities
            .entry(process)
            .or_insert_with(Vec::new)
            .push(capability);
        Ok(())
    }

    /// Check if a process has a specific capability
    fn process_has_capability(&self, process: ProcessId, capability: &Capability) -> bool {
        if let Some(caps) = self.process_capabilities.get(&process) {
            caps.iter().any(|cap| {
                cap.object_id == capability.object_id &&
                cap.token == capability.token
            })
        } else {
            false
        }
    }

    /// Generate a cryptographic token for a capability
    fn generate_capability_token(
        &self,
        object_id: ObjectId,
        rights: Rights,
    ) -> Result<[u8; 32], CapabilityError> {
        let mut hasher = Sha256::new();

        // Include signing key
        hasher.update(&CAPABILITY_SIGNING_KEY);

        // Include object ID
        hasher.update(&object_id.0.to_le_bytes());

        // Include rights
        hasher.update(&[
            rights.read as u8,
            rights.write as u8,
            rights.execute as u8,
            rights.delegate as u8,
        ]);

        // Include timestamp (simplified)
        hasher.update(&0u64.to_le_bytes());

        let result = hasher.finalize();
        let mut token = [0u8; 32];
        token.copy_from_slice(&result[..32]);

        Ok(token)
    }

    /// Verify a capability token
    fn verify_capability_token(&self, capability: &Capability) -> Result<bool, CapabilityError> {
        let expected_token = self.generate_capability_token(
            capability.object_id,
            capability.rights,
        )?;

        Ok(expected_token == capability.token)
    }
}

/// Check if available rights are sufficient for required rights
fn has_sufficient_rights(available: Rights, required: Rights) -> bool {
    (!required.read || available.read) &&
    (!required.write || available.write) &&
    (!required.execute || available.execute) &&
    (!required.delegate || available.delegate)
}

/// Initialize the capability subsystem
pub fn init() {
    println!("Initializing capability-based security...");

    // Create initial system objects
    let mut authority = CAPABILITY_AUTHORITY.lock();

    // Create kernel memory object
    let kernel_pid = interfaces::constants::KERNEL_PID;
    let _ = authority.create_object(kernel_pid, ObjectType::Memory);

    println!("Capability subsystem initialized");
}

/// Create a new object (public API)
pub fn create_object(
    owner: ProcessId,
    object_type: ObjectType,
) -> Result<(ObjectId, Capability), CapabilityError> {
    let mut authority = CAPABILITY_AUTHORITY.lock();
    authority.create_object(owner, object_type)
}

/// Verify a capability (public API)
pub fn verify_capability(
    capability: &Capability,
    required_rights: Rights,
) -> Result<(), CapabilityError> {
    let authority = CAPABILITY_AUTHORITY.lock();
    authority.verify_capability(capability, required_rights)
}

/// Delegate a capability (public API)
pub fn delegate_capability(
    granter: ProcessId,
    grantee: ProcessId,
    source_capability: &Capability,
    delegated_rights: Rights,
) -> Result<Capability, CapabilityError> {
    let mut authority = CAPABILITY_AUTHORITY.lock();
    authority.delegate_capability(granter, grantee, source_capability, delegated_rights)
}

/// Verification helpers for formal methods
#[cfg(feature = "verification")]
pub mod verification {
    use super::*;

    /// Verify that capability delegation preserves security invariants
    pub fn verify_delegation_safety(
        source_rights: Rights,
        delegated_rights: Rights,
    ) -> bool {
        // Delegated rights cannot exceed source rights
        has_sufficient_rights(source_rights, delegated_rights)
    }

    /// Verify capability authenticity
    pub fn verify_capability_authenticity(capability: &Capability) -> bool {
        // In a formal verification context, we would prove:
        // 1. Token was generated by authorized authority
        // 2. Token has not been tampered with
        // 3. Capability rights are consistent

        // Simplified check for basic validity
        interfaces::verification::verify_capability(capability)
    }

    /// Property: Capability tokens are unforgeable
    pub fn verify_unforgeability_property(
        capability1: &Capability,
        capability2: &Capability,
    ) -> bool {
        // If capabilities have same object_id and rights, tokens should be identical
        // If they differ in object_id or rights, tokens should be different
        if capability1.object_id == capability2.object_id &&
           capability1.rights.read == capability2.rights.read &&
           capability1.rights.write == capability2.rights.write &&
           capability1.rights.execute == capability2.rights.execute &&
           capability1.rights.delegate == capability2.rights.delegate {
            capability1.token == capability2.token
        } else {
            capability1.token != capability2.token
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test_case]
    fn test_capability_authority_creation() {
        let authority = CapabilityAuthority::new();
        assert_eq!(authority.next_object_id, 1);
    }

    #[test_case]
    fn test_rights_checking() {
        let available = Rights {
            read: true,
            write: true,
            execute: false,
            delegate: false,
        };

        let required_ok = Rights {
            read: true,
            write: false,
            execute: false,
            delegate: false,
        };

        let required_fail = Rights {
            read: true,
            write: true,
            execute: true, // Not available
            delegate: false,
        };

        assert!(has_sufficient_rights(available, required_ok));
        assert!(!has_sufficient_rights(available, required_fail));
    }
}
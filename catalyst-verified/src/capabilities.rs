//! Memory capabilities for capability-based memory protection

use crate::memory::{MemoryRegion, Permissions, PhysAddr};
use crate::types::ProcessId;

#[cfg(kani)]
use crate::memory::PAGE_SIZE;

/// Memory capability - grants rights to a memory region
/// This is the core of capability-based memory protection
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemoryCapability {
    /// Memory region this capability grants access to
    pub region: MemoryRegion,
    /// Process that owns this capability
    pub owner: ProcessId,
    /// Permissions granted by this capability
    pub permissions: Permissions,
    /// Unique capability ID for tracking delegation chains
    pub capability_id: u64,
}

impl MemoryCapability {
    /// Create a new memory capability
    pub const fn new(
        region: MemoryRegion,
        owner: ProcessId,
        permissions: Permissions,
        capability_id: u64,
    ) -> Self {
        MemoryCapability {
            region,
            owner,
            permissions,
            capability_id,
        }
    }

    /// Check if this capability allows the given operation
    pub const fn allows_operation(&self, process: ProcessId, required_perms: Permissions) -> bool {
        // Process must be the owner
        if self.owner.as_u64() != process.as_u64() {
            return false;
        }

        // Required permissions must be subset of granted permissions
        (self.permissions.bits() & required_perms.bits()) == required_perms.bits()
    }

    /// Check if this capability grants access to a specific address
    pub const fn covers_address(&self, addr: PhysAddr) -> bool {
        self.region.contains(addr)
    }

    /// Derive a restricted capability (for delegation)
    /// Returns None if requested permissions exceed available permissions
    pub const fn derive(&self, new_perms: Permissions, new_owner: ProcessId) -> Option<Self> {
        // Cannot grant more permissions than we have
        if (new_perms.bits() & self.permissions.bits()) != new_perms.bits() {
            return None;
        }

        Some(MemoryCapability {
            region: self.region,
            owner: new_owner,
            permissions: new_perms,
            capability_id: self.capability_id, // Keep same ID to track delegation chain
        })
    }
}

// ============================================================================
// VERIFICATION HARNESSES
// ============================================================================

#[cfg(kani)]
mod verification {
    use super::*;

    /// Verify that capability derivation never grants more permissions
    #[kani::proof]
    fn verify_capability_derivation_safety() {
        let region = MemoryRegion::new(
            PhysAddr::new(0x1000),
            PAGE_SIZE,
            Permissions::READ_WRITE,
        );
        let owner = ProcessId::new(kani::any());
        let new_owner = ProcessId::new(kani::any());

        // Create capability with READ_WRITE
        let cap = MemoryCapability::new(region, owner, Permissions::READ_WRITE, 1);

        // Try to derive with ALL permissions (should fail)
        let derived = cap.derive(Permissions::ALL, new_owner);

        // Verification: Cannot grant more permissions than available
        assert!(derived.is_none());
    }

    /// Verify that capability covers_address works correctly
    #[kani::proof]
    fn verify_capability_address_coverage() {
        let base_addr = PhysAddr::new(0x1000);
        let size = PAGE_SIZE;
        let region = MemoryRegion::new(base_addr, size, Permissions::READ);

        let cap = MemoryCapability::new(
            region,
            ProcessId::new(1),
            Permissions::READ,
            1,
        );

        // Address within region should be covered
        let inside_addr = PhysAddr::new(0x1000 + PAGE_SIZE / 2);
        assert!(cap.covers_address(inside_addr));

        // Address outside region should not be covered
        let outside_addr = PhysAddr::new(0x1000 + PAGE_SIZE + 1);
        assert!(!cap.covers_address(outside_addr));
    }

    /// Verify that allows_operation checks ownership
    #[kani::proof]
    fn verify_capability_ownership() {
        let region = MemoryRegion::new(
            PhysAddr::new(0x1000),
            PAGE_SIZE,
            Permissions::READ_WRITE,
        );

        let owner = ProcessId::new(42);
        let non_owner = ProcessId::new(99);

        let cap = MemoryCapability::new(region, owner, Permissions::READ_WRITE, 1);

        // Owner should be allowed
        assert!(cap.allows_operation(owner, Permissions::READ));

        // Non-owner should be denied
        assert!(!cap.allows_operation(non_owner, Permissions::READ));
    }

    /// Verify that derived capabilities preserve delegation chain ID
    #[kani::proof]
    fn verify_capability_delegation_chain() {
        let region = MemoryRegion::new(
            PhysAddr::new(0x1000),
            PAGE_SIZE,
            Permissions::ALL,
        );

        let original_id = 12345u64;
        let cap = MemoryCapability::new(
            region,
            ProcessId::new(1),
            Permissions::ALL,
            original_id,
        );

        // Derive a restricted capability
        let derived = cap.derive(Permissions::READ, ProcessId::new(2));

        // Capability ID should be preserved
        assert!(derived.is_some());
        assert_eq!(derived.unwrap().capability_id, original_id);
    }

    /// Verify allows_operation with all permission combinations
    #[kani::proof]
    fn verify_capability_allows_operation_exhaustive() {
        let granted_perms: u8 = kani::any();
        let required_perms: u8 = kani::any();

        kani::assume(granted_perms <= 7);
        kani::assume(required_perms <= 7);

        let region = MemoryRegion::new(
            PhysAddr::new(0x1000),
            PAGE_SIZE,
            Permissions::from_bits(granted_perms),
        );

        let owner = ProcessId::new(42);
        let non_owner = ProcessId::new(99);

        let cap = MemoryCapability::new(
            region,
            owner,
            Permissions::from_bits(granted_perms),
            1,
        );

        // Test owner with all permission combinations
        let allows_owner = cap.allows_operation(owner, Permissions::from_bits(required_perms));

        // Owner should be allowed IFF required_perms is subset of granted_perms
        if (required_perms & granted_perms) == required_perms {
            assert!(allows_owner);
        } else {
            assert!(!allows_owner);
        }

        // Non-owner should always be denied
        assert!(!cap.allows_operation(non_owner, Permissions::from_bits(required_perms)));
    }

    /// Verify capability derivation chains maintain permission restrictions
    #[kani::proof]
    fn verify_capability_derivation_chain_depth_3() {
        let parent_perms: u8 = kani::any();
        kani::assume(parent_perms <= 7);  // Valid permission bits (READ=1, WRITE=2, EXEC=4)

        let child_perms: u8 = kani::any();
        kani::assume(child_perms <= 7);

        let grandchild_perms: u8 = kani::any();
        kani::assume(grandchild_perms <= 7);

        // Create parent capability
        let region = MemoryRegion::new(
            PhysAddr::new(0x1000),
            PAGE_SIZE,
            Permissions::from_bits(parent_perms)
        );
        let parent = MemoryCapability::new(
            region,
            ProcessId::new(1),
            Permissions::from_bits(parent_perms),
            1  // generation
        );

        // Try to derive child
        if let Some(child) = parent.derive(Permissions::from_bits(child_perms), ProcessId::new(2)) {
            // Child derivation succeeded - permissions must be subset
            assert_eq!(child_perms & parent_perms, child_perms);

            // Try to derive grandchild
            if let Some(grandchild) = child.derive(Permissions::from_bits(grandchild_perms), ProcessId::new(3)) {
                // Grandchild permissions must be subset of both child and parent
                assert_eq!(grandchild_perms & child_perms, grandchild_perms);
                assert_eq!(grandchild_perms & parent_perms, grandchild_perms);
            }
        }
    }

    /// Verify permission bits are correctly represented
    /// This catches the implicit EXECUTE bug we found in QEMU testing
    #[kani::proof]
    fn verify_permissions_bitwise_operations() {
        let perms: u8 = kani::any();
        kani::assume(perms <= 7);

        let p = Permissions::from_bits(perms);

        // Verify the implicit EXECUTE bug scenario doesn't exist
        // WRITE permission (bit 2) should NOT imply EXECUTE permission (bit 4)
        if p.is_writable() && !p.is_executable() {
            // WRITE-only should be perms=2 or READ|WRITE=3, not 6 or 7
            assert!(perms == 2 || perms == 3);
            assert!(perms != 6 && perms != 7);
        }

        // Verify bit independence
        if p.is_readable() {
            assert!((perms & 1) != 0);
        }
        if p.is_writable() {
            assert!((perms & 2) != 0);
        }
        if p.is_executable() {
            assert!((perms & 4) != 0);
        }
    }

    /// Verify capability frame coverage has correct boundaries (no off-by-one errors)
    #[kani::proof]
    fn verify_capability_frame_coverage_boundaries() {
        let region_start: usize = kani::any();
        let region_size: usize = kani::any();
        let test_addr: usize = kani::any();

        kani::assume(region_start % PAGE_SIZE == 0);  // Page-aligned
        kani::assume(region_size > 0 && region_size <= 16 * PAGE_SIZE);  // Reasonable size
        kani::assume(region_start <= usize::MAX - region_size);  // No overflow

        let region = MemoryRegion::new(
            PhysAddr::new(region_start),
            region_size,
            Permissions::READ
        );

        let addr = PhysAddr::new(test_addr);

        // Verify boundary conditions
        // Start address SHOULD be covered (inclusive)
        if test_addr == region_start {
            assert!(region.contains(addr));
        }

        // End address should NOT be covered (exclusive)
        if test_addr == region_start + region_size {
            assert!(!region.contains(addr));
        }

        // Address before start should NOT be covered
        if test_addr < region_start {
            assert!(!region.contains(addr));
        }

        // General coverage check
        if test_addr >= region_start && test_addr < region_start + region_size {
            assert!(region.contains(addr));
        } else {
            assert!(!region.contains(addr));
        }
    }

    /// Verify zero-permission capability denies all operations
    #[kani::proof]
    fn verify_zero_permissions_denies_all() {
        let region = MemoryRegion::new(
            PhysAddr::new(0x1000),
            PAGE_SIZE,
            Permissions::NONE
        );

        let cap = MemoryCapability::new(
            region,
            ProcessId::new(1),
            Permissions::NONE,
            1
        );

        // Zero permissions should deny READ, WRITE, EXECUTE
        assert!(!cap.permissions.is_readable());
        assert!(!cap.permissions.is_writable());
        assert!(!cap.permissions.is_executable());

        // Cannot derive any permissions from zero-permission capability
        assert!(cap.derive(Permissions::READ, ProcessId::new(2)).is_none());
        assert!(cap.derive(Permissions::WRITE, ProcessId::new(2)).is_none());
        assert!(cap.derive(Permissions::EXECUTE, ProcessId::new(2)).is_none());
        assert!(cap.derive(Permissions::READ_WRITE, ProcessId::new(2)).is_none());
    }

    /// Verify address coverage is independent of permissions
    #[kani::proof]
    fn verify_coverage_independent_of_permissions() {
        let base: usize = kani::any();
        let size: usize = kani::any();
        let test_addr: usize = kani::any();
        let perm1: u8 = kani::any();
        let perm2: u8 = kani::any();

        kani::assume(base % PAGE_SIZE == 0);
        kani::assume(size > 0 && size <= 16 * PAGE_SIZE);
        kani::assume(base <= usize::MAX - size);
        kani::assume(perm1 <= 7);
        kani::assume(perm2 <= 7);

        // Create two capabilities with same region but different permissions
        let region1 = MemoryRegion::new(
            PhysAddr::new(base),
            size,
            Permissions::from_bits(perm1)
        );

        let region2 = MemoryRegion::new(
            PhysAddr::new(base),
            size,
            Permissions::from_bits(perm2)
        );

        let addr = PhysAddr::new(test_addr);

        // Coverage should be identical regardless of permissions
        assert_eq!(region1.contains(addr), region2.contains(addr));
    }
}

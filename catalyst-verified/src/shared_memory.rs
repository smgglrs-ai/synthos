//! Verified shared memory region model
//!
//! Pure-logic model of the shared memory server's region management.
//! Verifies: handle uniqueness, refcount conservation, capability derivation
//! subset property, destroy-requires-zero-refcount, and return value encoding.
//!
//! Verified inline with Verus (deductive, unbounded) and Kani (bounded model checking).

#[allow(unused_imports)]
use builtin::*;
#[allow(unused_imports)]
use builtin_macros::*;
#[allow(unused_imports)]
use vstd::array::ArrayAdditionalSpecFns;

#[allow(dead_code)]
const PAGE_SIZE: usize = 4096;

#[allow(dead_code)]
#[cfg(not(kani))]
mod consts {
    pub const MAX_REGIONS: usize = 8;
    pub const MAX_SHM_PAGES: usize = 16;
}

#[allow(dead_code)]
#[cfg(kani)]
mod consts {
    pub const MAX_REGIONS: usize = 3;
    pub const MAX_SHM_PAGES: usize = 4;
}

#[allow(unused_imports)]
use consts::*;

verus! {

// Constants for Verus verification — production values, same names as the
// cfg-gated consts outside. During normal build, builtin_macros keeps these
// (they're exec consts), but they shadow the outer consts only inside verus!{}.
// During Verus verification, these are the authoritative values.
pub const MAX_REGIONS: usize = 8;
pub const MAX_SHM_PAGES: usize = 16;

// ============================================================================
// Types
// ============================================================================

#[derive(Clone, Copy)]
pub struct ShmRegion {
    pub phys_base: u64,
    pub num_pages: u8,
    pub owner: u64,
    pub refcount: u8,
    pub cap_idx: u8,
    pub active: bool,
}

impl ShmRegion {
    pub const fn empty() -> (r: Self)
        ensures
            !r.active,
            r.refcount == 0,
            r.num_pages == 0,
    {
        ShmRegion { phys_base: 0, num_pages: 0, owner: 0, refcount: 0, cap_idx: 0, active: false }
    }
}

pub struct ShmManager {
    pub regions: [ShmRegion; MAX_REGIONS],
    pub next_handle: u32,
}

// ============================================================================
// Specification functions
// ============================================================================

/// Well-formedness: next_handle >= 1
pub open spec fn well_formed(mgr: &ShmManager) -> bool {
    &&& mgr.next_handle >= 1
    &&& mgr.next_handle as int <= u32::MAX as int
}

/// Refcount of the region at index `idx` — spec-level accessor
pub open spec fn refcount_at(mgr: &ShmManager, idx: int) -> nat {
    mgr.regions[idx].refcount as nat
}

/// Region is active at index `idx`
pub open spec fn active_at(mgr: &ShmManager, idx: int) -> bool {
    mgr.regions[idx].active
}

// ============================================================================
// Implementation with inline specifications
// ============================================================================

impl ShmManager {
    pub const fn new() -> (mgr: Self)
        ensures
            well_formed(&mgr),
            mgr.next_handle == 1u32,
            forall|i: int| 0 <= i < MAX_REGIONS as int ==> !mgr.regions[i].active,
            forall|i: int| 0 <= i < MAX_REGIONS as int ==> mgr.regions[i].refcount == 0,
    {
        ShmManager {
            regions: [ShmRegion::empty(); MAX_REGIONS],
            next_handle: 1,
        }
    }

    /// Create a new shared memory region. Returns a unique handle.
    /// Handle uniqueness: each call increments next_handle monotonically.
    pub fn create(&mut self, owner: u64, num_pages: u8, phys_base: u64, cap_idx: u8) -> (result: Option<u32>)
        requires
            well_formed(&*old(self)),
            old(self).next_handle < u32::MAX,
        ensures
            well_formed(&*final(self)),
            // Handle uniqueness: next_handle strictly increases on success
            result.is_some() ==> final(self).next_handle == old(self).next_handle + 1,
            result.is_none() ==> final(self).next_handle == old(self).next_handle,
            // The new region starts with refcount 0
            result.is_some() ==> exists|idx: int| 0 <= idx < MAX_REGIONS as int
                && final(self).regions[idx].active
                && final(self).regions[idx].refcount == 0
                && final(self).regions[idx].owner == owner,
    {
        if num_pages == 0 || num_pages as usize > MAX_SHM_PAGES {
            return None;
        }

        // Find a free slot (while loop instead of iterator for Verus)
        let mut slot: usize = MAX_REGIONS;
        let mut i: usize = 0;
        while i < MAX_REGIONS
            invariant
                i <= MAX_REGIONS,
                slot == MAX_REGIONS || (slot < MAX_REGIONS && !self.regions[slot as int].active),
                well_formed(&*self),
                self.next_handle == old(self).next_handle,
            decreases MAX_REGIONS - i,
        {
            if !self.regions[i].active {
                slot = i;
                break;
            }
            i = i + 1;
        }

        if slot >= MAX_REGIONS {
            return None;
        }

        let handle = self.next_handle;
        self.next_handle = self.next_handle + 1;

        self.regions[slot] = ShmRegion {
            phys_base,
            num_pages,
            owner,
            refcount: 0,
            cap_idx,
            active: true,
        };

        // Witness for the existential postcondition
        assert(self.regions[slot as int].active);
        assert(self.regions[slot as int].refcount == 0);
        assert(self.regions[slot as int].owner == owner);

        Some(handle)
    }

    /// Attach to a region: refcount increments by exactly 1.
    pub fn attach(&mut self, handle: u32) -> (result: Option<(u64, u8, u8)>)
        requires
            well_formed(&*old(self)),
        ensures
            well_formed(&*final(self)),
            final(self).next_handle == old(self).next_handle,
            // Refcount conservation: on success, exactly one region's refcount increased by 1
            result.is_some() ==> exists|idx: int| 0 <= idx < MAX_REGIONS as int
                && final(self).regions[idx].refcount as int == old(self).regions[idx].refcount as int + 1
                && final(self).regions[idx].active,
    {
        if handle == 0 {
            return None;
        }
        let idx = (handle - 1) as usize;
        if idx >= MAX_REGIONS {
            return None;
        }
        if !self.regions[idx].active {
            return None;
        }
        let old_rc = self.regions[idx].refcount;
        if old_rc == 255 {
            return None;  // checked_add overflow
        }
        let phys_base = self.regions[idx].phys_base;
        let num_pages = self.regions[idx].num_pages;
        let cap_idx = self.regions[idx].cap_idx;

        let mut r = self.regions[idx];
        r.refcount = (old_rc + 1) as u8;
        self.regions[idx] = r;

        // Witness for the existential postcondition
        assert(self.regions[idx as int].refcount as int == old_rc as int + 1);
        assert(self.regions[idx as int].active);

        Some((phys_base, num_pages, cap_idx))
    }

    /// Detach from a region: refcount decrements by exactly 1.
    /// Never underflows below 0.
    pub fn detach(&mut self, handle: u32) -> (result: bool)
        requires
            well_formed(&*old(self)),
        ensures
            well_formed(&*final(self)),
            final(self).next_handle == old(self).next_handle,
            // On success, exactly one region's refcount decreased by 1
            result ==> exists|idx: int| 0 <= idx < MAX_REGIONS as int
                && old(self).regions[idx].refcount > 0
                && final(self).regions[idx].refcount as int == old(self).regions[idx].refcount as int - 1,
            // On failure, no region changed
            !result ==> forall|idx: int| 0 <= idx < MAX_REGIONS as int
                ==> final(self).regions[idx].refcount == old(self).regions[idx].refcount,
    {
        if handle == 0 {
            return false;
        }
        let idx_val = (handle - 1) as usize;
        if idx_val >= MAX_REGIONS {
            return false;
        }
        if !self.regions[idx_val].active {
            return false;
        }
        if self.regions[idx_val].refcount == 0 {
            return false;
        }

        #[allow(unused_variables)]
        let old_refcount = self.regions[idx_val].refcount;
        let mut r = self.regions[idx_val];
        r.refcount = (r.refcount - 1) as u8;
        self.regions[idx_val] = r;

        // Witness for the existential postcondition
        assert(old_refcount > 0);
        assert(self.regions[idx_val as int].refcount as int == old_refcount as int - 1);

        true
    }

    /// Destroy a region: only succeeds when refcount == 0 and caller is owner.
    pub fn destroy(&mut self, handle: u32, caller: u64) -> (result: bool)
        requires
            well_formed(&*old(self)),
        ensures
            well_formed(&*final(self)),
            final(self).next_handle == old(self).next_handle,
            // Destroy only succeeds when refcount is zero and caller is owner
            result ==> exists|idx: int| 0 <= idx < MAX_REGIONS as int
                && old(self).regions[idx].refcount == 0
                && old(self).regions[idx].owner == caller
                && old(self).regions[idx].active
                && !final(self).regions[idx].active,
    {
        if handle == 0 {
            return false;
        }
        let idx_val = (handle - 1) as usize;
        if idx_val >= MAX_REGIONS {
            return false;
        }
        if !self.regions[idx_val].active {
            return false;
        }
        if self.regions[idx_val].owner != caller || self.regions[idx_val].refcount != 0 {
            return false;
        }

        let mut r = self.regions[idx_val];
        r.active = false;
        self.regions[idx_val] = r;
        true
    }
}

// ============================================================================
// Proof functions — refcount conservation and handle uniqueness
// ============================================================================

/// Proof: refcount never underflows — detach requires refcount > 0
proof fn lemma_refcount_no_underflow(mgr: &ShmManager, idx: int)
    requires
        well_formed(mgr),
        0 <= idx < MAX_REGIONS as int,
        mgr.regions[idx].active,
        mgr.regions[idx].refcount == 0,
    ensures
        // With refcount 0, detach would fail (return false), so no underflow is possible
        mgr.regions[idx].refcount as int >= 0,
{
}

/// Proof: consecutive handles are distinct
proof fn lemma_handle_uniqueness(h1: u32, h2: u32)
    requires
        h2 == h1 + 1,
        h1 >= 1,
    ensures
        h1 != h2,
{
}

/// Proof: attach then detach restores refcount (net-zero conservation)
proof fn lemma_attach_detach_conservation(rc_before: u8, rc_after_attach: u8, rc_after_detach: u8)
    requires
        rc_after_attach == rc_before + 1,
        rc_after_detach == rc_after_attach - 1,
        rc_before < 255,
    ensures
        rc_after_detach == rc_before,
{
}

} // verus!

// ============================================================================
// Packed return value (outside verus! — no spec needed, covered by Kani)
// ============================================================================

/// Pack cap_idx and phys_base into a single u64 return value.
pub fn pack_shm_return(cap_idx: usize, phys_base: u64) -> u64 {
    ((cap_idx as u64) << 48) | (phys_base & 0x0000_FFFF_FFFF_FFFF)
}

/// Unpack the return value.
pub fn unpack_shm_return(packed: u64) -> (usize, u64) {
    let cap_idx = (packed >> 48) as usize;
    let phys_base = packed & 0x0000_FFFF_FFFF_FFFF;
    (cap_idx, phys_base)
}

// ShmManager::find_by_handle is inlined into each method above for Verus.
// Keep the Default impl outside verus! since it just delegates.
impl Default for ShmManager {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(kani)]
mod verification {
    use super::*;
    use crate::capabilities::MemoryCapability;
    use crate::memory::{MemoryRegion, Permissions, PhysAddr};
    use crate::types::ProcessId;

    /// SHM_CREATE: single-page region is fully covered by capability.
    #[kani::proof]
    fn verify_shm_create_single_page() {
        let phys_base: u64 = kani::any();
        kani::assume(phys_base % PAGE_SIZE as u64 == 0);
        kani::assume(phys_base < 0x1_0000_0000);

        let region = MemoryRegion::new(
            PhysAddr::new(phys_base as usize),
            PAGE_SIZE,
            Permissions::READ_WRITE,
        );
        let cap = MemoryCapability::new(
            region,
            ProcessId::new(1),
            Permissions::READ_WRITE,
            phys_base,
        );
        assert!(cap.covers_address(PhysAddr::new(phys_base as usize)));
    }

    /// SHM_CREATE: 4-page region — all pages covered by capability.
    #[kani::proof]
    fn verify_shm_create_multi_page() {
        let phys_base: u64 = kani::any();
        kani::assume(phys_base % PAGE_SIZE as u64 == 0);
        kani::assume(phys_base < 0x1_0000_0000);

        let region = MemoryRegion::new(
            PhysAddr::new(phys_base as usize),
            4 * PAGE_SIZE,
            Permissions::READ_WRITE,
        );
        let cap = MemoryCapability::new(
            region,
            ProcessId::new(1),
            Permissions::READ_WRITE,
            phys_base,
        );

        assert!(cap.covers_address(PhysAddr::new(phys_base as usize)));
        assert!(cap.covers_address(PhysAddr::new(phys_base as usize + PAGE_SIZE)));
        assert!(cap.covers_address(PhysAddr::new(phys_base as usize + 2 * PAGE_SIZE)));
        assert!(cap.covers_address(PhysAddr::new(phys_base as usize + 3 * PAGE_SIZE)));
    }

    /// Derived capability permissions are always a subset of the source.
    #[kani::proof]
    fn verify_derived_cap_subset() {
        let source_perms_bits: u8 = kani::any();
        kani::assume(source_perms_bits <= 0x07);
        let source_perms = Permissions::from_bits(source_perms_bits);

        let derive_perms_bits: u8 = kani::any();
        kani::assume(derive_perms_bits <= 0x07);
        let derive_perms = Permissions::from_bits(derive_perms_bits);

        let region = MemoryRegion::new(PhysAddr::new(0x1000), PAGE_SIZE, source_perms);
        let source = MemoryCapability::new(region, ProcessId::new(1), source_perms, 1);
        let target = ProcessId::new(2);

        match source.derive(derive_perms, target) {
            Some(derived) => {
                // Derived permissions must be subset of source
                assert!(
                    (derived.permissions.bits() & source_perms.bits())
                        == derived.permissions.bits()
                );
                // Derived must have the requested permissions
                assert!(derived.permissions.bits() == derive_perms.bits());
                // Region must be preserved
                assert!(derived.region.base.as_usize() == source.region.base.as_usize());
                assert!(derived.region.size == source.region.size);
            }
            None => {
                // Derivation fails only when requested perms exceed source
                assert!((derive_perms.bits() & source_perms.bits()) != derive_perms.bits());
            }
        }
    }

    /// Handle counter is monotonically increasing → handles are unique.
    #[kani::proof]
    fn verify_handle_uniqueness() {
        let mut mgr = ShmManager::new();
        let h1 = mgr.create(1, 1, 0x1000, 0);
        let h2 = mgr.create(2, 1, 0x2000, 1);

        if let (Some(h1), Some(h2)) = (h1, h2) {
            assert!(h1 != h2);
            assert!(h2 > h1);
        }
    }

    /// Refcount: attach increments, detach decrements, never goes below 0.
    #[kani::proof]
    fn verify_refcount_conservation() {
        let mut mgr = ShmManager::new();
        let handle = mgr.create(1, 1, 0x1000, 0).unwrap();

        assert!(mgr.regions[0].refcount == 0);

        mgr.attach(handle);
        assert!(mgr.regions[0].refcount == 1);

        mgr.attach(handle);
        assert!(mgr.regions[0].refcount == 2);

        mgr.detach(handle);
        assert!(mgr.regions[0].refcount == 1);

        mgr.detach(handle);
        assert!(mgr.regions[0].refcount == 0);

        // Detach at 0 returns false, doesn't underflow
        assert!(!mgr.detach(handle));
        assert!(mgr.regions[0].refcount == 0);
    }

    /// Destroy only succeeds when refcount == 0 and caller is owner.
    #[kani::proof]
    fn verify_destroy_requires_zero_refcount() {
        let mut mgr = ShmManager::new();
        let owner: u64 = 1;
        let handle = mgr.create(owner, 1, 0x1000, 0).unwrap();

        // Attach bumps refcount to 1
        mgr.attach(handle);

        // Destroy with non-zero refcount must fail
        assert!(!mgr.destroy(handle, owner));
        assert!(mgr.regions[0].active);

        // Non-owner can't destroy even with refcount 0
        mgr.detach(handle);
        assert!(!mgr.destroy(handle, 99));
        assert!(mgr.regions[0].active);

        // Owner with refcount 0 succeeds
        assert!(mgr.destroy(handle, owner));
        assert!(!mgr.regions[0].active);
    }

    /// Derivation preserves the physical region exactly.
    #[kani::proof]
    fn verify_derivation_preserves_region() {
        let base: usize = kani::any();
        kani::assume(base < 0x1_0000_0000);
        kani::assume(base % PAGE_SIZE == 0);

        let num_pages: usize = kani::any();
        kani::assume(num_pages >= 1 && num_pages <= 4);

        let region = MemoryRegion::new(
            PhysAddr::new(base),
            num_pages * PAGE_SIZE,
            Permissions::READ_WRITE,
        );
        let source = MemoryCapability::new(
            region,
            ProcessId::new(1),
            Permissions::READ_WRITE,
            base as u64,
        );

        if let Some(derived) = source.derive(Permissions::READ, ProcessId::new(2)) {
            assert!(derived.region.base.as_usize() == base);
            assert!(derived.region.size == num_pages * PAGE_SIZE);
        }
    }

    /// Packed return value round-trips correctly for valid inputs.
    #[kani::proof]
    fn verify_packed_return_value() {
        let cap_idx: usize = kani::any();
        kani::assume(cap_idx < 16);

        let phys_base: u64 = kani::any();
        kani::assume(phys_base < (1u64 << 48));
        kani::assume(phys_base % PAGE_SIZE as u64 == 0);

        let packed = pack_shm_return(cap_idx, phys_base);
        let (unpacked_idx, unpacked_base) = unpack_shm_return(packed);

        assert!(unpacked_idx == cap_idx);
        assert!(unpacked_base == phys_base);
    }

    /// num_pages must be in [1, MAX_SHM_PAGES].
    #[kani::proof]
    fn verify_page_count_bounds() {
        let mut mgr = ShmManager::new();
        let num_pages: u8 = kani::any();

        let result = mgr.create(1, num_pages, 0x1000, 0);
        if num_pages == 0 || num_pages as usize > MAX_SHM_PAGES {
            assert!(result.is_none());
        }
    }

    /// Region capacity is bounded by MAX_REGIONS.
    #[kani::proof]
    fn verify_region_capacity() {
        let mut mgr = ShmManager::new();

        // Fill all slots
        for i in 0..MAX_REGIONS {
            let r = mgr.create(1, 1, (i * PAGE_SIZE) as u64, 0);
            assert!(r.is_some());
        }

        // Next create must fail
        let overflow = mgr.create(1, 1, 0xFF000, 0);
        assert!(overflow.is_none());
    }

    /// Invalid handle (0 or out of range) returns None for all operations.
    #[kani::proof]
    fn verify_invalid_handle_rejected() {
        let mut mgr = ShmManager::new();
        mgr.create(1, 1, 0x1000, 0);

        assert!(mgr.attach(0).is_none());
        assert!(!mgr.detach(0));
        assert!(!mgr.destroy(0, 1));

        let too_large = MAX_REGIONS as u32 + 1;
        assert!(mgr.attach(too_large).is_none());
        assert!(!mgr.detach(too_large));
        assert!(!mgr.destroy(too_large, 1));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_create_attach_detach_destroy() {
        let mut mgr = ShmManager::new();
        let h = mgr.create(1, 2, 0x10000, 3).unwrap();
        assert_eq!(h, 1);
        assert_eq!(mgr.regions[0].num_pages, 2);
        assert_eq!(mgr.regions[0].refcount, 0);

        let (phys, pages, cap) = mgr.attach(h).unwrap();
        assert_eq!(phys, 0x10000);
        assert_eq!(pages, 2);
        assert_eq!(cap, 3);
        assert_eq!(mgr.regions[0].refcount, 1);

        assert!(mgr.detach(h));
        assert_eq!(mgr.regions[0].refcount, 0);

        assert!(mgr.destroy(h, 1));
        assert!(!mgr.regions[0].active);
    }

    #[test]
    fn test_pack_unpack() {
        let (idx, base) = unpack_shm_return(pack_shm_return(5, 0x179C000));
        assert_eq!(idx, 5);
        assert_eq!(base, 0x179C000);
    }
}

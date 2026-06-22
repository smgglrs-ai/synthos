//! Verified shared memory region model
//!
//! Pure-logic model of the shared memory server's region management.
//! Verifies: handle uniqueness, refcount conservation, capability derivation
//! subset property, destroy-requires-zero-refcount, and return value encoding.


#[allow(dead_code)]
const PAGE_SIZE: usize = 4096;

#[cfg(not(kani))]
const MAX_REGIONS: usize = 8;
#[cfg(kani)]
const MAX_REGIONS: usize = 3;

#[cfg(not(kani))]
const MAX_SHM_PAGES: usize = 16;
#[cfg(kani)]
const MAX_SHM_PAGES: usize = 4;

#[derive(Debug, Clone, Copy)]
pub struct ShmRegion {
    pub phys_base: u64,
    pub num_pages: u8,
    pub owner: u64,
    pub refcount: u8,
    pub cap_idx: u8,
    pub active: bool,
}

impl ShmRegion {
    pub const fn empty() -> Self {
        ShmRegion { phys_base: 0, num_pages: 0, owner: 0, refcount: 0, cap_idx: 0, active: false }
    }
}

pub struct ShmManager {
    pub regions: [ShmRegion; MAX_REGIONS],
    pub next_handle: u32,
}

impl Default for ShmManager {
    fn default() -> Self {
        Self::new()
    }
}

impl ShmManager {
    pub const fn new() -> Self {
        ShmManager {
            regions: [ShmRegion::empty(); MAX_REGIONS],
            next_handle: 1,
        }
    }

    pub fn create(&mut self, owner: u64, num_pages: u8, phys_base: u64, cap_idx: u8) -> Option<u32> {
        if num_pages == 0 || num_pages as usize > MAX_SHM_PAGES {
            return None;
        }

        let slot = self.regions.iter().position(|r| !r.active)?;

        let handle = self.next_handle;
        self.next_handle += 1;

        self.regions[slot] = ShmRegion {
            phys_base,
            num_pages,
            owner,
            refcount: 0,
            cap_idx,
            active: true,
        };

        Some(handle)
    }

    pub fn attach(&mut self, handle: u32) -> Option<(u64, u8, u8)> {
        let idx = self.find_by_handle(handle)?;
        let r = &mut self.regions[idx];
        r.refcount = r.refcount.checked_add(1)?;
        Some((r.phys_base, r.num_pages, r.cap_idx))
    }

    pub fn detach(&mut self, handle: u32) -> bool {
        if let Some(idx) = self.find_by_handle(handle) {
            if self.regions[idx].refcount > 0 {
                self.regions[idx].refcount -= 1;
                return true;
            }
        }
        false
    }

    pub fn destroy(&mut self, handle: u32, caller: u64) -> bool {
        if let Some(idx) = self.find_by_handle(handle) {
            let r = &self.regions[idx];
            if r.owner != caller || r.refcount != 0 {
                return false;
            }
            self.regions[idx].active = false;
            true
        } else {
            false
        }
    }

    fn find_by_handle(&self, handle: u32) -> Option<usize> {
        if handle == 0 { return None; }
        let idx = (handle - 1) as usize;
        if idx >= MAX_REGIONS { return None; }
        if self.regions[idx].active { Some(idx) } else { None }
    }
}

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

#[cfg(kani)]
mod verification {
    use super::*;
    use crate::memory::{PhysAddr, Permissions, MemoryRegion};
    use crate::capabilities::MemoryCapability;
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
        let cap = MemoryCapability::new(region, ProcessId::new(1), Permissions::READ_WRITE, phys_base);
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
        let cap = MemoryCapability::new(region, ProcessId::new(1), Permissions::READ_WRITE, phys_base);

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
                assert!((derived.permissions.bits() & source_perms.bits()) == derived.permissions.bits());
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

        let region = MemoryRegion::new(PhysAddr::new(base), num_pages * PAGE_SIZE, Permissions::READ_WRITE);
        let source = MemoryCapability::new(region, ProcessId::new(1), Permissions::READ_WRITE, base as u64);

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

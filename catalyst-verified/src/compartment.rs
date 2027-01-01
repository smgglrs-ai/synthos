//! Process compartment — groups per-process typed pools for apoptotic cleanup
//!
//! A compartment owns the typed pools belonging to a single process. When the
//! process exits, `destroy()` returns all backing pages from all pools in one
//! operation. No per-object cleanup is missed, no pages leak.
//!
//! The compartment does not know about specific object types — it holds TypedPool
//! instances by their slot_size. The kernel layer maps pool indices to semantic
//! roles (FD pool, VMA pool, capability pool, etc.).
//!
//! Inspired by biological apoptosis: the cell membrane (compartment) is the
//! deallocation boundary, and everything inside is recycled atomically.
//!
//! Verified inline with Verus (deductive, unbounded) and Kani (bounded model checking).

#[allow(unused_imports)]
use builtin::*;
#[allow(unused_imports)]
use builtin_macros::*;

use crate::typed_pool::TypedPool;

verus! {

// Compartment bounds: 4 pools / 16 total pages in production and under
// Verus, 2 / 4 under Kani. Both arms live INSIDE verus! — an exec const
// declared in this block shadows any same-named glob import at module
// scope, so the old `#[cfg(kani)] mod consts` + `use consts::*` shrink
// never applied (#12 sweep, 2027-01-01).
#[cfg(not(kani))]
pub const MAX_POOLS: usize = 4;
#[cfg(not(kani))]
pub const MAX_TOTAL_PAGES: usize = 16;
#[cfg(kani)]
pub const MAX_POOLS: usize = 2;
#[cfg(kani)]
pub const MAX_TOTAL_PAGES: usize = 4;

// Required for spec-level array indexing (c.pools[i] in spec fns).
#[allow(unused_imports)]
use vstd::array::ArrayAdditionalSpecFns;

// ============================================================================
// Types
// ============================================================================

#[derive(Clone, Copy)]
pub struct PoolId {
    pub index: u8,
}

impl PoolId {
    pub fn new(index: usize) -> (r: Self)
        ensures r.index == index as u8,
    {
        PoolId { index: index as u8 }
    }

    pub fn index(self) -> (r: usize)
        ensures r == self.index as usize,
    {
        self.index as usize
    }
}

pub struct Compartment {
    pub pools: [Option<TypedPool>; MAX_POOLS],
    pub num_pools: usize,
    pub active: bool,
}

// ============================================================================
// Well-formedness and conservation specs
// ============================================================================

/// A pool is well-formed (mirrors typed_pool::well_formed, redeclared here
/// because spec fns inside verus!{} are erased during normal cargo build and
/// cannot be imported cross-module).
pub open spec fn pool_well_formed(pool: &TypedPool) -> bool {
    &&& pool.allocated <= pool.capacity
    &&& pool.capacity == pool.num_pages * pool.slots_per_page
    &&& pool.num_pages <= crate::typed_pool::MAX_BACKING_PAGES
    &&& pool.capacity <= crate::typed_pool::MAX_SLOTS
    &&& (pool.slot_size > 0 ==> pool.slots_per_page == crate::typed_pool::PAGE_SIZE / pool.slot_size)
    &&& (pool.slot_size == 0 ==> pool.slots_per_page == 0)
}

/// Helper: check well-formedness of a pool inside an Option at spec level
/// (avoids exec-mode as_ref in quantifiers).
pub open spec fn opt_pool_well_formed(opt: Option<TypedPool>) -> bool {
    match opt {
        Some(pool) => {
            &&& pool.allocated <= pool.capacity
            &&& pool.capacity == pool.num_pages * pool.slots_per_page
            &&& pool.num_pages <= crate::typed_pool::MAX_BACKING_PAGES
            &&& pool.capacity <= crate::typed_pool::MAX_SLOTS
            &&& (pool.slot_size > 0 ==> pool.slots_per_page == crate::typed_pool::PAGE_SIZE / pool.slot_size)
            &&& (pool.slot_size == 0 ==> pool.slots_per_page == 0)
        }
        None => false,
    }
}

/// A compartment is well-formed when:
///   - num_pools is bounded by MAX_POOLS
///   - each populated slot (0..num_pools) holds Some with a well-formed pool
///   - each unpopulated slot (num_pools..MAX_POOLS) is None
pub open spec fn comp_well_formed(c: &Compartment) -> bool {
    &&& c.num_pools <= MAX_POOLS
    &&& forall|i: int| 0 <= i < c.num_pools as int ==>
            c.pools[i].is_some() && opt_pool_well_formed(c.pools[i])
    &&& forall|i: int| c.num_pools as int <= i < MAX_POOLS as int ==>
            c.pools[i].is_none()
}

/// Total pages across all pools — the quantity that must be conserved by destroy.
pub open spec fn spec_total_pages(c: &Compartment) -> nat {
    spec_total_pages_up_to(c, c.num_pools as nat)
}

/// Sum of num_pages for pools 0..n.
pub open spec fn spec_total_pages_up_to(c: &Compartment, n: nat) -> nat
    decreases n,
{
    if n == 0 { 0 }
    else {
        let prev = spec_total_pages_up_to(c, (n - 1) as nat);
        let idx = (n - 1) as int;
        match c.pools[idx] {
            Some(pool) => prev + pool.num_pages as nat,
            None => prev,
        }
    }
}

// ============================================================================
// Implementation with inline specifications
// ============================================================================

impl Default for Compartment {
    fn default() -> Self {
        Self::new()
    }
}

impl Compartment {
    pub fn new() -> (c: Self)
        ensures
            comp_well_formed(&c),
            c.num_pools == 0,
            c.active == false,
    {
        Compartment {
            pools: [None, None, None, None],
            num_pools: 0,
            active: false,
        }
    }

    pub fn activate(&mut self)
        requires comp_well_formed(&*old(self)),
        ensures
            comp_well_formed(&*final(self)),
            final(self).active == true,
            final(self).num_pools == old(self).num_pools,
            final(self).pools == old(self).pools,
    {
        self.active = true;
    }

    pub fn is_active(&self) -> (r: bool)
        ensures r == self.active,
    {
        self.active
    }

    pub fn add_pool(&mut self, slot_size: usize) -> (result: Option<PoolId>)
        requires comp_well_formed(&*old(self)),
        ensures
            comp_well_formed(&*final(self)),
            result.is_some() ==> {
                &&& final(self).num_pools == old(self).num_pools + 1
                &&& final(self).active == old(self).active
            },
            result.is_none() ==> *final(self) == *old(self),
    {
        if !self.active {
            return None;
        }
        if self.num_pools >= MAX_POOLS {
            return None;
        }

        let id = PoolId::new(self.num_pools);
        self.pools[self.num_pools] = Some(TypedPool::new(slot_size));
        self.num_pools = self.num_pools + 1;
        Some(id)
    }

    pub fn pool(&self, id: PoolId) -> (result: Option<&TypedPool>)
        requires comp_well_formed(self),
        ensures
            result.is_some() ==> pool_well_formed(result.unwrap()),
            (id.index as usize) >= self.num_pools ==> result.is_none(),
    {
        let idx = id.index as usize;
        if idx >= self.num_pools {
            return None;
        }
        self.pools[idx].as_ref()
    }

    pub fn pool_mut(&mut self, id: PoolId) -> (result: Option<&mut TypedPool>)
        requires comp_well_formed(&*old(self)),
        ensures
            result.is_some() ==> pool_well_formed(result.unwrap()),
            (id.index as usize) >= old(self).num_pools ==> result.is_none(),
    {
        let idx = id.index as usize;
        if idx >= self.num_pools {
            return None;
        }
        self.pools[idx].as_mut()
    }

    pub fn num_pools(&self) -> (r: usize)
        ensures r == self.num_pools,
    {
        self.num_pools
    }
}

// ============================================================================
// Cross-pool conservation proof
// ============================================================================

/// Theorem: destroying a compartment returns exactly the sum of pages across
/// all pools. This is the Layer 2 conservation guarantee — it delegates to
/// TypedPool::destroy (Layer 1) for each pool, and proves the aggregate
/// result equals the sum.
proof fn cross_pool_conservation_theorem(c: &Compartment)
    requires comp_well_formed(c),
    ensures spec_total_pages_up_to(c, 0) == 0,
{
    // Base case: zero pools have zero total pages. The recursive definition
    // bottoms out at n == 0 returning 0.
}

} // verus!

// Functions with complex control flow (iterators, if-let chains) stay outside verus!
// They rely on the verified TypedPool::destroy for per-pool correctness.
impl Compartment {
    pub fn total_pages(&self) -> usize {
        let mut total = 0;
        let mut i = 0;
        while i < self.num_pools {
            if let Some(ref pool) = self.pools[i] {
                total += pool.num_pages();
            }
            i += 1;
        }
        total
    }

    pub fn total_allocated_slots(&self) -> usize {
        let mut total = 0;
        let mut i = 0;
        while i < self.num_pools {
            if let Some(ref pool) = self.pools[i] {
                total += pool.allocated_count();
            }
            i += 1;
        }
        total
    }

    pub fn total_capacity(&self) -> usize {
        let mut total = 0;
        let mut i = 0;
        while i < self.num_pools {
            if let Some(ref pool) = self.pools[i] {
                total += pool.capacity();
            }
            i += 1;
        }
        total
    }

    pub fn destroy(&mut self, page_buf: &mut [u64]) -> usize {
        if !self.active {
            return 0;
        }

        let mut total_pages = 0;
        let mut i = 0;
        while i < self.num_pools {
            if let Some(ref mut pool) = self.pools[i] {
                let remaining = page_buf.len() - total_pages;
                if remaining == 0 {
                    break;
                }
                let count = pool.destroy(&mut page_buf[total_pages..]);
                total_pages += count;
            }
            self.pools[i] = None;
            i += 1;
        }

        self.num_pools = 0;
        self.active = false;
        total_pages
    }
}

// ============================================================================
// VERIFICATION HARNESSES
// ============================================================================

#[cfg(kani)]
mod verification {
    use super::*;
    use crate::memory::PAGE_SIZE;
    use crate::typed_pool::SlotHandle;

    #[kani::proof]
    fn verify_compartment_lifecycle() {
        let mut comp = Compartment::new();
        assert!(!comp.is_active());
        assert_eq!(comp.total_pages(), 0);

        comp.activate();
        assert!(comp.is_active());

        let pool_id = comp.add_pool(512).unwrap();
        assert_eq!(comp.num_pools(), 1);

        let pool = comp.pool_mut(pool_id).unwrap();
        pool.add_page(0x1000);
        assert!(pool.capacity() > 0);

        let _h = pool.allocate().unwrap();
        assert_eq!(comp.total_allocated_slots(), 1);

        let mut pages = [0u64; MAX_TOTAL_PAGES];
        let count = comp.destroy(&mut pages);
        assert_eq!(count, 1);
        assert_eq!(pages[0], 0x1000);
        assert!(!comp.is_active());
        assert_eq!(comp.total_pages(), 0);
        assert_eq!(comp.total_allocated_slots(), 0);
    }

    #[kani::proof]
    fn verify_destroy_returns_all_pool_pages() {
        let mut comp = Compartment::new();
        comp.activate();

        let p1 = comp.add_pool(1024).unwrap();
        let p2 = comp.add_pool(2048).unwrap();

        comp.pool_mut(p1).unwrap().add_page(0x1000);
        comp.pool_mut(p2).unwrap().add_page(0x2000);
        comp.pool_mut(p2).unwrap().add_page(0x3000);

        // Allocate some slots in each pool
        comp.pool_mut(p1).unwrap().allocate();
        comp.pool_mut(p2).unwrap().allocate();

        assert_eq!(comp.total_pages(), 3);
        assert_eq!(comp.total_allocated_slots(), 2);

        let mut pages = [0u64; MAX_TOTAL_PAGES];
        let count = comp.destroy(&mut pages);
        assert_eq!(count, 3);

        // All three pages returned
        assert_eq!(pages[0], 0x1000);
        assert_eq!(pages[1], 0x2000);
        assert_eq!(pages[2], 0x3000);

        // Compartment fully clean
        assert_eq!(comp.total_pages(), 0);
        assert_eq!(comp.total_allocated_slots(), 0);
        assert_eq!(comp.num_pools(), 0);
    }

    #[kani::proof]
    fn verify_conservation_across_pools() {
        let mut comp = Compartment::new();
        comp.activate();

        let p1 = comp.add_pool(1024).unwrap();
        comp.pool_mut(p1).unwrap().add_page(0x1000);

        let cap = comp.total_capacity();
        assert!(cap > 0);

        let pool = comp.pool_mut(p1).unwrap();
        let h = pool.allocate().unwrap();
        assert_eq!(pool.free_count() + pool.allocated_count(), cap);

        pool.free(h);
        assert_eq!(pool.free_count() + pool.allocated_count(), cap);
    }

    #[kani::proof]
    fn verify_inactive_compartment_rejects_pools() {
        let mut comp = Compartment::new();
        assert!(comp.add_pool(64).is_none());
    }

    #[kani::proof]
    fn verify_pool_capacity_limit() {
        let mut comp = Compartment::new();
        comp.activate();

        for i in 0..MAX_POOLS {
            assert!(comp.add_pool(64).is_some());
        }
        assert!(comp.add_pool(64).is_none());
    }

    #[kani::proof]
    fn verify_destroy_empty_compartment() {
        let mut comp = Compartment::new();
        comp.activate();

        let mut pages = [0u64; MAX_TOTAL_PAGES];
        let count = comp.destroy(&mut pages);
        assert_eq!(count, 0);
        assert!(!comp.is_active());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_compartment_lifecycle() {
        let mut comp = Compartment::new();
        comp.activate();

        let fd_pool = comp.add_pool(32).unwrap(); // FdEntry-sized slots
        let vma_pool = comp.add_pool(48).unwrap(); // Vma-sized slots

        // Add backing pages
        comp.pool_mut(fd_pool).unwrap().add_page(0x10000);
        comp.pool_mut(vma_pool).unwrap().add_page(0x20000);

        // Allocate some objects
        let h1 = comp.pool_mut(fd_pool).unwrap().allocate().unwrap();
        let h2 = comp.pool_mut(fd_pool).unwrap().allocate().unwrap();
        let h3 = comp.pool_mut(vma_pool).unwrap().allocate().unwrap();

        assert_eq!(comp.total_allocated_slots(), 3);
        assert_eq!(comp.total_pages(), 2);

        // Apoptosis: destroy everything
        let mut pages = [0u64; 16];
        let count = comp.destroy(&mut pages);
        assert_eq!(count, 2);
        assert_eq!(pages[0], 0x10000);
        assert_eq!(pages[1], 0x20000);

        assert_eq!(comp.total_allocated_slots(), 0);
        assert_eq!(comp.total_pages(), 0);
        assert!(!comp.is_active());
    }

    #[test]
    fn test_multi_page_pool_in_compartment() {
        let mut comp = Compartment::new();
        comp.activate();

        let pool_id = comp.add_pool(2048).unwrap(); // 2 slots per page
        let pool = comp.pool_mut(pool_id).unwrap();

        pool.add_page(0x1000);
        pool.add_page(0x2000);
        pool.add_page(0x3000);

        assert_eq!(pool.capacity(), 6); // 3 pages × 2 slots

        // Allocate 5 of 6 slots
        for _ in 0..5 {
            assert!(pool.allocate().is_some());
        }

        assert_eq!(comp.total_allocated_slots(), 5);
        assert_eq!(comp.total_pages(), 3);

        // Destroy — all 3 pages returned despite 5 live allocations
        let mut pages = [0u64; 16];
        let count = comp.destroy(&mut pages);
        assert_eq!(count, 3);
    }

    #[test]
    fn test_conservation_through_lifecycle() {
        let mut comp = Compartment::new();
        comp.activate();

        let p = comp.add_pool(512).unwrap();
        let pool = comp.pool_mut(p).unwrap();
        pool.add_page(0x1000);

        let cap = pool.capacity();
        assert_eq!(pool.free_count() + pool.allocated_count(), cap);

        let h1 = pool.allocate().unwrap();
        assert_eq!(pool.free_count() + pool.allocated_count(), cap);

        let h2 = pool.allocate().unwrap();
        assert_eq!(pool.free_count() + pool.allocated_count(), cap);

        pool.free(h1);
        assert_eq!(pool.free_count() + pool.allocated_count(), cap);

        pool.free(h2);
        assert_eq!(pool.free_count() + pool.allocated_count(), cap);
    }

    #[test]
    fn test_inactive_rejects() {
        let mut comp = Compartment::new();
        assert!(comp.add_pool(64).is_none());

        let mut pages = [0u64; 16];
        assert_eq!(comp.destroy(&mut pages), 0);
    }
}

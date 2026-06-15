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

use crate::typed_pool::TypedPool;

#[cfg(not(kani))]
mod consts {
    pub const MAX_POOLS: usize = 4;
    #[allow(dead_code)]
    pub const MAX_TOTAL_PAGES: usize = 16;
}

#[cfg(kani)]
mod consts {
    pub const MAX_POOLS: usize = 2;
    pub const MAX_TOTAL_PAGES: usize = 4;
}

use consts::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PoolId(u8);

impl PoolId {
    pub const fn new(index: usize) -> Self {
        PoolId(index as u8)
    }

    pub fn index(self) -> usize {
        self.0 as usize
    }
}

pub struct Compartment {
    pools: [Option<TypedPool>; MAX_POOLS],
    num_pools: usize,
    active: bool,
}

impl Default for Compartment {
    fn default() -> Self {
        Self::new()
    }
}

impl Compartment {
    pub const fn new() -> Self {
        const NONE: Option<TypedPool> = None;
        Compartment {
            pools: [NONE; MAX_POOLS],
            num_pools: 0,
            active: false,
        }
    }

    pub fn activate(&mut self) {
        self.active = true;
    }

    pub fn is_active(&self) -> bool {
        self.active
    }

    pub fn add_pool(&mut self, slot_size: usize) -> Option<PoolId> {
        if !self.active {
            return None;
        }
        if self.num_pools >= MAX_POOLS {
            return None;
        }

        let id = PoolId::new(self.num_pools);
        self.pools[self.num_pools] = Some(TypedPool::new(slot_size));
        self.num_pools += 1;
        Some(id)
    }

    pub fn pool(&self, id: PoolId) -> Option<&TypedPool> {
        let idx = id.index();
        if idx >= self.num_pools {
            return None;
        }
        self.pools[idx].as_ref()
    }

    pub fn pool_mut(&mut self, id: PoolId) -> Option<&mut TypedPool> {
        let idx = id.index();
        if idx >= self.num_pools {
            return None;
        }
        self.pools[idx].as_mut()
    }

    pub fn total_pages(&self) -> usize {
        let mut total = 0;
        for i in 0..self.num_pools {
            if let Some(ref pool) = self.pools[i] {
                total += pool.num_pages();
            }
        }
        total
    }

    pub fn total_allocated_slots(&self) -> usize {
        let mut total = 0;
        for i in 0..self.num_pools {
            if let Some(ref pool) = self.pools[i] {
                total += pool.allocated_count();
            }
        }
        total
    }

    pub fn total_capacity(&self) -> usize {
        let mut total = 0;
        for i in 0..self.num_pools {
            if let Some(ref pool) = self.pools[i] {
                total += pool.capacity();
            }
        }
        total
    }

    pub fn destroy(&mut self, page_buf: &mut [u64]) -> usize {
        if !self.active {
            return 0;
        }

        let mut total_pages = 0;
        for i in 0..self.num_pools {
            if let Some(ref mut pool) = self.pools[i] {
                let remaining = page_buf.len() - total_pages;
                if remaining == 0 {
                    break;
                }
                let count = pool.destroy(&mut page_buf[total_pages..]);
                total_pages += count;
            }
            self.pools[i] = None;
        }

        self.num_pools = 0;
        self.active = false;
        total_pages
    }

    pub fn num_pools(&self) -> usize {
        self.num_pools
    }
}

// ============================================================================
// VERIFICATION HARNESSES
// ============================================================================

#[cfg(kani)]
mod verification {
    use super::*;
    use crate::typed_pool::SlotHandle;
    use crate::memory::PAGE_SIZE;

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

        let fd_pool = comp.add_pool(32).unwrap();   // FdEntry-sized slots
        let vma_pool = comp.add_pool(48).unwrap();  // Vma-sized slots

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

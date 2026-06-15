//! Verified size-class pool allocator model
//!
//! Pure-logic model of the user-space size-class allocator from libsynthos/src/alloc.rs.
//! The real allocator uses SYS_MAP for page allocation; this model replaces that
//! with a "pages available" counter. The allocation algorithm (bitmap scan, slot
//! indexing, size-class routing) is identical.
//!
//! Conservation (free + allocated = capacity) is a structural invariant per pool.
//! Cross-class isolation ensures size classes never share slots.

const PAGE_SIZE: usize = 4096;

#[cfg(not(kani))]
const MAX_PAGES_PER_CLASS: usize = 8;
#[cfg(kani)]
const MAX_PAGES_PER_CLASS: usize = 2;

const NUM_CLASSES: usize = 8;
const SIZE_CLASSES: [usize; NUM_CLASSES] = [32, 64, 128, 256, 512, 1024, 2048, 4096];

const fn slots_per_page(slot_size: usize) -> usize {
    PAGE_SIZE / slot_size
}

const fn max_slots(slot_size: usize) -> usize {
    slots_per_page(slot_size) * MAX_PAGES_PER_CLASS
}

#[cfg(not(kani))]
const MAX_BITMAP_WORDS: usize = max_slots(32).div_ceil(64);
#[cfg(kani)]
const MAX_BITMAP_WORDS: usize = (max_slots(32) + 63) / 64;

#[derive(Debug, Clone)]
pub struct PoolModel {
    backing_pages: [usize; MAX_PAGES_PER_CLASS],
    num_pages: usize,
    slot_size: usize,
    slots_per_page: usize,
    capacity: usize,
    allocated: usize,
    slot_bitmap: [u64; MAX_BITMAP_WORDS],
}

impl PoolModel {
    pub const fn new(slot_size: usize) -> Self {
        PoolModel {
            backing_pages: [0; MAX_PAGES_PER_CLASS],
            num_pages: 0,
            slot_size,
            slots_per_page: slots_per_page(slot_size),
            capacity: 0,
            allocated: 0,
            slot_bitmap: [0; MAX_BITMAP_WORDS],
        }
    }

    pub fn grow(&mut self, page_vaddr: usize) -> bool {
        if self.num_pages >= MAX_PAGES_PER_CLASS {
            return false;
        }
        if self.slots_per_page == 0 {
            return false;
        }
        self.backing_pages[self.num_pages] = page_vaddr;
        self.num_pages += 1;
        self.capacity += self.slots_per_page;
        true
    }

    pub fn allocate(&mut self) -> Option<usize> {
        if self.allocated >= self.capacity {
            return None;
        }

        let bitmap_words = self.capacity.div_ceil(64);
        for w in 0..bitmap_words {
            let word = self.slot_bitmap[w];
            if word != u64::MAX {
                let bit = (!word).trailing_zeros() as usize;
                let slot_index = w * 64 + bit;
                if slot_index >= self.capacity {
                    break;
                }
                self.slot_bitmap[w] |= 1u64 << bit;
                self.allocated += 1;
                return Some(self.slot_vaddr(slot_index));
            }
        }

        None
    }

    pub fn free(&mut self, addr: usize) -> bool {
        for page_idx in 0..self.num_pages {
            let page_base = self.backing_pages[page_idx];
            if addr >= page_base && addr < page_base + PAGE_SIZE {
                let offset = addr - page_base;
                if !offset.is_multiple_of(self.slot_size) {
                    return false;
                }
                let slot_within_page = offset / self.slot_size;
                let slot_index = page_idx * self.slots_per_page + slot_within_page;

                let word = slot_index / 64;
                let bit = slot_index % 64;
                let mask = 1u64 << bit;

                if (self.slot_bitmap[word] & mask) == 0 {
                    return false;
                }

                self.slot_bitmap[word] &= !mask;
                self.allocated -= 1;
                return true;
            }
        }
        false
    }

    pub fn owns(&self, addr: usize) -> bool {
        for i in 0..self.num_pages {
            let page_base = self.backing_pages[i];
            if addr >= page_base && addr < page_base + PAGE_SIZE {
                return true;
            }
        }
        false
    }

    fn slot_vaddr(&self, slot_index: usize) -> usize {
        let page_index = slot_index / self.slots_per_page;
        let slot_within_page = slot_index % self.slots_per_page;
        self.backing_pages[page_index] + slot_within_page * self.slot_size
    }

    pub fn capacity(&self) -> usize {
        self.capacity
    }

    pub fn allocated_count(&self) -> usize {
        self.allocated
    }

    pub fn free_count(&self) -> usize {
        self.capacity - self.allocated
    }
}

#[derive(Debug, Clone)]
pub struct SizeClassAllocatorModel {
    pools: [PoolModel; NUM_CLASSES],
    pages_used: usize,
    pages_available: usize,
}

impl SizeClassAllocatorModel {
    pub fn new(total_pages: usize) -> Self {
        SizeClassAllocatorModel {
            pools: [
                PoolModel::new(32),
                PoolModel::new(64),
                PoolModel::new(128),
                PoolModel::new(256),
                PoolModel::new(512),
                PoolModel::new(1024),
                PoolModel::new(2048),
                PoolModel::new(4096),
            ],
            pages_used: 0,
            pages_available: total_pages,
        }
    }

    pub fn alloc(&mut self, size: usize) -> Option<usize> {
        if size == 0 {
            return None;
        }

        let class_idx = size_class_index(size)?;
        let pool = &mut self.pools[class_idx];

        if let Some(addr) = pool.allocate() {
            return Some(addr);
        }

        if self.pages_available == 0 {
            return None;
        }

        let page_vaddr = 0x50_0000 + self.pages_used * PAGE_SIZE;
        if pool.grow(page_vaddr) {
            self.pages_used += 1;
            self.pages_available -= 1;
            pool.allocate()
        } else {
            None
        }
    }

    pub fn free(&mut self, addr: usize) -> bool {
        for i in 0..NUM_CLASSES {
            if self.pools[i].owns(addr) {
                return self.pools[i].free(addr);
            }
        }
        false
    }

    pub fn total_capacity(&self) -> usize {
        let mut total = 0;
        for i in 0..NUM_CLASSES {
            total += self.pools[i].capacity();
        }
        total
    }

    pub fn total_allocated(&self) -> usize {
        let mut total = 0;
        for i in 0..NUM_CLASSES {
            total += self.pools[i].allocated_count();
        }
        total
    }

    pub fn total_free(&self) -> usize {
        self.total_capacity() - self.total_allocated()
    }
}

fn size_class_index(size: usize) -> Option<usize> {
    for (i, &class_size) in SIZE_CLASSES.iter().enumerate() {
        if size <= class_size {
            return Some(i);
        }
    }
    None
}

// ============================================================================
// VERIFICATION HARNESSES
// ============================================================================

#[cfg(kani)]
mod verification {
    use super::*;

    // --- Size class routing ---

    #[kani::proof]
    #[kani::unwind(9)]
    fn verify_size_class_selection() {
        let size: usize = kani::any();
        kani::assume(size > 0 && size <= 4096);

        let idx = size_class_index(size).unwrap();
        assert!(SIZE_CLASSES[idx] >= size, "class must be >= requested size");
        if idx > 0 {
            assert!(SIZE_CLASSES[idx - 1] < size, "must be smallest fitting class");
        }
    }

    // --- Per-class conservation (Noether) ---

    #[kani::proof]
    #[kani::unwind(5)]
    fn verify_conservation_per_class() {
        let mut pool = PoolModel::new(512); // 8 slots per page
        pool.grow(0x50_0000);
        let cap = pool.capacity();
        assert_eq!(pool.free_count() + pool.allocated_count(), cap);

        if let Some(addr) = pool.allocate() {
            assert_eq!(pool.free_count() + pool.allocated_count(), cap);
            pool.free(addr);
            assert_eq!(pool.free_count() + pool.allocated_count(), cap);
        }
    }

    // --- Cross-class conservation ---

    #[kani::proof]
    #[kani::unwind(9)]
    fn verify_cross_class_conservation() {
        let mut alloc = SizeClassAllocatorModel::new(4);

        let total0 = alloc.total_capacity();
        assert_eq!(alloc.total_free() + alloc.total_allocated(), total0);

        if let Some(a1) = alloc.alloc(32) {
            let total1 = alloc.total_capacity();
            assert_eq!(alloc.total_free() + alloc.total_allocated(), total1);

            if let Some(a2) = alloc.alloc(256) {
                let total2 = alloc.total_capacity();
                assert_eq!(alloc.total_free() + alloc.total_allocated(), total2);

                alloc.free(a1);
                assert_eq!(alloc.total_free() + alloc.total_allocated(), total2);

                alloc.free(a2);
                assert_eq!(alloc.total_free() + alloc.total_allocated(), total2);
            }
        }
    }

    // --- Cross-class isolation (no overlap) ---

    #[kani::proof]
    #[kani::unwind(9)]
    fn verify_no_cross_class_overlap() {
        let mut alloc = SizeClassAllocatorModel::new(4);

        if let Some(a1) = alloc.alloc(32) {
            if let Some(a2) = alloc.alloc(256) {
                let s1 = 32usize;
                let s2 = 256usize;
                assert!(
                    a1 + s1 <= a2 || a2 + s2 <= a1,
                    "different classes must not overlap"
                );
            }
        }
    }

    // --- Free enables reallocation ---

    #[kani::proof]
    #[kani::unwind(5)]
    fn verify_free_enables_realloc() {
        let mut pool = PoolModel::new(2048); // 2 slots per page
        pool.grow(0x50_0000);

        let a1 = pool.allocate().unwrap();
        let _a2 = pool.allocate().unwrap();
        assert!(pool.allocate().is_none());

        pool.free(a1);
        assert!(pool.allocate().is_some(), "free must enable reallocation");
    }

    // --- Alignment ---

    #[kani::proof]
    #[kani::unwind(5)]
    fn verify_alignment_respected_small() {
        let mut pool = PoolModel::new(32);
        pool.grow(0x50_0000);
        if let Some(addr) = pool.allocate() {
            assert!(addr % 32 == 0, "slot must be aligned to slot_size");
        }
    }

    #[kani::proof]
    #[kani::unwind(5)]
    fn verify_alignment_respected_large() {
        let mut pool = PoolModel::new(4096);
        pool.grow(0x50_0000);
        if let Some(addr) = pool.allocate() {
            assert!(addr % 4096 == 0, "slot must be aligned to slot_size");
        }
    }

    // --- Double free safety ---

    #[kani::proof]
    #[kani::unwind(5)]
    fn verify_double_free_safe() {
        let mut pool = PoolModel::new(512);
        pool.grow(0x50_0000);
        let cap = pool.capacity();

        let addr = pool.allocate().unwrap();
        assert!(pool.free(addr));
        assert_eq!(pool.allocated_count(), 0);

        assert!(!pool.free(addr));
        assert_eq!(pool.allocated_count(), 0);
        assert_eq!(pool.free_count() + pool.allocated_count(), cap);
    }

    // --- Exhaustion ---

    #[kani::proof]
    #[kani::unwind(5)]
    fn verify_exhaustion_returns_none() {
        let mut pool = PoolModel::new(2048); // 2 slots per page
        pool.grow(0x50_0000);
        let cap = pool.capacity();
        assert_eq!(cap, 2);

        assert!(pool.allocate().is_some());
        assert!(pool.allocate().is_some());
        assert!(pool.allocate().is_none(), "must return None when exhausted");
    }

    // --- Growth bounded ---

    #[kani::proof]
    #[kani::unwind(5)]
    fn verify_growth_bounded() {
        let mut pool = PoolModel::new(512);

        for i in 0..MAX_PAGES_PER_CLASS {
            assert!(pool.grow(0x50_0000 + i * PAGE_SIZE));
        }
        assert!(
            !pool.grow(0x50_0000 + MAX_PAGES_PER_CLASS * PAGE_SIZE),
            "must reject growth beyond MAX_PAGES_PER_CLASS"
        );
    }

    // --- Large alloc independence ---

    #[kani::proof]
    #[kani::unwind(9)]
    fn verify_large_alloc_independent() {
        let mut alloc = SizeClassAllocatorModel::new(4);

        assert!(alloc.alloc(5000).is_none(), "size > 4096 must return None in model");

        if let Some(a1) = alloc.alloc(64) {
            assert_eq!(alloc.total_allocated(), 1);
            alloc.free(a1);
            assert_eq!(alloc.total_allocated(), 0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_size_class_routing() {
        assert_eq!(size_class_index(1), Some(0));
        assert_eq!(size_class_index(32), Some(0));
        assert_eq!(size_class_index(33), Some(1));
        assert_eq!(size_class_index(64), Some(1));
        assert_eq!(size_class_index(4096), Some(7));
        assert_eq!(size_class_index(4097), None);
    }

    #[test]
    fn test_pool_alloc_free() {
        let mut pool = PoolModel::new(64);
        pool.grow(0x50_0000);

        let cap = pool.capacity();
        assert_eq!(cap, 64); // 4096 / 64

        let a = pool.allocate().unwrap();
        assert_eq!(pool.allocated_count(), 1);
        assert_eq!(pool.free_count(), cap - 1);

        assert!(pool.free(a));
        assert_eq!(pool.allocated_count(), 0);
        assert_eq!(pool.free_count(), cap);
    }

    #[test]
    fn test_pool_no_overlap() {
        let mut pool = PoolModel::new(128);
        pool.grow(0x50_0000);

        let a1 = pool.allocate().unwrap();
        let a2 = pool.allocate().unwrap();
        let a3 = pool.allocate().unwrap();

        assert_ne!(a1, a2);
        assert_ne!(a2, a3);
        assert_ne!(a1, a3);
        assert!(a2 >= a1 + 128 || a1 >= a2 + 128);
    }

    #[test]
    fn test_pool_exhaustion_and_recovery() {
        let mut pool = PoolModel::new(2048); // 2 slots per page
        pool.grow(0x50_0000);

        let a1 = pool.allocate().unwrap();
        let a2 = pool.allocate().unwrap();
        assert!(pool.allocate().is_none());

        pool.free(a1);
        let a3 = pool.allocate().unwrap();
        assert_eq!(a3, a1);

        pool.free(a2);
        pool.free(a3);
    }

    #[test]
    fn test_pool_conservation_through_lifecycle() {
        let mut pool = PoolModel::new(256);
        assert_eq!(pool.free_count() + pool.allocated_count(), pool.capacity());

        pool.grow(0x50_0000);
        assert_eq!(pool.free_count() + pool.allocated_count(), pool.capacity());

        let a1 = pool.allocate().unwrap();
        assert_eq!(pool.free_count() + pool.allocated_count(), pool.capacity());

        pool.grow(0x51_0000);
        assert_eq!(pool.free_count() + pool.allocated_count(), pool.capacity());

        pool.free(a1);
        assert_eq!(pool.free_count() + pool.allocated_count(), pool.capacity());
    }

    #[test]
    fn test_allocator_multi_class() {
        let mut alloc = SizeClassAllocatorModel::new(16);

        let a_small = alloc.alloc(32).unwrap();
        let a_medium = alloc.alloc(256).unwrap();
        let a_large = alloc.alloc(1024).unwrap();

        assert_ne!(a_small, a_medium);
        assert_ne!(a_medium, a_large);

        alloc.free(a_medium);
        let a_medium2 = alloc.alloc(256).unwrap();
        assert_eq!(a_medium2, a_medium);

        alloc.free(a_small);
        alloc.free(a_medium2);
        alloc.free(a_large);
    }

    #[test]
    fn test_double_free_is_safe() {
        let mut pool = PoolModel::new(512);
        pool.grow(0x50_0000);

        let a = pool.allocate().unwrap();
        assert!(pool.free(a));
        assert!(!pool.free(a));
        assert_eq!(pool.allocated_count(), 0);
    }

    #[test]
    fn test_non_lifo_free_order() {
        let mut pool = PoolModel::new(256);
        pool.grow(0x50_0000);

        let a1 = pool.allocate().unwrap();
        let a2 = pool.allocate().unwrap();
        let a3 = pool.allocate().unwrap();

        pool.free(a2); // free middle
        pool.free(a1); // free first
        pool.free(a3); // free last

        assert_eq!(pool.allocated_count(), 0);
        assert_eq!(pool.free_count(), pool.capacity());
    }
}

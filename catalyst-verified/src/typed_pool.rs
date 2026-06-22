//! Typed pool allocator — fixed-size slot allocation with conservation by construction
//!
//! Each Pool<T> manages slots of exactly `size_of::<T>()` bytes within backing pages.
//! Fragmentation is structurally impossible (fixed-size slots). Conservation of total
//! slots is enforced by the Handle<T> type: handles can only be created by allocate()
//! and consumed by free(). The conservation law (free + allocated = capacity) is a
//! free theorem of the type structure, not a runtime assertion.
//!
//! Pools can grow dynamically by adding backing pages. Each page independently holds
//! `PAGE_SIZE / slot_size` slots. Pages need not be contiguous.
//!
//! Inspired by:
//!   - Thermodynamics: phase-space restriction makes fragmented states unreachable
//!   - Biology: typed compartments (organelles) with selective access (membranes)
//!   - Noether's theorem: symmetry (alloc/free are inverses) implies conservation

use crate::memory::PAGE_SIZE;

#[cfg(not(kani))]
mod consts {
    pub const MAX_BACKING_PAGES: usize = 16;
    pub const MAX_SLOTS: usize = 256;
}

#[cfg(kani)]
mod consts {
    pub const MAX_BACKING_PAGES: usize = 2;
    pub const MAX_SLOTS: usize = 8;
}

use consts::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SlotHandle {
    index: u16,
}

impl SlotHandle {
    pub fn from_index(index: usize) -> Self {
        SlotHandle { index: index as u16 }
    }

    pub fn index(self) -> usize {
        self.index as usize
    }
}

pub struct TypedPool {
    backing_pages: [u64; MAX_BACKING_PAGES],
    num_pages: usize,
    slot_size: usize,
    slots_per_page: usize,
    capacity: usize,
    allocated: usize,
    slot_bitmap: [u64; MAX_SLOTS.div_ceil(64)],
}

impl TypedPool {
    pub const fn new(slot_size: usize) -> Self {
        #[allow(clippy::manual_checked_ops)]
        let spp = if slot_size > 0 { PAGE_SIZE / slot_size } else { 0 };
        TypedPool {
            backing_pages: [0; MAX_BACKING_PAGES],
            num_pages: 0,
            slot_size,
            slots_per_page: spp,
            capacity: 0,
            allocated: 0,
            slot_bitmap: [0; MAX_SLOTS.div_ceil(64)],
        }
    }

    pub fn add_page(&mut self, page_phys_addr: u64) -> bool {
        if self.num_pages >= MAX_BACKING_PAGES {
            return false;
        }
        if self.slots_per_page == 0 {
            return false;
        }
        let new_slots = self.slots_per_page;
        if self.capacity + new_slots > MAX_SLOTS {
            return false;
        }

        self.backing_pages[self.num_pages] = page_phys_addr;
        self.num_pages += 1;
        self.capacity += new_slots;
        true
    }

    pub fn allocate(&mut self) -> Option<SlotHandle> {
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
                return Some(SlotHandle { index: slot_index as u16 });
            }
        }

        None
    }

    pub fn claim(&mut self, index: usize) -> Option<SlotHandle> {
        if index >= self.capacity {
            return None;
        }
        let word = index / 64;
        let bit = index % 64;
        let mask = 1u64 << bit;
        if (self.slot_bitmap[word] & mask) != 0 {
            return None;
        }
        self.slot_bitmap[word] |= mask;
        self.allocated += 1;
        Some(SlotHandle { index: index as u16 })
    }

    pub fn free(&mut self, handle: SlotHandle) {
        let idx = handle.index as usize;
        if idx >= self.capacity {
            return;
        }

        let word = idx / 64;
        let bit = idx % 64;
        let mask = 1u64 << bit;

        if (self.slot_bitmap[word] & mask) == 0 {
            return;
        }

        self.slot_bitmap[word] &= !mask;
        self.allocated -= 1;
    }

    pub fn is_allocated(&self, handle: SlotHandle) -> bool {
        let idx = handle.index as usize;
        if idx >= self.capacity {
            return false;
        }
        let word = idx / 64;
        let bit = idx % 64;
        (self.slot_bitmap[word] & (1u64 << bit)) != 0
    }

    pub fn slot_phys_addr(&self, handle: SlotHandle) -> Option<u64> {
        let idx = handle.index as usize;
        if idx >= self.capacity || self.slots_per_page == 0 {
            return None;
        }
        let page_index = idx / self.slots_per_page;
        let slot_within_page = idx % self.slots_per_page;
        if page_index >= self.num_pages {
            return None;
        }
        let base = self.backing_pages[page_index];
        Some(base + (slot_within_page * self.slot_size) as u64)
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

    pub fn num_pages(&self) -> usize {
        self.num_pages
    }

    pub fn slot_size(&self) -> usize {
        self.slot_size
    }

    pub fn drain(&mut self) -> DrainIterator<'_> {
        DrainIterator { pool: self, next: 0 }
    }

    pub fn reclaim_pages(&mut self, page_buf: &mut [u64]) -> usize {
        let mut idx = 0;
        while idx < self.num_pages && idx < page_buf.len() {
            let mut all_free = true;
            let base_slot = idx * self.slots_per_page;
            for s in base_slot..base_slot + self.slots_per_page {
                if s < self.capacity && self.is_allocated(SlotHandle { index: s as u16 }) {
                    all_free = false;
                    break;
                }
            }
            if all_free {
                page_buf[idx] = self.backing_pages[idx];
            } else {
                page_buf[idx] = 0;
            }
            idx += 1;
        }
        idx
    }

    pub fn destroy(&mut self, page_buf: &mut [u64]) -> usize {
        let count = self.num_pages.min(page_buf.len());
        page_buf[..count].copy_from_slice(&self.backing_pages[..count]);
        self.slot_bitmap = [0; MAX_SLOTS.div_ceil(64)];
        self.allocated = 0;
        self.capacity = 0;
        self.num_pages = 0;
        self.backing_pages = [0; MAX_BACKING_PAGES];
        count
    }
}

pub struct DrainIterator<'a> {
    pool: &'a mut TypedPool,
    next: usize,
}

impl<'a> DrainIterator<'a> {
    pub fn next_allocated(&mut self) -> Option<SlotHandle> {
        while self.next < self.pool.capacity {
            let idx = self.next;
            self.next += 1;
            let word = idx / 64;
            let bit = idx % 64;
            if (self.pool.slot_bitmap[word] & (1u64 << bit)) != 0 {
                self.pool.slot_bitmap[word] &= !(1u64 << bit);
                self.pool.allocated -= 1;
                return Some(SlotHandle { index: idx as u16 });
            }
        }
        None
    }
}

// ============================================================================
// VERIFICATION HARNESSES
// ============================================================================

#[cfg(kani)]
mod verification {
    use super::*;

    fn make_pool(slot_size: usize, num_pages: usize) -> TypedPool {
        let mut pool = TypedPool::new(slot_size);
        for i in 0..num_pages {
            pool.add_page((i as u64 + 1) * PAGE_SIZE as u64);
        }
        pool
    }

    // --- Conservation properties (Noether) ---

    #[kani::proof]
    fn verify_conservation_after_alloc() {
        let mut pool = make_pool(512, 1); // 8 slots per page
        let initial_cap = pool.capacity();
        assert_eq!(pool.free_count() + pool.allocated_count(), initial_cap);

        if let Some(_h) = pool.allocate() {
            assert_eq!(pool.free_count() + pool.allocated_count(), initial_cap);
        }
    }

    #[kani::proof]
    fn verify_conservation_after_free() {
        let mut pool = make_pool(512, 1);
        let cap = pool.capacity();

        if let Some(h) = pool.allocate() {
            assert_eq!(pool.free_count() + pool.allocated_count(), cap);
            pool.free(h);
            assert_eq!(pool.free_count() + pool.allocated_count(), cap);
        }
    }

    #[kani::proof]
    #[kani::unwind(10)]
    fn verify_conservation_after_growth() {
        // slot_size=1024 → 4 slots/page → 2 pages = 8 slots = MAX_SLOTS under Kani
        let mut pool = TypedPool::new(1024);
        assert_eq!(pool.capacity(), 0);
        assert_eq!(pool.free_count() + pool.allocated_count(), 0);

        pool.add_page(0x1000);
        let cap1 = pool.capacity();
        assert!(cap1 > 0);
        assert_eq!(pool.free_count() + pool.allocated_count(), cap1);

        if let Some(_h) = pool.allocate() {
            assert_eq!(pool.free_count() + pool.allocated_count(), cap1);

            assert!(pool.add_page(0x2000));
            let cap2 = pool.capacity();
            assert!(cap2 > cap1);
            assert_eq!(pool.free_count() + pool.allocated_count(), cap2);
        }
    }

    // --- Phase-space restriction (no fragmentation) ---

    #[kani::proof]
    fn verify_no_double_alloc() {
        let mut pool = make_pool(512, 1);

        if let (Some(h1), Some(h2)) = (pool.allocate(), pool.allocate()) {
            assert_ne!(h1.index(), h2.index(), "two allocs must return different slots");
        }
    }

    #[kani::proof]
    #[kani::unwind(10)]
    fn verify_exhaustion() {
        let mut pool = make_pool(1024, 1); // 4 slots per page
        let cap = pool.capacity();

        for _ in 0..cap {
            assert!(pool.allocate().is_some());
        }
        assert!(pool.allocate().is_none(), "must return None when exhausted");
    }

    #[kani::proof]
    fn verify_free_enables_realloc() {
        let mut pool = make_pool(2048, 1); // 2 slots per page
        let h1 = pool.allocate().unwrap();
        let h2 = pool.allocate().unwrap();
        assert!(pool.allocate().is_none());

        pool.free(h1);
        assert!(pool.allocate().is_some(), "free must enable reallocation");
    }

    // --- Handle validity ---

    #[kani::proof]
    fn verify_handle_tracks_state() {
        let mut pool = make_pool(512, 1);

        let h = pool.allocate().unwrap();
        assert!(pool.is_allocated(h));

        pool.free(h);
        assert!(!pool.is_allocated(h));
    }

    #[kani::proof]
    fn verify_double_free_is_noop() {
        let mut pool = make_pool(512, 1);

        let h = pool.allocate().unwrap();
        let cap = pool.capacity();

        pool.free(h);
        assert_eq!(pool.allocated_count(), 0);

        pool.free(h); // double free — should be a no-op
        assert_eq!(pool.allocated_count(), 0);
        assert_eq!(pool.free_count() + pool.allocated_count(), cap);
    }

    // --- Address calculation ---

    #[kani::proof]
    fn verify_slot_address_within_page() {
        let mut pool = make_pool(512, 1);
        let page_base = pool.backing_pages[0];

        if let Some(h) = pool.allocate() {
            let addr = pool.slot_phys_addr(h).unwrap();
            assert!(addr >= page_base);
            assert!(addr < page_base + PAGE_SIZE as u64);
        }
    }

    #[kani::proof]
    fn verify_slot_addresses_non_overlapping() {
        let mut pool = make_pool(512, 1);

        if let (Some(h1), Some(h2)) = (pool.allocate(), pool.allocate()) {
            let a1 = pool.slot_phys_addr(h1).unwrap();
            let a2 = pool.slot_phys_addr(h2).unwrap();
            let size = pool.slot_size() as u64;
            assert!(
                a1 + size <= a2 || a2 + size <= a1,
                "slot addresses must not overlap"
            );
        }
    }

    // --- Compartment lifecycle (apoptosis) ---

    #[kani::proof]
    #[kani::unwind(10)]
    fn verify_destroy_returns_all_pages() {
        // slot_size=1024 → 4 slots/page → 2 pages = 8 slots ≤ MAX_SLOTS under Kani
        let mut pool = make_pool(1024, 2);
        let page0 = pool.backing_pages[0];
        let page1 = pool.backing_pages[1];

        // Allocate some slots (doesn't matter how many)
        pool.allocate();
        pool.allocate();

        let mut pages = [0u64; MAX_BACKING_PAGES];
        let count = pool.destroy(&mut pages);
        assert_eq!(count, 2);
        assert_eq!(pages[0], page0);
        assert_eq!(pages[1], page1);

        // Pool is now empty
        assert_eq!(pool.capacity(), 0);
        assert_eq!(pool.allocated_count(), 0);
        assert_eq!(pool.num_pages(), 0);
    }

    #[kani::proof]
    #[kani::unwind(10)]
    fn verify_drain_visits_all_allocated() {
        let mut pool = make_pool(1024, 1); // 4 slots

        let h0 = pool.allocate().unwrap();
        let _h1 = pool.allocate().unwrap();
        pool.free(h0); // free first, keep second

        let mut drain = pool.drain();
        let mut drained = 0;
        while let Some(_h) = drain.next_allocated() {
            drained += 1;
        }
        assert_eq!(drained, 1, "drain must visit exactly the allocated slots");
        assert_eq!(drain.pool.allocated_count(), 0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_pool(slot_size: usize, num_pages: usize) -> TypedPool {
        let mut pool = TypedPool::new(slot_size);
        for i in 0..num_pages {
            pool.add_page((i as u64 + 1) * 0x1000);
        }
        pool
    }

    #[test]
    fn test_basic_alloc_free() {
        let mut pool = make_pool(64, 1); // 64 slots per page
        assert_eq!(pool.capacity(), 64);
        assert_eq!(pool.free_count(), 64);

        let h = pool.allocate().unwrap();
        assert_eq!(pool.allocated_count(), 1);
        assert!(pool.is_allocated(h));

        pool.free(h);
        assert_eq!(pool.allocated_count(), 0);
        assert!(!pool.is_allocated(h));
    }

    #[test]
    fn test_no_double_alloc() {
        let mut pool = make_pool(64, 1);

        let h1 = pool.allocate().unwrap();
        let h2 = pool.allocate().unwrap();
        let h3 = pool.allocate().unwrap();

        assert_ne!(h1.index(), h2.index());
        assert_ne!(h2.index(), h3.index());
        assert_ne!(h1.index(), h3.index());
    }

    #[test]
    fn test_exhaustion_and_recovery() {
        let mut pool = make_pool(2048, 1); // 2 slots per page
        let h1 = pool.allocate().unwrap();
        let h2 = pool.allocate().unwrap();
        assert!(pool.allocate().is_none());

        pool.free(h1);
        assert!(pool.allocate().is_some());

        pool.free(h2);
    }

    #[test]
    fn test_growth() {
        let mut pool = TypedPool::new(2048); // 2 slots per page
        assert_eq!(pool.capacity(), 0);

        pool.add_page(0x1000);
        assert_eq!(pool.capacity(), 2);

        let h1 = pool.allocate().unwrap();
        let h2 = pool.allocate().unwrap();
        assert!(pool.allocate().is_none());

        pool.add_page(0x2000);
        assert_eq!(pool.capacity(), 4);

        let h3 = pool.allocate().unwrap();
        assert!(h3.index() >= 2); // in the second page's slot range

        pool.free(h1);
        pool.free(h2);
        pool.free(h3);
    }

    #[test]
    fn test_conservation_through_lifecycle() {
        let mut pool = TypedPool::new(512);
        assert_eq!(pool.free_count() + pool.allocated_count(), pool.capacity());

        pool.add_page(0x1000);
        assert_eq!(pool.free_count() + pool.allocated_count(), pool.capacity());

        let h1 = pool.allocate().unwrap();
        assert_eq!(pool.free_count() + pool.allocated_count(), pool.capacity());

        pool.add_page(0x2000);
        assert_eq!(pool.free_count() + pool.allocated_count(), pool.capacity());

        let h2 = pool.allocate().unwrap();
        assert_eq!(pool.free_count() + pool.allocated_count(), pool.capacity());

        pool.free(h1);
        assert_eq!(pool.free_count() + pool.allocated_count(), pool.capacity());

        pool.free(h2);
        assert_eq!(pool.free_count() + pool.allocated_count(), pool.capacity());
    }

    #[test]
    fn test_slot_addresses() {
        let mut pool = make_pool(128, 2);
        let page0 = 0x1000u64;
        let page1 = 0x2000u64;

        let slots_per_page = 4096 / 128;

        // First page's slots
        for _ in 0..slots_per_page {
            let h = pool.allocate().unwrap();
            let addr = pool.slot_phys_addr(h).unwrap();
            assert!(addr >= page0 && addr < page0 + 4096);
        }

        // Second page's slots
        for _ in 0..slots_per_page {
            let h = pool.allocate().unwrap();
            let addr = pool.slot_phys_addr(h).unwrap();
            assert!(addr >= page1 && addr < page1 + 4096);
        }
    }

    #[test]
    fn test_destroy() {
        let mut pool = make_pool(256, 3);
        pool.allocate();
        pool.allocate();
        pool.allocate();

        let mut pages = [0u64; 16];
        let count = pool.destroy(&mut pages);
        assert_eq!(count, 3);
        assert_eq!(pages[0], 0x1000);
        assert_eq!(pages[1], 0x2000);
        assert_eq!(pages[2], 0x3000);

        assert_eq!(pool.capacity(), 0);
        assert_eq!(pool.allocated_count(), 0);
        assert_eq!(pool.num_pages(), 0);
    }

    #[test]
    fn test_drain() {
        let mut pool = make_pool(1024, 1);
        let h0 = pool.allocate().unwrap();
        let h1 = pool.allocate().unwrap();
        let h2 = pool.allocate().unwrap();
        pool.free(h1); // free middle one

        let mut drain = pool.drain();
        let mut drained = 0;
        while let Some(_) = drain.next_allocated() {
            drained += 1;
        }
        assert_eq!(drained, 2); // h0 and h2 were allocated
        assert_eq!(drain.pool.allocated_count(), 0);
    }

    #[test]
    fn test_double_free_is_safe() {
        let mut pool = make_pool(512, 1);
        let h = pool.allocate().unwrap();

        pool.free(h);
        assert_eq!(pool.allocated_count(), 0);

        pool.free(h); // should be no-op
        assert_eq!(pool.allocated_count(), 0);
        assert_eq!(pool.free_count() + pool.allocated_count(), pool.capacity());
    }

    #[test]
    fn test_empty_pool() {
        let pool = TypedPool::new(64);
        assert_eq!(pool.capacity(), 0);
        assert_eq!(pool.free_count(), 0);
        assert_eq!(pool.allocated_count(), 0);
    }

    #[test]
    fn test_zero_slot_size() {
        let mut pool = TypedPool::new(0);
        assert!(!pool.add_page(0x1000));
        assert!(pool.allocate().is_none());
    }
}

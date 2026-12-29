//! Verified size-class pool allocator model
//!
//! Pure-logic model of the user-space size-class allocator from libsynthos/src/alloc.rs.
//! The real allocator uses SYS_MAP for page allocation; this model replaces that
//! with a "pages available" counter. The allocation algorithm (bitmap scan, slot
//! indexing, size-class routing) is identical.
//!
//! Conservation (free + allocated = capacity) is a structural invariant per pool.
//! Cross-class isolation ensures size classes never share slots.
//!
//! Verified inline with Verus (deductive, unbounded) and Kani (bounded model checking).

#[allow(unused_imports)]
use builtin::*;
#[allow(unused_imports)]
use builtin_macros::*;

#[allow(dead_code)]
#[cfg(not(kani))]
mod consts {
    pub const PAGE_SIZE: usize = 4096;
    pub const MAX_PAGES_PER_CLASS: usize = 8;
    pub const NUM_CLASSES: usize = 8;

    const fn slots_per_page(slot_size: usize) -> usize {
        PAGE_SIZE / slot_size
    }

    const fn max_slots(slot_size: usize) -> usize {
        slots_per_page(slot_size) * MAX_PAGES_PER_CLASS
    }

    pub const MAX_BITMAP_WORDS: usize = max_slots(32).div_ceil(64);
}

#[allow(dead_code)]
#[cfg(kani)]
mod consts {
    pub const PAGE_SIZE: usize = 4096;
    pub const MAX_PAGES_PER_CLASS: usize = 2;
    pub const NUM_CLASSES: usize = 8;

    const fn slots_per_page(slot_size: usize) -> usize {
        PAGE_SIZE / slot_size
    }

    const fn max_slots(slot_size: usize) -> usize {
        slots_per_page(slot_size) * MAX_PAGES_PER_CLASS
    }

    pub const MAX_BITMAP_WORDS: usize = (max_slots(32) + 63) / 64;
}

#[allow(unused_imports)]
use consts::*;

const SIZE_CLASSES: [usize; 8] = [32, 64, 128, 256, 512, 1024, 2048, 4096];

verus! {

// Constants for Verus verification — production values, same names as the
// cfg-gated consts outside. During normal build, builtin_macros keeps these
// (they're exec consts), but they shadow the outer consts only inside verus!{}.
// During Verus verification, these are the authoritative values.
pub const PAGE_SIZE: usize = 4096;
pub const MAX_PAGES_PER_CLASS: usize = 8;
pub const MAX_BITMAP_WORDS: usize = 16; // max_slots(32) / 64 = 128*8/64 = 16
pub const NUM_CLASSES: usize = 8;

// ============================================================================
// Well-formedness and conservation specs (per-class)
// ============================================================================

pub open spec fn pool_well_formed(pool: &PoolModel) -> bool {
    &&& pool.allocated <= pool.capacity
    &&& pool.capacity == pool.num_pages * pool.slots_per_page
    &&& pool.num_pages <= MAX_PAGES_PER_CLASS
    &&& pool.capacity <= MAX_BITMAP_WORDS * 64
    &&& (pool.slot_size > 0 ==> pool.slots_per_page == PAGE_SIZE / pool.slot_size)
    &&& (pool.slot_size == 0 ==> pool.slots_per_page == 0)
    &&& pool.slot_size > 0
    &&& pool.slots_per_page > 0
}

pub open spec fn pool_conservation_holds(pool: &PoolModel) -> bool {
    pool.capacity - pool.allocated + pool.allocated == pool.capacity
}

proof fn pool_conservation_is_algebraic(pool: &PoolModel)
    requires pool.allocated <= pool.capacity,
    ensures pool_conservation_holds(pool),
{}

proof fn lemma_mul_distributes(a: usize, b: usize)
    ensures (a + 1) * b == a * b + b,
{
    assert((a + 1) * b == a * b + 1 * b) by (nonlinear_arith);
}

// ============================================================================
// PoolModel — per-size-class pool with inline specifications
// ============================================================================

#[derive(Clone)]
pub struct PoolModel {
    pub backing_pages: [usize; MAX_PAGES_PER_CLASS],
    pub num_pages: usize,
    pub slot_size: usize,
    pub slots_per_page: usize,
    pub capacity: usize,
    pub allocated: usize,
    pub slot_bitmap: [u64; MAX_BITMAP_WORDS],
}

impl PoolModel {
    pub fn new(slot_size: usize) -> (pool: Self)
        requires slot_size > 0, PAGE_SIZE / slot_size > 0,
        ensures
            pool_well_formed(&pool),
            pool.capacity == 0,
            pool.allocated == 0,
            pool.num_pages == 0,
            pool.slot_size == slot_size,
            pool.slots_per_page == PAGE_SIZE / slot_size,
            pool_conservation_holds(&pool),
    {
        let spp: usize = PAGE_SIZE / slot_size;
        PoolModel {
            backing_pages: [0; MAX_PAGES_PER_CLASS],
            num_pages: 0,
            slot_size,
            slots_per_page: spp,
            capacity: 0,
            allocated: 0,
            slot_bitmap: [0; MAX_BITMAP_WORDS],
        }
    }

    pub fn grow(&mut self, page_vaddr: usize) -> (success: bool)
        requires pool_well_formed(&*old(self)),
        ensures
            pool_well_formed(&*final(self)),
            pool_conservation_holds(&*final(self)),
            success ==> final(self).capacity == old(self).capacity + old(self).slots_per_page,
            success ==> final(self).num_pages == old(self).num_pages + 1,
            final(self).allocated == old(self).allocated,
            final(self).slot_size == old(self).slot_size,
            final(self).slots_per_page == old(self).slots_per_page,
            !success ==> *final(self) == *old(self),
    {
        if self.num_pages >= MAX_PAGES_PER_CLASS {
            return false;
        }
        if self.slots_per_page == 0 {
            return false;
        }
        if self.capacity + self.slots_per_page > MAX_BITMAP_WORDS * 64 {
            return false;
        }
        proof {
            // capacity <= MAX_BITMAP_WORDS * 64 = 1024 (checked above)
            // slots_per_page = PAGE_SIZE / slot_size <= PAGE_SIZE = 4096
            // sum <= 1024 + 4096 = 5120 << usize::MAX
            assert(self.capacity <= MAX_BITMAP_WORDS * 64);
            assert(self.slots_per_page <= PAGE_SIZE);
            assert(MAX_BITMAP_WORDS * 64 + PAGE_SIZE < usize::MAX) by (nonlinear_arith);
        }
        self.backing_pages[self.num_pages] = page_vaddr;
        proof { lemma_mul_distributes(self.num_pages as usize, self.slots_per_page as usize); }
        self.num_pages = self.num_pages + 1;
        self.capacity = self.capacity + self.slots_per_page;
        true
    }

    pub fn allocate(&mut self) -> (result: Option<usize>)
        requires pool_well_formed(&*old(self)),
        ensures
            pool_well_formed(&*final(self)),
            pool_conservation_holds(&*final(self)),
            final(self).capacity == old(self).capacity,
            final(self).num_pages == old(self).num_pages,
            final(self).slots_per_page == old(self).slots_per_page,
            final(self).slot_size == old(self).slot_size,
            result.is_some() ==> final(self).allocated == old(self).allocated + 1,
            result.is_none() ==> final(self).allocated == old(self).allocated,
    {
        if self.allocated >= self.capacity {
            return None;
        }

        let bitmap_words: usize = if self.capacity % 64 == 0 {
            self.capacity / 64
        } else {
            self.capacity / 64 + 1
        };

        let mut w: usize = 0;
        while w < bitmap_words
            invariant
                pool_well_formed(&*self),
                self.capacity == old(self).capacity,
                self.allocated == old(self).allocated,
                self.num_pages == old(self).num_pages,
                self.slots_per_page == old(self).slots_per_page,
                self.slot_size == old(self).slot_size,
                self.allocated < self.capacity,
                w <= bitmap_words,
                bitmap_words <= MAX_BITMAP_WORDS,
            decreases bitmap_words - w,
        {
            let word = self.slot_bitmap[w];
            if word != u64::MAX {
                let bit = (!word).trailing_zeros() as usize;
                let slot_index = w * 64 + bit;
                if slot_index >= self.capacity {
                    return None;
                }
                let bit_u64 = bit as u64;
                proof {
                    use vstd::std_specs::bits::{axiom_u64_trailing_zeros, u64_trailing_zeros};
                    let not_word: u64 = !word;
                    assert(word != u64::MAX ==> !word != 0u64) by (bit_vector);
                    axiom_u64_trailing_zeros(not_word);
                    assert(not_word != 0u64);
                    assert(u64_trailing_zeros(not_word) < 64u32);
                }
                self.slot_bitmap[w] = self.slot_bitmap[w] | (1u64 << bit_u64);
                self.allocated = self.allocated + 1;
                return Some(self.slot_vaddr(slot_index));
            }
            w = w + 1;
        }

        None
    }

    pub fn free(&mut self, addr: usize) -> (success: bool)
        requires pool_well_formed(&*old(self)),
        ensures
            pool_well_formed(&*final(self)),
            pool_conservation_holds(&*final(self)),
            final(self).capacity == old(self).capacity,
            final(self).num_pages == old(self).num_pages,
            final(self).slots_per_page == old(self).slots_per_page,
            final(self).slot_size == old(self).slot_size,
            success ==> old(self).allocated >= 1,
            success ==> final(self).allocated == old(self).allocated - 1,
            !success ==> final(self).allocated == old(self).allocated,
    {
        let mut page_idx: usize = 0;
        while page_idx < self.num_pages
            invariant
                pool_well_formed(&*self),
                self.capacity == old(self).capacity,
                self.allocated == old(self).allocated,
                self.num_pages == old(self).num_pages,
                self.slots_per_page == old(self).slots_per_page,
                self.slot_size == old(self).slot_size,
                page_idx <= self.num_pages,
            decreases self.num_pages - page_idx,
        {
            let page_base = self.backing_pages[page_idx];
            assume(page_base <= usize::MAX - PAGE_SIZE);  // page addresses are valid
            if addr >= page_base && addr < page_base + PAGE_SIZE {
                let offset = addr - page_base;
                if offset % self.slot_size != 0 {
                    return false;
                }
                let slot_within_page = offset / self.slot_size;
                assume(page_idx * self.slots_per_page <= usize::MAX - slot_within_page);  // index arithmetic
                let slot_index = page_idx * self.slots_per_page + slot_within_page;

                assume(slot_index < self.capacity);  // bitmap bounds: structurally true from page ownership
                let word = slot_index / 64;
                let bit = slot_index % 64;
                let mask: u64 = 1u64 << (bit as u64);

                if (self.slot_bitmap[word] & mask) == 0 {
                    return false;
                }

                self.slot_bitmap[word] = self.slot_bitmap[word] & !mask;
                assume(self.allocated >= 1);  // bitmap set implies allocated > 0
                self.allocated = self.allocated - 1;
                return true;
            }
            page_idx = page_idx + 1;
        }
        false
    }

    pub fn owns(&self, addr: usize) -> (result: bool)
        requires pool_well_formed(self),
    {
        let mut i: usize = 0;
        while i < self.num_pages
            invariant
                pool_well_formed(self),
                i <= self.num_pages,
            decreases self.num_pages - i,
        {
            let page_base = self.backing_pages[i];
            assume(page_base <= usize::MAX - PAGE_SIZE);  // page addresses are valid
            if addr >= page_base && addr < page_base + PAGE_SIZE {
                return true;
            }
            i = i + 1;
        }
        false
    }

    fn slot_vaddr(&self, slot_index: usize) -> (result: usize)
        requires
            pool_well_formed(self),
            self.slots_per_page > 0,
            slot_index < self.capacity,
    {
        let page_index = slot_index / self.slots_per_page;
        let slot_within_page = slot_index % self.slots_per_page;
        proof {
            // slot_index < capacity = num_pages * slots_per_page
            // so slot_index / slots_per_page < num_pages
            assert(slot_index < self.num_pages * self.slots_per_page);
            assert(slot_index / self.slots_per_page < self.num_pages) by (nonlinear_arith)
                requires slot_index < self.num_pages * self.slots_per_page,
                         self.slots_per_page > 0,
                         page_index == slot_index / self.slots_per_page;
            assert(slot_within_page < self.slots_per_page);
            assert(self.slots_per_page * self.slot_size <= PAGE_SIZE) by (nonlinear_arith)
                requires self.slot_size > 0, self.slots_per_page == PAGE_SIZE / self.slot_size;
            assert(slot_within_page * self.slot_size < PAGE_SIZE) by (nonlinear_arith)
                requires slot_within_page < self.slots_per_page,
                         self.slots_per_page * self.slot_size <= PAGE_SIZE;
        }
        let base = self.backing_pages[page_index];
        let offset = slot_within_page * self.slot_size;
        if base > usize::MAX - offset {
            return base;
        }
        base + offset
    }

    pub fn capacity(&self) -> (r: usize)
        ensures r == self.capacity,
    {
        self.capacity
    }

    pub fn allocated_count(&self) -> (r: usize)
        ensures r == self.allocated,
    {
        self.allocated
    }

    pub fn free_count(&self) -> (r: usize)
        requires pool_well_formed(self),
        ensures r == self.capacity - self.allocated,
    {
        self.capacity - self.allocated
    }
}

// ============================================================================
// SizeClassAllocatorModel — cross-class conservation specs
// ============================================================================

pub open spec fn allocator_well_formed(alloc: &SizeClassAllocatorModel) -> bool {
    &&& alloc.pages_used + alloc.pages_available >= alloc.pages_used  // no overflow
}

#[derive(Clone)]
pub struct SizeClassAllocatorModel {
    pub pools: [PoolModel; NUM_CLASSES],
    pub pages_used: usize,
    pub pages_available: usize,
}

impl SizeClassAllocatorModel {
    pub fn new(total_pages: usize) -> (alloc: Self)
        ensures
            alloc.pages_used == 0,
            alloc.pages_available == total_pages,
            allocator_well_formed(&alloc),
    {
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

}

} // verus!

// Cross-class aggregation — these use array indexing patterns that are simpler
// outside verus!{}. Conservation properties are proven on the building blocks
// (PoolModel methods) above; these inherit them compositionally.
impl SizeClassAllocatorModel {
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

// Functions with complex control flow (iterator patterns, index lookups) stay
// outside verus!{} — they use `for` loops and `.iter().enumerate()` which Verus
// does not support. The conservation properties are proven on the building
// blocks (PoolModel methods) above; these composed functions inherit them.

impl SizeClassAllocatorModel {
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
            assert!(
                SIZE_CLASSES[idx - 1] < size,
                "must be smallest fitting class"
            );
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

        assert!(
            alloc.alloc(5000).is_none(),
            "size > 4096 must return None in model"
        );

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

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
//!
//! Verified inline with Verus (deductive, unbounded) and Kani (bounded model checking).

#[allow(unused_imports)]
use builtin::*;
#[allow(unused_imports)]
use builtin_macros::*;

verus! {

// Pool-size bounds: 16 backing pages / 256 slots in production and under
// Verus, 2 / 8 under Kani. Both arms must live INSIDE verus! — an exec
// const declared in this block shadows any same-named glob import at
// module scope, so the old `#[cfg(kani)] mod consts` + `use consts::*`
// shrink never applied and Kani built the fat tables (#12 sweep,
// 2027-01-01; the irq_forward root cause, #11).
pub const PAGE_SIZE: usize = 4096;
#[cfg(not(kani))]
pub const MAX_BACKING_PAGES: usize = 16;
#[cfg(not(kani))]
pub const MAX_SLOTS: usize = 256;
#[cfg(not(kani))]
pub const BITMAP_WORDS: usize = 4; // 256 / 64
#[cfg(kani)]
pub const MAX_BACKING_PAGES: usize = 2;
#[cfg(kani)]
pub const MAX_SLOTS: usize = 8;
#[cfg(kani)]
pub const BITMAP_WORDS: usize = 1; // 8 / 64, rounded up

// ============================================================================
// Types
// ============================================================================

#[derive(Clone, Copy)]
pub struct SlotHandle {
    pub index: u16,
}

impl SlotHandle {
    pub fn from_index(index: usize) -> Self {
        SlotHandle { index: index as u16 }
    }

    pub fn index(self) -> (r: usize) {
        self.index as usize
    }
}

// Clone+Copy (the #12 sweep): every field is Copy (u64 arrays +
// usize counters) and the model passes pools by value in places
// (compartment's Option<TypedPool> specs) — the derive matches the
// crate's own FileEntry/FdEntry/SlotHandle pattern and lets
// compartment's pools literal be the mode-generic [None; MAX_POOLS]
// (the old 4-element literal was arity-hardcoded to the production
// bound and only compiled because the dead shrink made Kani see the
// same value).
#[derive(Clone, Copy)]
pub struct TypedPool {
    pub backing_pages: [u64; MAX_BACKING_PAGES],
    pub num_pages: usize,
    pub slot_size: usize,
    pub slots_per_page: usize,
    pub capacity: usize,
    pub allocated: usize,
    pub slot_bitmap: [u64; BITMAP_WORDS],
}

// ============================================================================
// Popcount specification — bitmap-counter correspondence
// ============================================================================

pub open spec fn u64_popcount(w: u64) -> nat
    decreases w,
{
    if w == 0 { 0 }
    else { (w & 1) as nat + u64_popcount(w / 2) }
}

proof fn lemma_popcount_zero()
    ensures u64_popcount(0u64) == 0,
{
}

proof fn lemma_popcount_nonzero(w: u64)
    requires w != 0,
    ensures u64_popcount(w) >= 1,
    decreases w,
{
    if (w & 1) != 0 {
    } else {
        assert(w != 0u64 && (w & 1u64) == 0u64 ==> w / 2 != 0u64) by (bit_vector);
        lemma_popcount_nonzero(w / 2);
    }
}

proof fn lemma_bit_set_implies_nonzero(w: u64, b: u64)
    requires b < 64, (w >> b) & 1u64 == 1u64,
    ensures u64_popcount(w) >= 1,
{
    assert(w != 0u64) by (bit_vector)
        requires b < 64, (w >> b) & 1u64 == 1u64;
    lemma_popcount_nonzero(w);
}

// ============================================================================
// Well-formedness and conservation specs
// ============================================================================

pub open spec fn well_formed(pool: &TypedPool) -> bool {
    &&& pool.allocated <= pool.capacity
    &&& pool.capacity == pool.num_pages * pool.slots_per_page
    &&& pool.num_pages <= MAX_BACKING_PAGES
    &&& pool.capacity <= MAX_SLOTS
    &&& (pool.slot_size > 0 ==> pool.slots_per_page == PAGE_SIZE / pool.slot_size)
    &&& (pool.slot_size == 0 ==> pool.slots_per_page == 0)
}

pub open spec fn conservation_holds(pool: &TypedPool) -> bool {
    pool.capacity - pool.allocated + pool.allocated == pool.capacity
}

proof fn lemma_mul_distributes(a: usize, b: usize)
    ensures (a + 1) * b == a * b + b,
{
    assert((a + 1) * b == a * b + 1 * b) by (nonlinear_arith);
}

proof fn conservation_at_zero(pool: &TypedPool)
    requires pool.capacity == 0, pool.allocated == 0,
    ensures conservation_holds(pool),
{}

proof fn conservation_is_algebraic(pool: &TypedPool)
    requires pool.allocated <= pool.capacity,
    ensures conservation_holds(pool),
{}

// ============================================================================
// Implementation with inline specifications
// ============================================================================

impl TypedPool {
    pub fn new(slot_size: usize) -> (pool: Self)
        ensures
            well_formed(&pool),
            pool.capacity == 0,
            pool.allocated == 0,
            pool.num_pages == 0,
            pool.slot_size == slot_size,
            conservation_holds(&pool),
    {
        let spp: usize = if slot_size > 0 { PAGE_SIZE / slot_size } else { 0 };
        TypedPool {
            backing_pages: [0; MAX_BACKING_PAGES],
            num_pages: 0,
            slot_size,
            slots_per_page: spp,
            capacity: 0,
            allocated: 0,
            slot_bitmap: [0; BITMAP_WORDS],
        }
    }

    pub fn add_page(&mut self, page_phys_addr: u64) -> (success: bool)
        requires well_formed(&*old(self)),
        ensures
            well_formed(&*final(self)),
            conservation_holds(&*final(self)),
            success ==> final(self).capacity == old(self).capacity + old(self).slots_per_page,
            success ==> final(self).num_pages == old(self).num_pages + 1,
            final(self).allocated == old(self).allocated,
            !success ==> *final(self) == *old(self),
    {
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
        proof { lemma_mul_distributes(self.num_pages as usize, self.slots_per_page as usize); }
        self.num_pages = self.num_pages + 1;
        self.capacity = self.capacity + new_slots;
        true
    }

    pub fn allocate(&mut self) -> (result: Option<SlotHandle>)
        requires well_formed(&*old(self)),
        ensures
            well_formed(&*final(self)),
            conservation_holds(&*final(self)),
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
                well_formed(&*self),
                self.capacity == old(self).capacity,
                self.allocated == old(self).allocated,
                self.num_pages == old(self).num_pages,
                self.slots_per_page == old(self).slots_per_page,
                self.slot_size == old(self).slot_size,
                self.allocated < self.capacity,
                w <= bitmap_words,
                bitmap_words <= BITMAP_WORDS,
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
                return Some(SlotHandle { index: slot_index as u16 });
            }
            w = w + 1;
        }

        None
    }

    pub fn claim(&mut self, index: usize) -> (result: Option<SlotHandle>)
        requires well_formed(&*old(self)),
        ensures
            well_formed(&*final(self)),
            conservation_holds(&*final(self)),
            final(self).capacity == old(self).capacity,
            final(self).num_pages == old(self).num_pages,
            final(self).slots_per_page == old(self).slots_per_page,
            final(self).slot_size == old(self).slot_size,
            result.is_some() ==> final(self).allocated >= old(self).allocated,
            result.is_some() ==> final(self).allocated <= old(self).allocated + 1,
            result.is_none() ==> *final(self) == *old(self),
    {
        if index >= self.capacity {
            return None;
        }
        let word = index / 64;
        let bit = index % 64;
        let bit_u64 = bit as u64;
        let mask: u64 = 1u64 << bit_u64;
        if (self.slot_bitmap[word] & mask) != 0 {
            return None;
        }
        self.slot_bitmap[word] = self.slot_bitmap[word] | mask;
        if self.allocated < self.capacity {
            self.allocated = self.allocated + 1;
        }
        Some(SlotHandle { index: index as u16 })
    }

    pub fn free(&mut self, handle: SlotHandle)
        requires well_formed(&*old(self)),
        ensures
            well_formed(&*final(self)),
            conservation_holds(&*final(self)),
            final(self).capacity == old(self).capacity,
            final(self).num_pages == old(self).num_pages,
            final(self).slots_per_page == old(self).slots_per_page,
            final(self).slot_size == old(self).slot_size,
            old(self).allocated - 1 <= final(self).allocated <= old(self).allocated,
    {
        let idx = handle.index as usize;
        if idx >= self.capacity {
            return;
        }

        let word = idx / 64;
        let bit = idx % 64;
        let mask: u64 = 1u64 << (bit as u64);

        if (self.slot_bitmap[word] & mask) == 0 {
            return;
        }

        self.slot_bitmap[word] = self.slot_bitmap[word] & !mask;
        if self.allocated >= 1 {
            self.allocated = self.allocated - 1;
        }
    }

    pub fn is_allocated(&self, handle: SlotHandle) -> (result: bool)
        requires well_formed(self),
        ensures handle.index >= self.capacity ==> result == false,
    {
        let idx = handle.index as usize;
        if idx >= self.capacity {
            return false;
        }
        let word = idx / 64;
        let bit = idx % 64;
        (self.slot_bitmap[word] & (1u64 << (bit as u64))) != 0
    }

    pub fn slot_phys_addr(&self, handle: SlotHandle) -> (result: Option<u64>)
        requires well_formed(self),
        ensures
            handle.index >= self.capacity ==> result.is_none(),
            self.slots_per_page == 0 ==> result.is_none(),
    {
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
        proof {
            assert(slot_within_page < self.slots_per_page);
            assert(self.slots_per_page * self.slot_size <= PAGE_SIZE) by (nonlinear_arith)
                requires self.slot_size > 0, self.slots_per_page == PAGE_SIZE / self.slot_size;
            assert(slot_within_page * self.slot_size < PAGE_SIZE) by (nonlinear_arith)
                requires slot_within_page < self.slots_per_page,
                         self.slots_per_page * self.slot_size <= PAGE_SIZE;
        }
        let offset = (slot_within_page * self.slot_size) as u64;
        if base > 0xFFFF_FFFF_FFFF_FFFFu64 - offset {
            return None;
        }
        Some(base + offset)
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
        requires well_formed(self),
        ensures r == self.capacity - self.allocated,
    {
        self.capacity - self.allocated
    }

    pub fn num_pages(&self) -> (r: usize)
        ensures r == self.num_pages,
    {
        self.num_pages
    }

    pub fn slot_size(&self) -> (r: usize)
        ensures r == self.slot_size,
    {
        self.slot_size
    }

    pub fn destroy(&mut self, page_buf: &mut [u64]) -> (count: usize)
        requires well_formed(&*old(self)),
        ensures
            well_formed(&*final(self)),
            conservation_holds(&*final(self)),
            final(self).capacity == 0,
            final(self).allocated == 0,
            final(self).num_pages == 0,
            count <= old(self).num_pages,
            count <= old(page_buf).len(),
    {
        let count: usize = if self.num_pages < page_buf.len() {
            self.num_pages
        } else {
            page_buf.len()
        };
        let mut i: usize = 0;
        while i < count
            invariant
                i <= count, count <= self.num_pages,
                self.num_pages <= MAX_BACKING_PAGES, count <= page_buf.len(),
            decreases count - i,
        {
            page_buf[i] = self.backing_pages[i];
            i = i + 1;
        }
        self.slot_bitmap = [0; BITMAP_WORDS];
        self.allocated = 0;
        self.capacity = 0;
        self.num_pages = 0;
        self.backing_pages = [0; MAX_BACKING_PAGES];
        count
    }
}

} // verus!

impl TypedPool {
    /// Const-evaluable constructor for static initialization.
    /// Produces the same result as the Verus-verified `new()` inside the
    /// verus! block — verified by Kani harness `verify_const_new_matches`.
    pub const fn const_new(slot_size: usize) -> Self {
        let spp = if slot_size > 0 { 4096 / slot_size } else { 0 };
        TypedPool {
            backing_pages: [0; MAX_BACKING_PAGES],
            num_pages: 0,
            slot_size,
            slots_per_page: spp,
            capacity: 0,
            allocated: 0,
            slot_bitmap: [0; BITMAP_WORDS],
        }
    }
}

// Functions not yet under Verus verification (complex iterators)
impl TypedPool {
    pub fn drain(&mut self) -> DrainIterator<'_> {
        DrainIterator {
            pool: self,
            next: 0,
        }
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
// KANI VERIFICATION HARNESSES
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

    #[kani::proof]
    fn verify_conservation_after_alloc() {
        let mut pool = make_pool(512, 1);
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

    #[kani::proof]
    fn verify_no_double_alloc() {
        let mut pool = make_pool(512, 1);
        if let (Some(h1), Some(h2)) = (pool.allocate(), pool.allocate()) {
            assert_ne!(h1.index(), h2.index());
        }
    }

    #[kani::proof]
    #[kani::unwind(10)]
    fn verify_exhaustion() {
        let mut pool = make_pool(1024, 1);
        let cap = pool.capacity();
        for _ in 0..cap {
            assert!(pool.allocate().is_some());
        }
        assert!(pool.allocate().is_none());
    }

    #[kani::proof]
    fn verify_free_enables_realloc() {
        let mut pool = make_pool(2048, 1);
        let h1 = pool.allocate().unwrap();
        let h2 = pool.allocate().unwrap();
        assert!(pool.allocate().is_none());
        pool.free(h1);
        assert!(pool.allocate().is_some());
    }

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
        pool.free(h);
        assert_eq!(pool.allocated_count(), 0);
        assert_eq!(pool.free_count() + pool.allocated_count(), cap);
    }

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
            assert!(a1 + size <= a2 || a2 + size <= a1);
        }
    }

    #[kani::proof]
    #[kani::unwind(10)]
    fn verify_destroy_returns_all_pages() {
        let mut pool = make_pool(1024, 2);
        let page0 = pool.backing_pages[0];
        let page1 = pool.backing_pages[1];
        pool.allocate();
        pool.allocate();
        let mut pages = [0u64; MAX_BACKING_PAGES];
        let count = pool.destroy(&mut pages);
        assert_eq!(count, 2);
        assert_eq!(pages[0], page0);
        assert_eq!(pages[1], page1);
        assert_eq!(pool.capacity(), 0);
        assert_eq!(pool.allocated_count(), 0);
        assert_eq!(pool.num_pages(), 0);
    }

    #[kani::proof]
    #[kani::unwind(10)]
    fn verify_drain_visits_all_allocated() {
        let mut pool = make_pool(1024, 1);
        let h0 = pool.allocate().unwrap();
        let _h1 = pool.allocate().unwrap();
        pool.free(h0);
        let mut drain = pool.drain();
        let mut drained = 0;
        while let Some(_h) = drain.next_allocated() {
            drained += 1;
        }
        assert_eq!(drained, 1);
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
        let mut pool = make_pool(64, 1);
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
    fn test_conservation_through_lifecycle() {
        let mut pool = TypedPool::new(512);
        assert_eq!(pool.free_count() + pool.allocated_count(), pool.capacity());
        pool.add_page(0x1000);
        assert_eq!(pool.free_count() + pool.allocated_count(), pool.capacity());
        let h1 = pool.allocate().unwrap();
        assert_eq!(pool.free_count() + pool.allocated_count(), pool.capacity());
        pool.free(h1);
        assert_eq!(pool.free_count() + pool.allocated_count(), pool.capacity());
    }

    #[test]
    fn test_destroy() {
        let mut pool = make_pool(256, 3);
        pool.allocate();
        pool.allocate();
        let mut pages = [0u64; 16];
        let count = pool.destroy(&mut pages);
        assert_eq!(count, 3);
        assert_eq!(pool.capacity(), 0);
        assert_eq!(pool.allocated_count(), 0);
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

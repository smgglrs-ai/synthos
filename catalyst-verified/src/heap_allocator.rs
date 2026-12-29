//! Legacy bump allocator model (superseded by size_class_allocator)
//!
//! Pure-logic model of the original bump allocator. The runtime implementation
//! in libsynthos/src/alloc.rs has been replaced by a size-class pool allocator.
//! This model is retained for reference and its Kani proofs remain valid as
//! independent verification of bump allocation properties.
//!
//! Verified inline with Verus (deductive, unbounded) and Kani (bounded).

#[allow(unused_imports)]
use builtin::*;
#[allow(unused_imports)]
use builtin_macros::*;

#[allow(dead_code)]
#[cfg(not(kani))]
mod consts {
    pub const PAGE_SIZE: usize = 4096;
    pub const HEAP_START: usize = 0x50_0000;
    pub const MAX_HEAP_PAGES: usize = 64;
    pub const MAX_HEAP_SIZE: usize = 64 * 4096;
}

#[allow(dead_code)]
#[cfg(kani)]
mod consts {
    pub const PAGE_SIZE: usize = 4096;
    pub const HEAP_START: usize = 0x50_0000;
    pub const MAX_HEAP_PAGES: usize = 4;
    pub const MAX_HEAP_SIZE: usize = 4 * 4096;
}

#[allow(unused_imports)]
use consts::*;

verus! {

// Constants for Verus verification — production values.
pub const PAGE_SIZE: usize = 4096;
pub const HEAP_START: usize = 0x50_0000;
pub const MAX_HEAP_PAGES: usize = 64;
pub const MAX_HEAP_SIZE: usize = 64 * 4096; // MAX_HEAP_PAGES * PAGE_SIZE

// ============================================================================
// Types
// ============================================================================

#[derive(Clone)]
pub struct BumpAllocator {
    pub initialized: bool,
    pub heap_end: usize,
    pub next: usize,
    pub pages_allocated: usize,
}

// ============================================================================
// Specifications
// ============================================================================

pub open spec fn well_formed(a: &BumpAllocator) -> bool {
    &&& a.heap_end >= HEAP_START
    &&& a.next >= HEAP_START
    &&& a.next <= a.heap_end
    &&& a.pages_allocated <= MAX_HEAP_PAGES
    &&& a.heap_end == HEAP_START + a.pages_allocated * PAGE_SIZE
}

pub open spec fn heap_bounded(a: &BumpAllocator) -> bool {
    a.heap_end <= HEAP_START + MAX_HEAP_SIZE
}

proof fn lemma_well_formed_implies_bounded(a: &BumpAllocator)
    requires well_formed(a),
    ensures heap_bounded(a),
{
    assert(a.pages_allocated <= MAX_HEAP_PAGES);
    assert(a.pages_allocated * PAGE_SIZE <= MAX_HEAP_PAGES * PAGE_SIZE) by (nonlinear_arith)
        requires a.pages_allocated <= MAX_HEAP_PAGES;
}

proof fn lemma_page_growth(pages: usize)
    requires pages < MAX_HEAP_PAGES,
    ensures (pages + 1) * PAGE_SIZE == pages * PAGE_SIZE + PAGE_SIZE,
{
    assert((pages + 1) * PAGE_SIZE == pages * PAGE_SIZE + 1 * PAGE_SIZE) by (nonlinear_arith);
}

// ============================================================================
// Implementation
// ============================================================================

impl Default for BumpAllocator {
    fn default() -> (r: Self)
        ensures
            !r.initialized,
            r.heap_end == HEAP_START,
            r.next == HEAP_START,
            r.pages_allocated == 0,
    {
        BumpAllocator {
            initialized: false,
            heap_end: HEAP_START,
            next: HEAP_START,
            pages_allocated: 0,
        }
    }
}

impl BumpAllocator {
    pub fn new() -> (r: Self)
        ensures
            well_formed(&r),
            !r.initialized,
            r.heap_end == HEAP_START,
            r.next == HEAP_START,
            r.pages_allocated == 0,
    {
        BumpAllocator {
            initialized: false,
            heap_end: HEAP_START,
            next: HEAP_START,
            pages_allocated: 0,
        }
    }

    pub fn init(&mut self)
        ensures
            well_formed(&*final(self)),
            final(self).initialized,
            final(self).heap_end == HEAP_START,
            final(self).next == HEAP_START,
            final(self).pages_allocated == 0,
    {
        self.heap_end = HEAP_START;
        self.next = HEAP_START;
        self.pages_allocated = 0;
        self.initialized = true;
    }

    pub fn heap_end(&self) -> (r: usize)
        ensures r == self.heap_end,
    {
        self.heap_end
    }

    pub fn next_ptr(&self) -> (r: usize)
        ensures r == self.next,
    {
        self.next
    }

    pub fn is_initialized(&self) -> (r: bool)
        ensures r == self.initialized,
    {
        self.initialized
    }
}

} // verus!

// Complex allocation logic with while loops stays outside verus!{}
// (checked_add, is_power_of_two, and while loops with dynamic bounds)
impl BumpAllocator {
    pub fn alloc(&mut self, size: usize, align: usize) -> Option<usize> {
        if !self.initialized || size == 0 || align == 0 {
            return None;
        }

        if !align.is_power_of_two() {
            return None;
        }

        let aligned = (self.next + align - 1) & !(align - 1);
        let end = aligned.checked_add(size)?;

        while end > self.heap_end {
            if self.pages_allocated >= MAX_HEAP_PAGES {
                return None;
            }
            self.heap_end += PAGE_SIZE;
            self.pages_allocated += 1;
        }

        self.next = end;
        Some(aligned)
    }
}

#[allow(dead_code)]
#[cfg(kani)]
mod verification {
    use super::*;

    #[kani::proof]
    #[kani::unwind(5)]
    fn verify_alignment_correct() {
        let mut alloc = BumpAllocator::new();
        alloc.init();

        let size: usize = kani::any();
        let align_exp: u32 = kani::any();
        kani::assume(size > 0 && size <= 128);
        kani::assume(align_exp < 5); // up to 16-byte alignment
        let align = 1usize << align_exp;

        if let Some(ptr) = alloc.alloc(size, align) {
            assert!(ptr % align == 0, "returned pointer must be aligned");
        }
    }

    #[kani::proof]
    #[kani::unwind(5)]
    fn verify_no_overlap() {
        let mut alloc = BumpAllocator::new();
        alloc.init();

        let s1: usize = kani::any();
        let s2: usize = kani::any();
        kani::assume(s1 > 0 && s1 <= 64);
        kani::assume(s2 > 0 && s2 <= 64);

        if let Some(p1) = alloc.alloc(s1, 1) {
            if let Some(p2) = alloc.alloc(s2, 1) {
                let r1_end = p1 + s1;
                assert!(r1_end <= p2, "allocations must not overlap");
            }
        }
    }

    #[kani::proof]
    #[kani::unwind(5)]
    fn verify_heap_growth_bounded() {
        let mut alloc = BumpAllocator::new();
        alloc.init();

        let size: usize = kani::any();
        kani::assume(size > 0 && size <= PAGE_SIZE * 2);

        let _ = alloc.alloc(size, 1);
        assert!(
            alloc.heap_end() <= HEAP_START + MAX_HEAP_PAGES * PAGE_SIZE,
            "heap must not exceed maximum size"
        );
    }

    #[kani::proof]
    fn verify_null_on_zero_size() {
        let mut alloc = BumpAllocator::new();
        alloc.init();
        assert!(
            alloc.alloc(0, 1).is_none(),
            "zero-size allocation must return None"
        );
    }

    #[kani::proof]
    fn verify_null_before_init() {
        let mut alloc = BumpAllocator::new();
        assert!(
            alloc.alloc(64, 8).is_none(),
            "allocation before init must return None"
        );
    }
}

//! Legacy bump allocator model (superseded by size_class_allocator)
//!
//! Pure-logic model of the original bump allocator. The runtime implementation
//! in libsynthos/src/alloc.rs has been replaced by a size-class pool allocator.
//! This model is retained for reference and its Kani proofs remain valid as
//! independent verification of bump allocation properties.

const PAGE_SIZE: usize = 4096;
const HEAP_START: usize = 0x50_0000;

#[cfg(not(kani))]
const MAX_HEAP_PAGES: usize = 64;
#[cfg(kani)]
const MAX_HEAP_PAGES: usize = 4;

#[allow(dead_code)]
const MAX_HEAP_SIZE: usize = MAX_HEAP_PAGES * PAGE_SIZE;

#[derive(Debug, Clone)]
pub struct BumpAllocator {
    initialized: bool,
    heap_end: usize,
    next: usize,
    pages_allocated: usize,
}

impl Default for BumpAllocator {
    fn default() -> Self {
        Self::new()
    }
}

impl BumpAllocator {
    pub const fn new() -> Self {
        BumpAllocator {
            initialized: false,
            heap_end: HEAP_START,
            next: HEAP_START,
            pages_allocated: 0,
        }
    }

    pub fn init(&mut self) {
        self.heap_end = HEAP_START;
        self.next = HEAP_START;
        self.pages_allocated = 0;
        self.initialized = true;
    }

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

    pub fn heap_end(&self) -> usize {
        self.heap_end
    }

    pub fn next_ptr(&self) -> usize {
        self.next
    }

    pub fn is_initialized(&self) -> bool {
        self.initialized
    }
}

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
            alloc.heap_end() <= HEAP_START + MAX_HEAP_SIZE,
            "heap must not exceed maximum size"
        );
    }

    #[kani::proof]
    fn verify_null_on_zero_size() {
        let mut alloc = BumpAllocator::new();
        alloc.init();
        assert!(alloc.alloc(0, 1).is_none(), "zero-size allocation must return None");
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

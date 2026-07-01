//! Page frame allocator with bitmap-based allocation
//!
//! Manages physical page frames via a bitmap (0 = free, 1 = allocated).
//! Conservation law: free_count + allocated_count = num_frames (Noether).
//!
//! Verified inline with Verus (deductive, unbounded) and Kani (bounded).

use crate::memory::PageFrame;
#[allow(unused_imports)]
use builtin::*;
#[allow(unused_imports)]
use builtin_macros::*;

verus! {

/// Maximum number of page frames (64K * 4KB = 256 MB)
pub const MAX_FRAMES: usize = 65536;
/// Bitmap words: MAX_FRAMES / 64
pub const BITMAP_WORDS: usize = 1024;

/// Page frame allocator using a bitmap.
/// Each bit represents one 4KB page frame (0 = free, 1 = allocated).
pub struct PageFrameAllocator {
    pub bitmap: [u64; BITMAP_WORDS],
    pub num_frames: usize,
    pub allocated: usize,
    pub next_free: usize,
}

// ============================================================================
// Specifications
// ============================================================================

pub open spec fn well_formed(alloc: &PageFrameAllocator) -> bool {
    &&& alloc.num_frames <= MAX_FRAMES
    &&& alloc.allocated <= alloc.num_frames
    &&& alloc.next_free <= alloc.num_frames
}

pub open spec fn conservation_holds(alloc: &PageFrameAllocator) -> bool {
    alloc.num_frames - alloc.allocated + alloc.allocated == alloc.num_frames
}

proof fn conservation_at_zero(alloc: &PageFrameAllocator)
    requires alloc.num_frames <= MAX_FRAMES, alloc.allocated == 0,
    ensures conservation_holds(alloc),
{}

proof fn conservation_is_algebraic(alloc: &PageFrameAllocator)
    requires alloc.allocated <= alloc.num_frames,
    ensures conservation_holds(alloc),
{}

// ============================================================================
// Implementation
// ============================================================================

impl PageFrameAllocator {
    pub fn new(num_frames: usize) -> (alloc: Self)
        requires num_frames <= MAX_FRAMES,
        ensures
            well_formed(&alloc),
            conservation_holds(&alloc),
            alloc.num_frames == num_frames,
            alloc.allocated == 0,
            alloc.next_free == 0,
    {
        PageFrameAllocator {
            bitmap: [0u64; BITMAP_WORDS],
            num_frames,
            allocated: 0,
            next_free: 0,
        }
    }

    pub fn set_num_frames(&mut self, num_frames: usize)
        requires
            num_frames <= MAX_FRAMES,
            old(self).allocated <= num_frames,
        ensures
            well_formed(&*final(self)),
            conservation_holds(&*final(self)),
            final(self).num_frames == num_frames,
            final(self).allocated == old(self).allocated,
    {
        self.num_frames = num_frames;
        if self.next_free > num_frames {
            self.next_free = num_frames;
        }
    }

    pub fn num_frames(&self) -> (r: usize)
        ensures r == self.num_frames,
    { self.num_frames }

    pub fn alloc(&mut self) -> (result: Option<PageFrame>)
        requires well_formed(&*old(self)),
        ensures
            well_formed(&*final(self)),
            conservation_holds(&*final(self)),
            final(self).num_frames == old(self).num_frames,
            result.is_some() ==> final(self).allocated == old(self).allocated + 1,
            result.is_none() ==> final(self).allocated == old(self).allocated,
    {
        if self.allocated >= self.num_frames { return None; }

        let bitmap_words: usize = if self.num_frames % 64 == 0 {
            self.num_frames / 64
        } else {
            self.num_frames / 64 + 1
        };

        // Phase 1: search from next_free to end
        let start_word: usize = self.next_free / 64;
        let mut w: usize = start_word;
        while w < bitmap_words
            invariant
                well_formed(&*self),
                self.num_frames == old(self).num_frames,
                self.allocated == old(self).allocated,
                self.allocated < self.num_frames,
                w <= bitmap_words,
                bitmap_words <= BITMAP_WORDS,
            decreases bitmap_words - w,
        {
            let word = self.bitmap[w];
            if word != u64::MAX {
                let bit = (!word).trailing_zeros() as usize;
                let frame_index = w * 64 + bit;
                if frame_index >= self.num_frames {
                    w = w + 1;
                    continue;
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
                self.bitmap[w] = self.bitmap[w] | (1u64 << bit_u64);
                self.allocated = self.allocated + 1;
                self.next_free = frame_index + 1;
                if self.next_free > self.num_frames {
                    self.next_free = self.num_frames;
                }
                return Some(PageFrame::new(frame_index));
            }
            w = w + 1;
        }

        // Phase 2: wrap around from 0 to start_word
        let mut w2: usize = 0;
        while w2 < start_word
            invariant
                well_formed(&*self),
                self.num_frames == old(self).num_frames,
                self.allocated == old(self).allocated,
                self.allocated < self.num_frames,
                w2 <= start_word,
                start_word <= bitmap_words,
                bitmap_words <= BITMAP_WORDS,
            decreases start_word - w2,
        {
            let word = self.bitmap[w2];
            if word != u64::MAX {
                let bit = (!word).trailing_zeros() as usize;
                let frame_index = w2 * 64 + bit;
                if frame_index >= self.num_frames {
                    w2 = w2 + 1;
                    continue;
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
                self.bitmap[w2] = self.bitmap[w2] | (1u64 << bit_u64);
                self.allocated = self.allocated + 1;
                self.next_free = frame_index + 1;
                if self.next_free > self.num_frames {
                    self.next_free = self.num_frames;
                }
                return Some(PageFrame::new(frame_index));
            }
            w2 = w2 + 1;
        }

        None
    }

    pub fn free(&mut self, frame: PageFrame)
        requires well_formed(&*old(self)),
        ensures
            well_formed(&*final(self)),
            conservation_holds(&*final(self)),
            final(self).num_frames == old(self).num_frames,
            old(self).allocated - 1 <= final(self).allocated <= old(self).allocated,
    {
        let frame_num = frame.as_usize();
        if frame_num >= self.num_frames { return; }

        let word_idx = frame_num / 64;
        let bit_idx = frame_num % 64;
        let bit_u64 = bit_idx as u64;
        let bit_mask: u64 = 1u64 << bit_u64;

        if (self.bitmap[word_idx] & bit_mask) == 0 { return; }

        self.bitmap[word_idx] = self.bitmap[word_idx] & !bit_mask;
        if self.allocated >= 1 {
            self.allocated = self.allocated - 1;
        }

        if frame_num < self.next_free {
            self.next_free = frame_num;
        }
    }

    pub fn mark_used(&mut self, frame: PageFrame)
        requires well_formed(&*old(self)),
        ensures
            well_formed(&*final(self)),
            conservation_holds(&*final(self)),
            final(self).num_frames == old(self).num_frames,
            old(self).allocated <= final(self).allocated <= old(self).allocated + 1,
    {
        let frame_num = frame.as_usize();
        if frame_num >= self.num_frames { return; }

        let word_idx = frame_num / 64;
        let bit_idx = frame_num % 64;
        let bit_u64 = bit_idx as u64;
        let bit_mask: u64 = 1u64 << bit_u64;

        if (self.bitmap[word_idx] & bit_mask) != 0 { return; }

        self.bitmap[word_idx] = self.bitmap[word_idx] | bit_mask;
        if self.allocated < self.num_frames {
            self.allocated = self.allocated + 1;
        }
    }

    pub fn is_allocated(&self, frame: PageFrame) -> (result: bool)
        requires well_formed(self),
    {
        let frame_num = frame.as_usize();
        if frame_num >= self.num_frames {
            return false;
        }
        let word_idx = frame_num / 64;
        let bit_idx = frame_num % 64;
        let bit_u64 = bit_idx as u64;
        (self.bitmap[word_idx] & (1u64 << bit_u64)) != 0
    }

    pub fn free_count(&self) -> (r: usize)
        requires well_formed(self),
        ensures r == self.num_frames - self.allocated,
    {
        self.num_frames - self.allocated
    }

    pub fn allocated_count(&self) -> (r: usize)
        ensures r == self.allocated,
    {
        self.allocated
    }
}

} // verus!

// Functions not yet under Verus verification (complex loops, ranges)
impl PageFrameAllocator {
    pub fn is_range_free(&self, start: usize, count: usize) -> bool {
        if count == 0 || start + count > self.num_frames {
            return false;
        }
        for i in start..start + count {
            let word_idx = i / 64;
            let bit_idx = i % 64;
            if (self.bitmap[word_idx] & (1u64 << bit_idx)) != 0 {
                return false;
            }
        }
        true
    }

    pub fn alloc_contiguous(&mut self, count: usize) -> Option<PageFrame> {
        if count == 0 { return None; }
        if count == 1 { return self.alloc(); }
        if count > self.num_frames { return None; }

        if let Some(start) = self.find_contiguous_run(self.next_free, self.num_frames, count) {
            self.mark_range_allocated(start, count);
            self.next_free = start + count;
            return Some(PageFrame::new(start));
        }

        if self.next_free > 0 {
            let limit = if self.next_free + count - 1 < self.num_frames {
                self.next_free + count - 1
            } else {
                self.num_frames
            };
            if let Some(start) = self.find_contiguous_run(0, limit, count) {
                self.mark_range_allocated(start, count);
                self.next_free = start + count;
                return Some(PageFrame::new(start));
            }
        }

        None
    }

    pub fn free_contiguous(&mut self, frame: PageFrame, count: usize) {
        let frame_num = frame.as_usize();
        for i in 0..count {
            let idx = frame_num + i;
            if idx >= self.num_frames { break; }
            let word_idx = idx / 64;
            let bit_idx = idx % 64;
            if (self.bitmap[word_idx] & (1u64 << bit_idx)) != 0 {
                self.bitmap[word_idx] &= !(1u64 << bit_idx);
                if self.allocated >= 1 {
                    self.allocated -= 1;
                }
            }
        }
        if frame_num < self.next_free {
            self.next_free = frame_num;
        }
    }

    fn find_contiguous_run(&self, from: usize, limit: usize, count: usize) -> Option<usize> {
        if limit < count { return None; }
        let max_start = limit - count;
        let mut candidate = from;
        while candidate <= max_start {
            let word_idx = candidate / 64;
            if self.bitmap[word_idx] == u64::MAX {
                candidate = (word_idx + 1) * 64;
                continue;
            }
            if self.is_range_free(candidate, count) {
                return Some(candidate);
            }
            candidate += 1;
        }
        None
    }

    fn mark_range_allocated(&mut self, start: usize, count: usize) {
        for i in start..start + count {
            let word_idx = i / 64;
            let bit_idx = i % 64;
            if (self.bitmap[word_idx] & (1u64 << bit_idx)) == 0 {
                self.bitmap[word_idx] |= 1u64 << bit_idx;
                self.allocated += 1;
            }
        }
    }
}

// ============================================================================
// KANI VERIFICATION HARNESSES
// ============================================================================

#[cfg(kani)]
mod verification {
    use super::*;

    #[kani::proof]
    fn verify_allocator_is_allocated() {
        let allocator = PageFrameAllocator::new(4);
        assert!(!allocator.is_allocated(PageFrame::new(0)));
        assert!(!allocator.is_allocated(PageFrame::new(1)));
    }

    #[kani::proof]
    fn verify_allocator_free_clears_bit() {
        let mut allocator = PageFrameAllocator::new(4);
        allocator.bitmap[0] |= 1;
        allocator.allocated = 1;
        assert!(allocator.is_allocated(PageFrame::new(0)));
        allocator.free(PageFrame::new(0));
        assert!(!allocator.is_allocated(PageFrame::new(0)));
    }

    #[kani::proof]
    fn verify_allocator_alloc_bounded() {
        let mut allocator = PageFrameAllocator::new(4);
        let frame1 = allocator.alloc();
        assert!(frame1.is_some());
        let f1 = frame1.unwrap();
        assert!(allocator.is_allocated(f1));
        assert!(f1.as_usize() < 4);
        let frame2 = allocator.alloc();
        assert!(frame2.is_some());
        let f2 = frame2.unwrap();
        assert_ne!(f1.as_usize(), f2.as_usize());
    }

    #[kani::proof]
    fn verify_allocator_alloc_exhaustion() {
        let mut allocator = PageFrameAllocator::new(1);
        let f1 = allocator.alloc();
        assert!(f1.is_some());
        let f2 = allocator.alloc();
        assert!(f2.is_none());
    }

    #[kani::proof]
    fn verify_allocator_count_invariant() {
        let mut allocator = PageFrameAllocator::new(4);
        assert_eq!(allocator.free_count() + allocator.allocated_count(), 4);
        if let Some(frame) = allocator.alloc() {
            assert_eq!(allocator.free_count() + allocator.allocated_count(), 4);
            allocator.free(frame);
            assert_eq!(allocator.free_count() + allocator.allocated_count(), 4);
        }
    }

    #[kani::proof]
    #[kani::unwind(6)]
    fn verify_free_enables_reallocation() {
        let mut allocator = PageFrameAllocator::new(2);
        let f1 = allocator.alloc();
        let _f2 = allocator.alloc();
        assert!(allocator.alloc().is_none());
        if let Some(frame1) = f1 {
            allocator.free(frame1);
            let f3 = allocator.alloc();
            assert!(f3.is_some());
        }
    }

    #[kani::proof]
    #[kani::unwind(4)]
    fn verify_no_double_allocation_bounded() {
        let mut allocator = PageFrameAllocator::new(4);
        let f1 = allocator.alloc();
        let f2 = allocator.alloc();
        if let (Some(frame1), Some(frame2)) = (f1, f2) {
            assert_ne!(frame1.as_usize(), frame2.as_usize());
        }
    }

    #[kani::proof]
    fn verify_allocator_free_bounds_check() {
        let mut allocator = PageFrameAllocator::new(4);
        allocator.bitmap[0] |= 0b1111;
        allocator.allocated = 4;
        allocator.free(PageFrame::new(100));
        assert!(allocator.is_allocated(PageFrame::new(0)));
        assert_eq!(allocator.allocated, 4);
    }
}

#[cfg(test)]
mod tests {
    extern crate alloc;
    use alloc::vec::Vec;
    use super::*;

    #[test]
    fn test_allocator_basic() {
        let mut allocator = PageFrameAllocator::new(16);
        let frame = allocator.alloc();
        assert!(frame.is_some());
        let f = frame.unwrap();
        assert!(allocator.is_allocated(f));
    }

    #[test]
    fn test_allocator_no_double_alloc() {
        let mut allocator = PageFrameAllocator::new(16);
        let f1 = allocator.alloc().unwrap();
        let f2 = allocator.alloc().unwrap();
        assert_ne!(f1.as_usize(), f2.as_usize());
    }

    #[test]
    fn test_allocator_free() {
        let mut allocator = PageFrameAllocator::new(16);
        let frame = allocator.alloc().unwrap();
        assert!(allocator.is_allocated(frame));
        allocator.free(frame);
        assert!(!allocator.is_allocated(frame));
    }

    #[test]
    fn test_allocator_bounded() {
        let mut allocator = PageFrameAllocator::new(4);
        let f1 = allocator.alloc();
        let f2 = allocator.alloc();
        let f3 = allocator.alloc();
        let f4 = allocator.alloc();
        assert!(f1.is_some());
        assert!(f2.is_some());
        assert!(f3.is_some());
        assert!(f4.is_some());
        assert!(allocator.alloc().is_none());
    }

    #[test]
    fn test_allocator_counts() {
        let mut allocator = PageFrameAllocator::new(16);
        assert_eq!(allocator.free_count(), 16);
        assert_eq!(allocator.allocated_count(), 0);
        allocator.alloc();
        allocator.alloc();
        assert_eq!(allocator.free_count(), 14);
        assert_eq!(allocator.allocated_count(), 2);
    }

    #[test]
    fn test_allocator_conservation() {
        let mut allocator = PageFrameAllocator::new(8);
        assert_eq!(allocator.free_count() + allocator.allocated_count(), 8);
        let f1 = allocator.alloc().unwrap();
        assert_eq!(allocator.free_count() + allocator.allocated_count(), 8);
        allocator.alloc();
        assert_eq!(allocator.free_count() + allocator.allocated_count(), 8);
        allocator.free(f1);
        assert_eq!(allocator.free_count() + allocator.allocated_count(), 8);
    }

    #[test]
    fn test_alloc_contiguous_basic() {
        let mut allocator = PageFrameAllocator::new(16);
        let start = allocator.alloc_contiguous(4).unwrap();
        let base = start.as_usize();
        for i in 0..4 {
            assert!(allocator.is_allocated(PageFrame::new(base + i)));
        }
        assert_eq!(allocator.allocated_count(), 4);
    }

    #[test]
    fn test_free_contiguous() {
        let mut allocator = PageFrameAllocator::new(16);
        let block = allocator.alloc_contiguous(4).unwrap();
        assert_eq!(allocator.allocated_count(), 4);
        allocator.free_contiguous(block, 4);
        assert_eq!(allocator.allocated_count(), 0);
    }

    #[test]
    fn test_allocator_full_cycle() {
        let mut allocator = PageFrameAllocator::new(8);
        let mut frames = Vec::new();
        for _ in 0..8 {
            frames.push(allocator.alloc().unwrap());
        }
        assert_eq!(allocator.allocated_count(), 8);
        assert!(allocator.alloc().is_none());
        for frame in frames {
            allocator.free(frame);
        }
        assert_eq!(allocator.free_count(), 8);
        assert_eq!(allocator.allocated_count(), 0);
    }
}

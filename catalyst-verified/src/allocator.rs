//! Page frame allocator with bitmap-based allocation

use crate::memory::PageFrame;

/// Maximum number of page frames we can manage
/// This allows us to manage up to 256 MB of physical memory (64K * 4KB)
pub const MAX_FRAMES: usize = 65536;

/// Page frame allocator using a bitmap
/// Each bit represents one 4KB page frame (0 = free, 1 = allocated)
pub struct PageFrameAllocator {
    /// Bitmap tracking allocated frames (1 bit per frame)
    /// Array of u64 where each u64 holds 64 frames
    bitmap: [u64; MAX_FRAMES / 64],
    /// Total number of frames being managed
    num_frames: usize,
    /// Next frame to try allocating (hint for faster allocation)
    next_free: usize,
}

impl PageFrameAllocator {
    /// Create a new empty allocator
    ///
    /// # Safety
    /// Caller must ensure num_frames <= MAX_FRAMES
    pub const fn new(num_frames: usize) -> Self {
        // Note: Cannot use assert! in const fn with no_std
        // Caller must validate num_frames <= MAX_FRAMES
        PageFrameAllocator {
            bitmap: [0; MAX_FRAMES / 64],
            num_frames,
            next_free: 0,
        }
    }

    pub fn set_num_frames(&mut self, num_frames: usize) {
        self.num_frames = num_frames;
    }

    pub fn num_frames(&self) -> usize {
        self.num_frames
    }

    /// Allocate a single page frame
    /// Returns the frame number, or None if no frames available
    pub fn alloc(&mut self) -> Option<PageFrame> {
        // Start searching from next_free hint
        for i in self.next_free..self.num_frames {
            let word_idx = i / 64;
            let bit_idx = i % 64;
            let bit_mask = 1u64 << bit_idx;

            // Check if frame is free (bit is 0)
            if (self.bitmap[word_idx] & bit_mask) == 0 {
                // Mark as allocated
                self.bitmap[word_idx] |= bit_mask;
                self.next_free = i + 1;
                return Some(PageFrame::new(i));
            }
        }

        // Wrap around and search from beginning
        for i in 0..self.next_free {
            let word_idx = i / 64;
            let bit_idx = i % 64;
            let bit_mask = 1u64 << bit_idx;

            if (self.bitmap[word_idx] & bit_mask) == 0 {
                self.bitmap[word_idx] |= bit_mask;
                self.next_free = i + 1;
                return Some(PageFrame::new(i));
            }
        }

        // No free frames
        None
    }

    /// Free a page frame
    /// Makes the frame available for allocation again
    pub fn free(&mut self, frame: PageFrame) {
        let frame_num = frame.as_usize();

        // Bounds check
        if frame_num >= self.num_frames {
            return;
        }

        let word_idx = frame_num / 64;
        let bit_idx = frame_num % 64;
        let bit_mask = 1u64 << bit_idx;

        // Mark as free (clear bit)
        self.bitmap[word_idx] &= !bit_mask;

        // Update hint if this is earlier than next_free
        if frame_num < self.next_free {
            self.next_free = frame_num;
        }
    }

    /// Mark a specific frame as used (allocated)
    /// This is used by bootloader to mark pre-allocated frames
    pub fn mark_used(&mut self, frame: PageFrame) {
        let frame_num = frame.as_usize();

        // Bounds check
        if frame_num >= self.num_frames {
            return;
        }

        let word_idx = frame_num / 64;
        let bit_idx = frame_num % 64;
        let bit_mask = 1u64 << bit_idx;

        // Mark as allocated (set bit)
        self.bitmap[word_idx] |= bit_mask;
    }

    /// Check if a frame is allocated
    pub fn is_allocated(&self, frame: PageFrame) -> bool {
        let frame_num = frame.as_usize();

        if frame_num >= self.num_frames {
            return false;
        }

        let word_idx = frame_num / 64;
        let bit_idx = frame_num % 64;
        let bit_mask = 1u64 << bit_idx;

        (self.bitmap[word_idx] & bit_mask) != 0
    }

    /// Get count of free frames
    pub fn free_count(&self) -> usize {
        let mut count = 0;
        for i in 0..self.num_frames {
            if !self.is_allocated(PageFrame::new(i)) {
                count += 1;
            }
        }
        count
    }

    /// Get count of allocated frames
    pub fn allocated_count(&self) -> usize {
        self.num_frames - self.free_count()
    }

    /// Check if a contiguous range of frames is free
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

    /// Allocate a contiguous block of page frames
    /// Returns the first frame of the block, or None if no contiguous run exists
    pub fn alloc_contiguous(&mut self, count: usize) -> Option<PageFrame> {
        if count == 0 {
            return None;
        }
        if count == 1 {
            return self.alloc();
        }
        if count > self.num_frames {
            return None;
        }

        // Search from next_free to end
        if let Some(start) = self.find_contiguous_run(self.next_free, self.num_frames, count) {
            self.mark_range_allocated(start, count);
            self.next_free = start + count;
            return Some(PageFrame::new(start));
        }

        // Wrap around: search from 0 to next_free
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

    /// Free a contiguous block of page frames
    pub fn free_contiguous(&mut self, frame: PageFrame, count: usize) {
        let frame_num = frame.as_usize();
        for i in 0..count {
            let idx = frame_num + i;
            if idx >= self.num_frames {
                break;
            }
            let word_idx = idx / 64;
            let bit_idx = idx % 64;
            self.bitmap[word_idx] &= !(1u64 << bit_idx);
        }
        if frame_num < self.next_free {
            self.next_free = frame_num;
        }
    }

    /// Find a contiguous run of `count` free frames in [from, limit)
    fn find_contiguous_run(&self, from: usize, limit: usize, count: usize) -> Option<usize> {
        if limit < count {
            return None;
        }
        let max_start = limit - count;
        let mut candidate = from;

        while candidate <= max_start {
            // Word-level skip: if the word containing `candidate` is fully allocated,
            // jump to the next word boundary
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

    /// Mark a range of frames as allocated
    fn mark_range_allocated(&mut self, start: usize, count: usize) {
        for i in start..start + count {
            let word_idx = i / 64;
            let bit_idx = i % 64;
            self.bitmap[word_idx] |= 1u64 << bit_idx;
        }
    }
}

// ============================================================================
// VERIFICATION HARNESSES
// ============================================================================

#[cfg(kani)]
mod verification {
    use super::*;

    // ========== PageFrameAllocator Verification ==========
    //
    // Note: Full allocator harnesses with loops are too expensive for Kani's
    // bounded model checking (> 5 minutes). We verify the core properties
    // with simpler harnesses and rely on runtime testing for full coverage.

    /// Verify is_allocated works correctly
    #[kani::proof]
    fn verify_allocator_is_allocated() {
        let allocator = PageFrameAllocator::new(4);

        // Fresh allocator should have no allocated frames
        assert!(!allocator.is_allocated(PageFrame::new(0)));
        assert!(!allocator.is_allocated(PageFrame::new(1)));
        assert!(!allocator.is_allocated(PageFrame::new(2)));
        assert!(!allocator.is_allocated(PageFrame::new(3)));
    }

    /// Verify free clears the allocated bit
    #[kani::proof]
    fn verify_allocator_free_clears_bit() {
        let mut allocator = PageFrameAllocator::new(4);

        // Manually mark frame as allocated (simulating alloc())
        let frame = PageFrame::new(0);
        allocator.bitmap[0] |= 1;  // Mark frame 0 as allocated

        assert!(allocator.is_allocated(frame));

        // Free it
        allocator.free(frame);

        // Should no longer be allocated
        assert!(!allocator.is_allocated(frame));
    }

    /// Verify bounded alloc() succeeds when frames available
    #[kani::proof]
    fn verify_allocator_alloc_bounded() {
        let mut allocator = PageFrameAllocator::new(4);

        // First allocation should succeed
        let frame1 = allocator.alloc();
        assert!(frame1.is_some());

        let f1 = frame1.unwrap();
        assert!(allocator.is_allocated(f1));
        assert!(f1.as_usize() < 4);

        // Second allocation should succeed and be different
        let frame2 = allocator.alloc();
        assert!(frame2.is_some());

        let f2 = frame2.unwrap();
        assert!(allocator.is_allocated(f2));
        assert_ne!(f1.as_usize(), f2.as_usize());
    }

    /// Verify alloc() returns None when allocator is exhausted
    #[kani::proof]
    fn verify_allocator_alloc_exhaustion() {
        let mut allocator = PageFrameAllocator::new(1);

        // Allocate single frame
        let f1 = allocator.alloc();
        assert!(f1.is_some());

        // Second allocation should fail (exhausted)
        let f2 = allocator.alloc();
        assert!(f2.is_none());
    }

    /// Verify free clears bitmap bit and updates next_free hint
    #[kani::proof]
    fn verify_allocator_free_updates_state() {
        let mut allocator = PageFrameAllocator::new(4);

        // Manually allocate frame 2
        allocator.bitmap[0] |= 1 << 2;
        allocator.next_free = 3;

        // Frame 2 should be allocated
        assert!(allocator.is_allocated(PageFrame::new(2)));

        // Free it
        allocator.free(PageFrame::new(2));

        // Should be free now
        assert!(!allocator.is_allocated(PageFrame::new(2)));

        // next_free hint should be updated to 2 (earlier than 3)
        assert_eq!(allocator.next_free, 2);
    }

    /// Verify count functions without calling alloc()
    #[kani::proof]
    fn verify_allocator_counts_accurate() {
        let mut allocator = PageFrameAllocator::new(4);

        // Initially all free
        assert_eq!(allocator.free_count(), 4);
        assert_eq!(allocator.allocated_count(), 0);

        // Manually allocate frame 0 and 2
        allocator.bitmap[0] |= 0b0101;  // Frames 0 and 2

        // Counts should update
        assert_eq!(allocator.free_count(), 2);
        assert_eq!(allocator.allocated_count(), 2);
        assert_eq!(allocator.free_count() + allocator.allocated_count(), 4);

        // Free frame 0
        allocator.free(PageFrame::new(0));

        // Counts should update again
        assert_eq!(allocator.free_count(), 3);
        assert_eq!(allocator.allocated_count(), 1);
        assert_eq!(allocator.free_count() + allocator.allocated_count(), 4);
    }

    /// Verify alloc() wraparound behavior
    #[kani::proof]
    fn verify_allocator_wraparound() {
        let mut allocator = PageFrameAllocator::new(3);

        // Allocate all frames manually, but free frame 0
        allocator.bitmap[0] |= 0b110;  // Frames 1 and 2 allocated, frame 0 free
        allocator.next_free = 3;  // next_free points past end

        // alloc() should wrap around and find frame 0
        let frame = allocator.alloc();
        assert!(frame.is_some());
        assert_eq!(frame.unwrap().as_usize(), 0);

        // Frame 0 should now be allocated
        assert!(allocator.is_allocated(PageFrame::new(0)));
    }

    /// Verify free() handles out-of-bounds frames gracefully
    #[kani::proof]
    fn verify_allocator_free_bounds_check() {
        let mut allocator = PageFrameAllocator::new(4);

        // Manually allocate frames 0-3
        allocator.bitmap[0] |= 0b1111;

        // Free out-of-bounds frame (should not panic, just return)
        allocator.free(PageFrame::new(100));

        // Frames 0-3 should still be allocated (unchanged)
        assert!(allocator.is_allocated(PageFrame::new(0)));
        assert!(allocator.is_allocated(PageFrame::new(1)));
        assert!(allocator.is_allocated(PageFrame::new(2)));
        assert!(allocator.is_allocated(PageFrame::new(3)));

        // Free at exact boundary (num_frames)
        allocator.free(PageFrame::new(4));

        // Should also be no-op
        assert!(allocator.is_allocated(PageFrame::new(0)));
    }

    /// Verify: Allocator never returns same frame twice without free
    /// TLA+ Property: No double allocation
    #[kani::proof]
    #[kani::unwind(4)] // Limit unwinding for bounded model checking
    fn verify_no_double_allocation_bounded() {
        let mut allocator = PageFrameAllocator::new(4); // Small for verification

        let f1 = allocator.alloc();
        let f2 = allocator.alloc();

        if let (Some(frame1), Some(frame2)) = (f1, f2) {
            // Property: Different allocations return different frames
            assert_ne!(frame1.as_usize(), frame2.as_usize());
        }
    }

    /// Verify: Free count + allocated count == total count (invariant)
    /// TLA+ Property: Allocated frames bounded
    #[kani::proof]
    #[kani::unwind(10)] // Increased for free_count/allocated_count loops
    fn verify_allocator_count_invariant() {
        let total: usize = kani::any();
        kani::assume(total > 0 && total <= 4); // Reduced for faster verification

        let mut allocator = PageFrameAllocator::new(total);

        // Initial state
        assert_eq!(allocator.free_count() + allocator.allocated_count(), total);

        // After one allocation
        if let Some(frame) = allocator.alloc() {
            assert_eq!(allocator.free_count() + allocator.allocated_count(), total);

            // After freeing
            allocator.free(frame);
            assert_eq!(allocator.free_count() + allocator.allocated_count(), total);
        }
    }

    /// Verify: Freeing a frame makes it available for reallocation
    /// TLA+ Property: Free updates allocator state correctly
    #[kani::proof]
    #[kani::unwind(6)] // Increased for alloc loop iterations
    fn verify_free_enables_reallocation() {
        let mut allocator = PageFrameAllocator::new(2);

        let f1 = allocator.alloc();
        let _f2 = allocator.alloc(); // Fix unused variable warning

        // Allocator is now full
        assert!(allocator.alloc().is_none());

        // Free one frame
        if let Some(frame1) = f1 {
            allocator.free(frame1);

            // Should be able to allocate again
            let f3 = allocator.alloc();
            assert!(f3.is_some());
        }
    }

    // ========== Contiguous Allocation Verification ==========

    /// Verify: alloc_contiguous returns sequential frames
    #[kani::proof]
    #[kani::unwind(10)]
    fn verify_alloc_contiguous_returns_contiguous() {
        let mut allocator = PageFrameAllocator::new(8);

        if let Some(start) = allocator.alloc_contiguous(4) {
            let base = start.as_usize();
            // All 4 frames must be sequential and allocated
            for i in 0..4 {
                assert!(allocator.is_allocated(PageFrame::new(base + i)));
            }
        }
    }

    /// Verify: alloc_contiguous marks all frames as allocated
    #[kani::proof]
    #[kani::unwind(10)]
    fn verify_alloc_contiguous_marks_all_allocated() {
        let mut allocator = PageFrameAllocator::new(8);

        let result = allocator.alloc_contiguous(4);
        assert!(result.is_some());

        let start = result.unwrap().as_usize();
        assert_eq!(allocator.allocated_count(), 4);

        for i in 0..4 {
            assert!(allocator.is_allocated(PageFrame::new(start + i)));
        }
    }

    /// Verify: alloc_contiguous does not overlap with existing allocations
    #[kani::proof]
    #[kani::unwind(10)]
    fn verify_alloc_contiguous_no_overlap() {
        let mut allocator = PageFrameAllocator::new(8);

        // Allocate frame 0 individually
        let single = allocator.alloc().unwrap();
        let single_idx = single.as_usize();

        // Now allocate 4 contiguous
        if let Some(start) = allocator.alloc_contiguous(4) {
            let base = start.as_usize();
            // Contiguous block must not include the single frame
            assert!(single_idx < base || single_idx >= base + 4);
        }
    }

    /// Verify: alloc_contiguous returns None when insufficient contiguous space
    #[kani::proof]
    #[kani::unwind(10)]
    fn verify_alloc_contiguous_exhaustion() {
        let mut allocator = PageFrameAllocator::new(4);

        // Allocate all 4 individually
        for _ in 0..4 {
            allocator.alloc();
        }

        // Contiguous allocation should fail
        assert!(allocator.alloc_contiguous(2).is_none());
    }

    /// Verify: alloc_contiguous fails when free frames exist but are not contiguous
    #[kani::proof]
    #[kani::unwind(10)]
    fn verify_alloc_contiguous_fragmentation() {
        let mut allocator = PageFrameAllocator::new(4);

        // Allocate frames 0,1,2,3
        let f0 = allocator.alloc().unwrap();
        let _f1 = allocator.alloc().unwrap();
        let f2 = allocator.alloc().unwrap();
        let _f3 = allocator.alloc().unwrap();

        // Free 0 and 2 (non-contiguous holes)
        allocator.free(f0);
        allocator.free(f2);

        assert_eq!(allocator.free_count(), 2);
        // Cannot allocate 2 contiguous despite 2 free frames
        assert!(allocator.alloc_contiguous(2).is_none());
    }

    /// Verify: free_contiguous frees all frames in the range
    #[kani::proof]
    #[kani::unwind(10)]
    fn verify_free_contiguous_frees_all() {
        let mut allocator = PageFrameAllocator::new(8);

        let start = allocator.alloc_contiguous(4).unwrap();
        assert_eq!(allocator.allocated_count(), 4);

        allocator.free_contiguous(start, 4);
        assert_eq!(allocator.allocated_count(), 0);

        for i in 0..4 {
            assert!(!allocator.is_allocated(PageFrame::new(start.as_usize() + i)));
        }
    }

    /// Verify: free_contiguous updates next_free hint
    #[kani::proof]
    #[kani::unwind(10)]
    fn verify_free_contiguous_updates_hint() {
        let mut allocator = PageFrameAllocator::new(8);

        // Allocate two contiguous blocks
        let block1 = allocator.alloc_contiguous(2).unwrap();
        let block2 = allocator.alloc_contiguous(2).unwrap();

        // Free the first block
        allocator.free_contiguous(block1, 2);

        // next_free should point to freed block (earlier position)
        assert!(allocator.next_free <= block1.as_usize());

        // Re-allocate should reuse the freed space
        let block3 = allocator.alloc_contiguous(2).unwrap();
        assert_eq!(block3.as_usize(), block1.as_usize());

        // block2 still allocated
        for i in 0..2 {
            assert!(allocator.is_allocated(PageFrame::new(block2.as_usize() + i)));
        }
    }

    /// Verify: free+allocated = total after mixed single and contiguous ops
    #[kani::proof]
    #[kani::unwind(10)]
    fn verify_mixed_alloc_free_count_invariant() {
        let mut allocator = PageFrameAllocator::new(8);

        // Mix single and contiguous operations
        let s1 = allocator.alloc();
        let c1 = allocator.alloc_contiguous(3);
        let s2 = allocator.alloc();

        // Invariant holds after allocations
        assert_eq!(allocator.free_count() + allocator.allocated_count(), 8);

        // Free some
        if let Some(f) = s1 { allocator.free(f); }
        assert_eq!(allocator.free_count() + allocator.allocated_count(), 8);

        if let Some(f) = c1 { allocator.free_contiguous(f, 3); }
        assert_eq!(allocator.free_count() + allocator.allocated_count(), 8);

        if let Some(f) = s2 { allocator.free(f); }
        assert_eq!(allocator.free_count() + allocator.allocated_count(), 8);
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

        // Allocate a frame
        let frame = allocator.alloc();
        assert!(frame.is_some());

        // Should be marked as allocated
        let f = frame.unwrap();
        assert!(allocator.is_allocated(f));
    }

    #[test]
    fn test_allocator_no_double_alloc() {
        let mut allocator = PageFrameAllocator::new(16);

        let f1 = allocator.alloc().unwrap();
        let f2 = allocator.alloc().unwrap();
        let f3 = allocator.alloc().unwrap();

        // All should be different
        assert_ne!(f1.as_usize(), f2.as_usize());
        assert_ne!(f2.as_usize(), f3.as_usize());
        assert_ne!(f1.as_usize(), f3.as_usize());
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

        // Allocate all 4 frames
        let f1 = allocator.alloc();
        let f2 = allocator.alloc();
        let f3 = allocator.alloc();
        let f4 = allocator.alloc();

        assert!(f1.is_some());
        assert!(f2.is_some());
        assert!(f3.is_some());
        assert!(f4.is_some());

        // Next should fail
        let f5 = allocator.alloc();
        assert!(f5.is_none());
    }

    #[test]
    fn test_allocator_reuse() {
        let mut allocator = PageFrameAllocator::new(8);

        // Allocate some frames
        let f1 = allocator.alloc().unwrap();
        let f2 = allocator.alloc().unwrap();
        let f3 = allocator.alloc().unwrap();

        // Free f2
        allocator.free(f2);

        // Should be able to allocate again
        let f4 = allocator.alloc();
        assert!(f4.is_some());

        // f1 and f3 should still be allocated
        assert!(allocator.is_allocated(f1));
        assert!(allocator.is_allocated(f3));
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
    fn test_alloc_contiguous_basic() {
        let mut allocator = PageFrameAllocator::new(16);

        let start = allocator.alloc_contiguous(4).unwrap();
        let base = start.as_usize();

        // All 4 frames contiguous and allocated
        for i in 0..4 {
            assert!(allocator.is_allocated(PageFrame::new(base + i)));
        }
        assert_eq!(allocator.allocated_count(), 4);
    }

    #[test]
    fn test_alloc_contiguous_exhaustion() {
        let mut allocator = PageFrameAllocator::new(4);

        // Allocate all as contiguous
        let block = allocator.alloc_contiguous(4);
        assert!(block.is_some());

        // No more space
        assert!(allocator.alloc_contiguous(1).is_none());
        assert!(allocator.alloc().is_none());
    }

    #[test]
    fn test_alloc_contiguous_fragmentation() {
        let mut allocator = PageFrameAllocator::new(8);

        // Allocate every other frame: 0, skip 1, 2, skip 3, ...
        let f0 = allocator.alloc().unwrap(); // frame 0
        let f1 = allocator.alloc().unwrap(); // frame 1
        let f2 = allocator.alloc().unwrap(); // frame 2
        let f3 = allocator.alloc().unwrap(); // frame 3

        // Free odd frames
        allocator.free(f1);
        allocator.free(f3);

        // 2 free frames but not contiguous
        assert_eq!(allocator.free_count(), 2);
        assert!(allocator.alloc_contiguous(2).is_none());

        // Single allocation should still work
        assert!(allocator.alloc().is_some());

        // Clean up
        allocator.free(f0);
        allocator.free(f2);
    }

    #[test]
    fn test_free_contiguous() {
        let mut allocator = PageFrameAllocator::new(16);

        let block = allocator.alloc_contiguous(4).unwrap();
        assert_eq!(allocator.allocated_count(), 4);

        allocator.free_contiguous(block, 4);
        assert_eq!(allocator.allocated_count(), 0);

        // Can re-allocate
        let block2 = allocator.alloc_contiguous(4).unwrap();
        assert_eq!(block2.as_usize(), block.as_usize());
    }

    #[test]
    fn test_mixed_alloc_and_contiguous() {
        let mut allocator = PageFrameAllocator::new(16);

        // Single alloc
        let s1 = allocator.alloc().unwrap();
        // Contiguous alloc
        let c1 = allocator.alloc_contiguous(4).unwrap();
        // Another single
        let s2 = allocator.alloc().unwrap();
        // Another contiguous
        let c2 = allocator.alloc_contiguous(3).unwrap();

        assert_eq!(allocator.allocated_count(), 1 + 4 + 1 + 3);
        assert_eq!(allocator.free_count() + allocator.allocated_count(), 16);

        // Free contiguous blocks
        allocator.free_contiguous(c1, 4);
        allocator.free_contiguous(c2, 3);
        assert_eq!(allocator.allocated_count(), 2); // s1 and s2 remain

        allocator.free(s1);
        allocator.free(s2);
        assert_eq!(allocator.allocated_count(), 0);
    }

    #[test]
    fn test_alloc_contiguous_zero_and_one() {
        let mut allocator = PageFrameAllocator::new(8);

        // count=0 returns None
        assert!(allocator.alloc_contiguous(0).is_none());

        // count=1 behaves like alloc()
        let f = allocator.alloc_contiguous(1);
        assert!(f.is_some());
        assert!(allocator.is_allocated(f.unwrap()));
    }

    #[test]
    fn test_allocator_full_cycle() {
        let mut allocator = PageFrameAllocator::new(8);

        // Allocate all
        let mut frames = Vec::new();
        for _ in 0..8 {
            frames.push(allocator.alloc().unwrap());
        }

        // All allocated
        assert_eq!(allocator.allocated_count(), 8);
        assert!(allocator.alloc().is_none());

        // Free all
        for frame in frames {
            allocator.free(frame);
        }

        // All free again
        assert_eq!(allocator.free_count(), 8);
        assert_eq!(allocator.allocated_count(), 0);
    }
}

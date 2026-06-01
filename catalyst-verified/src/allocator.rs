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

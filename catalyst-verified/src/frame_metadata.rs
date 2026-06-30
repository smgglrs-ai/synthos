//! Per-frame metadata for cross-validating the bitmap allocator
//!
//! Independent state that agrees with the bitmap on every alloc/free.
//! Detects bitmap corruption, double-free, and use-after-free.

use crate::allocator::MAX_FRAMES;

#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameState {
    Free = 0,
    Kernel = 1,
    User = 2,
    Device = 3,
    PageTable = 4,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct FrameMeta {
    pub state: FrameState,
    pub refcount: u8,
    pub typed: bool,
    pub _reserved: u8,
}

impl FrameMeta {
    pub const fn free() -> Self {
        FrameMeta {
            state: FrameState::Free,
            refcount: 0,
            typed: false,
            _reserved: 0,
        }
    }
}

pub struct FrameMetadataTable {
    entries: [FrameMeta; MAX_FRAMES],
    num_frames: usize,
    enabled: bool,
}

impl FrameMetadataTable {
    pub const fn new() -> Self {
        FrameMetadataTable {
            entries: [FrameMeta::free(); MAX_FRAMES],
            num_frames: 0,
            enabled: false,
        }
    }

    pub fn init(&mut self, num_frames: usize) {
        self.num_frames = if num_frames > MAX_FRAMES { MAX_FRAMES } else { num_frames };
        self.enabled = true;
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    /// Called after bitmap alloc succeeds. Cross-validates that metadata agrees
    /// the frame is free, then marks it as the given state.
    ///
    /// Returns false if metadata says frame is NOT free (bitmap corruption).
    pub fn on_alloc(&mut self, frame_idx: usize, state: FrameState) -> bool {
        if !self.enabled || frame_idx >= self.num_frames {
            return true;
        }
        let meta = &mut self.entries[frame_idx];
        if meta.state != FrameState::Free {
            return false;
        }
        meta.state = state;
        meta.refcount = 1;
        meta.typed = state == FrameState::Kernel || state == FrameState::PageTable;
        true
    }

    /// Called before bitmap free. Cross-validates that metadata says frame is
    /// allocated (not free), then marks it as Free.
    ///
    /// Returns false if metadata says frame is already free (double-free).
    pub fn on_free(&mut self, frame_idx: usize) -> bool {
        if !self.enabled || frame_idx >= self.num_frames {
            return true;
        }
        let meta = &mut self.entries[frame_idx];
        if meta.state == FrameState::Free {
            return false;
        }
        meta.state = FrameState::Free;
        meta.refcount = 0;
        meta.typed = false;
        true
    }

    pub fn get(&self, frame_idx: usize) -> Option<&FrameMeta> {
        if frame_idx < self.num_frames {
            Some(&self.entries[frame_idx])
        } else {
            None
        }
    }

    /// Count frames in each state.
    pub fn count_free(&self) -> usize {
        let mut count = 0;
        for i in 0..self.num_frames {
            if self.entries[i].state == FrameState::Free {
                count += 1;
            }
        }
        count
    }

    pub fn count_allocated(&self) -> usize {
        self.num_frames - self.count_free()
    }
}

#[cfg(kani)]
mod verification {
    use super::*;

    #[kani::proof]
    fn verify_alloc_free_roundtrip() {
        let mut table = FrameMetadataTable::new();
        table.init(16);

        let idx: usize = kani::any();
        kani::assume(idx < 16);

        assert!(table.on_alloc(idx, FrameState::Kernel));
        assert_eq!(table.entries[idx].state, FrameState::Kernel);
        assert_eq!(table.entries[idx].refcount, 1);

        assert!(table.on_free(idx));
        assert_eq!(table.entries[idx].state, FrameState::Free);
        assert_eq!(table.entries[idx].refcount, 0);
    }

    #[kani::proof]
    fn verify_double_alloc_detected() {
        let mut table = FrameMetadataTable::new();
        table.init(16);

        let idx: usize = kani::any();
        kani::assume(idx < 16);

        assert!(table.on_alloc(idx, FrameState::Kernel));
        assert!(!table.on_alloc(idx, FrameState::User));
    }

    #[kani::proof]
    fn verify_double_free_detected() {
        let mut table = FrameMetadataTable::new();
        table.init(16);

        let idx: usize = kani::any();
        kani::assume(idx < 16);

        assert!(table.on_alloc(idx, FrameState::Kernel));
        assert!(table.on_free(idx));
        assert!(!table.on_free(idx));
    }

    #[kani::proof]
    fn verify_conservation() {
        let mut table = FrameMetadataTable::new();
        table.init(8);

        let total = 8usize;
        assert_eq!(table.count_free() + table.count_allocated(), total);

        let idx: usize = kani::any();
        kani::assume(idx < 8);
        table.on_alloc(idx, FrameState::Kernel);
        assert_eq!(table.count_free() + table.count_allocated(), total);
    }
}

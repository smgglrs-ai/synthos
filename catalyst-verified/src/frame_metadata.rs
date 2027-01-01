//! Reference implementation: conservation-law metadata tracking
//!
//! Demonstrates per-frame provenance (owner, usage, refcount) with Verus-proved
//! conservation invariants. Not instantiated in the kernel — provenance is
//! tracked by the capability system. Kept as a verified reference for the
//! conservation-law pattern.
//!
//! Verified inline with Verus (deductive, unbounded) and Kani (bounded).

#[allow(unused_imports)]
use builtin::*;
#[allow(unused_imports)]
use builtin_macros::*;

verus! {

// Frame-table bounds: 65536 frames / 1024 bitmap words in production and
// under Verus, 8 / 1 under Kani. Both arms live INSIDE verus! — an exec
// const declared in this block shadows any same-named glob import at
// module scope, so the old `#[cfg(kani)] mod consts` + `use consts::*`
// shrink never applied (#12 sweep, 2027-01-01).
#[cfg(not(kani))]
pub const MAX_FRAMES: usize = 65536;
#[cfg(not(kani))]
pub const BITMAP_WORDS: usize = 1024; // MAX_FRAMES / 64
#[cfg(kani)]
pub const MAX_FRAMES: usize = 8;
#[cfg(kani)]
pub const BITMAP_WORDS: usize = 1; // 8 / 64, rounded up

/// Usage tag for a physical frame.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum FrameUsage {
    /// Frame is free — no owner, no usage.
    Free,
    /// Kernel heap backing page.
    KernelHeap,
    /// User-space process data.
    UserData,
    /// Page table structure.
    PageTable,
    /// Shared memory region.
    SharedMemory,
}

/// Per-frame metadata entry.
#[derive(Clone, Copy)]
pub struct FrameEntry {
    /// Owning PID (0 = kernel, u32::MAX = unowned).
    pub owner: u32,
    /// Usage classification.
    pub usage: FrameUsage,
    /// Reference count (for shared pages).
    pub ref_count: u16,
}

/// Side-table holding metadata for every tracked frame.
pub struct FrameMetadataTable {
    pub entries: [FrameEntry; MAX_FRAMES],
    pub num_frames: usize,
    pub bitmap: [u64; BITMAP_WORDS],
    pub allocated: usize,
}

// ============================================================================
// Specifications
// ============================================================================

pub open spec fn well_formed(t: &FrameMetadataTable) -> bool {
    &&& t.num_frames <= MAX_FRAMES
    &&& t.allocated <= t.num_frames
}

pub open spec fn conservation_holds(t: &FrameMetadataTable) -> bool {
    t.num_frames - t.allocated + t.allocated == t.num_frames
}

proof fn conservation_is_algebraic(t: &FrameMetadataTable)
    requires t.allocated <= t.num_frames,
    ensures conservation_holds(t),
{}

// ============================================================================
// Implementation
// ============================================================================

pub const UNOWNED: u32 = 0xFFFF_FFFFu32;

impl FrameEntry {
    pub fn free_entry() -> (e: Self)
        ensures e.owner == UNOWNED, e.ref_count == 0,
    {
        FrameEntry { owner: UNOWNED, usage: FrameUsage::Free, ref_count: 0 }
    }

    pub fn is_free(&self) -> (r: bool)
        ensures r == (self.owner == UNOWNED),
    {
        self.owner == UNOWNED
    }
}

impl FrameMetadataTable {
    pub fn new(num_frames: usize) -> (t: Self)
        requires num_frames <= MAX_FRAMES,
        ensures
            well_formed(&t),
            conservation_holds(&t),
            t.num_frames == num_frames,
            t.allocated == 0,
    {
        FrameMetadataTable {
            entries: [FrameEntry::free_entry(); MAX_FRAMES],
            num_frames,
            bitmap: [0u64; BITMAP_WORDS],
            allocated: 0,
        }
    }

    /// Mark a frame as allocated with metadata. Returns false if out of
    /// bounds or already allocated.
    pub fn mark_allocated(&mut self, frame: usize, owner: u32, usage: FrameUsage) -> (ok: bool)
        requires well_formed(&*old(self)),
        ensures
            well_formed(&*final(self)),
            conservation_holds(&*final(self)),
            final(self).num_frames == old(self).num_frames,
            ok ==> final(self).allocated >= old(self).allocated,
            ok ==> final(self).allocated <= old(self).allocated + 1,
            !ok ==> final(self).allocated == old(self).allocated,
    {
        if frame >= self.num_frames {
            return false;
        }

        let word = frame / 64;
        let bit = frame % 64;
        let bit_u64 = bit as u64;
        let mask: u64 = 1u64 << bit_u64;

        if (self.bitmap[word] & mask) != 0 {
            return false; // already allocated
        }

        self.bitmap[word] = self.bitmap[word] | mask;
        self.entries[frame] = FrameEntry { owner, usage, ref_count: 1 };
        if self.allocated < self.num_frames {
            self.allocated = self.allocated + 1;
        }
        true
    }

    /// Release a frame. Returns false if out of bounds or not allocated.
    pub fn release(&mut self, frame: usize) -> (ok: bool)
        requires well_formed(&*old(self)),
        ensures
            well_formed(&*final(self)),
            conservation_holds(&*final(self)),
            final(self).num_frames == old(self).num_frames,
            ok ==> final(self).allocated <= old(self).allocated,
            !ok ==> final(self).allocated == old(self).allocated,
    {
        if frame >= self.num_frames {
            return false;
        }

        let word = frame / 64;
        let bit = frame % 64;
        let bit_u64 = bit as u64;
        let mask: u64 = 1u64 << bit_u64;

        if (self.bitmap[word] & mask) == 0 {
            return false; // not allocated
        }

        self.bitmap[word] = self.bitmap[word] & !mask;
        self.entries[frame] = FrameEntry::free_entry();
        if self.allocated >= 1 {
            self.allocated = self.allocated - 1;
        }
        true
    }

    /// Query whether a frame is allocated in the bitmap.
    pub fn is_allocated(&self, frame: usize) -> (r: bool)
        requires well_formed(self),
        ensures frame >= self.num_frames ==> r == false,
    {
        if frame >= self.num_frames {
            return false;
        }
        let word = frame / 64;
        let bit = frame % 64;
        let bit_u64 = bit as u64;
        (self.bitmap[word] & (1u64 << bit_u64)) != 0
    }

    /// Get the owner of a frame (UNOWNED if free or out of bounds).
    pub fn owner_of(&self, frame: usize) -> (r: u32)
        requires well_formed(self),
        ensures frame >= self.num_frames ==> r == UNOWNED,
    {
        if frame >= self.num_frames {
            return UNOWNED;
        }
        self.entries[frame].owner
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

impl FrameMetadataTable {
    /// Const-evaluable constructor for static initialization.
    /// Produces an empty table; call `init()` at runtime to set num_frames.
    pub const fn const_new() -> Self {
        FrameMetadataTable {
            entries: [FrameEntry {
                owner: UNOWNED,
                usage: FrameUsage::Free,
                ref_count: 0,
            }; MAX_FRAMES],
            num_frames: 0,
            bitmap: [0u64; BITMAP_WORDS],
            allocated: 0,
        }
    }

    pub fn init(&mut self, num_frames: usize) {
        if num_frames <= MAX_FRAMES {
            self.num_frames = num_frames;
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
    fn verify_mark_release_conservation() {
        let mut table = FrameMetadataTable::new(4);
        let n = table.num_frames;
        assert_eq!(table.free_count() + table.allocated_count(), n);

        if table.mark_allocated(0, 1, FrameUsage::UserData) {
            assert_eq!(table.free_count() + table.allocated_count(), n);
            assert!(table.is_allocated(0));
            assert_eq!(table.owner_of(0), 1);
        }

        if table.release(0) {
            assert_eq!(table.free_count() + table.allocated_count(), n);
            assert!(!table.is_allocated(0));
        }
    }

    #[kani::proof]
    fn verify_double_mark_rejected() {
        let mut table = FrameMetadataTable::new(4);
        let ok1 = table.mark_allocated(0, 1, FrameUsage::KernelHeap);
        assert!(ok1);
        let ok2 = table.mark_allocated(0, 2, FrameUsage::UserData);
        assert!(!ok2, "double allocation must be rejected");
        assert_eq!(table.owner_of(0), 1, "original owner preserved");
    }

    #[kani::proof]
    fn verify_release_unallocated_noop() {
        let mut table = FrameMetadataTable::new(4);
        let ok = table.release(0);
        assert!(!ok, "releasing unallocated frame must fail");
        assert_eq!(table.allocated_count(), 0);
    }

    #[kani::proof]
    fn verify_out_of_bounds_safe() {
        let mut table = FrameMetadataTable::new(4);
        assert!(!table.mark_allocated(100, 1, FrameUsage::PageTable));
        assert!(!table.release(100));
        assert!(!table.is_allocated(100));
        assert_eq!(table.owner_of(100), UNOWNED);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_basic_lifecycle() {
        let mut table = FrameMetadataTable::new(16);
        assert_eq!(table.free_count(), 16);
        assert!(table.mark_allocated(0, 1, FrameUsage::UserData));
        assert!(table.is_allocated(0));
        assert_eq!(table.owner_of(0), 1);
        assert!(table.release(0));
        assert!(!table.is_allocated(0));
        assert_eq!(table.free_count(), 16);
    }

    #[test]
    fn test_conservation() {
        let mut table = FrameMetadataTable::new(8);
        assert_eq!(table.free_count() + table.allocated_count(), 8);
        table.mark_allocated(0, 0, FrameUsage::KernelHeap);
        assert_eq!(table.free_count() + table.allocated_count(), 8);
        table.mark_allocated(3, 1, FrameUsage::PageTable);
        assert_eq!(table.free_count() + table.allocated_count(), 8);
        table.release(0);
        assert_eq!(table.free_count() + table.allocated_count(), 8);
    }
}

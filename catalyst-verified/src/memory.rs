//! Memory addressing and permissions types

#[allow(unused_imports)]
use builtin::*;
#[allow(unused_imports)]
use builtin_macros::*;

/// Page size constant (4 KiB)
pub const PAGE_SIZE: usize = 4096;

/// Physical memory address
/// Represents a physical address in memory
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[repr(transparent)]
pub struct PhysAddr(usize);

impl PhysAddr {
    /// Create a new physical address
    ///
    /// # Safety
    /// The address must be valid and properly aligned
    pub const fn new(addr: usize) -> Self {
        PhysAddr(addr)
    }

    /// Get the raw address value
    pub const fn as_usize(self) -> usize {
        self.0
    }

    /// Check if address is page-aligned
    pub const fn is_page_aligned(self) -> bool {
        self.0.is_multiple_of(PAGE_SIZE)
    }

    /// Align down to page boundary
    pub const fn align_down(self) -> Self {
        PhysAddr(self.0 & !(PAGE_SIZE - 1))
    }

    /// Align up to page boundary
    pub const fn align_up(self) -> Self {
        PhysAddr((self.0 + PAGE_SIZE - 1) & !(PAGE_SIZE - 1))
    }

    /// Convert to page frame number
    pub const fn to_page_frame(self) -> PageFrame {
        PageFrame(self.0 / PAGE_SIZE)
    }
}

/// Virtual memory address
/// Represents a virtual address in memory
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[repr(transparent)]
pub struct VirtAddr(usize);

impl VirtAddr {
    /// Create a new virtual address
    pub const fn new(addr: usize) -> Self {
        VirtAddr(addr)
    }

    /// Get the raw address value
    pub const fn as_usize(self) -> usize {
        self.0
    }

    /// Check if address is page-aligned
    pub const fn is_page_aligned(self) -> bool {
        self.0.is_multiple_of(PAGE_SIZE)
    }

    /// Align down to page boundary
    pub const fn align_down(self) -> Self {
        VirtAddr(self.0 & !(PAGE_SIZE - 1))
    }

    /// Align up to page boundary
    pub const fn align_up(self) -> Self {
        VirtAddr((self.0 + PAGE_SIZE - 1) & !(PAGE_SIZE - 1))
    }
}

verus! {

/// Page frame number
/// Represents a physical page frame
#[derive(Clone, Copy)]
pub struct PageFrame(pub usize);

impl PageFrame {
    pub fn new(frame_number: usize) -> (r: Self)
        ensures r.0 == frame_number,
    {
        PageFrame(frame_number)
    }

    pub fn as_usize(self) -> (r: usize)
        ensures r == self.0,
    {
        self.0
    }

}

} // verus!

impl PageFrame {
    pub fn to_phys_addr(self) -> PhysAddr {
        PhysAddr::new(self.0 * PAGE_SIZE)
    }
}

/// Memory permissions
/// Represents read/write/execute permissions for memory regions
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Permissions {
    bits: u8,
}

impl Permissions {
    /// No permissions
    pub const NONE: Permissions = Permissions { bits: 0 };
    /// Read permission
    pub const READ: Permissions = Permissions { bits: 1 << 0 };
    /// Write permission
    pub const WRITE: Permissions = Permissions { bits: 1 << 1 };
    /// Execute permission
    pub const EXECUTE: Permissions = Permissions { bits: 1 << 2 };
    /// Read + Write
    pub const READ_WRITE: Permissions = Permissions { bits: (1 << 0) | (1 << 1) };
    /// Read + Execute
    pub const READ_EXECUTE: Permissions = Permissions { bits: (1 << 0) | (1 << 2) };
    /// All permissions
    pub const ALL: Permissions = Permissions { bits: (1 << 0) | (1 << 1) | (1 << 2) };

    /// Create permissions from bits
    pub const fn from_bits(bits: u8) -> Self {
        Permissions { bits: bits & 0x7 }
    }

    /// Get bits
    pub const fn bits(self) -> u8 {
        self.bits
    }

    /// Check if readable
    pub const fn is_readable(self) -> bool {
        (self.bits & 1) != 0
    }

    /// Check if writable
    pub const fn is_writable(self) -> bool {
        (self.bits & 2) != 0
    }

    /// Check if executable
    pub const fn is_executable(self) -> bool {
        (self.bits & 4) != 0
    }

    /// Check if this is a subset of other permissions
    pub const fn is_subset_of(self, other: Permissions) -> bool {
        (self.bits & other.bits) == self.bits
    }
}

/// Memory region
/// Represents a contiguous region of memory with permissions
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemoryRegion {
    /// Base physical address
    pub base: PhysAddr,
    /// Size in bytes
    pub size: usize,
    /// Memory permissions
    pub perms: Permissions,
}

impl MemoryRegion {
    /// Create a new memory region
    pub const fn new(base: PhysAddr, size: usize, perms: Permissions) -> Self {
        MemoryRegion { base, size, perms }
    }

    /// Get the end address (exclusive)
    pub const fn end(self) -> PhysAddr {
        PhysAddr(self.base.0 + self.size)
    }

    /// Check if address is within this region
    pub const fn contains(self, addr: PhysAddr) -> bool {
        addr.0 >= self.base.0 && addr.0 < self.base.0 + self.size
    }

    /// Check if this region overlaps with another
    pub const fn overlaps(self, other: MemoryRegion) -> bool {
        // Regions overlap if: self.base < other.end && other.base < self.end
        self.base.0 < other.base.0 + other.size && other.base.0 < self.base.0 + self.size
    }
}

// ============================================================================
// VERIFICATION HARNESSES
// ============================================================================

#[cfg(kani)]
mod verification {
    use super::*;

    // ========== Memory Type Verification ==========

    /// Verify PhysAddr to PageFrame round-trip conversion
    #[kani::proof]
    fn verify_phys_addr_to_page_frame() {
        let addr: usize = kani::any();
        kani::assume(addr % PAGE_SIZE == 0);  // Only page-aligned addresses
        kani::assume(addr < usize::MAX / 2);  // Prevent overflow

        let phys = PhysAddr::new(addr);
        let frame = phys.to_page_frame();

        // Round-trip should preserve address
        assert_eq!(frame.to_phys_addr().as_usize(), addr);
    }

    /// Verify address alignment operations
    #[kani::proof]
    fn verify_phys_addr_alignment() {
        let addr: usize = kani::any();
        kani::assume(addr < usize::MAX - PAGE_SIZE);  // Prevent overflow

        let phys = PhysAddr::new(addr);
        let aligned_down = phys.align_down();
        let aligned_up = phys.align_up();

        // Aligned addresses should be page-aligned
        assert!(aligned_down.is_page_aligned());
        assert!(aligned_up.is_page_aligned());

        // align_down should be <= original
        assert!(aligned_down.as_usize() <= addr);

        // align_up should be >= original
        assert!(aligned_up.as_usize() >= addr);

        // If already aligned, both operations should preserve address
        if phys.is_page_aligned() {
            assert_eq!(aligned_down.as_usize(), addr);
            assert_eq!(aligned_up.as_usize(), addr);
        }
    }

    /// Verify VirtAddr alignment operations
    #[kani::proof]
    fn verify_virt_addr_alignment() {
        let addr: usize = kani::any();
        kani::assume(addr < usize::MAX - PAGE_SIZE);

        let virt = VirtAddr::new(addr);
        let aligned_down = virt.align_down();
        let aligned_up = virt.align_up();

        // Same invariants as PhysAddr
        assert!(aligned_down.is_page_aligned());
        assert!(aligned_up.is_page_aligned());
        assert!(aligned_down.as_usize() <= addr);
        assert!(aligned_up.as_usize() >= addr);
    }

    /// Verify PageFrame to PhysAddr conversion
    #[kani::proof]
    fn verify_page_frame_to_phys_addr() {
        let frame_num: usize = kani::any();
        kani::assume(frame_num < usize::MAX / PAGE_SIZE);  // Prevent overflow

        let frame = PageFrame::new(frame_num);
        let phys = frame.to_phys_addr();

        // Physical address should be page-aligned
        assert!(phys.is_page_aligned());

        // Round-trip should work
        assert_eq!(phys.to_page_frame().as_usize(), frame_num);
    }

    /// Verify Permissions subset relationship
    #[kani::proof]
    fn verify_permissions_subset() {
        let bits1: u8 = kani::any();
        let bits2: u8 = kani::any();

        let perm1 = Permissions::from_bits(bits1);
        let perm2 = Permissions::from_bits(bits2);

        // is_subset_of should be reflexive
        assert!(perm1.is_subset_of(perm1));

        // NONE is subset of everything
        assert!(Permissions::NONE.is_subset_of(perm1));

        // Everything is subset of ALL
        assert!(perm1.is_subset_of(Permissions::ALL));

        // If perm1 is subset of perm2, then perm1 bits are in perm2
        if perm1.is_subset_of(perm2) {
            assert_eq!(perm1.bits() & perm2.bits(), perm1.bits());
        }
    }

    /// Verify Permissions predicates
    #[kani::proof]
    fn verify_permissions_predicates() {
        let perm = Permissions::READ_WRITE;

        // READ_WRITE should be readable and writable but not executable
        assert!(perm.is_readable());
        assert!(perm.is_writable());
        assert!(!perm.is_executable());

        // READ_EXECUTE should be readable and executable but not writable
        let perm_rx = Permissions::READ_EXECUTE;
        assert!(perm_rx.is_readable());
        assert!(!perm_rx.is_writable());
        assert!(perm_rx.is_executable());
    }

    /// Verify MemoryRegion contains operation
    #[kani::proof]
    fn verify_memory_region_contains() {
        let base_addr: usize = kani::any();
        let size: usize = kani::any();
        let test_addr: usize = kani::any();

        kani::assume(base_addr % PAGE_SIZE == 0);  // Page-aligned
        kani::assume(size > 0 && size <= 1024 * PAGE_SIZE);  // Reasonable size
        kani::assume(base_addr <= usize::MAX - size);  // No overflow

        let region = MemoryRegion::new(
            PhysAddr::new(base_addr),
            size,
            Permissions::READ_WRITE
        );

        let addr = PhysAddr::new(test_addr);

        // contains should work correctly
        if test_addr >= base_addr && test_addr < base_addr + size {
            assert!(region.contains(addr));
        } else {
            assert!(!region.contains(addr));
        }
    }

    /// Verify MemoryRegion overlap detection
    #[kani::proof]
    fn verify_memory_region_overlap() {
        let base1: usize = kani::any();
        let size1: usize = kani::any();
        let base2: usize = kani::any();
        let size2: usize = kani::any();

        kani::assume(base1 % PAGE_SIZE == 0);
        kani::assume(base2 % PAGE_SIZE == 0);
        kani::assume(size1 > 0 && size1 <= 1024 * PAGE_SIZE);
        kani::assume(size2 > 0 && size2 <= 1024 * PAGE_SIZE);
        kani::assume(base1 <= usize::MAX - size1);
        kani::assume(base2 <= usize::MAX - size2);

        let region1 = MemoryRegion::new(
            PhysAddr::new(base1),
            size1,
            Permissions::READ
        );

        let region2 = MemoryRegion::new(
            PhysAddr::new(base2),
            size2,
            Permissions::WRITE
        );

        // Overlap is symmetric
        assert_eq!(region1.overlaps(region2), region2.overlaps(region1));

        // Region overlaps with itself
        assert!(region1.overlaps(region1));

        // Non-overlapping check
        if base1 + size1 <= base2 || base2 + size2 <= base1 {
            assert!(!region1.overlaps(region2));
        }
    }

    /// Verify MemoryRegion isolation (no overlap)
    #[kani::proof]
    fn verify_memory_region_isolation() {
        let base1: usize = kani::any();
        let base2: usize = kani::any();
        let size: usize = PAGE_SIZE;  // Fixed size for simplicity

        kani::assume(base1 % PAGE_SIZE == 0);
        kani::assume(base2 % PAGE_SIZE == 0);
        kani::assume(base1 != base2);  // Different bases
        kani::assume(base1 < usize::MAX - size);
        kani::assume(base2 < usize::MAX - size);

        let region1 = MemoryRegion::new(
            PhysAddr::new(base1),
            size,
            Permissions::READ
        );

        let region2 = MemoryRegion::new(
            PhysAddr::new(base2),
            size,
            Permissions::WRITE
        );

        // If bases are at least one page apart, regions don't overlap
        if base1 + size <= base2 || base2 + size <= base1 {
            assert!(!region1.overlaps(region2));
        }
    }

    /// Verify permission constants have correct bit values
    #[kani::proof]
    fn verify_permissions_constants() {
        // NONE has no bits set
        assert_eq!(Permissions::NONE.bits(), 0);

        // Individual permissions
        assert_eq!(Permissions::READ.bits(), 1);
        assert_eq!(Permissions::WRITE.bits(), 2);
        assert_eq!(Permissions::EXECUTE.bits(), 4);

        // Combinations
        assert_eq!(Permissions::READ_WRITE.bits(), 3);
        assert_eq!(Permissions::READ_EXECUTE.bits(), 5);
        assert_eq!(Permissions::ALL.bits(), 7);

        // Predicates match bits
        assert!(Permissions::READ.is_readable());
        assert!(!Permissions::READ.is_writable());
        assert!(!Permissions::READ.is_executable());

        assert!(Permissions::ALL.is_readable());
        assert!(Permissions::ALL.is_writable());
        assert!(Permissions::ALL.is_executable());
    }

    /// Verify memory region overlap detection is symmetric
    #[kani::proof]
    fn verify_memory_region_overlap_symmetry() {
        let base1: usize = kani::any();
        let size1: usize = kani::any();
        let base2: usize = kani::any();
        let size2: usize = kani::any();

        kani::assume(base1 % PAGE_SIZE == 0);
        kani::assume(base2 % PAGE_SIZE == 0);
        kani::assume(size1 > 0 && size1 <= 16 * PAGE_SIZE);
        kani::assume(size2 > 0 && size2 <= 16 * PAGE_SIZE);
        kani::assume(base1 <= usize::MAX - size1);
        kani::assume(base2 <= usize::MAX - size2);

        let region1 = MemoryRegion::new(
            PhysAddr::new(base1),
            size1,
            Permissions::READ
        );

        let region2 = MemoryRegion::new(
            PhysAddr::new(base2),
            size2,
            Permissions::WRITE
        );

        // Overlap must be symmetric: A overlaps B ⟺ B overlaps A
        assert_eq!(region1.overlaps(region2), region2.overlaps(region1));
    }

    /// Verify permission subset checking is transitive
    #[kani::proof]
    fn verify_permissions_subset_transitivity() {
        let a: u8 = kani::any();
        let b: u8 = kani::any();
        let c: u8 = kani::any();

        kani::assume(a <= 7);
        kani::assume(b <= 7);
        kani::assume(c <= 7);

        let perm_a = Permissions::from_bits(a);
        let perm_b = Permissions::from_bits(b);
        let perm_c = Permissions::from_bits(c);

        // If A ⊆ B and B ⊆ C, then A ⊆ C
        if perm_a.is_subset_of(perm_b) && perm_b.is_subset_of(perm_c) {
            assert!(perm_a.is_subset_of(perm_c));
        }
    }
}

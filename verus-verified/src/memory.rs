//! Verus-verified memory types — deductive proofs for address arithmetic
//!
//! Re-declares PhysAddr, VirtAddr, PageFrame, Permissions, and MemoryRegion
//! from catalyst-verified with formal specifications. Proves properties for
//! ALL possible inputs (unbounded), complementing Kani's bounded checks.

use vstd::prelude::*;

verus! {

pub const PAGE_SIZE: usize = 4096;

// ============================================================================
// Helper spec functions — express alignment in spec-friendly terms
// ============================================================================

/// Spec-level align-down: floor to PAGE_SIZE boundary
pub open spec fn spec_align_down(addr: int) -> int {
    addr - addr % 4096
}

/// Spec-level align-up: ceiling to PAGE_SIZE boundary
pub open spec fn spec_align_up(addr: int) -> int {
    if addr % 4096 == 0 {
        addr
    } else {
        addr - addr % 4096 + 4096
    }
}

// ============================================================================
// Bit-vector lemmas — bridge bitwise ops to modular arithmetic
// ============================================================================

/// Bitwise align-down equals arithmetic align-down
proof fn lemma_bitand_align_down(a: usize)
    ensures a & !4095usize == (a - a % 4096) as usize,
{
    assert(a & !4095usize == a - a % 4096) by (bit_vector);
}

/// Bitwise align-up equals arithmetic align-up (no overflow)
proof fn lemma_bitand_align_up(a: usize)
    requires a <= usize::MAX - 4095,
    ensures
        a + 4095 <= usize::MAX,
        ((a + 4095) as usize & !4095usize) as int == (a + 4095) - (a + 4095) % 4096,
{
    assert(forall |s: usize| s & !4095usize == s - s % 4096) by (bit_vector);
}

// ============================================================================
// PhysAddr — physical memory address
// ============================================================================

#[derive(Clone, Copy)]
pub struct PhysAddr(pub usize);

impl PhysAddr {
    /// Create a new physical address
    pub fn new(addr: usize) -> (result: Self)
        ensures result.0 == addr,
    {
        PhysAddr(addr)
    }

    /// Get the raw address value
    pub fn as_usize(self) -> (result: usize)
        ensures result == self.0,
    {
        self.0
    }

    /// Check if address is page-aligned
    pub fn is_page_aligned(self) -> (result: bool)
        ensures result == (self.0 as int % 4096 == 0),
    {
        self.0 % PAGE_SIZE == 0
    }

    /// Align down to page boundary
    pub fn align_down(self) -> (result: Self)
        ensures
            result.0 as int == spec_align_down(self.0 as int),
            result.0 as int % 4096 == 0,
            result.0 <= self.0,
    {
        let mask: usize = !(PAGE_SIZE - 1);
        let r = PhysAddr(self.0 & mask);
        proof {
            lemma_bitand_align_down(self.0);
        }
        r
    }

    /// Align up to page boundary
    pub fn align_up(self) -> (result: Self)
        requires self.0 <= usize::MAX - 4095,
        ensures
            result.0 as int == spec_align_up(self.0 as int),
            result.0 as int % 4096 == 0,
            result.0 >= self.0,
    {
        let mask: usize = !(PAGE_SIZE - 1);
        let r = PhysAddr((self.0 + 4095) & mask);
        proof {
            lemma_bitand_align_up(self.0);
            let a = self.0 as int;
            let s = a + 4095;
            // s - s%4096 >= a
            assert(s % 4096 < 4096) by (nonlinear_arith)
                requires 4096int > 0;
            assert(s - s % 4096 >= a) by (nonlinear_arith)
                requires s == a + 4095, a >= 0int, s % 4096 < 4096int;
            // Connect to spec_align_up
            if a % 4096 == 0 {
                assert(s % 4096 == 4095) by (nonlinear_arith)
                    requires a % 4096int == 0, s == a + 4095;
            } else {
                assert(s - s % 4096 == a - a % 4096 + 4096) by (nonlinear_arith)
                    requires s == a + 4095int, a % 4096int != 0, 4096int > 0;
            }
        }
        r
    }

    /// Convert to page frame number
    pub fn to_page_frame(self) -> (result: PageFrame)
        ensures result.0 as int == self.0 as int / 4096,
    {
        PageFrame(self.0 / PAGE_SIZE)
    }
}

// ============================================================================
// VirtAddr — virtual memory address
// ============================================================================

#[derive(Clone, Copy)]
pub struct VirtAddr(pub usize);

impl VirtAddr {
    /// Create a new virtual address
    pub fn new(addr: usize) -> (result: Self)
        ensures result.0 == addr,
    {
        VirtAddr(addr)
    }

    /// Get the raw address value
    pub fn as_usize(self) -> (result: usize)
        ensures result == self.0,
    {
        self.0
    }

    /// Check if address is page-aligned
    pub fn is_page_aligned(self) -> (result: bool)
        ensures result == (self.0 as int % 4096 == 0),
    {
        self.0 % PAGE_SIZE == 0
    }

    /// Align down to page boundary
    pub fn align_down(self) -> (result: Self)
        ensures
            result.0 as int == spec_align_down(self.0 as int),
            result.0 as int % 4096 == 0,
            result.0 <= self.0,
    {
        let mask: usize = !(PAGE_SIZE - 1);
        let r = VirtAddr(self.0 & mask);
        proof {
            lemma_bitand_align_down(self.0);
        }
        r
    }

    /// Align up to page boundary
    pub fn align_up(self) -> (result: Self)
        requires self.0 <= usize::MAX - 4095,
        ensures
            result.0 as int == spec_align_up(self.0 as int),
            result.0 as int % 4096 == 0,
            result.0 >= self.0,
    {
        let mask: usize = !(PAGE_SIZE - 1);
        let r = VirtAddr((self.0 + 4095) & mask);
        proof {
            lemma_bitand_align_up(self.0);
            let a = self.0 as int;
            let s = a + 4095;
            assert(s % 4096 < 4096) by (nonlinear_arith)
                requires 4096int > 0;
            assert(s - s % 4096 >= a) by (nonlinear_arith)
                requires s == a + 4095, a >= 0int, s % 4096 < 4096int;
            if a % 4096 == 0 {
                assert(s % 4096 == 4095) by (nonlinear_arith)
                    requires a % 4096int == 0, s == a + 4095;
            } else {
                assert(s - s % 4096 == a - a % 4096 + 4096) by (nonlinear_arith)
                    requires s == a + 4095int, a % 4096int != 0, 4096int > 0;
            }
        }
        r
    }
}

// ============================================================================
// PageFrame — physical page frame number
// ============================================================================

#[derive(Clone, Copy)]
pub struct PageFrame(pub usize);

impl PageFrame {
    /// Create a new page frame
    pub fn new(frame_number: usize) -> (result: Self)
        ensures result.0 == frame_number,
    {
        PageFrame(frame_number)
    }

    /// Get the frame number
    pub fn as_usize(self) -> (result: usize)
        ensures result == self.0,
    {
        self.0
    }

    /// Convert to physical address
    pub fn to_phys_addr(self) -> (result: PhysAddr)
        requires self.0 as int * 4096 <= usize::MAX,
        ensures result.0 as int == self.0 as int * 4096,
    {
        PhysAddr(self.0 * PAGE_SIZE)
    }
}

// ============================================================================
// Round-trip proofs for PhysAddr <-> PageFrame
// ============================================================================

proof fn phys_to_frame_roundtrip(addr: int)
    requires
        addr >= 0,
        addr % 4096 == 0,
        addr <= usize::MAX,
    ensures
        (addr / 4096) * 4096 == addr,
{
    assert(addr / 4096 * 4096 == addr) by (nonlinear_arith)
        requires addr % 4096int == 0, 4096int > 0;
}

proof fn frame_to_phys_roundtrip(frame: int)
    requires frame >= 0, frame * 4096 <= usize::MAX,
    ensures
        (frame * 4096) / 4096 == frame,
        (frame * 4096) % 4096 == 0,
{
    assert(frame * 4096 / 4096 == frame) by (nonlinear_arith)
        requires 4096int > 0, frame >= 0int;
    assert(frame * 4096 % 4096 == 0) by (nonlinear_arith)
        requires 4096int > 0, frame >= 0int;
}

proof fn align_down_is_page_aligned(addr: int)
    requires addr >= 0,
    ensures spec_align_down(addr) % 4096 == 0,
{
    assert((addr - addr % 4096) % 4096 == 0) by (nonlinear_arith)
        requires 4096int > 0, addr >= 0int;
}

proof fn align_up_ge_original(addr: int)
    requires addr >= 0, addr + 4095 <= usize::MAX,
    ensures spec_align_up(addr) >= addr,
{
    if addr % 4096 == 0 {
    } else {
        assert(addr - addr % 4096 + 4096 >= addr) by (nonlinear_arith)
            requires addr % 4096int != 0, 4096int > 0;
    }
}

proof fn already_aligned_idempotent(addr: int)
    requires
        addr >= 0,
        addr % 4096 == 0,
        addr + 4095 <= usize::MAX,
    ensures
        spec_align_down(addr) == addr,
        spec_align_up(addr) == addr,
{
}

// ============================================================================
// Permissions — bitfield permission type
// ============================================================================

#[derive(Clone, Copy)]
pub struct Permissions {
    pub bits: u8,
}

impl Permissions {
    /// Create permissions from raw bits (masked to 3 bits)
    pub fn from_bits(bits: u8) -> (result: Self)
        ensures result.bits == (bits & 0x7u8),
    {
        Permissions { bits: bits & 0x7u8 }
    }

    /// Get raw bits
    pub fn bits(self) -> (result: u8)
        ensures result == self.bits,
    {
        self.bits
    }

    /// Check if readable (bit 0)
    pub fn is_readable(self) -> (result: bool)
        ensures result == ((self.bits & 1u8) != 0u8),
    {
        (self.bits & 1u8) != 0u8
    }

    /// Check if writable (bit 1)
    pub fn is_writable(self) -> (result: bool)
        ensures result == ((self.bits & 2u8) != 0u8),
    {
        (self.bits & 2u8) != 0u8
    }

    /// Check if executable (bit 2)
    pub fn is_executable(self) -> (result: bool)
        ensures result == ((self.bits & 4u8) != 0u8),
    {
        (self.bits & 4u8) != 0u8
    }

    /// Check if self is a subset of other
    pub fn is_subset_of(self, other: Permissions) -> (result: bool)
        ensures result == ((self.bits & other.bits) == self.bits),
    {
        (self.bits & other.bits) == self.bits
    }
}

// ============================================================================
// Permissions proofs
// ============================================================================

/// from_bits round-trip: from_bits(p.bits) == p when bits <= 7
proof fn perm_roundtrip(bits: u8)
    requires bits <= 7u8,
    ensures (bits & 0x7u8) == bits,
{
    assert(bits & 0x7u8 == bits) by (bit_vector)
        requires bits <= 7u8;
}

/// from_bits always produces valid 3-bit value
proof fn perm_from_bits_bounded(bits: u8)
    ensures (bits & 0x7u8) <= 7u8,
{
    assert(bits & 0x7u8 <= 7u8) by (bit_vector);
}

/// Subset is reflexive
proof fn perm_subset_reflexive(p: Permissions)
    ensures (p.bits & p.bits) == p.bits,
{
    assert(p.bits & p.bits == p.bits) by (bit_vector);
}

/// Zero is subset of everything
proof fn perm_zero_subset(p: Permissions)
    ensures (0u8 & p.bits) == 0u8,
{
    assert(0u8 & p.bits == 0u8) by (bit_vector);
}

/// Everything is subset of 0x7
proof fn perm_subset_of_all(p: Permissions)
    requires p.bits <= 7u8,
    ensures (p.bits & 7u8) == p.bits,
{
    let b = p.bits;
    assert(b & 7u8 == b) by (bit_vector)
        requires b <= 7u8;
}

/// Subset is transitive
proof fn perm_subset_transitive(a: Permissions, b: Permissions, c: Permissions)
    requires
        (a.bits & b.bits) == a.bits,
        (b.bits & c.bits) == b.bits,
    ensures
        (a.bits & c.bits) == a.bits,
{
    let ab = a.bits;
    let bb = b.bits;
    let cb = c.bits;
    assert(ab & cb == ab) by (bit_vector)
        requires (ab & bb) == ab, (bb & cb) == bb;
}

// ============================================================================
// MemoryRegion — contiguous region of physical memory
// ============================================================================

#[derive(Clone, Copy)]
pub struct MemoryRegion {
    pub base: PhysAddr,
    pub size: usize,
    pub perms: Permissions,
}

impl MemoryRegion {
    /// Create a new memory region
    pub fn new(base: PhysAddr, size: usize, perms: Permissions) -> (result: Self)
        ensures
            result.base.0 == base.0,
            result.size == size,
            result.perms.bits == perms.bits,
    {
        MemoryRegion { base, size, perms }
    }

    /// Get the end address (exclusive)
    pub fn end(&self) -> (result: PhysAddr)
        requires self.base.0 as int + self.size <= usize::MAX,
        ensures result.0 == self.base.0 + self.size,
    {
        PhysAddr(self.base.0 + self.size)
    }

    /// Check if an address is within this region
    pub fn contains(&self, addr: PhysAddr) -> (result: bool)
        requires self.base.0 as int + self.size <= usize::MAX,
        ensures result == (addr.0 >= self.base.0 && addr.0 < self.base.0 + self.size),
    {
        addr.0 >= self.base.0 && addr.0 < self.base.0 + self.size
    }

    /// Check if this region overlaps with another
    pub fn overlaps(&self, other: &MemoryRegion) -> (result: bool)
        requires
            self.base.0 as int + self.size <= usize::MAX,
            other.base.0 as int + other.size <= usize::MAX,
        ensures
            result == (self.base.0 < other.base.0 + other.size
                    && other.base.0 < self.base.0 + self.size),
    {
        self.base.0 < other.base.0 + other.size
            && other.base.0 < self.base.0 + self.size
    }
}

// ============================================================================
// MemoryRegion proofs
// ============================================================================

/// Overlap is symmetric
proof fn overlap_symmetric(a: MemoryRegion, b: MemoryRegion)
    requires
        a.base.0 as int + a.size <= usize::MAX,
        b.base.0 as int + b.size <= usize::MAX,
    ensures
        (a.base.0 < b.base.0 + b.size && b.base.0 < a.base.0 + a.size)
        == (b.base.0 < a.base.0 + a.size && a.base.0 < b.base.0 + b.size),
{
}

/// A non-empty region overlaps with itself
proof fn overlap_self(r: MemoryRegion)
    requires
        r.size > 0,
        r.base.0 as int + r.size <= usize::MAX,
    ensures
        r.base.0 < r.base.0 + r.size && r.base.0 < r.base.0 + r.size,
{
}

/// Non-overlapping regions: if end1 <= start2, no overlap
proof fn no_overlap_disjoint(a: MemoryRegion, b: MemoryRegion)
    requires
        a.base.0 as int + a.size <= usize::MAX,
        b.base.0 as int + b.size <= usize::MAX,
        a.base.0 + a.size <= b.base.0,
    ensures
        !(a.base.0 < b.base.0 + b.size && b.base.0 < a.base.0 + a.size),
{
}

/// If region contains addr, addr is between base and end
proof fn contains_in_range(r: MemoryRegion, addr: PhysAddr)
    requires
        r.base.0 as int + r.size <= usize::MAX,
        addr.0 >= r.base.0,
        addr.0 < r.base.0 + r.size,
    ensures
        addr.0 >= r.base.0 && addr.0 < r.base.0 + r.size,
{
}

fn main() {}

} // verus!

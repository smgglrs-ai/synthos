//! Interrupt handling types and verification
//!
//! Defines PIC offset constants, interrupt vector indexes, and timer regularity
//! checking. Verified inline with Verus (deductive, unbounded) and Kani (bounded
//! model checking).

#[allow(unused_imports)]
use builtin::*;
#[allow(unused_imports)]
use builtin_macros::*;
#[allow(unused_imports)]
use vstd::prelude::*;


#[allow(dead_code)]
#[cfg(not(kani))]
mod consts {
    /// Primary PIC offset (x86-64 standard remapping, above CPU exceptions)
    pub const PIC_1_OFFSET: u8 = 32;
    /// Secondary PIC offset (8 vectors above primary)
    pub const PIC_2_OFFSET: u8 = PIC_1_OFFSET + 8;
}


#[allow(dead_code)]
#[cfg(kani)]
mod consts {
    pub const PIC_1_OFFSET: u8 = 32;
    pub const PIC_2_OFFSET: u8 = 40;
}

#[allow(unused_imports)]
use consts::*;

verus! {

// Constants for Verus verification — same values, shadowing the cfg-gated
// consts outside. During Verus verification, these are the authoritative values.
pub const PIC_1_OFFSET: u8 = 32;
pub const PIC_2_OFFSET: u8 = 40; // 32 + 8

/// Minimum valid IRQ vector (above CPU exception range 0-31)
pub const MIN_IRQ_VECTOR: u8 = 32;

/// Maximum valid vector in 8-bit space
pub const MAX_VECTOR: u16 = 255;

/// Number of vectors per PIC chip
pub const VECTORS_PER_PIC: u8 = 8;

// ============================================================================
// Specifications
// ============================================================================

/// A vector value is valid if it fits in the 8-bit IDT range
pub open spec fn valid_vector(v: u8) -> bool {
    v >= MIN_IRQ_VECTOR
}

/// Two PIC offsets are non-overlapping if separated by at least VECTORS_PER_PIC
pub open spec fn pics_non_overlapping(offset1: u8, offset2: u8) -> bool {
    offset2 >= offset1 + VECTORS_PER_PIC
}

/// A set of vectors (represented as a slice spec) has no duplicates
/// if every pair of distinct indices maps to distinct values
pub open spec fn all_vectors_distinct(vectors: Seq<u8>) -> bool {
    forall|i: int, j: int|
        0 <= i < j < vectors.len() ==> vectors[i] != vectors[j]
}

/// Check whether a single interval delta is within tolerance of expected
pub open spec fn interval_within_tolerance(actual: int, expected: int, tolerance: int) -> bool {
    if actual >= expected {
        actual - expected <= tolerance
    } else {
        expected - actual <= tolerance
    }
}

/// Timer intervals are regular within a tolerance if every consecutive
/// pair differs from the expected interval by at most `tolerance`
pub open spec fn intervals_regular(intervals: Seq<u64>, expected: int, tolerance: int) -> bool {
    forall|i: int|
        0 <= i < intervals.len() - 1 ==>
        interval_within_tolerance(
            (#[trigger] intervals[i + 1]) - intervals[i],
            expected,
            tolerance,
        )
}

// ============================================================================
// Proofs
// ============================================================================

/// The configured PIC offsets are valid IRQ vectors (above exception range)
proof fn lemma_pic_offsets_valid()
    ensures
        valid_vector(PIC_1_OFFSET),
        valid_vector(PIC_2_OFFSET),
{
}

/// The two PIC ranges do not overlap
proof fn lemma_pics_non_overlapping()
    ensures pics_non_overlapping(PIC_1_OFFSET, PIC_2_OFFSET),
{
}

/// Timer vector is in the primary PIC range
proof fn lemma_timer_in_pic1_range()
    ensures
        PIC_1_OFFSET <= PIC_1_OFFSET,
        (PIC_1_OFFSET as u16) < (PIC_1_OFFSET as u16) + (VECTORS_PER_PIC as u16),
{
}

/// Keyboard vector is in the primary PIC range
proof fn lemma_keyboard_in_pic1_range()
    ensures
        PIC_1_OFFSET <= PIC_1_OFFSET + 1,
        (PIC_1_OFFSET as u16 + 1) < (PIC_1_OFFSET as u16) + (VECTORS_PER_PIC as u16),
{
}

/// Timer and keyboard vectors are distinct
proof fn lemma_timer_keyboard_distinct()
    ensures PIC_1_OFFSET != PIC_1_OFFSET + 1,
{
    assert(PIC_1_OFFSET != PIC_1_OFFSET + 1) by (bit_vector);
}

// ============================================================================
// Types
// ============================================================================

/// Interrupt vector index — wraps a u8 with validity invariant
#[derive(Clone, Copy)]
pub struct InterruptVector {
    pub vector: u8,
}

impl InterruptVector {
    /// Create a new interrupt vector, requiring it to be a valid IRQ vector
    pub fn new(v: u8) -> (result: Self)
        requires valid_vector(v),
        ensures result.vector == v,
    {
        InterruptVector { vector: v }
    }

    /// Get the vector as u8
    pub fn as_u8(self) -> (r: u8)
        ensures r == self.vector,
    {
        self.vector
    }

    /// Get the vector as usize (for IDT indexing)
    pub fn as_usize(self) -> (r: usize)
        ensures r == self.vector as usize,
    {
        self.vector as usize
    }

    /// Create the timer interrupt vector
    pub fn timer() -> (r: Self)
        ensures r.vector == PIC_1_OFFSET, valid_vector(r.vector),
    {
        InterruptVector { vector: PIC_1_OFFSET }
    }

    /// Create the keyboard interrupt vector
    pub fn keyboard() -> (r: Self)
        ensures r.vector == PIC_1_OFFSET + 1, valid_vector(r.vector),
    {
        InterruptVector { vector: PIC_1_OFFSET + 1 }
    }
}

/// PIC configuration — stores the two PIC offsets
#[derive(Clone, Copy)]
pub struct PicConfig {
    pub primary_offset: u8,
    pub secondary_offset: u8,
}

/// Well-formedness for PIC configuration
pub open spec fn pic_well_formed(config: &PicConfig) -> bool {
    &&& valid_vector(config.primary_offset)
    &&& valid_vector(config.secondary_offset)
    &&& pics_non_overlapping(config.primary_offset, config.secondary_offset)
}

impl PicConfig {
    /// Create the standard x86-64 PIC configuration
    pub fn standard() -> (config: Self)
        ensures
            pic_well_formed(&config),
            config.primary_offset == PIC_1_OFFSET,
            config.secondary_offset == PIC_2_OFFSET,
    {
        PicConfig {
            primary_offset: PIC_1_OFFSET,
            secondary_offset: PIC_2_OFFSET,
        }
    }

    /// Check whether a vector belongs to the primary PIC
    pub fn is_primary(&self, vector: u8) -> (result: bool)
        requires pic_well_formed(self),
        ensures result == (self.primary_offset <= vector && (vector as u16) < (self.primary_offset as u16) + (VECTORS_PER_PIC as u16)),
    {
        vector >= self.primary_offset && (vector as u16) < (self.primary_offset as u16) + (VECTORS_PER_PIC as u16)
    }

    /// Check whether a vector belongs to the secondary PIC
    pub fn is_secondary(&self, vector: u8) -> (result: bool)
        requires pic_well_formed(self),
        ensures result == (self.secondary_offset <= vector && (vector as u16) < (self.secondary_offset as u16) + (VECTORS_PER_PIC as u16)),
    {
        vector >= self.secondary_offset && (vector as u16) < (self.secondary_offset as u16) + (VECTORS_PER_PIC as u16)
    }

    /// Get the IRQ number (0-15) for a vector, if it belongs to either PIC
    pub fn vector_to_irq(&self, vector: u8) -> (result: Option<u8>)
        requires pic_well_formed(self),
        ensures
            result.is_some() ==> result.unwrap() < 16,
            result.is_some() ==> (
                (self.primary_offset <= vector && (vector as u16) < (self.primary_offset as u16) + (VECTORS_PER_PIC as u16))
                || (self.secondary_offset <= vector && (vector as u16) < (self.secondary_offset as u16) + (VECTORS_PER_PIC as u16))
            ),
    {
        let v16 = vector as u16;
        let p16 = self.primary_offset as u16;
        let s16 = self.secondary_offset as u16;
        let span = VECTORS_PER_PIC as u16;
        if vector >= self.primary_offset && v16 < p16 + span {
            Some((vector - self.primary_offset) as u8)
        } else if vector >= self.secondary_offset && v16 < s16 + span {
            Some((vector - self.secondary_offset + VECTORS_PER_PIC) as u8)
        } else {
            None
        }
    }
}

// ============================================================================
// Timer regularity — verified implementation
// ============================================================================

/// Check whether timer intervals are regular within 10% tolerance.
/// Returns true for sequences with fewer than 2 timestamps.
pub fn verify_timer_regularity(intervals: &[u64]) -> (result: bool)
    ensures
        intervals@.len() < 2 ==> result == true,
{
    if intervals.len() < 2 {
        return true;
    }

    // Guard against underflow: timestamps must be monotonic
    if intervals[1] <= intervals[0] {
        return false;
    }

    let expected_interval: u64 = intervals[1] - intervals[0];
    let tolerance: u64 = expected_interval / 10; // 10% tolerance

    let mut i: usize = 1;
    while i < intervals.len()
        invariant
            1 <= i <= intervals.len(),
        decreases intervals.len() - i,
    {
        if intervals[i] <= intervals[i - 1] {
            return false;
        }
        let actual_interval: u64 = intervals[i] - intervals[i - 1];
        // Check |actual - expected| <= tolerance without signed arithmetic
        if actual_interval >= expected_interval {
            if actual_interval - expected_interval > tolerance {
                return false;
            }
        } else {
            if expected_interval - actual_interval > tolerance {
                return false;
            }
        }
        i = i + 1;
    }

    true
}

} // verus!

// ============================================================================
// Legacy API — kept outside verus!{} for backward compatibility with
// existing kernel code that uses the InterruptIndex enum
// ============================================================================

/// Interrupt vector indexes for hardware interrupts
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum InterruptIndex {
    Timer = 32,      // PIC_1_OFFSET
    Keyboard = 33,   // PIC_1_OFFSET + 1
}

impl InterruptIndex {
    /// Convert interrupt index to u8
    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    /// Convert interrupt index to usize
    pub const fn as_usize(self) -> usize {
        self.as_u8() as usize
    }
}

// ============================================================================
// KANI VERIFICATION HARNESSES
// ============================================================================


#[allow(dead_code)]
#[cfg(kani)]
mod verification {
    use super::*;

    /// Verify: Interrupt vector assignments are unique and in valid range
    #[kani::proof]
    fn verify_interrupt_vectors_unique() {
        let timer = InterruptIndex::Timer.as_u8();
        let keyboard = InterruptIndex::Keyboard.as_u8();

        // Prove: All interrupt vectors are distinct
        assert_ne!(timer, keyboard);

        // Prove: All vectors are in valid range (32-255 for IRQs)
        assert!(timer >= 32);
        assert!(keyboard >= 32);

        // Prove: PIC offsets don't overlap with CPU exceptions (0-31)
        assert!(PIC_1_OFFSET >= 32);
        assert!(PIC_2_OFFSET >= 32);
        assert!(PIC_2_OFFSET == PIC_1_OFFSET + 8);
    }

    /// Verify: InterruptIndex enum conversions are bijective
    #[kani::proof]
    fn verify_interrupt_index_conversions() {
        let timer = InterruptIndex::Timer;
        let keyboard = InterruptIndex::Keyboard;

        // Prove: as_u8 and as_usize are consistent
        assert_eq!(timer.as_usize(), timer.as_u8() as usize);
        assert_eq!(keyboard.as_usize(), keyboard.as_u8() as usize);

        // Prove: Conversions preserve values
        assert_eq!(timer.as_u8(), PIC_1_OFFSET);
        assert_eq!(keyboard.as_u8(), PIC_1_OFFSET + 1);
    }

    /// Verify: PIC offset configuration is correct for x86-64
    #[kani::proof]
    fn verify_pic_offsets() {
        // x86-64 requires IRQ remapping to avoid conflicts with CPU exceptions (0-31)
        // PIC_1 handles IRQs 0-7, PIC_2 handles IRQs 8-15

        // Prove: Primary PIC offset avoids reserved exception vectors
        assert!(PIC_1_OFFSET >= 32);

        // Prove: Secondary PIC offset is 8 above primary (standard configuration)
        assert_eq!(PIC_2_OFFSET, PIC_1_OFFSET + 8);

        // Note: Both PICs fit in 8-bit interrupt vector space by definition (u8 range is 0-255)
    }

    /// Verify: Hex printing doesn't cause out-of-bounds access
    #[kani::proof]
    // Runaway-audit annotation (2026-12-23): the nibble loop below
    // iterates 16 times — above the sweep's --default-unwind 10.
    // Mirror of the catalyst-side verify_print_hex_* annotations
    // (2adf786): under 0.67 the loop silently truncated at 10, so
    // only 10/16 nibbles were ever checked — the vacuity class.
    // 16 iterations + 1 = 17.
    #[kani::unwind(17)]
    fn verify_print_hex_safety() {
        let value: u64 = kani::any();

        // Simulate hex printing logic (as used in page fault handler)
        for i in (0..16).rev() {
            let nibble = ((value >> (i * 4)) & 0xf) as u8;

            // Prove: Nibble is always in range 0-15
            assert!(nibble <= 15);

            // Prove: Character conversion is safe
            let ch = if nibble < 10 {
                b'0' + nibble
            } else {
                b'a' + (nibble - 10)
            };

            // Prove: Result is valid ASCII hex
            assert!(ch >= b'0' && ch <= b'f');
            assert!((ch >= b'0' && ch <= b'9') || (ch >= b'a' && ch <= b'f'));
        }
    }

    /// Verify: Timer regularity checking is sound
    #[kani::proof]
    #[kani::unwind(4)]
    fn verify_timer_regularity_checker() {
        // Create bounded array of timestamps
        let t1: u64 = kani::any();
        let t2: u64 = kani::any();
        let t3: u64 = kani::any();

        // Assume monotonic increasing timestamps
        kani::assume(t1 < t2);
        kani::assume(t2 < t3);
        kani::assume(t3 - t1 < 1000); // Bound for verification

        let intervals = [t1, t2, t3];

        // If intervals are regular, verification should pass
        if t2 - t1 == t3 - t2 {
            assert!(verify_timer_regularity(&intervals));
        }

        // Empty or single-element arrays should always pass
        assert!(verify_timer_regularity(&[]));
        assert!(verify_timer_regularity(&[t1]));
    }
}

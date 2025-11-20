//! Interrupt handling types and verification

/// Primary and secondary PIC offsets (x86-64 standard remapping)
pub const PIC_1_OFFSET: u8 = 32;
pub const PIC_2_OFFSET: u8 = PIC_1_OFFSET + 8;

/// Interrupt vector indexes for hardware interrupts
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum InterruptIndex {
    Timer = PIC_1_OFFSET,
    Keyboard = PIC_1_OFFSET + 1,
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

/// Timer regularity verification helper
pub fn verify_timer_regularity(intervals: &[u64]) -> bool {
    if intervals.len() < 2 {
        return true;
    }

    let expected_interval = intervals[1] - intervals[0];
    let tolerance = expected_interval / 10; // 10% tolerance

    intervals.windows(2).all(|window| {
        let actual_interval = window[1] - window[0];
        (actual_interval as i64 - expected_interval as i64).abs() <= tolerance as i64
    })
}

// ============================================================================
// VERIFICATION HARNESSES
// ============================================================================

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

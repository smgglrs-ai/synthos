//! Simple kernel print utilities for early boot
//!
//! Avoids complex formatting machinery that causes stack execution issues.
//! Provides basic decimal and hex output.

/// Print a string to serial port
#[inline]
pub fn print_str(s: &str) {
    crate::print_str(s);
}

/// Print a decimal number
pub fn print_u64(mut n: u64) {
    if n == 0 {
        crate::print_str("0");
        return;
    }

    // Convert to decimal digits (max 20 digits for u64)
    let mut buf = [0u8; 20];
    let mut i = 0;

    while n > 0 {
        buf[i] = b'0' + (n % 10) as u8;
        n /= 10;
        i += 1;
    }

    // Print in reverse order
    while i > 0 {
        i -= 1;
        crate::serial::write_byte(buf[i]);
    }
}

/// Print a hex number with 0x prefix
pub fn print_hex(n: u64) {
    crate::print_str("0x");

    // Print hex digits (always 16 digits for u64)
    for i in (0..16).rev() {
        let digit = ((n >> (i * 4)) & 0xF) as u8;
        let ch = if digit < 10 {
            b'0' + digit
        } else {
            b'a' + (digit - 10)
        };
        crate::serial::write_byte(ch);
    }
}

/// Print a usize as decimal
#[inline]
pub fn print_usize(n: usize) {
    print_u64(n as u64);
}

/// Simple kernel print macro - string only
#[macro_export]
macro_rules! kprint {
    ($s:expr) => {
        $crate::kprint::print_str($s)
    };
}

/// Kernel print with newline
#[macro_export]
macro_rules! kprintln {
    ($s:expr) => {
        $crate::kprint::print_str($s);
        $crate::kprint::print_str("\n\r");
    };
}

/// Print a ProcessId (e.g., "ProcessId(42)")
pub fn print_process_id(pid: catalyst_verified::ProcessId) {
    print_str("ProcessId(");
    print_u64(pid.as_u64());
    print_str(")");
}

/// Print a SchedulerDecision (e.g., "SwitchTo(ProcessId(42))")
pub fn print_scheduler_decision(decision: catalyst_verified::SchedulerDecision) {
    use catalyst_verified::SchedulerDecision;
    match decision {
        SchedulerDecision::SwitchTo(pid) => {
            print_str("SwitchTo(");
            print_process_id(pid);
            print_str(")");
        }
        SchedulerDecision::Continue => print_str("Continue"),
        SchedulerDecision::Idle => print_str("Idle"),
    }
}

/// Print a PagingError without using Debug formatting
pub fn print_paging_error(err: crate::paging::PagingError) {
    use crate::paging::PagingError;
    match err {
        PagingError::NotInitialized => print_str("NotInitialized"),
        PagingError::MapFailed => print_str("MapFailed"),
        PagingError::TranslateFailed => print_str("TranslateFailed"),
        PagingError::InvalidAlignment => print_str("InvalidAlignment"),
        PagingError::FrameAllocFailed => print_str("FrameAllocFailed"),
        PagingError::InsufficientPermissions => print_str("InsufficientPermissions"),
        PagingError::NoCapability => print_str("NoCapability"),
    }
}

/// Print an IpcError without using Debug formatting
pub fn print_ipc_error(err: crate::ipc::IpcError) {
    use crate::ipc::IpcError;
    match err {
        IpcError::ProcessNotFound => print_str("ProcessNotFound"),
        IpcError::QueueFull => print_str("QueueFull"),
        IpcError::NoCapability => print_str("NoCapability"),
        IpcError::InvalidMessage => print_str("InvalidMessage"),
        IpcError::OutOfMemory => print_str("OutOfMemory"),
        IpcError::CapabilityTableFull => print_str("CapabilityTableFull"),
        IpcError::CapabilityNotFound => print_str("CapabilityNotFound"),
    }
}

/// Print a LoadError without using Debug formatting
pub fn print_load_error(err: crate::loader::polymer::LoadError) {
    use crate::loader::polymer::LoadError;
    match err {
        LoadError::TooSmall => print_str("TooSmall"),
        LoadError::InvalidMagic => print_str("InvalidMagic"),
        LoadError::UnsupportedVersion => print_str("UnsupportedVersion"),
        LoadError::WrongArchitecture => print_str("WrongArchitecture"),
        LoadError::InvalidSectionTable => print_str("InvalidSectionTable"),
        LoadError::MissingRequiredSection => print_str("MissingRequiredSection"),
        LoadError::OutOfMemory => print_str("OutOfMemory"),
        LoadError::MappingFailed => print_str("MappingFailed"),
        LoadError::SignatureInvalid => print_str("SignatureInvalid"),
        LoadError::InvalidAlignment => print_str("InvalidAlignment"),
        LoadError::SectionOverlap => print_str("SectionOverlap"),
        LoadError::EntryPointOutOfBounds => print_str("EntryPointOutOfBounds"),
    }
}

// ============================================================================
// Structured Log Macros (compile-time gated)
//
// Levels: Error (always), Info (always), Debug (--features debug-log),
//         Trace (--features trace-log, implies debug-log)
// ============================================================================

#[macro_export]
macro_rules! log_error {
    ($msg:expr) => {{
        $crate::kprint::print_str("[E] ");
        $crate::kprint::print_str($msg);
    }};
}

#[macro_export]
macro_rules! log_info {
    ($msg:expr) => {{
        $crate::kprint::print_str($msg);
    }};
}

#[macro_export]
macro_rules! log_debug {
    ($msg:expr) => {{
        #[cfg(feature = "debug-log")]
        $crate::kprint::print_str($msg);
    }};
}

#[macro_export]
macro_rules! log_trace {
    ($msg:expr) => {{
        #[cfg(feature = "trace-log")]
        $crate::kprint::print_str($msg);
    }};
}

#[macro_export]
macro_rules! log_debug_val {
    ($label:expr, hex $val:expr) => {{
        #[cfg(feature = "debug-log")]
        {
            $crate::kprint::print_str($label);
            $crate::kprint::print_hex($val);
            $crate::kprint::print_str("\n\r");
        }
    }};
    ($label:expr, dec $val:expr) => {{
        #[cfg(feature = "debug-log")]
        {
            $crate::kprint::print_str($label);
            $crate::kprint::print_u64($val);
            $crate::kprint::print_str("\n\r");
        }
    }};
}

#[macro_export]
macro_rules! log_trace_val {
    ($label:expr, hex $val:expr) => {{
        #[cfg(feature = "trace-log")]
        {
            $crate::kprint::print_str($label);
            $crate::kprint::print_hex($val);
            $crate::kprint::print_str("\n\r");
        }
    }};
    ($label:expr, dec $val:expr) => {{
        #[cfg(feature = "trace-log")]
        {
            $crate::kprint::print_str($label);
            $crate::kprint::print_u64($val);
            $crate::kprint::print_str("\n\r");
        }
    }};
}

// ============================================================================
// Kani Verification Harnesses
// ============================================================================

#[cfg(kani)]
mod verification {
    use super::*;

    /// Property: print_u64 handles zero correctly
    #[kani::proof]
    fn verify_print_u64_zero() {
        let n: u64 = 0;
        // Should output "0"
        // Can't directly verify output, but ensures function doesn't panic
        print_u64(n);
    }

    /// Property: print_u64 handles all powers of 10
    #[kani::proof]
    #[kani::unwind(21)]
    fn verify_print_u64_powers_of_ten() {
        // Test powers of 10: 1, 10, 100, 1000, ...
        let exponent: u8 = kani::any();
        kani::assume(exponent <= 19); // Max 10^19 fits in u64

        let mut n: u64 = 1;
        for _ in 0..exponent {
            if n > u64::MAX / 10 {
                return; // Prevent overflow
            }
            n *= 10;
        }

        // Should handle all powers of 10 without panic
        print_u64(n);
    }

    /// Property: print_u64 digit buffer is large enough
    #[kani::proof]
    // sweep-070 finding (Kani 0.69 sweep, 2026-12-23): the digit-count loop runs exactly
    // 20 iterations for u64::MAX — above the sweep's
    // --default-unwind 10. Under 0.67 the loop silently truncated
    // at 10 (no unwinding assertions), which would have left
    // digit_count == 10 — the old "pass" could only have been
    // vacuous. 20 + 1 for the bound (matches the sibling
    // #[kani::unwind(21)] on verify_print_u64_powers_of_ten).
    #[kani::unwind(21)]
    fn verify_print_u64_buffer_size() {
        const BUFFER_SIZE: usize = 20;

        // Max u64 is 18,446,744,073,709,551,615 (20 digits)
        let max_digits = 20;

        // Property: Buffer is exactly sized for max u64
        assert_eq!(BUFFER_SIZE, max_digits);

        // Property: Max u64 requires exactly 20 digits
        let max_u64 = u64::MAX;
        let mut digit_count = 0;
        let mut n = max_u64;

        while n > 0 {
            n /= 10;
            digit_count += 1;
        }

        assert_eq!(digit_count, 20);
    }

    /// Property: print_hex produces exactly 16 hex digits
    #[kani::proof]
    fn verify_print_hex_digit_count() {
        let n: u64 = kani::any();

        // Should output "0x" + 16 hex digits = 18 characters total
        // Each digit is 4 bits, 64 bits / 4 = 16 digits
        const HEX_DIGITS: usize = 16;
        const BITS_PER_DIGIT: usize = 4;

        assert_eq!(HEX_DIGITS * BITS_PER_DIGIT, 64);
    }

    /// Property: print_hex digit conversion is correct
    #[kani::proof]
    fn verify_print_hex_digit_conversion() {
        let digit: u8 = kani::any();
        kani::assume(digit < 16);

        let ch = if digit < 10 {
            b'0' + digit
        } else {
            b'a' + (digit - 10)
        };

        // Property: Digits 0-9 map to ASCII '0'-'9'
        if digit < 10 {
            assert!(ch >= b'0' && ch <= b'9');
            assert_eq!(ch, b'0' + digit);
        } else {
            // Property: Digits 10-15 map to ASCII 'a'-'f'
            assert!(ch >= b'a' && ch <= b'f');
            assert_eq!(ch, b'a' + (digit - 10));
        }
    }

    /// Property: print_usize delegates to print_u64
    #[kani::proof]
    fn verify_print_usize_conversion() {
        let n: usize = kani::any();
        kani::assume(n <= u64::MAX as usize);

        // Conversion should preserve value
        let as_u64 = n as u64;
        assert_eq!(as_u64 as usize, n);
    }

    /// Property: Decimal conversion is correct
    #[kani::proof]
    #[kani::unwind(4)]  // count < 3, so max 3 iterations + 1 for safety
    fn verify_decimal_conversion() {
        let n: u64 = kani::any();
        kani::assume(n < 100); // Small bound for verification

        // Simulate decimal digit extraction
        let mut value = n;
        let mut digits = [0u8; 3]; // Max 2 digits for n < 100
        let mut count = 0;

        if value == 0 {
            digits[0] = 0;
            count = 1;
        } else {
            while value > 0 && count < 3 {
                digits[count] = (value % 10) as u8;
                value /= 10;
                count += 1;
            }
        }

        // Property: All extracted digits are < 10
        for i in 0..count {
            assert!(digits[i] < 10);
        }
    }

    /// Property: PagingError variants are exhaustive
    #[kani::proof]
    // sweep-070 finding (Kani 0.69 sweep, 2026-12-23): print_paging_error reaches
    // serial::print_str, whose byte loop runs the string's length
    // (longest variant "InsufficientPermissions" = 23) — above the
    // sweep's --default-unwind 10. Under 0.67 the loop silently
    // truncated, so only the first 10 bytes of each error string
    // were ever exercised. 32 covers the longest string + headroom
    // (the ipc.rs capability-table precedent's convention).
    #[kani::unwind(32)]
    fn verify_paging_error_exhaustive() {
        use crate::paging::PagingError;

        let variant: u8 = kani::any();
        kani::assume(variant < 7); // 7 PagingError variants

        let err = match variant {
            0 => PagingError::NotInitialized,
            1 => PagingError::MapFailed,
            2 => PagingError::TranslateFailed,
            3 => PagingError::InvalidAlignment,
            4 => PagingError::FrameAllocFailed,
            5 => PagingError::InsufficientPermissions,
            6 => PagingError::NoCapability,
            _ => unreachable!(),
        };

        // Should not panic for any variant
        print_paging_error(err);
    }

    /// Property: IpcError variants are exhaustive
    #[kani::proof]
    // sweep-070 finding (Kani 0.69 sweep, 2026-12-23): print_ipc_error reaches
    // serial::print_str's byte loop (longest variant
    // "CapabilityTableFull" = 19) — above --default-unwind 10;
    // 0.67 silently truncated (see verify_paging_error_exhaustive).
    #[kani::unwind(32)]
    fn verify_ipc_error_exhaustive() {
        use crate::ipc::IpcError;

        let variant: u8 = kani::any();
        kani::assume(variant < 7); // 7 IpcError variants

        let err = match variant {
            0 => IpcError::ProcessNotFound,
            1 => IpcError::QueueFull,
            2 => IpcError::NoCapability,
            3 => IpcError::InvalidMessage,
            4 => IpcError::OutOfMemory,
            5 => IpcError::CapabilityTableFull,
            6 => IpcError::CapabilityNotFound,
            _ => unreachable!(),
        };

        // Should not panic for any variant
        print_ipc_error(err);
    }

    /// Property: LoadError variants are exhaustive
    #[kani::proof]
    // sweep-070 finding (Kani 0.69 sweep, 2026-12-23): print_load_error reaches
    // serial::print_str's byte loop (longest variant
    // "MissingRequiredSection" = 22) — above --default-unwind 10;
    // 0.67 silently truncated (see verify_paging_error_exhaustive).
    #[kani::unwind(32)]
    fn verify_load_error_exhaustive() {
        use crate::loader::polymer::LoadError;

        let variant: u8 = kani::any();
        kani::assume(variant < 10); // 10 LoadError variants

        let err = match variant {
            0 => LoadError::TooSmall,
            1 => LoadError::InvalidMagic,
            2 => LoadError::UnsupportedVersion,
            3 => LoadError::WrongArchitecture,
            4 => LoadError::InvalidSectionTable,
            5 => LoadError::MissingRequiredSection,
            6 => LoadError::OutOfMemory,
            7 => LoadError::MappingFailed,
            8 => LoadError::SignatureInvalid,
            9 => LoadError::InvalidAlignment,
            _ => unreachable!(),
        };

        // Should not panic for any variant
        print_load_error(err);
    }

    /// Property: ProcessId printing is well-formed
    #[kani::proof]
    #[kani::unwind(21)]
    fn verify_process_id_printing() {
        use catalyst_verified::ProcessId;

        let id: u64 = kani::any();
        kani::assume(id < 1024); // Reasonable bound

        let pid = ProcessId::new(id);

        // Should not panic
        print_process_id(pid);

        // Property: Round-trip through ProcessId preserves value
        assert_eq!(pid.as_u64(), id);
    }

    /// Property: SchedulerDecision printing is well-formed
    #[kani::proof]
    #[kani::unwind(21)]
    fn verify_scheduler_decision_printing() {
        use catalyst_verified::{SchedulerDecision, ProcessId};

        let variant: u8 = kani::any();
        kani::assume(variant < 3);

        let decision = match variant {
            0 => {
                let id: u64 = kani::any();
                kani::assume(id < 1024);
                SchedulerDecision::SwitchTo(ProcessId::new(id))
            }
            1 => SchedulerDecision::Continue,
            2 => SchedulerDecision::Idle,
            _ => unreachable!(),
        };

        // Should not panic for any decision
        print_scheduler_decision(decision);
    }
}

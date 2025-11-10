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
        crate::serial_write_byte(buf[i]);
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
        crate::serial_write_byte(ch);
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

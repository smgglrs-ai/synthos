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
    }
}

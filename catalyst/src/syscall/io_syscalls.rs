//! I/O Port Syscalls
//!
//! Implements capability-checked I/O port access for user-space drivers:
//! - SYS_IO_IN: Read from I/O port
//! - SYS_IO_OUT: Write to I/O port

use super::numbers::*;
use catalyst_verified::ProcessId;

/// SYS_IO_IN - Read from an I/O port
///
/// Arguments:
/// - arg1: port number (0-0xFFFF)
/// - arg2: size in bytes (1, 2, or 4)
///
/// Returns: value read from port, or error code
pub fn sys_io_in(port: u64, size: u64) -> u64 {
    let pid = match crate::scheduler::current() {
        Some(pid) => pid,
        None => return ERR_INVALID_ARGUMENT,
    };

    if port > 0xFFFF {
        return ERR_INVALID_ARGUMENT;
    }

    if !crate::ipc::has_io_capability(pid, port as u16) {
        crate::serial_println!("SYS_IO_IN: No I/O capability for port {:#x}", port);
        return ERR_PERMISSION_DENIED;
    }

    unsafe {
        match size {
            1 => {
                let val: u8;
                core::arch::asm!("in al, dx", out("al") val, in("dx") port as u16);
                val as u64
            }
            2 => {
                let val: u16;
                core::arch::asm!("in ax, dx", out("ax") val, in("dx") port as u16);
                val as u64
            }
            4 => {
                let val: u32;
                core::arch::asm!("in eax, dx", out("eax") val, in("dx") port as u16);
                val as u64
            }
            _ => ERR_INVALID_ARGUMENT,
        }
    }
}

/// SYS_IO_OUT - Write to an I/O port
///
/// Arguments:
/// - arg1: port number (0-0xFFFF)
/// - arg2: value to write
/// - arg3: size in bytes (1, 2, or 4)
///
/// Returns: 0 on success, or error code
pub fn sys_io_out(port: u64, value: u64, size: u64) -> u64 {
    let pid = match crate::scheduler::current() {
        Some(pid) => pid,
        None => return ERR_INVALID_ARGUMENT,
    };

    if port > 0xFFFF {
        return ERR_INVALID_ARGUMENT;
    }

    if !crate::ipc::has_io_capability(pid, port as u16) {
        crate::serial_println!("SYS_IO_OUT: No I/O capability for port {:#x}", port);
        return ERR_PERMISSION_DENIED;
    }

    unsafe {
        match size {
            1 => {
                core::arch::asm!("out dx, al", in("dx") port as u16, in("al") value as u8);
            }
            2 => {
                core::arch::asm!("out dx, ax", in("dx") port as u16, in("ax") value as u16);
            }
            4 => {
                core::arch::asm!("out dx, eax", in("dx") port as u16, in("eax") value as u32);
            }
            _ => return ERR_INVALID_ARGUMENT,
        }
    }

    0
}

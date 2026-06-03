//! I/O port access syscall wrappers
//!
//! Provides capability-checked access to x86 I/O ports for user-space drivers.

use crate::syscall;
use crate::types::SyscallError;

const SYS_IO_IN: u64 = 0x70;
const SYS_IO_OUT: u64 = 0x71;
const SYS_GET_INFO: u64 = 0xF2;
const INFO_REQUEST_IO_PORTS: u64 = 0x03;

/// Request I/O port access capability from the kernel.
pub fn request_ports(port_start: u16, port_end: u16) -> Result<(), SyscallError> {
    let ret = unsafe {
        syscall::invoke(
            SYS_GET_INFO,
            INFO_REQUEST_IO_PORTS,
            port_start as u64,
            port_end as u64,
            0, 0, 0,
        )
    };
    if ret == 0 { Ok(()) } else { Err(SyscallError::from_code(ret)) }
}

/// Read a byte from an I/O port.
pub fn port_in_u8(port: u16) -> Result<u8, SyscallError> {
    let ret = unsafe {
        syscall::invoke(SYS_IO_IN, port as u64, 1, 0, 0, 0, 0)
    };
    if ret < 0xFFFF_FFFF_FFFF_FFF0 { Ok(ret as u8) } else { Err(SyscallError::from_code(ret)) }
}

/// Write a byte to an I/O port.
pub fn port_out_u8(port: u16, value: u8) -> Result<(), SyscallError> {
    let ret = unsafe {
        syscall::invoke(SYS_IO_OUT, port as u64, value as u64, 1, 0, 0, 0)
    };
    if ret == 0 { Ok(()) } else { Err(SyscallError::from_code(ret)) }
}

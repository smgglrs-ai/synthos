//! Service registry syscall wrappers
//!
//! Allows user processes to register as named services and
//! look up other services by name.

use crate::syscall;
use crate::types::SyscallError;

const SYS_GET_INFO: u64 = 0xF2;
const INFO_REGISTER_SERVICE: u64 = 0x01;
const INFO_LOOKUP_SERVICE: u64 = 0x02;
const INFO_TRANSFER_SERVICE: u64 = 0x39;

pub fn register(name: &[u8]) -> Result<(), SyscallError> {
    let ret = unsafe {
        syscall::invoke(
            SYS_GET_INFO,
            INFO_REGISTER_SERVICE,
            name.as_ptr() as u64,
            name.len() as u64,
            0, 0, 0,
        )
    };
    if ret == 0 { Ok(()) } else { Err(SyscallError::from_code(ret)) }
}

pub fn lookup(name: &[u8]) -> Result<u64, SyscallError> {
    let ret = unsafe {
        syscall::invoke(
            SYS_GET_INFO,
            INFO_LOOKUP_SERVICE,
            name.as_ptr() as u64,
            name.len() as u64,
            0, 0, 0,
        )
    };
    if ret < 0xFFFF_FFFF_FFFF_FFF0 { Ok(ret) } else { Err(SyscallError::from_code(ret)) }
}

/// Transfer ownership of a registered service name to a new PID
/// (SYNTHOS-086 live upgrade). The CALLER must be the registered
/// owner of the name — the registration is the authority. After
/// the transfer, name lookups resolve to `new_pid`; this is the
/// re-bind step of the supervised monomer upgrade protocol.
///
/// # Errors
/// Returns error if:
/// - The caller does not own the name
/// - The name is not registered
/// - `new_pid` equals the caller
pub fn transfer(name: &[u8], new_pid: u64) -> Result<(), SyscallError> {
    let ret = unsafe {
        syscall::invoke(
            SYS_GET_INFO,
            INFO_TRANSFER_SERVICE,
            name.as_ptr() as u64,
            name.len() as u64,
            new_pid,
            0, 0,
        )
    };
    if ret == 0 { Ok(()) } else { Err(SyscallError::from_code(ret)) }
}

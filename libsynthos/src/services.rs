//! Service registry syscall wrappers
//!
//! Allows user processes to register as named services and
//! look up other services by name.

use crate::syscall;
use crate::types::SyscallError;

const SYS_GET_INFO: u64 = 0xF2;
const INFO_REGISTER_SERVICE: u64 = 0x01;
const INFO_LOOKUP_SERVICE: u64 = 0x02;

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

//! Program discovery — query boot-loaded programs by index and name

use crate::syscall;
use crate::types::SyscallError;

const SYS_GET_INFO: u64 = 0xF2;
const INFO_PROGRAM_COUNT: u64 = 0x10;
const INFO_PROGRAM_NAME: u64 = 0x11;
const INFO_PROGRAM_MANIFEST: u64 = 0x12;

pub fn count() -> u64 {
    unsafe { syscall::invoke(SYS_GET_INFO, INFO_PROGRAM_COUNT, 0, 0, 0, 0, 0) }
}

pub fn name(index: u64, buf: &mut [u8; 16]) -> Result<usize, SyscallError> {
    let ret = unsafe {
        syscall::invoke(
            SYS_GET_INFO,
            INFO_PROGRAM_NAME,
            index,
            buf.as_mut_ptr() as u64,
            0,
            0,
            0,
        )
    };
    if ret < 0xFFFF_FFFF_FFFF_FFF0 {
        Ok(ret as usize)
    } else {
        Err(SyscallError::from_code(ret))
    }
}

/// Read the raw manifest section bytes from a boot program by index.
/// Returns the number of bytes written to buf, or 0 if no manifest.
pub fn manifest(index: u64, buf: &mut [u8; 700]) -> usize {
    let ret = unsafe {
        syscall::invoke(
            SYS_GET_INFO,
            INFO_PROGRAM_MANIFEST,
            index,
            buf.as_mut_ptr() as u64,
            0,
            0,
            0,
        )
    };
    if ret < 0xFFFF_FFFF_FFFF_FFF0 {
        ret as usize
    } else {
        0
    }
}

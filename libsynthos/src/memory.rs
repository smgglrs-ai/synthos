//! Memory management syscall wrappers

use crate::syscall;
use crate::types::SyscallError;

pub fn map_page(virt_addr: u64, phys_frame_idx: u64, flags: u64, cap_idx: u64) -> Result<(), SyscallError> {
    let ret = unsafe {
        syscall::invoke(syscall::SYS_MAP, virt_addr, phys_frame_idx, flags, cap_idx, 0, 0)
    };
    if ret == 0 { Ok(()) } else { Err(SyscallError::from_code(ret)) }
}

pub fn unmap_page(virt_addr: u64, cap_idx: u64) -> Result<(), SyscallError> {
    let ret = unsafe {
        syscall::invoke(syscall::SYS_UNMAP, virt_addr, cap_idx, 0, 0, 0, 0)
    };
    if ret == 0 { Ok(()) } else { Err(SyscallError::from_code(ret)) }
}

pub fn grant(target_pid: u64, cap_idx: u64) -> Result<u64, SyscallError> {
    let ret = unsafe {
        syscall::invoke(syscall::SYS_GRANT, target_pid, cap_idx, 0, 0, 0, 0)
    };
    if ret < 0xFFFF_FFFF_FFFF_FFF0 { Ok(ret) } else { Err(SyscallError::from_code(ret)) }
}

pub fn revoke(cap_id: u64) -> Result<(), SyscallError> {
    let ret = unsafe {
        syscall::invoke(syscall::SYS_REVOKE, cap_id, 0, 0, 0, 0, 0)
    };
    if ret == 0 { Ok(()) } else { Err(SyscallError::from_code(ret)) }
}

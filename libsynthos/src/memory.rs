//! Memory management syscall wrappers

use crate::syscall;
use crate::types::SyscallError;

pub fn map_page(virt_addr: u64, phys_frame_idx: u64, flags: u64, cap_idx: u64) -> Result<(), SyscallError> {
    let ret = unsafe {
        syscall::invoke(syscall::SYS_MAP, virt_addr, phys_frame_idx, flags, cap_idx, 0, 0)
    };
    if ret == 0 { Ok(()) } else { Err(SyscallError::from_code(ret)) }
}

/// Map a page with kernel-allocated physical frame.
///
/// The kernel allocates a fresh physical frame and maps it at `virt_addr`.
/// Returns the physical address of the allocated frame on success.
pub fn map_page_auto(virt_addr: u64, flags: u64, cap_idx: u64) -> Result<u64, SyscallError> {
    let ret = unsafe {
        syscall::invoke(syscall::SYS_MAP, virt_addr, u64::MAX, flags, cap_idx, 0, 0)
    };
    if ret < 0xFFFF_FFFF_FFFF_FFF0 { Ok(ret) } else { Err(SyscallError::from_code(ret)) }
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

/// Create a shared memory region with contiguous physical frames and a capability.
///
/// Returns (cap_idx, phys_base_addr) on success.
pub fn shm_create(virt_addr: u64, num_pages: u64) -> Result<(usize, u64), SyscallError> {
    let ret = unsafe {
        syscall::invoke(syscall::SYS_SHM_CREATE, virt_addr, num_pages, 0, 0, 0, 0)
    };
    if ret >= 0xFFFF_FFFF_FFFF_FFF0 {
        Err(SyscallError::from_code(ret))
    } else {
        let cap_idx = (ret >> 48) as usize;
        let phys_base = ret & 0x0000_FFFF_FFFF_FFFF;
        Ok((cap_idx, phys_base))
    }
}

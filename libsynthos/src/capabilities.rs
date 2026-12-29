//! Capability management syscall wrappers

use crate::syscall;
use crate::types::SyscallError;

pub fn derive(cap_idx: u64, new_perms: u64, target_pid: u64) -> Result<u64, SyscallError> {
    let ret = unsafe {
        syscall::invoke(
            syscall::SYS_CAP_DERIVE,
            cap_idx,
            new_perms,
            target_pid,
            0,
            0,
            0,
        )
    };
    if ret < 0xFFFF_FFFF_FFFF_FFF0 {
        Ok(ret)
    } else {
        Err(SyscallError::from_code(ret))
    }
}

pub fn grant(cap_idx: u64, target_pid: u64) -> Result<u64, SyscallError> {
    let ret = unsafe { syscall::invoke(syscall::SYS_CAP_GRANT, target_pid, cap_idx, 0, 0, 0, 0) };
    if ret < 0xFFFF_FFFF_FFFF_FFF0 {
        Ok(ret)
    } else {
        Err(SyscallError::from_code(ret))
    }
}

pub fn revoke(cap_idx: u64) -> Result<(), SyscallError> {
    let ret = unsafe { syscall::invoke(syscall::SYS_CAP_REVOKE, cap_idx, 0, 0, 0, 0, 0) };
    if ret == 0 {
        Ok(())
    } else {
        Err(SyscallError::from_code(ret))
    }
}

#[repr(C)]
pub struct CapabilityInfo {
    pub base_addr: u64,
    pub size: u64,
    pub permissions: u64,
    pub owner: u64,
    pub capability_id: u64,
}

pub fn identify(cap_idx: u64, info: &mut CapabilityInfo) -> Result<(), SyscallError> {
    let ret = unsafe {
        syscall::invoke(
            syscall::SYS_CAP_IDENTIFY,
            cap_idx,
            info as *mut CapabilityInfo as u64,
            0,
            0,
            0,
            0,
        )
    };
    if ret == 0 {
        Ok(())
    } else {
        Err(SyscallError::from_code(ret))
    }
}

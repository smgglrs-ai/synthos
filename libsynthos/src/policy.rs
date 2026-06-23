//! PolicyServer syscall wrappers
//!
//! Privileged operations for the PolicyServer monomer:
//! register as PolicyServer, read/write process manifests,
//! resume held processes.

use crate::syscall;
use crate::types::SyscallError;

const SYS_GET_INFO: u64 = 0xF2;
const INFO_SET_MANIFEST: u64 = 0x30;
const INFO_GET_MANIFEST: u64 = 0x31;
const INFO_RESUME_PROCESS: u64 = 0x32;
const INFO_REGISTER_POLICY_SERVER: u64 = 0x33;
const INFO_SET_SECURITY_LABEL: u64 = 0x34;
const INFO_GET_SECURITY_LABEL: u64 = 0x35;

pub fn register_policy_server() -> Result<(), SyscallError> {
    let ret = unsafe {
        syscall::invoke(SYS_GET_INFO, INFO_REGISTER_POLICY_SERVER, 0, 0, 0, 0, 0)
    };
    if ret == 0 { Ok(()) } else { Err(SyscallError::from_code(ret)) }
}

pub fn set_manifest(target_pid: u64, manifest: &[u8; 488]) -> Result<(), SyscallError> {
    let ret = unsafe {
        syscall::invoke(
            SYS_GET_INFO,
            INFO_SET_MANIFEST,
            target_pid,
            manifest.as_ptr() as u64,
            0, 0, 0,
        )
    };
    if ret == 0 { Ok(()) } else { Err(SyscallError::from_code(ret)) }
}

pub fn get_manifest(target_pid: u64, buf: &mut [u8; 488]) -> Result<(), SyscallError> {
    let ret = unsafe {
        syscall::invoke(
            SYS_GET_INFO,
            INFO_GET_MANIFEST,
            target_pid,
            buf.as_mut_ptr() as u64,
            0, 0, 0,
        )
    };
    if ret == 0 { Ok(()) } else { Err(SyscallError::from_code(ret)) }
}

pub fn resume_process(target_pid: u64) -> Result<(), SyscallError> {
    let ret = unsafe {
        syscall::invoke(SYS_GET_INFO, INFO_RESUME_PROCESS, target_pid, 0, 0, 0, 0)
    };
    if ret == 0 { Ok(()) } else { Err(SyscallError::from_code(ret)) }
}

pub fn set_security_label(target_pid: u64, label: u64) -> Result<(), SyscallError> {
    let ret = unsafe {
        syscall::invoke(SYS_GET_INFO, INFO_SET_SECURITY_LABEL, target_pid, label, 0, 0, 0)
    };
    if ret == 0 { Ok(()) } else { Err(SyscallError::from_code(ret)) }
}

pub fn get_security_label(target_pid: u64) -> Result<u64, SyscallError> {
    let ret = unsafe {
        syscall::invoke(SYS_GET_INFO, INFO_GET_SECURITY_LABEL, target_pid, 0, 0, 0, 0)
    };
    match SyscallError::from_raw(ret) {
        Some(e) => Err(e),
        None => Ok(ret),
    }
}

pub fn set_session(target_pid: u64, session_id: u64) -> Result<(), SyscallError> {
    let ret = unsafe {
        syscall::invoke(SYS_GET_INFO, 0x61, target_pid, session_id, 0, 0, 0)
    };
    if ret == 0 { Ok(()) } else { Err(SyscallError::from_code(ret)) }
}

pub fn terminate_session(session_id: u64) -> Result<u64, SyscallError> {
    let ret = unsafe {
        syscall::invoke(SYS_GET_INFO, 0x62, session_id, 0, 0, 0, 0)
    };
    match SyscallError::from_raw(ret) {
        Some(e) => Err(e),
        None => Ok(ret),
    }
}

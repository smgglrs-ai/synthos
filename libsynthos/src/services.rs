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
const INFO_STAGE_CELL_IMAGE: u64 = 0x3A;
const INFO_ROTATE_CELL: u64 = 0x3B;
const INFO_MIGRATE_PROCESS: u64 = 0x3C;
const INFO_REGISTER_PATCH_AUTHORITY: u64 = 0x3D;

pub fn register(name: &[u8]) -> Result<(), SyscallError> {
    let ret = unsafe {
        syscall::invoke(
            SYS_GET_INFO,
            INFO_REGISTER_SERVICE,
            name.as_ptr() as u64,
            name.len() as u64,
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

pub fn lookup(name: &[u8]) -> Result<u64, SyscallError> {
    let ret = unsafe {
        syscall::invoke(
            SYS_GET_INFO,
            INFO_LOOKUP_SERVICE,
            name.as_ptr() as u64,
            name.len() as u64,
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

/// Stage a SIGNED kernel .poly image for the next cell rotation
/// (SYNTHOS-086 slice (c2b)). The kernel verifies the ML-DSA-44
/// signature (fail-closed), copies the sections onto cell 1's
/// memory grant, and builds the image's own PML4. On success the
/// image is staged; the rotation itself is requested separately
/// (rotate_cell) so a rejected stage costs nothing.
///
/// # Errors
/// Returns error if the image is unsigned, the signature is
/// invalid, the image is malformed, or cell 1's grant cannot
/// satisfy the allocation.
pub fn stage_cell_image(data: &[u8]) -> Result<(), SyscallError> {
    let ret = unsafe {
        syscall::invoke(
            SYS_GET_INFO,
            INFO_STAGE_CELL_IMAGE,
            data.as_ptr() as u64,
            data.len() as u64,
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

/// Migrate a process out of cell 0 into the shared migration
/// slot, ready for the replacement image's intake at the next
/// rotation (SYNTHOS-086 slice (c3)). The process is quiesced
/// (forced Blocked if runnable), snapshotted (cr3, saved user
/// context, stack descriptors, labels), and detached WITHOUT
/// resource cleanup — its frames become the new image's. Call
/// BEFORE rotate_cell (stage -> migrate -> rotate).
///
/// # Errors
/// Returns error if the PID is invalid/unknown, the process has
/// no saved context (never blocked), or the caller is not
/// running on the authority cell.
pub fn migrate_process(pid: u64) -> Result<(), SyscallError> {
    let ret = unsafe { syscall::invoke(SYS_GET_INFO, INFO_MIGRATE_PROCESS, pid, 0, 0, 0, 0) };
    if ret == 0 {
        Ok(())
    } else {
        Err(SyscallError::from_code(ret))
    }
}

/// Rotate cell 1 onto the previously staged (patched) kernel
/// image (SYNTHOS-086 slice (c2c)). The caller blocks until the
/// rotation sequence completes (quiesce-ack, state reset,
/// re-SIPI into the new image, health check, round trip).
///
/// # Errors
/// Returns error if no image is staged or the rotation fails
/// (no quiesce ack / replacement never comes online).
pub fn rotate_cell() -> Result<(), SyscallError> {
    let ret = unsafe { syscall::invoke(SYS_GET_INFO, INFO_ROTATE_CELL, 0, 0, 0, 0, 0) };
    if ret == 0 {
        Ok(())
    } else {
        Err(SyscallError::from_code(ret))
    }
}

/// Register the caller as the live-patch control-plane authority
/// (SYNTHOS-086 slice (d2)). First process to register wins; the
/// staging / rotation / migration syscalls above are then callable
/// ONLY by the registered PID. Call BEFORE stage_cell_image (the
/// patch agent pattern: register -> stage -> migrate -> rotate).
///
/// # Errors
/// Returns error if another process already holds the authority
/// (fail-closed: the incumbent keeps it).
pub fn register_patch_authority() -> Result<(), SyscallError> {
    let ret =
        unsafe { syscall::invoke(SYS_GET_INFO, INFO_REGISTER_PATCH_AUTHORITY, 0, 0, 0, 0, 0) };
    if ret == 0 {
        Ok(())
    } else {
        Err(SyscallError::from_code(ret))
    }
}

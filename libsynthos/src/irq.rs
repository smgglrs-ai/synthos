//! IRQ handling syscall wrappers
//!
//! Allows user-space drivers to register for and receive hardware interrupts.

use crate::syscall;
use crate::types::SyscallError;

const SYS_IRQ_REGISTER: u64 = 0x72;
const SYS_IRQ_ACK: u64 = 0x73;
const SYS_IRQ_WAIT: u64 = 0x74;

/// Register the current process to receive notifications for an IRQ vector.
pub fn register(vector: u8) -> Result<(), SyscallError> {
    let ret = unsafe { syscall::invoke(SYS_IRQ_REGISTER, vector as u64, 0, 0, 0, 0, 0) };
    if ret == 0 {
        Ok(())
    } else {
        Err(SyscallError::from_code(ret))
    }
}

/// Wait for a pending IRQ notification. Blocks if none pending.
/// Returns the IRQ vector number.
pub fn wait() -> Result<u8, SyscallError> {
    let ret = unsafe { syscall::invoke(SYS_IRQ_WAIT, 0, 0, 0, 0, 0, 0) };
    if ret < 0xFFFF_FFFF_FFFF_FFF0 {
        Ok(ret as u8)
    } else {
        Err(SyscallError::from_code(ret))
    }
}

/// Acknowledge an IRQ, allowing the next notification to be delivered.
pub fn ack(vector: u8) -> Result<(), SyscallError> {
    let ret = unsafe { syscall::invoke(SYS_IRQ_ACK, vector as u64, 0, 0, 0, 0, 0) };
    if ret == 0 {
        Ok(())
    } else {
        Err(SyscallError::from_code(ret))
    }
}

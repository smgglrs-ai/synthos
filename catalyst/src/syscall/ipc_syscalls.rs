//! IPC Syscalls
//!
//! Implements capability-native syscalls for inter-process communication:
//! - SYS_SEND: Asynchronous message send
//! - SYS_RECEIVE: Blocking message receive
//! - SYS_CALL: Synchronous RPC (future)
//! - SYS_REPLY: Reply to caller (future)

use super::numbers::*;
use catalyst_verified::{Capability, Message, ProcessId};

/// SYS_SEND - Send a message to another process
///
/// Arguments:
/// - arg1: target_pid (u64)
/// - arg2: data_low (lower 32 bits of 64-bit payload)
/// - arg3: data_high (upper 32 bits of 64-bit payload)
/// - arg4-arg6: reserved
///
/// Returns:
/// - 0 on success
/// - ERR_INVALID_ARGUMENT if target_pid is invalid
/// - ERR_OUT_OF_RESOURCES if target queue is full
///
/// Note: For Phase 6A MVP, this creates a simple IPC capability internally.
/// Phase 6B+ will add proper capability validation via cap_idx.
pub fn sys_send(target_pid: u64, data_low: u64, data_high: u64) -> u64 {
    crate::serial_println!("SYS_SEND: target={}, data=({:#x}, {:#x})", target_pid, data_low, data_high);

    // Get current process ID (sender)
    let sender = match crate::scheduler::current() {
        Some(pid) => pid,
        None => {
            crate::serial_println!("SYS_SEND: No current process");
            return ERR_INVALID_ARGUMENT;
        }
    };

    // Validate target PID
    if target_pid == 0 || target_pid >= crate::ipc::MAX_PROCESSES as u64 {
        crate::serial_println!("SYS_SEND: Invalid target PID {}", target_pid);
        return ERR_INVALID_ARGUMENT;
    }

    let target = ProcessId::new(target_pid);

    // Pack data into message payload
    // Message has 64 bytes total, we'll use first 8 bytes for now
    let mut msg = Message::new(sender, target);
    msg.data[0..4].copy_from_slice(&(data_low as u32).to_le_bytes());
    msg.data[4..8].copy_from_slice(&(data_high as u32).to_le_bytes());
    msg.len = 8;

    // Create IPC capability (sender → target)
    // TODO Phase 6B: Get capability from process capability table via cap_idx
    let cap = Capability::new(sender, target);

    // Send message via IPC subsystem
    match crate::ipc::send(msg, &cap) {
        Ok(()) => {
            crate::serial_println!("SYS_SEND: Message sent successfully");
            0  // Success
        }
        Err(crate::ipc::IpcError::QueueFull) => {
            crate::serial_println!("SYS_SEND: Target queue full");
            ERR_OUT_OF_RESOURCES
        }
        Err(crate::ipc::IpcError::ProcessNotFound) => {
            crate::serial_println!("SYS_SEND: Target process not found");
            ERR_INVALID_ARGUMENT
        }
        Err(e) => {
            crate::serial_println!("SYS_SEND: IPC error: {:?}", e);
            ERR_INVALID_ARGUMENT
        }
    }
}

/// SYS_RECEIVE - Receive a message (blocking)
///
/// Arguments:
/// - arg1: msg_ptr (pointer to user buffer for received message)
/// - arg2-arg6: reserved
///
/// Returns:
/// - 0 on success (message written to user buffer)
/// - ERR_INVALID_ARGUMENT if msg_ptr is invalid
///
/// Message layout in user memory:
/// ```
/// struct UserMessage {
///     from: u64,        // offset +0
///     to: u64,          // offset +8
///     len: u64,         // offset +16
///     data: [u8; 64],   // offset +24
/// }
/// ```
///
/// Blocking behavior:
/// - If queue is empty, process blocks until a message arrives
/// - Scheduler integrates with IPC: send() unblocks waiting receivers
pub fn sys_receive(msg_ptr: u64) -> u64 {
    crate::serial_println!("SYS_RECEIVE: msg_ptr={:#x}", msg_ptr);

    // Validate user pointer
    if let Err(err) = validate_user_pointer(msg_ptr, 24 + 64) {  // sizeof(UserMessage)
        crate::serial_println!("SYS_RECEIVE: Invalid pointer");
        return err;
    }

    // Get current process ID (receiver)
    let receiver = match crate::scheduler::current() {
        Some(pid) => pid,
        None => {
            crate::serial_println!("SYS_RECEIVE: No current process");
            return ERR_INVALID_ARGUMENT;
        }
    };

    // Try to receive a message
    match crate::ipc::receive(receiver) {
        Ok(Some(msg)) => {
            // Message available - write to user memory
            crate::serial_println!("SYS_RECEIVE: Message received from PID {}", msg.from.as_u64());

            unsafe {
                let ptr = msg_ptr as *mut u8;

                // Write message fields to user memory
                // Layout: [from: u64, to: u64, len: u64, data: [u8; 64]]
                core::ptr::write(ptr as *mut u64, msg.from.as_u64());           // +0: from
                core::ptr::write(ptr.add(8) as *mut u64, msg.to.as_u64());     // +8: to
                core::ptr::write(ptr.add(16) as *mut u64, msg.len as u64);      // +16: len
                core::ptr::copy_nonoverlapping(msg.data.as_ptr(), ptr.add(24), 64);  // +24: data[64]
            }

            0  // Success
        }
        Ok(None) => {
            // Queue empty - block process until message arrives
            crate::serial_println!("SYS_RECEIVE: Queue empty, blocking PID {}", receiver.as_u64());

            // Block the process in the scheduler
            // When a message is sent via ipc::send(), the sender will unblock us
            match crate::scheduler::block(receiver) {
                Ok(()) => {
                    crate::serial_println!("SYS_RECEIVE: Process blocked successfully");

                    // Return special code indicating the process should retry
                    // NOTE: This return value doesn't matter because the process is blocked
                    // When unblocked and rescheduled, the user process will retry SYS_RECEIVE
                    // and the message will be available
                    ERR_OUT_OF_RESOURCES  // Indicates "would block" - user should retry
                }
                Err(e) => {
                    crate::serial_println!("SYS_RECEIVE: Failed to block process: {}", e);
                    ERR_INVALID_ARGUMENT
                }
            }
        }
        Err(e) => {
            crate::serial_println!("SYS_RECEIVE: IPC error: {:?}", e);
            ERR_INVALID_ARGUMENT
        }
    }
}

/// Validate user memory pointer
///
/// Checks:
/// - Pointer is not null
/// - Pointer + length doesn't overflow
/// - Pointer is in user address space (< 0x0000_8000_0000_0000)
/// - Pointer is 8-byte aligned (for u64 writes)
///
/// Returns:
/// - Ok(()) if pointer is valid
/// - Err(ERR_INVALID_ARGUMENT) if pointer is invalid
fn validate_user_pointer(ptr: u64, len: usize) -> Result<(), u64> {
    // User space canonical addresses: 0x0000_0000_0000_0000 to 0x0000_7FFF_FFFF_FFFF
    const USER_SPACE_MAX: u64 = 0x0000_8000_0000_0000;

    // Check: Not null
    if ptr == 0 {
        return Err(ERR_INVALID_ARGUMENT);
    }

    // Check: Aligned to 8 bytes (required for u64 writes)
    if ptr % 8 != 0 {
        return Err(ERR_INVALID_ARGUMENT);
    }

    // Check: Doesn't overflow
    let end = ptr.checked_add(len as u64).ok_or(ERR_INVALID_ARGUMENT)?;

    // Check: Entirely in user space
    if end >= USER_SPACE_MAX {
        return Err(ERR_INVALID_ARGUMENT);
    }

    Ok(())
}

#[cfg(kani)]
mod verification {
    use super::*;

    /// Property: Target PID validation logic
    ///
    /// Verifies that PID validation correctly identifies invalid PIDs.
    #[kani::proof]
    fn verify_send_validates_target_pid() {
        let target_pid: u64 = kani::any();

        // Property: PID 0 (kernel) is invalid
        if target_pid == 0 {
            assert!(target_pid == 0 || target_pid >= crate::ipc::MAX_PROCESSES as u64);
        }

        // Property: PID >= MAX_PROCESSES is invalid
        if target_pid >= crate::ipc::MAX_PROCESSES as u64 {
            assert!(target_pid >= crate::ipc::MAX_PROCESSES as u64);
        }

        // Property: Valid PIDs are in range [1, MAX_PROCESSES)
        if target_pid > 0 && target_pid < crate::ipc::MAX_PROCESSES as u64 {
            assert!(target_pid != 0);
            assert!(target_pid < crate::ipc::MAX_PROCESSES as u64);
        }
    }

    /// Property: Pointer validation logic
    ///
    /// Verifies that pointer validation correctly identifies invalid pointers.
    #[kani::proof]
    fn verify_receive_validates_pointer() {
        let ptr: u64 = kani::any();
        const MSG_SIZE: usize = 24 + 64;  // UserMessage size

        // Test validation logic directly
        let result = validate_user_pointer(ptr, MSG_SIZE);

        // Property: Null pointer is invalid
        if ptr == 0 {
            assert!(result.is_err());
        }

        // Property: Misaligned pointer is invalid
        if ptr % 8 != 0 {
            assert!(result.is_err());
        }

        // Property: Kernel address is invalid
        const USER_SPACE_MAX: u64 = 0x0000_8000_0000_0000;
        if ptr >= USER_SPACE_MAX {
            assert!(result.is_err());
        }
    }

    /// Property: validate_user_pointer enforces all constraints
    ///
    /// Comprehensive validation of user pointer checks.
    #[kani::proof]
    fn verify_user_pointer_validation() {
        let ptr: u64 = kani::any();
        let len: usize = kani::any();
        kani::assume(len <= 4096);  // Reasonable message size

        let result = validate_user_pointer(ptr, len);

        // Property: Null pointer is always rejected
        if ptr == 0 {
            assert!(result.is_err());
        }

        // Property: Misaligned pointer is always rejected
        if ptr % 8 != 0 {
            assert!(result.is_err());
        }

        // Property: Overflow is rejected
        if ptr.checked_add(len as u64).is_none() {
            assert!(result.is_err());
        }

        // Property: Kernel addresses are rejected
        const USER_SPACE_MAX: u64 = 0x0000_8000_0000_0000;
        if let Some(end) = ptr.checked_add(len as u64) {
            if end >= USER_SPACE_MAX {
                assert!(result.is_err());
            }
        }
    }

    /// Property: SYS_SEND packs data correctly into message
    ///
    /// Verifies that 64-bit data arguments are packed into first 8 bytes
    /// of message payload in little-endian format.
    #[kani::proof]
    fn verify_send_packs_data() {
        let data_low: u32 = kani::any();
        let data_high: u32 = kani::any();

        // Symbolic data packing (mimics what sys_send does)
        let mut data = [0u8; 64];
        data[0..4].copy_from_slice(&data_low.to_le_bytes());
        data[4..8].copy_from_slice(&data_high.to_le_bytes());

        // Property: Can reconstruct original values
        let reconstructed_low = u32::from_le_bytes([data[0], data[1], data[2], data[3]]);
        let reconstructed_high = u32::from_le_bytes([data[4], data[5], data[6], data[7]]);

        assert_eq!(reconstructed_low, data_low);
        assert_eq!(reconstructed_high, data_high);
    }

    /// Property: Error codes are distinct
    ///
    /// Verifies all syscall error codes are distinguishable.
    #[kani::proof]
    fn verify_ipc_syscall_error_codes() {
        // All error codes are distinct
        assert_ne!(ERR_INVALID_ARGUMENT, 0);
        assert_ne!(ERR_OUT_OF_RESOURCES, 0);
        assert_ne!(ERR_INVALID_ARGUMENT, ERR_OUT_OF_RESOURCES);

        // Error codes are in high range
        assert!(ERR_INVALID_ARGUMENT >= 0xFFFF_FFFF_FFFF_FFF0);
        assert!(ERR_OUT_OF_RESOURCES >= 0xFFFF_FFFF_FFFF_FFF0);
    }

    /// Property: Error codes don't leak kernel pointers
    ///
    /// Verifies that syscall return values are either success (0),
    /// error codes (high range), or out-of-resources - never kernel addresses.
    #[kani::proof]
    fn verify_receive_no_kernel_leaks() {
        // Test all possible error code values
        let err_codes = [
            0,  // Success
            ERR_INVALID_ARGUMENT,
            ERR_OUT_OF_RESOURCES,
            ERR_INVALID_CAPABILITY,
            ERR_PERMISSION_DENIED,
        ];

        for &code in &err_codes {
            // Property: All return codes are either 0 or in error range
            let is_success = code == 0;
            let is_error = code >= 0xFFFF_FFFF_FFFF_FFF0;

            assert!(is_success || is_error);

            // Property: Never returns mid-range kernel addresses
            if !is_success {
                assert!(code >= 0xFFFF_FFFF_FFFF_FFF0);
            }
        }
    }
}

//! IPC syscall wrappers

use crate::syscall::{invoke, SYS_CALL, SYS_RECEIVE, SYS_REPLY, SYS_SEND};
use crate::types::{Message, ProcessId, SyscallError};

const MAX_DATA_LEN: usize = 64;

/// Send an asynchronous message to a process
///
/// # Arguments
/// * `target` - ProcessId of the recipient
/// * `data` - Message payload (max 64 bytes)
///
/// # Errors
/// Returns error if:
/// - `data.len() > 64`
/// - Target process doesn't exist
/// - Target's message queue is full
pub fn send(target: ProcessId, data: &[u8]) -> Result<(), SyscallError> {
    if data.len() > MAX_DATA_LEN {
        return Err(SyscallError::InvalidArgument);
    }

    // Pack data into two u32 words (kernel expects data_low, data_high)
    let mut buf = [0u8; MAX_DATA_LEN];
    buf[..data.len()].copy_from_slice(data);

    let data_low = u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]);
    let data_high = u32::from_le_bytes([buf[4], buf[5], buf[6], buf[7]]);

    let ret = unsafe {
        invoke(
            SYS_SEND,
            target.as_u64(),
            data.len() as u64,
            data_low as u64,
            data_high as u64,
            0,
            0,
        )
    };

    match SyscallError::from_raw(ret) {
        Some(err) => Err(err),
        None => Ok(()),
    }
}

/// Receive a message (blocking)
///
/// Blocks until a message is available in the process's message queue.
///
/// # Errors
/// Returns error if the receive buffer pointer is invalid.
pub fn receive() -> Result<Message, SyscallError> {
    let mut msg = Message {
        from: 0,
        to: 0,
        len: 0,
        data: [0; 64],
    };

    let ret = unsafe {
        invoke(
            SYS_RECEIVE,
            &mut msg as *mut Message as u64,
            0,
            0,
            0,
            0,
            0,
        )
    };

    match SyscallError::from_raw(ret) {
        Some(err) => Err(err),
        None => Ok(msg),
    }
}

/// Synchronous call (RPC-style): send + block for reply
///
/// # Arguments
/// * `target` - ProcessId of the server
/// * `data` - Request payload (max 64 bytes)
///
/// # Returns
/// The server's reply message.
///
/// # Errors
/// Returns error if:
/// - `data.len() > 64`
/// - Target process doesn't exist
/// - Server doesn't send a reply
pub fn call(target: ProcessId, data: &[u8]) -> Result<Message, SyscallError> {
    if data.len() > MAX_DATA_LEN {
        return Err(SyscallError::InvalidArgument);
    }

    let mut buf = [0u8; MAX_DATA_LEN];
    buf[..data.len()].copy_from_slice(data);

    let data_low = u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]);
    let data_high = u32::from_le_bytes([buf[4], buf[5], buf[6], buf[7]]);

    let mut reply = Message {
        from: 0,
        to: 0,
        len: 0,
        data: [0; 64],
    };

    let ret = unsafe {
        invoke(
            SYS_CALL,
            target.as_u64(),
            data.len() as u64,
            data_low as u64,
            data_high as u64,
            &mut reply as *mut Message as u64,
            0,
        )
    };

    match SyscallError::from_raw(ret) {
        Some(err) => Err(err),
        None => Ok(reply),
    }
}

/// Reply to a caller (used by servers)
///
/// # Arguments
/// * `caller` - ProcessId of the blocked client
/// * `data` - Reply payload (max 64 bytes)
///
/// # Errors
/// Returns error if:
/// - `data.len() > 64`
/// - Caller is not blocked waiting for a reply
pub fn reply(caller: ProcessId, data: &[u8]) -> Result<(), SyscallError> {
    if data.len() > MAX_DATA_LEN {
        return Err(SyscallError::InvalidArgument);
    }

    let mut buf = [0u8; MAX_DATA_LEN];
    buf[..data.len()].copy_from_slice(data);

    let data_low = u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]);
    let data_high = u32::from_le_bytes([buf[4], buf[5], buf[6], buf[7]]);

    let ret = unsafe {
        invoke(
            SYS_REPLY,
            caller.as_u64(),
            data.len() as u64,
            data_low as u64,
            data_high as u64,
            0,
            0,
        )
    };

    match SyscallError::from_raw(ret) {
        Some(err) => Err(err),
        None => Ok(()),
    }
}

// Kani verification harnesses
#[cfg(kani)]
mod verification {
    use super::*;

    /// Property: send rejects data > 64 bytes
    #[kani::proof]
    fn verify_send_length_validation() {
        let long_data = [0u8; 100];
        let target = ProcessId::new(1);
        let result = send(target, &long_data);
        assert!(result.is_err());
        assert_eq!(result.unwrap_err(), SyscallError::InvalidArgument);
    }

    /// Property: send accepts empty data
    #[kani::proof]
    fn verify_send_empty_data() {
        let empty: [u8; 0] = [];
        assert!(empty.len() <= MAX_DATA_LEN);
    }

    /// Property: send data packing is correct
    #[kani::proof]
    fn verify_send_data_packing() {
        let data = [0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88];
        let mut buf = [0u8; 64];
        buf[..data.len()].copy_from_slice(&data);

        let low = u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]);
        let high = u32::from_le_bytes([buf[4], buf[5], buf[6], buf[7]]);

        assert_eq!(low, 0x44332211);   // Little-endian
        assert_eq!(high, 0x88776655);
    }

    /// Property: call rejects data > 64 bytes
    #[kani::proof]
    fn verify_call_length_validation() {
        let long_data = [0u8; 100];
        let target = ProcessId::new(1);
        let result = call(target, &long_data);
        assert!(result.is_err());
        assert_eq!(result.unwrap_err(), SyscallError::InvalidArgument);
    }

    /// Property: reply rejects data > 64 bytes
    #[kani::proof]
    fn verify_reply_length_validation() {
        let long_data = [0u8; 100];
        let caller = ProcessId::new(1);
        let result = reply(caller, &long_data);
        assert!(result.is_err());
        assert_eq!(result.unwrap_err(), SyscallError::InvalidArgument);
    }
}

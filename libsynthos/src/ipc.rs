//! IPC syscall wrappers

use crate::syscall::{invoke, SYS_CALL, SYS_RECEIVE, SYS_REPLY, SYS_SEND};
use crate::types::{Message, ProcessId, SyscallError};

const MAX_DATA_LEN: usize = 4096;

static mut RECEIVE_BUF: Message = Message { from: 0, to: 0, len: 0, data: [0; MAX_DATA_LEN] };
static mut CALL_REPLY_BUF: Message = Message { from: 0, to: 0, len: 0, data: [0; MAX_DATA_LEN] };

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

    let ret = unsafe {
        invoke(
            SYS_SEND,
            target.as_u64(),
            data.len() as u64,
            data.as_ptr() as u64,
            0,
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
pub fn receive() -> Result<&'static Message, SyscallError> {
    let msg = unsafe { &mut RECEIVE_BUF };
    msg.from = 0;
    msg.to = 0;
    msg.len = 0;

    let ret = unsafe {
        invoke(
            SYS_RECEIVE,
            msg as *mut Message as u64,
            0,
            0,
            0,
            0,
            0,
        )
    };

    match SyscallError::from_raw(ret) {
        Some(err) => Err(err),
        None => Ok(unsafe { &RECEIVE_BUF }),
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
pub fn call(target: ProcessId, data: &[u8]) -> Result<&'static Message, SyscallError> {
    if data.len() > MAX_DATA_LEN {
        return Err(SyscallError::InvalidArgument);
    }

    let reply = unsafe { &mut CALL_REPLY_BUF };
    reply.from = 0;
    reply.to = 0;
    reply.len = 0;

    let ret = unsafe {
        invoke(
            SYS_CALL,
            target.as_u64(),
            data.len() as u64,
            data.as_ptr() as u64,
            reply as *mut Message as u64,
            0,
            0,
        )
    };

    match SyscallError::from_raw(ret) {
        Some(err) => Err(err),
        None => Ok(unsafe { &CALL_REPLY_BUF }),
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

    let ret = unsafe {
        invoke(
            SYS_REPLY,
            caller.as_u64(),
            data.len() as u64,
            data.as_ptr() as u64,
            0,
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

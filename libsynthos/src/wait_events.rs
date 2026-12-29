//! Multiplexed event waiting — block until any declared event source fires.
//!
//! In deterministic mode, when multiple events are ready simultaneously,
//! the one with the lowest priority number (highest priority) is returned.

use crate::syscall;
use crate::types::SyscallError;

const SYS_WAIT_EVENTS: u64 = 0x75;

/// An event source to wait on.
///
/// Layout matches kernel expectation: kind(1) + priority(1) + param(6) = 8 bytes.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct EventSource {
    pub kind: u8,
    pub priority: u8,
    param_bytes: [u8; 6],
}

impl EventSource {
    /// Wait for any IPC message.
    pub fn ipc(priority: u8) -> Self {
        Self {
            kind: 1,
            priority,
            param_bytes: [0; 6],
        }
    }

    /// Wait for an IRQ on a specific vector.
    pub fn irq(vector: u8, priority: u8) -> Self {
        let mut param_bytes = [0u8; 6];
        param_bytes[0] = vector;
        Self {
            kind: 2,
            priority,
            param_bytes,
        }
    }
}

/// Result returned when an event fires.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct WaitResult {
    pub kind: u8,
    _reserved: [u8; 7],
    pub param: u64,
}

impl WaitResult {
    pub fn is_ipc(&self) -> bool {
        self.kind == 1
    }

    pub fn is_irq(&self) -> bool {
        self.kind == 2
    }

    pub fn irq_vector(&self) -> u8 {
        self.param as u8
    }
}

/// Event selection mode.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum WaitMode {
    /// Deterministic: lowest priority number wins when multiple ready.
    /// This is the formally provable path.
    Deterministic = 0,
    /// Best-effort: return whichever event the kernel notices first.
    /// Faster but not provable.
    BestEffort = 1,
}

/// Block until any of the given event sources fires.
pub fn wait(sources: &[EventSource], mode: WaitMode) -> Result<WaitResult, SyscallError> {
    let mut result = WaitResult {
        kind: 0,
        _reserved: [0; 7],
        param: 0,
    };

    let ret = unsafe {
        syscall::invoke(
            SYS_WAIT_EVENTS,
            sources.as_ptr() as u64,
            sources.len() as u64,
            mode as u64,
            &mut result as *mut WaitResult as u64,
            0,
            0,
        )
    };

    match SyscallError::from_raw(ret) {
        Some(err) => Err(err),
        None => Ok(result),
    }
}

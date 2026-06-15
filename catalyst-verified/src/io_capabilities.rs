//! Verified I/O port capability model
//!
//! Pure-logic extraction of I/O port capabilities from catalyst/src/ipc.rs.
//! Proves port range checks, ownership, and exclusivity.

use crate::types::ProcessId;

pub const MAX_IO_CAPABILITIES_PER_PROCESS: usize = 4;

#[cfg(not(kani))]
pub const MAX_PROCESSES: usize = 64;
#[cfg(kani)]
pub const MAX_PROCESSES: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IoCapError {
    ProcessNotFound,
    TableFull,
    PermissionDenied,
    InvalidPort,
}

#[derive(Debug, Clone, Copy)]
pub struct IoCapability {
    pub port_start: u16,
    pub port_end: u16,
    pub owner: ProcessId,
    pub active: bool,
}

impl IoCapability {
    pub const fn empty() -> Self {
        IoCapability { port_start: 0, port_end: 0, owner: ProcessId::new(0), active: false }
    }
}

pub struct IoCapabilityTable {
    caps: [[IoCapability; MAX_IO_CAPABILITIES_PER_PROCESS]; MAX_PROCESSES],
}

impl Default for IoCapabilityTable {
    fn default() -> Self {
        Self::new()
    }
}

impl IoCapabilityTable {
    pub const fn new() -> Self {
        const INIT_CAP: IoCapability = IoCapability::empty();
        const INIT_ROW: [IoCapability; MAX_IO_CAPABILITIES_PER_PROCESS] = [INIT_CAP; MAX_IO_CAPABILITIES_PER_PROCESS];
        IoCapabilityTable {
            caps: [INIT_ROW; MAX_PROCESSES],
        }
    }

    pub fn grant(&mut self, pid: ProcessId, port_start: u16, port_end: u16) -> Result<(), IoCapError> {
        let idx = pid.as_u64() as usize;
        if idx >= MAX_PROCESSES { return Err(IoCapError::ProcessNotFound); }

        for cap in &mut self.caps[idx] {
            if !cap.active {
                cap.port_start = port_start;
                cap.port_end = port_end;
                cap.owner = pid;
                cap.active = true;
                return Ok(());
            }
        }
        Err(IoCapError::TableFull)
    }

    pub fn has_capability(&self, pid: ProcessId, port: u16) -> bool {
        let idx = pid.as_u64() as usize;
        if idx >= MAX_PROCESSES { return false; }

        for cap in &self.caps[idx] {
            if cap.active && cap.owner == pid && port >= cap.port_start && port <= cap.port_end {
                return true;
            }
        }
        false
    }

    pub fn validate_io_access(&self, pid: ProcessId, port: u64, size: u64) -> Result<(), IoCapError> {
        if port > 0xFFFF {
            return Err(IoCapError::InvalidPort);
        }
        if size != 1 && size != 2 && size != 4 {
            return Err(IoCapError::InvalidPort);
        }
        if !self.has_capability(pid, port as u16) {
            return Err(IoCapError::PermissionDenied);
        }
        Ok(())
    }
}

#[cfg(kani)]
mod verification {
    use super::*;

    #[kani::proof]
    fn verify_port_range_check() {
        let mut table = IoCapabilityTable::new();
        let pid = ProcessId::new(1);
        let start: u16 = kani::any();
        let end: u16 = kani::any();
        kani::assume(start <= end);
        kani::assume(start >= 0x3F0 && end <= 0x400);

        let _ = table.grant(pid, start, end);

        let port: u16 = kani::any();
        kani::assume(port >= 0x3E0 && port <= 0x410);
        let has = table.has_capability(pid, port);
        if port >= start && port <= end {
            assert!(has, "port within range must be allowed");
        }
        if port < start || port > end {
            assert!(!has, "port outside range must be denied");
        }
    }

    #[kani::proof]
    fn verify_grant_sets_owner() {
        let mut table = IoCapabilityTable::new();
        let pid = ProcessId::new(3);
        let r = table.grant(pid, 0x3F8, 0x3FF);
        assert!(r.is_ok());
        assert!(table.has_capability(pid, 0x3F8));
    }

    #[kani::proof]
    fn verify_no_cross_process_access() {
        let mut table = IoCapabilityTable::new();
        let pid1 = ProcessId::new(1);
        let pid2 = ProcessId::new(2);
        let _ = table.grant(pid1, 0x3F8, 0x3FF);
        assert!(!table.has_capability(pid2, 0x3F8), "other process must not have access");
    }

    #[kani::proof]
    fn verify_invalid_port_rejected() {
        let table = IoCapabilityTable::new();
        let pid = ProcessId::new(1);
        let r = table.validate_io_access(pid, 0x1_0000, 1);
        assert!(r == Err(IoCapError::InvalidPort));
    }
}

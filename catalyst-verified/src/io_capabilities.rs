//! Verified I/O port capability model
//!
//! Pure-logic extraction of I/O port capabilities from catalyst/src/ipc.rs.
//! Proves port range checks, ownership, and exclusivity.
//!
//! Verified inline with Verus (deductive, unbounded) and Kani (bounded model checking).

#[allow(unused_imports)]
use builtin::*;
#[allow(unused_imports)]
use builtin_macros::*;
#[allow(unused_imports)]
use vstd::array::ArrayAdditionalSpecFns;

use crate::types::ProcessId;

#[allow(dead_code)]
#[cfg(not(kani))]
mod consts {
    pub const MAX_IO_CAPABILITIES_PER_PROCESS: usize = 4;
    pub const MAX_PROCESSES: usize = 256;
}

#[allow(dead_code)]
#[cfg(kani)]
mod consts {
    pub const MAX_IO_CAPABILITIES_PER_PROCESS: usize = 4;
    pub const MAX_PROCESSES: usize = 4;
}

#[allow(unused_imports)]
use consts::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IoCapError {
    ProcessNotFound,
    TableFull,
    PermissionDenied,
    InvalidPort,
}

verus! {

// Constants for Verus verification — production values, same names as the
// cfg-gated consts outside. Shadow the outer consts only inside verus!{}.
pub const MAX_IO_CAPABILITIES_PER_PROCESS: usize = 4;
pub const MAX_PROCESSES: usize = 256;

// ============================================================================
// Types
// ============================================================================

#[derive(Clone, Copy)]
pub struct IoCapability {
    pub port_start: u16,
    pub port_end: u16,
    pub owner_pid: u64,
    pub active: bool,
}

impl IoCapability {
    pub const fn empty() -> (r: Self)
        ensures !r.active, r.port_start == 0, r.port_end == 0, r.owner_pid == 0,
    {
        IoCapability { port_start: 0, port_end: 0, owner_pid: 0, active: false }
    }
}

// ============================================================================
// Well-formedness specs
// ============================================================================

/// A capability entry is well-formed: if active, port_start <= port_end.
pub open spec fn cap_well_formed(cap: &IoCapability) -> bool {
    cap.active ==> cap.port_start <= cap.port_end
}

// ============================================================================
// IoCapabilityTable
// ============================================================================

pub struct IoCapabilityTable {
    pub caps: [[IoCapability; MAX_IO_CAPABILITIES_PER_PROCESS]; MAX_PROCESSES],
}

impl IoCapabilityTable {
    /// Construct a new table with all capabilities inactive.
    pub fn new() -> (table: Self)
        ensures
            forall|pid_idx: int, cap_idx: int|
                0 <= pid_idx < MAX_PROCESSES as int
                && 0 <= cap_idx < MAX_IO_CAPABILITIES_PER_PROCESS as int
                ==> !(#[trigger] table.caps[pid_idx][cap_idx]).active,
    {
        let init_cap = IoCapability::empty();
        let init_row: [IoCapability; MAX_IO_CAPABILITIES_PER_PROCESS] =
            [init_cap, init_cap, init_cap, init_cap];
        let caps: [[IoCapability; MAX_IO_CAPABILITIES_PER_PROCESS]; MAX_PROCESSES] =
            [init_row; MAX_PROCESSES];
        IoCapabilityTable { caps }
    }

    /// Grant an I/O port range to a process (core verified logic).
    ///
    /// Preconditions enforce valid pid and port range.
    /// Postcondition: failure leaves state unchanged.
    pub fn grant(&mut self, pid_idx: usize, port_start: u16, port_end: u16) -> (success: bool)
        requires
            pid_idx < MAX_PROCESSES,
            port_start <= port_end,
        ensures
            !success ==> *final(self) == *old(self),
    {
        let mut i: usize = 0;
        while i < MAX_IO_CAPABILITIES_PER_PROCESS
            invariant
                pid_idx < MAX_PROCESSES,
                i <= MAX_IO_CAPABILITIES_PER_PROCESS,
                *self == *old(self),
            decreases MAX_IO_CAPABILITIES_PER_PROCESS - i,
        {
            if !self.caps[pid_idx][i].active {
                self.caps[pid_idx][i] = IoCapability {
                    port_start,
                    port_end,
                    owner_pid: pid_idx as u64,
                    active: true,
                };
                return true;
            }
            i = i + 1;
        }
        false
    }

    /// Check whether a process has a capability covering the given port.
    pub fn has_capability(&self, pid_idx: usize, port: u16) -> (result: bool)
        requires
            pid_idx < MAX_PROCESSES,
        ensures
            result ==> exists|i: int|
                0 <= i < MAX_IO_CAPABILITIES_PER_PROCESS as int
                && (#[trigger] self.caps[pid_idx as int][i]).active
                && self.caps[pid_idx as int][i].owner_pid == pid_idx as u64
                && self.caps[pid_idx as int][i].port_start <= port
                && port <= self.caps[pid_idx as int][i].port_end,
    {
        let mut i: usize = 0;
        while i < MAX_IO_CAPABILITIES_PER_PROCESS
            invariant
                pid_idx < MAX_PROCESSES,
                i <= MAX_IO_CAPABILITIES_PER_PROCESS,
                // No match found in [0..i)
                forall|j: int| 0 <= j < i as int ==>
                    !(
                        (#[trigger] self.caps[pid_idx as int][j]).active
                        && self.caps[pid_idx as int][j].owner_pid == pid_idx as u64
                        && self.caps[pid_idx as int][j].port_start <= port
                        && port <= self.caps[pid_idx as int][j].port_end
                    ),
            decreases MAX_IO_CAPABILITIES_PER_PROCESS - i,
        {
            let cap = self.caps[pid_idx][i];
            if cap.active && cap.owner_pid == pid_idx as u64 && port >= cap.port_start && port <= cap.port_end {
                return true;
            }
            i = i + 1;
        }
        false
    }

    /// Validate that a process may perform an I/O access of the given size at the given port.
    ///
    /// Returns 0 for Ok, 1 for InvalidPort, 2 for PermissionDenied.
    pub fn validate_io_access(&self, pid_idx: usize, port: u64, size: u64) -> (result: u8)
        requires
            pid_idx < MAX_PROCESSES,
        ensures
            port > 0xFFFF ==> result == 1,
            (size != 1 && size != 2 && size != 4) && port <= 0xFFFF ==> result == 1,
            result == 0 ==> port <= 0xFFFF && (size == 1 || size == 2 || size == 4),
    {
        if port > 0xFFFF {
            return 1;
        }
        if size != 1 && size != 2 && size != 4 {
            return 1;
        }
        if !self.has_capability(pid_idx, port as u16) {
            return 2;
        }
        0
    }
}

// ============================================================================
// Proofs
// ============================================================================

/// A freshly created table has no active capabilities, so every entry
/// is trivially well-formed.
proof fn lemma_new_table_well_formed(table: &IoCapabilityTable)
    requires
        forall|pid_idx: int, cap_idx: int|
            0 <= pid_idx < MAX_PROCESSES as int
            && 0 <= cap_idx < MAX_IO_CAPABILITIES_PER_PROCESS as int
            ==> !(#[trigger] table.caps[pid_idx][cap_idx]).active,
    ensures
        forall|pid_idx: int, cap_idx: int| #![auto]
            0 <= pid_idx < MAX_PROCESSES as int
            && 0 <= cap_idx < MAX_IO_CAPABILITIES_PER_PROCESS as int
            ==> cap_well_formed(&table.caps[pid_idx][cap_idx]),
{
    // inactive ==> (active ==> ...) is vacuously true
}

/// A capability created by grant with port_start <= port_end is well-formed.
proof fn lemma_grant_preserves_wellformedness(port_start: u16, port_end: u16)
    requires port_start <= port_end,
    ensures ({
        let cap = IoCapability { port_start, port_end, owner_pid: 0, active: true };
        cap_well_formed(&cap)
    }),
{
}

/// Grant with failure leaves state unchanged (proved by postcondition).
/// This lemma makes the property available to external callers.
proof fn lemma_grant_failure_noop(
    old_table: &IoCapabilityTable,
    new_table: &IoCapabilityTable,
)
    requires *new_table == *old_table,
    ensures
        forall|pid_idx: int, cap_idx: int| #![auto]
            0 <= pid_idx < MAX_PROCESSES as int
            && 0 <= cap_idx < MAX_IO_CAPABILITIES_PER_PROCESS as int
            ==> new_table.caps[pid_idx][cap_idx] == old_table.caps[pid_idx][cap_idx],
{
}

} // verus!

// ============================================================================
// Public API with ProcessId (outside verus!{} — uses external types)
// ============================================================================

impl IoCapabilityTable {
    /// Grant an I/O port range to a process (ProcessId API).
    pub fn grant_pid(
        &mut self,
        pid: ProcessId,
        port_start: u16,
        port_end: u16,
    ) -> Result<(), IoCapError> {
        let idx = pid.as_u64() as usize;
        if idx >= MAX_PROCESSES {
            return Err(IoCapError::ProcessNotFound);
        }
        if port_start > port_end {
            return Err(IoCapError::InvalidPort);
        }
        if self.grant(idx, port_start, port_end) {
            Ok(())
        } else {
            Err(IoCapError::TableFull)
        }
    }

    /// Check whether a process has a capability covering the given port (ProcessId API).
    pub fn has_capability_pid(&self, pid: ProcessId, port: u16) -> bool {
        let idx = pid.as_u64() as usize;
        if idx >= MAX_PROCESSES {
            return false;
        }
        self.has_capability(idx, port)
    }

    /// Validate I/O access (ProcessId API, returns Result).
    pub fn validate_io_access_pid(
        &self,
        pid: ProcessId,
        port: u64,
        size: u64,
    ) -> Result<(), IoCapError> {
        let idx = pid.as_u64() as usize;
        if idx >= MAX_PROCESSES {
            return Err(IoCapError::ProcessNotFound);
        }
        match self.validate_io_access(idx, port, size) {
            0 => Ok(()),
            1 => Err(IoCapError::InvalidPort),
            _ => Err(IoCapError::PermissionDenied),
        }
    }
}

impl Default for IoCapabilityTable {
    fn default() -> Self {
        Self::new()
    }
}

#[allow(dead_code)]
#[cfg(kani)]
mod verification {
    use super::*;
    use crate::types::ProcessId;

    #[kani::proof]
    fn verify_port_range_check() {
        let mut table = IoCapabilityTable::new();
        let pid = ProcessId::new(1);
        let start: u16 = kani::any();
        let end: u16 = kani::any();
        kani::assume(start <= end);
        kani::assume(start >= 0x3F0 && end <= 0x400);

        let _ = table.grant_pid(pid, start, end);

        let port: u16 = kani::any();
        kani::assume(port >= 0x3E0 && port <= 0x410);
        let has = table.has_capability_pid(pid, port);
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
        let r = table.grant_pid(pid, 0x3F8, 0x3FF);
        assert!(r.is_ok());
        assert!(table.has_capability_pid(pid, 0x3F8));
    }

    #[kani::proof]
    fn verify_no_cross_process_access() {
        let mut table = IoCapabilityTable::new();
        let pid1 = ProcessId::new(1);
        let pid2 = ProcessId::new(2);
        let _ = table.grant_pid(pid1, 0x3F8, 0x3FF);
        assert!(
            !table.has_capability_pid(pid2, 0x3F8),
            "other process must not have access"
        );
    }

    #[kani::proof]
    fn verify_invalid_port_rejected() {
        let table = IoCapabilityTable::new();
        let pid = ProcessId::new(1);
        let r = table.validate_io_access_pid(pid, 0x1_0000, 1);
        assert!(r == Err(IoCapError::InvalidPort));
    }
}

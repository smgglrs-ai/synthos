//! Verified IRQ forwarding model
//!
//! Pure-logic model of IRQ forwarding from catalyst/src/interrupts.rs.
//! Replaces atomics with plain fields since Kani operates sequentially.

use crate::types::ProcessId;

#[cfg(not(kani))]
pub const MAX_IRQ_FORWARDS: usize = 16;
#[cfg(kani)]
pub const MAX_IRQ_FORWARDS: usize = 4;

#[derive(Debug, Clone, Copy)]
pub struct IrqForwardEntry {
    pub vector: u8,
    pub pid: u64,
    pub active: bool,
    pub pending_count: u64,
}

impl Default for IrqForwardEntry {
    fn default() -> Self {
        Self::new()
    }
}

impl IrqForwardEntry {
    pub const fn new() -> Self {
        IrqForwardEntry {
            vector: 0,
            pid: 0,
            active: false,
            pending_count: 0,
        }
    }
}

pub struct IrqForwardTable {
    entries: [IrqForwardEntry; MAX_IRQ_FORWARDS],
}

impl Default for IrqForwardTable {
    fn default() -> Self {
        Self::new()
    }
}

impl IrqForwardTable {
    pub const fn new() -> Self {
        const INIT: IrqForwardEntry = IrqForwardEntry::new();
        IrqForwardTable {
            entries: [INIT; MAX_IRQ_FORWARDS],
        }
    }

    pub fn register(&mut self, vector: u8, pid: ProcessId) -> Result<(), &'static str> {
        for entry in &mut self.entries {
            if !entry.active {
                entry.vector = vector;
                entry.pid = pid.as_u64();
                entry.pending_count = 0;
                entry.active = true;
                return Ok(());
            }
        }
        Err("IRQ forward table full")
    }

    pub fn ack(&mut self, vector: u8, pid: ProcessId) {
        for entry in &mut self.entries {
            if entry.active && entry.vector == vector && entry.pid == pid.as_u64() {
                if entry.pending_count > 0 {
                    entry.pending_count -= 1;
                }
                return;
            }
        }
    }

    pub fn notify(&mut self, vector: u8) {
        for entry in &mut self.entries {
            if entry.active && entry.vector == vector {
                entry.pending_count += 1;
            }
        }
    }

    pub fn has_pending(&self, pid: ProcessId) -> Option<u8> {
        for entry in &self.entries {
            if entry.active && entry.pid == pid.as_u64() && entry.pending_count > 0 {
                return Some(entry.vector);
            }
        }
        None
    }
}

#[cfg(kani)]
mod verification {
    use super::*;

    #[kani::proof]
    fn verify_register_sets_active() {
        let mut table = IrqForwardTable::new();
        let vector: u8 = kani::any();
        let pid = ProcessId::new(5);
        let r = table.register(vector, pid);
        assert!(r.is_ok());
        assert!(table.has_pending(pid).is_none(), "no pending after register");
    }

    #[kani::proof]
    fn verify_ack_decrements() {
        let mut table = IrqForwardTable::new();
        let pid = ProcessId::new(3);
        let _ = table.register(32, pid);
        table.notify(32);
        table.notify(32);
        assert!(table.has_pending(pid) == Some(32));
        table.ack(32, pid);
        assert!(table.has_pending(pid) == Some(32), "still 1 pending after ack");
        table.ack(32, pid);
        assert!(table.has_pending(pid).is_none(), "no pending after second ack");
    }

    #[kani::proof]
    fn verify_notify_increments() {
        let mut table = IrqForwardTable::new();
        let pid = ProcessId::new(2);
        let _ = table.register(40, pid);
        assert!(table.has_pending(pid).is_none());
        table.notify(40);
        assert!(table.has_pending(pid) == Some(40));
    }

    #[kani::proof]
    fn verify_has_pending_returns_correct_vector() {
        let mut table = IrqForwardTable::new();
        let pid = ProcessId::new(1);
        let vec: u8 = kani::any();
        let _ = table.register(vec, pid);
        table.notify(vec);
        let result = table.has_pending(pid);
        assert!(result == Some(vec));
    }

    #[kani::proof]
    fn verify_single_owner_per_slot() {
        let mut table = IrqForwardTable::new();
        let pid1 = ProcessId::new(1);
        let pid2 = ProcessId::new(2);
        let _ = table.register(32, pid1);
        table.notify(32);
        assert!(table.has_pending(pid2).is_none(), "wrong pid must not see pending");
    }
}

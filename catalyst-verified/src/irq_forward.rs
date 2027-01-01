//! Verified IRQ forwarding model
//!
//! Pure-logic model of IRQ forwarding from catalyst/src/interrupts.rs.
//! Replaces atomics with plain fields since Kani operates sequentially.
//!
//! Verified inline with Verus (deductive, unbounded) and Kani (bounded model checking).

use crate::types::ProcessId;

#[allow(unused_imports)]
use builtin::*;
#[allow(unused_imports)]
use builtin_macros::*;
#[allow(unused_imports)]
use vstd::array::ArrayAdditionalSpecFns;

verus! {

// Table-size bound: 16 in production and under Verus, 4 under Kani.
// Both arms must live INSIDE verus! — an exec const declared in this
// block shadows any same-named glob import at module scope, so the
// old `#[cfg(kani)] mod consts` + `use consts::*` shrink never applied:
// Kani built 16-entry tables whose scan loops (register/ack/notify/
// has_pending) ran 16 iterations into the sweeps' pinned
// --default-unwind 10 and failed their unwinding assertions — the one
// root cause behind all 5 irq_forward harness failures (#11 triage,
// 2027-01-01). The cfg pair here makes the bound mode-true again:
// Kani never runs Verus and Verus never sets cfg(kani), so each mode
// sees exactly one definition.
#[cfg(not(kani))]
pub const MAX_IRQ_FORWARDS: usize = 16;
#[cfg(kani)]
pub const MAX_IRQ_FORWARDS: usize = 4;

// ============================================================================
// Types
// ============================================================================

#[derive(Clone, Copy)]
pub struct IrqForwardEntry {
    pub vector: u8,
    pub pid: u64,
    pub active: bool,
    pub pending_count: u64,
}

impl IrqForwardEntry {
    pub fn new() -> (e: Self)
        ensures !e.active, e.pending_count == 0,
    {
        IrqForwardEntry {
            vector: 0,
            pid: 0,
            active: false,
            pending_count: 0,
        }
    }
}

pub struct IrqForwardTable {
    pub entries: [IrqForwardEntry; MAX_IRQ_FORWARDS],
}

// ============================================================================
// Specifications
// ============================================================================

/// Well-formedness: pending_count is 0 for inactive entries
pub open spec fn well_formed_table(table: &IrqForwardTable) -> bool {
    forall |i: int| 0 <= i < MAX_IRQ_FORWARDS as int ==>
        (!table.entries[i].active ==> table.entries[i].pending_count == 0)
}

/// After registration, at least one entry has the given vector+pid and is active
pub open spec fn entry_registered(
    table: &IrqForwardTable, vector: u8, pid: u64,
) -> bool {
    exists |i: int| 0 <= i < MAX_IRQ_FORWARDS as int
        && table.entries[i].active
        && table.entries[i].vector == vector
        && table.entries[i].pid == pid
}

// ============================================================================
// Implementation with inline specifications
// ============================================================================

impl IrqForwardTable {
    pub fn new() -> (table: Self)
        ensures
            well_formed_table(&table),
    {
        let init = IrqForwardEntry::new();
        IrqForwardTable {
            entries: [init; MAX_IRQ_FORWARDS],
        }
    }

    pub fn register(&mut self, vector: u8, pid_val: u64) -> (success: bool)
        requires well_formed_table(&*old(self)),
        ensures
            well_formed_table(&*final(self)),
            success ==> entry_registered(&*final(self), vector, pid_val),
    {
        let mut i: usize = 0;
        while i < MAX_IRQ_FORWARDS
            invariant
                i <= MAX_IRQ_FORWARDS,
                well_formed_table(&*self),
            decreases MAX_IRQ_FORWARDS - i,
        {
            if !self.entries[i].active {
                self.entries[i].vector = vector;
                self.entries[i].pid = pid_val;
                self.entries[i].pending_count = 0;
                self.entries[i].active = true;
                assert(self.entries[i as int].active);
                assert(self.entries[i as int].vector == vector);
                assert(self.entries[i as int].pid == pid_val);
                return true;
            }
            i = i + 1;
        }
        false
    }

    pub fn ack(&mut self, vector: u8, pid_val: u64)
        requires well_formed_table(&*old(self)),
        ensures well_formed_table(&*final(self)),
    {
        let mut i: usize = 0;
        while i < MAX_IRQ_FORWARDS
            invariant
                i <= MAX_IRQ_FORWARDS,
                well_formed_table(&*self),
            decreases MAX_IRQ_FORWARDS - i,
        {
            if self.entries[i].active
                && self.entries[i].vector == vector
                && self.entries[i].pid == pid_val
            {
                if self.entries[i].pending_count > 0 {
                    self.entries[i].pending_count =
                        self.entries[i].pending_count - 1;
                }
                return;
            }
            i = i + 1;
        }
    }

    pub fn notify(&mut self, vector: u8)
        requires well_formed_table(&*old(self)),
        ensures well_formed_table(&*final(self)),
    {
        let mut i: usize = 0;
        while i < MAX_IRQ_FORWARDS
            invariant
                i <= MAX_IRQ_FORWARDS,
                well_formed_table(&*self),
            decreases MAX_IRQ_FORWARDS - i,
        {
            if self.entries[i].active && self.entries[i].vector == vector {
                if self.entries[i].pending_count < u64::MAX {
                    self.entries[i].pending_count =
                        self.entries[i].pending_count + 1;
                }
            }
            i = i + 1;
        }
    }

    pub fn has_pending(&self, pid_val: u64) -> (result: Option<u8>)
        requires well_formed_table(self),
        ensures
            result.is_some() ==> entry_registered(self, result.unwrap(), pid_val),
    {
        let mut i: usize = 0;
        while i < MAX_IRQ_FORWARDS
            invariant
                i <= MAX_IRQ_FORWARDS,
            decreases MAX_IRQ_FORWARDS - i,
        {
            if self.entries[i].active
                && self.entries[i].pid == pid_val
                && self.entries[i].pending_count > 0
            {
                let v = self.entries[i].vector;
                assert(self.entries[i as int].active);
                assert(self.entries[i as int].vector == v);
                assert(self.entries[i as int].pid == pid_val);
                return Some(v);
            }
            i = i + 1;
        }
        None
    }
}

} // verus!

// Wrapper methods that accept ProcessId (outside verus! since ProcessId is not
// a Verus-verified type)
impl IrqForwardTable {
    pub fn register_pid(&mut self, vector: u8, pid: ProcessId) -> Result<(), &'static str> {
        if self.register(vector, pid.as_u64()) {
            Ok(())
        } else {
            Err("IRQ forward table full")
        }
    }

    pub fn ack_pid(&mut self, vector: u8, pid: ProcessId) {
        self.ack(vector, pid.as_u64());
    }

    pub fn has_pending_pid(&self, pid: ProcessId) -> Option<u8> {
        self.has_pending(pid.as_u64())
    }
}

#[allow(dead_code)]
#[cfg(kani)]
mod verification {
    use super::*;

    #[kani::proof]
    fn verify_register_sets_active() {
        let mut table = IrqForwardTable::new();
        let vector: u8 = kani::any();
        let pid = ProcessId::new(5);
        let r = table.register_pid(vector, pid);
        assert!(r.is_ok());
        assert!(
            table.has_pending_pid(pid).is_none(),
            "no pending after register"
        );
    }

    #[kani::proof]
    fn verify_ack_decrements() {
        let mut table = IrqForwardTable::new();
        let pid = ProcessId::new(3);
        let _ = table.register_pid(32, pid);
        table.notify(32);
        table.notify(32);
        assert!(table.has_pending_pid(pid) == Some(32));
        table.ack_pid(32, pid);
        assert!(
            table.has_pending_pid(pid) == Some(32),
            "still 1 pending after ack"
        );
        table.ack_pid(32, pid);
        assert!(
            table.has_pending_pid(pid).is_none(),
            "no pending after second ack"
        );
    }

    #[kani::proof]
    fn verify_notify_increments() {
        let mut table = IrqForwardTable::new();
        let pid = ProcessId::new(2);
        let _ = table.register_pid(40, pid);
        assert!(table.has_pending_pid(pid).is_none());
        table.notify(40);
        assert!(table.has_pending_pid(pid) == Some(40));
    }

    #[kani::proof]
    fn verify_has_pending_returns_correct_vector() {
        let mut table = IrqForwardTable::new();
        let pid = ProcessId::new(1);
        let vec: u8 = kani::any();
        let _ = table.register_pid(vec, pid);
        table.notify(vec);
        let result = table.has_pending_pid(pid);
        assert!(result == Some(vec));
    }

    #[kani::proof]
    fn verify_single_owner_per_slot() {
        let mut table = IrqForwardTable::new();
        let pid1 = ProcessId::new(1);
        let pid2 = ProcessId::new(2);
        let _ = table.register_pid(32, pid1);
        table.notify(32);
        assert!(
            table.has_pending_pid(pid2).is_none(),
            "wrong pid must not see pending"
        );
    }
}

//! Verified process spawn model
//!
//! Models the spawn resource allocation sequence as a state machine.
//! Verifies preconditions and postconditions without kernel dependencies.
//!
//! Verified inline with Verus (deductive, unbounded) and Kani (bounded model checking).

#[allow(unused_imports)]
use builtin::*;
#[allow(unused_imports)]
use builtin_macros::*;
#[allow(unused_imports)]
use vstd::array::ArrayAdditionalSpecFns;
#[allow(unused_imports)]
use vstd::slice::SliceAdditionalSpecFns;

use crate::types::ProcessId;

pub const MAX_PROGRAMS: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpawnError {
    InvalidIndex,
    InvalidProgram,
    NoPidsAvailable,
    PageTableFailed,
    RegistrationFailed,
}

verus! {

// Process-table bound: 256 in production and under Verus, 4 under Kani.
// Both arms live INSIDE verus! — an exec const declared in this block
// shadows any same-named glob import at module scope, so the old
// `#[cfg(kani)] mod consts` + `use consts::*` shrink never applied
// (#12 sweep, 2027-01-01). SYNTHOS-080 raised the production hard cap
// 64 -> 256 (the effective limit is boot-derived and clamped to this).
// spawn is in the never-ran tail behind ramfs — its 3 harnesses get
// their first true-shrink run this round.
#[cfg(not(kani))]
pub const MAX_PROCESSES: usize = 256;
#[cfg(kani)]
pub const MAX_PROCESSES: usize = 4;

// ============================================================================
// Types
// ============================================================================

#[derive(Clone, Copy)]
pub struct ProgramInfo {
    pub phys_addr: u64,
    pub size: u64,
    pub pid: u64,
}

impl ProgramInfo {
    pub fn empty() -> (r: Self)
        ensures
            r.phys_addr == 0,
            r.size == 0,
            r.pid == 0,
    {
        ProgramInfo { phys_addr: 0, size: 0, pid: 0 }
    }

    pub fn is_valid(&self) -> (r: bool)
        ensures r == (self.phys_addr != 0 && self.size != 0),
    {
        self.phys_addr != 0 && self.size != 0
    }
}

// ============================================================================
// PidAllocator with inline specifications
// ============================================================================

pub struct PidAllocator {
    pub used: [bool; MAX_PROCESSES],
}

impl PidAllocator {
    pub fn new() -> (r: Self)
        ensures
            forall|i: int| 0 <= i < MAX_PROCESSES as int ==> r.used[i] == false,
    {
        PidAllocator {
            used: [false; MAX_PROCESSES],
        }
    }

    pub fn mark_used(&mut self, pid_val: u64)
        requires pid_val < MAX_PROCESSES as u64,
        ensures
            final(self).used[pid_val as int] == true,
            forall|i: int| 0 <= i < MAX_PROCESSES as int && i != pid_val as int ==>
                final(self).used[i] == old(self).used[i],
    {
        assert(pid_val < MAX_PROCESSES as u64);
        assert(pid_val as usize as u64 == pid_val) by (nonlinear_arith)
            requires pid_val < 256;
        let idx = pid_val as usize;
        self.used[idx] = true;
    }

    pub fn allocate_raw(&mut self) -> (result: Option<u64>)
        ensures
            result.is_some() ==> {
                let pid = result.unwrap();
                &&& pid < MAX_PROCESSES as u64
                &&& final(self).used[pid as int] == true
                &&& old(self).used[pid as int] == false
            },
            result.is_some() ==> forall|i: int|
                0 <= i < MAX_PROCESSES as int && i != result.unwrap() as int ==>
                    final(self).used[i] == old(self).used[i],
            result.is_none() ==> forall|i: int|
                0 <= i < MAX_PROCESSES as int ==> final(self).used[i] == old(self).used[i],
    {
        let mut i: usize = 0;
        while i < MAX_PROCESSES
            invariant
                i <= MAX_PROCESSES,
                // Nothing changed so far
                forall|j: int| 0 <= j < MAX_PROCESSES as int ==>
                    self.used[j] == old(self).used[j],
                // All slots before i are used
                forall|j: int| 0 <= j < i as int ==> self.used[j] == true,
            decreases MAX_PROCESSES - i,
        {
            if !self.used[i] {
                self.used[i] = true;
                return Some(i as u64);
            }
            i = i + 1;
        }
        None
    }

    pub fn is_used_raw(&self, pid_val: u64) -> (result: bool)
        ensures
            pid_val >= MAX_PROCESSES as u64 ==> result == false,
            pid_val < MAX_PROCESSES as u64 ==>
                result == self.used[pid_val as int],
    {
        if pid_val >= MAX_PROCESSES as u64 {
            return false;
        }
        assert(pid_val < MAX_PROCESSES as u64);
        assert(pid_val as usize as u64 == pid_val) by (nonlinear_arith)
            requires pid_val < 256;
        let idx = pid_val as usize;
        self.used[idx]
    }

    pub fn validate_program(
        idx: usize,
        program_count: u32,
        programs: &[ProgramInfo],
    ) -> (result: bool)
        ensures
            result ==> idx < programs.len(),
            result ==> idx < program_count as usize,
            result ==> programs[idx as int].phys_addr != 0,
            result ==> programs[idx as int].size != 0,
    {
        if idx >= program_count as usize {
            return false;
        }
        if idx >= programs.len() {
            return false;
        }
        let info = &programs[idx];
        info.is_valid()
    }

}

} // verus!

// ============================================================================
// ProcessId wrappers — outside verus! because ProcessId is not Verus-aware
// ============================================================================

impl Default for PidAllocator {
    fn default() -> Self {
        Self::new()
    }
}

impl PidAllocator {
    /// Mark a PID as used (ProcessId wrapper)
    pub fn mark_used_pid(&mut self, pid: ProcessId) {
        let val = pid.as_u64();
        if val < MAX_PROCESSES as u64 {
            self.mark_used(val);
        }
    }

    /// Allocate a new PID, returning a ProcessId (wrapper)
    pub fn allocate(&mut self) -> Option<ProcessId> {
        self.allocate_raw().map(ProcessId::new)
    }

    /// Check if a PID is used (ProcessId wrapper)
    pub fn is_used(&self, pid: ProcessId) -> bool {
        self.is_used_raw(pid.as_u64())
    }
}

/// Validate a spawn request — returns a reference to the ProgramInfo if valid
pub fn validate_spawn(
    program_index: u64,
    program_count: u32,
    programs: &[ProgramInfo],
) -> Result<&ProgramInfo, SpawnError> {
    let idx = program_index as usize;
    if !PidAllocator::validate_program(idx, program_count, programs) {
        if idx >= program_count as usize || idx >= programs.len() {
            return Err(SpawnError::InvalidIndex);
        }
        return Err(SpawnError::InvalidProgram);
    }
    Ok(&programs[idx])
}

#[cfg(kani)]
mod verification {
    use super::*;

    #[kani::proof]
    fn verify_spawn_validates_index() {
        let programs = [ProgramInfo {
            phys_addr: 0x1000,
            size: 4096,
            pid: 0,
        }; 4];
        let program_count: u32 = kani::any();
        kani::assume(program_count <= 4);
        let index: u64 = kani::any();
        kani::assume(index >= program_count as u64);
        kani::assume(index < 100); // bound for tractability

        let r = validate_spawn(index, program_count, &programs);
        assert!(r.is_err());
    }

    #[kani::proof]
    fn verify_spawn_validates_program() {
        let programs = [
            ProgramInfo {
                phys_addr: 0,
                size: 0,
                pid: 0,
            },
            ProgramInfo {
                phys_addr: 0x1000,
                size: 0,
                pid: 0,
            },
            ProgramInfo {
                phys_addr: 0,
                size: 4096,
                pid: 0,
            },
        ];

        for i in 0..3u64 {
            let r = validate_spawn(i, 3, &programs);
            assert!(r.is_err(), "invalid program must be rejected");
        }
    }

    #[kani::proof]
    // Exhaustion loop runs MAX_PROCESSES iterations and allocate_raw's
    // scan is also bounded by it — both concrete fill loops (the
    // harness state is fully concrete; no symbolic forking), so the
    // full unwind is cheap. unwind(260) starved them at the fat 256
    // bound (pre-existing failure; SYNTHOS-080 slice (g)) and is
    // kept as headroom: the #12 cfg pair restores the Kani shrink
    // (4), so the loop exits at 4 well inside the bound.
    #[kani::unwind(260)]
    fn verify_pid_allocation_bounded() {
        let mut alloc = PidAllocator::new();
        for _ in 0..MAX_PROCESSES {
            if let Some(pid) = alloc.allocate() {
                assert!((pid.as_u64() as usize) < MAX_PROCESSES);
            }
        }
        assert!(alloc.allocate().is_none(), "must fail when full");
    }

    #[kani::proof]
    fn verify_pid_uniqueness() {
        let mut alloc = PidAllocator::new();
        let p1 = alloc.allocate();
        let p2 = alloc.allocate();
        assert!(p1.is_some() && p2.is_some());
        assert!(
            p1.unwrap() != p2.unwrap(),
            "allocated PIDs must be distinct"
        );
    }
}

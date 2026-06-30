//! Verified process spawn model
//!
//! Models the spawn resource allocation sequence as a state machine.
//! Verifies preconditions and postconditions without kernel dependencies.
//!
//! Verified inline with Verus (deductive, unbounded) and Kani (bounded model checking).

use crate::types::ProcessId;

#[allow(unused_imports)]
use builtin::*;
#[allow(unused_imports)]
use builtin_macros::*;
#[allow(unused_imports)]
use vstd::array::ArrayAdditionalSpecFns;

pub const MAX_PROGRAMS: usize = 64;


#[allow(dead_code)]
#[cfg(not(kani))]
mod consts {
    pub const MAX_PROCESSES: usize = 64;
}


#[allow(dead_code)]
#[cfg(kani)]
mod consts {
    pub const MAX_PROCESSES: usize = 4;
}

#[allow(unused_imports)]
use consts::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpawnError {
    InvalidIndex,
    InvalidProgram,
    NoPidsAvailable,
    PageTableFailed,
    RegistrationFailed,
}

#[derive(Debug, Clone, Copy)]
pub struct ProgramInfo {
    pub phys_addr: u64,
    pub size: u64,
    pub pid: u64,
}

impl ProgramInfo {
    pub const fn empty() -> Self {
        ProgramInfo { phys_addr: 0, size: 0, pid: 0 }
    }

    pub fn is_valid(&self) -> bool {
        self.phys_addr != 0 && self.size != 0
    }
}

verus! {

// Constants for Verus verification — shadow the cfg-gated consts outside.
pub const MAX_PROCESSES: usize = 64;

// ============================================================================
// Types
// ============================================================================

pub struct PidAllocator {
    pub used: [bool; MAX_PROCESSES],
}

// ============================================================================
// Specifications
// ============================================================================

/// A PID index is free
pub open spec fn pid_is_free(alloc: &PidAllocator, idx: int) -> bool {
    0 <= idx < MAX_PROCESSES as int && !alloc.used[idx]
}

/// A PID index is used
pub open spec fn pid_is_used(alloc: &PidAllocator, idx: int) -> bool {
    0 <= idx < MAX_PROCESSES as int && alloc.used[idx]
}

// ============================================================================
// Implementation with inline specifications
// ============================================================================

impl PidAllocator {
    pub fn new() -> (alloc: Self)
        ensures
            forall |i: int| 0 <= i < MAX_PROCESSES as int ==> !alloc.used[i],
    {
        PidAllocator { used: [false; MAX_PROCESSES] }
    }

    pub fn mark_used(&mut self, idx: usize)
        ensures
            idx < MAX_PROCESSES ==> final(self).used[idx as int],
            forall |j: int| 0 <= j < MAX_PROCESSES as int && j != idx as int
                ==> final(self).used[j] == old(self).used[j],
    {
        if idx < MAX_PROCESSES {
            self.used[idx] = true;
        }
    }

    pub fn allocate(&mut self) -> (result: Option<usize>)
        ensures
            result.is_some() ==> {
                let idx = result.unwrap() as int;
                &&& 0 <= idx < MAX_PROCESSES as int
                &&& !old(self).used[idx]
                &&& final(self).used[idx]
            },
            result.is_none() ==> *final(self) == *old(self),
            // Non-allocated slots are unchanged
            result.is_some() ==> forall |j: int|
                0 <= j < MAX_PROCESSES as int && j != result.unwrap() as int
                    ==> final(self).used[j] == old(self).used[j],
    {
        let mut i: usize = 0;
        while i < MAX_PROCESSES
            invariant
                i <= MAX_PROCESSES,
                *self == *old(self),
            decreases MAX_PROCESSES - i,
        {
            if !self.used[i] {
                self.used[i] = true;
                return Some(i);
            }
            i = i + 1;
        }
        None
    }

    pub fn is_used(&self, idx: usize) -> (result: bool)
        ensures
            idx < MAX_PROCESSES ==> result == self.used[idx as int],
            idx >= MAX_PROCESSES ==> !result,
    {
        idx < MAX_PROCESSES && self.used[idx]
    }

    pub fn free(&mut self, idx: usize)
        ensures
            idx < MAX_PROCESSES ==> !final(self).used[idx as int],
            forall |j: int| 0 <= j < MAX_PROCESSES as int && j != idx as int
                ==> final(self).used[j] == old(self).used[j],
    {
        if idx < MAX_PROCESSES {
            self.used[idx] = false;
        }
    }
}

// ============================================================================
// Proofs
// ============================================================================

proof fn lemma_allocate_yields_fresh(alloc_old: &PidAllocator, alloc_new: &PidAllocator, idx: int)
    requires
        0 <= idx < MAX_PROCESSES as int,
        !alloc_old.used[idx],
        alloc_new.used[idx],
        forall |j: int| 0 <= j < MAX_PROCESSES as int && j != idx
            ==> alloc_new.used[j] == alloc_old.used[j],
    ensures
        pid_is_used(alloc_new, idx),
        !pid_is_used(alloc_old, idx),
{
}

} // verus!

// Functions using ProcessId stay outside verus! (ProcessId not Verus-verified)
impl PidAllocator {
    pub fn mark_used_pid(&mut self, pid: ProcessId) {
        self.mark_used(pid.as_u64() as usize);
    }

    pub fn allocate_pid(&mut self) -> Option<ProcessId> {
        self.allocate().map(|idx| ProcessId::new(idx as u64))
    }

    pub fn is_used_pid(&self, pid: ProcessId) -> bool {
        self.is_used(pid.as_u64() as usize)
    }
}

pub fn validate_spawn(
    program_index: u64,
    program_count: u32,
    programs: &[ProgramInfo],
) -> Result<&ProgramInfo, SpawnError> {
    let idx = program_index as usize;
    if idx >= program_count as usize {
        return Err(SpawnError::InvalidIndex);
    }
    if idx >= programs.len() {
        return Err(SpawnError::InvalidIndex);
    }
    let info = &programs[idx];
    if !info.is_valid() {
        return Err(SpawnError::InvalidProgram);
    }
    Ok(info)
}


#[allow(dead_code)]
#[cfg(kani)]
mod verification {
    use super::*;

    #[kani::proof]
    fn verify_spawn_validates_index() {
        let programs = [ProgramInfo { phys_addr: 0x1000, size: 4096, pid: 0 }; 4];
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
            ProgramInfo { phys_addr: 0, size: 0, pid: 0 },
            ProgramInfo { phys_addr: 0x1000, size: 0, pid: 0 },
            ProgramInfo { phys_addr: 0, size: 4096, pid: 0 },
        ];

        for i in 0..3u64 {
            let r = validate_spawn(i, 3, &programs);
            assert!(r.is_err(), "invalid program must be rejected");
        }
    }

    #[kani::proof]
    #[kani::unwind(5)]
    fn verify_pid_allocation_bounded() {
        let mut alloc = PidAllocator::new();
        for _ in 0..MAX_PROCESSES {
            if let Some(idx) = alloc.allocate() {
                assert!(idx < MAX_PROCESSES);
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
        assert!(p1.unwrap() != p2.unwrap(), "allocated PIDs must be distinct");
    }
}

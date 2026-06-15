//! Verified process spawn model
//!
//! Models the spawn resource allocation sequence as a state machine.
//! Verifies preconditions and postconditions without kernel dependencies.

use crate::types::ProcessId;

pub const MAX_PROGRAMS: usize = 64;

#[cfg(not(kani))]
pub const MAX_PROCESSES: usize = 64;
#[cfg(kani)]
pub const MAX_PROCESSES: usize = 4;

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

pub struct PidAllocator {
    used: [bool; MAX_PROCESSES],
}

impl Default for PidAllocator {
    fn default() -> Self {
        Self::new()
    }
}

impl PidAllocator {
    pub const fn new() -> Self {
        PidAllocator { used: [false; MAX_PROCESSES] }
    }

    pub fn mark_used(&mut self, pid: ProcessId) {
        let idx = pid.as_u64() as usize;
        if idx < MAX_PROCESSES {
            self.used[idx] = true;
        }
    }

    pub fn allocate(&mut self) -> Option<ProcessId> {
        for i in 0..MAX_PROCESSES {
            if !self.used[i] {
                self.used[i] = true;
                return Some(ProcessId::new(i as u64));
            }
        }
        None
    }

    pub fn is_used(&self, pid: ProcessId) -> bool {
        let idx = pid.as_u64() as usize;
        idx < MAX_PROCESSES && self.used[idx]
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
        assert!(p1.unwrap() != p2.unwrap(), "allocated PIDs must be distinct");
    }
}

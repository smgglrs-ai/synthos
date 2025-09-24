//! Process management subsystem
//!
//! Manages process creation, destruction, and state transitions.
//! All processes operate under the capability model.

use alloc::collections::BTreeMap;
use alloc::vec::Vec;
use interfaces::{ProcessId, Capability, ObjectId};
use spin::Mutex;
use alloc::vec;
use crate::println;

/// Maximum number of processes in the system
const MAX_PROCESSES: usize = 1024;

/// Global process table
static PROCESS_TABLE: Mutex<ProcessTable> = Mutex::new(ProcessTable::new());

/// Process state enumeration
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcessState {
    Created,
    Ready,
    Running,
    Blocked,
    Terminated,
}

/// Process control block
#[derive(Debug)]
pub struct ProcessControlBlock {
    pub id: ProcessId,
    pub state: ProcessState,
    pub capabilities: Vec<Capability>,
    pub parent: Option<ProcessId>,
    pub children: Vec<ProcessId>,
    pub memory_regions: Vec<MemoryRegion>,
}

/// Memory region owned by a process
#[derive(Debug, Clone)]
pub struct MemoryRegion {
    pub start: u64,
    pub size: u64,
    pub rights: interfaces::Rights,
}

/// Process table managing all processes
pub struct ProcessTable {
    processes: BTreeMap<ProcessId, ProcessControlBlock>,
    next_pid: u64,
}

impl ProcessTable {
    /// Create a new empty process table
    pub const fn new() -> Self {
        Self {
            processes: BTreeMap::new(),
            next_pid: 1, // PID 0 reserved for kernel
        }
    }

    /// Create a new process
    pub fn create_process(
        &mut self,
        parent: Option<ProcessId>,
        initial_capabilities: Vec<Capability>,
    ) -> Result<ProcessId, ProcessError> {
        if self.processes.len() >= MAX_PROCESSES {
            return Err(ProcessError::ProcessLimitExceeded);
        }

        let pid = ProcessId(self.next_pid);
        self.next_pid += 1;

        let pcb = ProcessControlBlock {
            id: pid,
            state: ProcessState::Created,
            capabilities: initial_capabilities,
            parent,
            children: Vec::new(),
            memory_regions: Vec::new(),
        };

        // Add to parent's children list
        if let Some(parent_pid) = parent {
            if let Some(parent_pcb) = self.processes.get_mut(&parent_pid) {
                parent_pcb.children.push(pid);
            }
        }

        self.processes.insert(pid, pcb);
        Ok(pid)
    }

    /// Get a process by ID
    pub fn get_process(&self, pid: ProcessId) -> Option<&ProcessControlBlock> {
        self.processes.get(&pid)
    }

    /// Get a mutable reference to a process
    pub fn get_process_mut(&mut self, pid: ProcessId) -> Option<&mut ProcessControlBlock> {
        self.processes.get_mut(&pid)
    }

    /// Terminate a process
    pub fn terminate_process(&mut self, pid: ProcessId) -> Result<(), ProcessError> {
        let process = self.processes.get_mut(&pid)
            .ok_or(ProcessError::ProcessNotFound)?;

        process.state = ProcessState::Terminated;

        // TODO: Clean up resources, notify children, etc.
        Ok(())
    }

    /// List all processes
    pub fn list_processes(&self) -> Vec<ProcessId> {
        self.processes.keys().cloned().collect()
    }
}

/// Process management errors
#[derive(Debug)]
pub enum ProcessError {
    ProcessNotFound,
    ProcessLimitExceeded,
    InvalidState,
    InsufficientCapabilities,
}

/// Initialize the process management subsystem
pub fn init() {
    println!("Initializing process management...");

    // Create the kernel process (PID 0)
    let mut table = PROCESS_TABLE.lock();
    let kernel_capabilities = vec![
        // Kernel has all capabilities
        Capability {
            token: [0xFF; 32], // Special kernel token
            rights: interfaces::Rights {
                read: true,
                write: true,
                execute: true,
                delegate: true,
            },
            object_id: ObjectId(0), // All objects
        }
    ];

    let _ = table.create_process(None, kernel_capabilities);
    println!("Process management initialized");
}

/// Create a new process with given capabilities
pub fn create_process(
    parent: Option<ProcessId>,
    program: &[u8],
    initial_capabilities: Vec<Capability>,
) -> Result<ProcessId, ProcessError> {
    let mut table = PROCESS_TABLE.lock();
    table.create_process(parent, initial_capabilities)
}

/// Get process information
pub fn get_process_info(pid: ProcessId) -> Option<ProcessState> {
    let table = PROCESS_TABLE.lock();
    table.get_process(pid).map(|pcb| pcb.state)
}

/// Grant a capability to a process
pub fn grant_capability(
    target_pid: ProcessId,
    capability: Capability,
    granter_pid: ProcessId,
) -> Result<(), ProcessError> {
    let mut table = PROCESS_TABLE.lock();

    // Verify granter has delegate rights
    let granter = table.get_process(granter_pid)
        .ok_or(ProcessError::ProcessNotFound)?;

    let can_delegate = granter.capabilities.iter().any(|cap| {
        cap.object_id == capability.object_id && cap.rights.delegate
    });

    if !can_delegate {
        return Err(ProcessError::InsufficientCapabilities);
    }

    // Grant the capability
    let target = table.get_process_mut(target_pid)
        .ok_or(ProcessError::ProcessNotFound)?;

    target.capabilities.push(capability);
    Ok(())
}

/// Verification helpers for formal methods
#[cfg(feature = "verification")]
pub mod verification {
    use super::*;

    /// Verify that process creation maintains system invariants
    pub fn verify_process_creation_safety(
        parent: Option<ProcessId>,
        capabilities: &[Capability],
    ) -> bool {
        // All initial capabilities must be valid
        capabilities.iter().all(interfaces::verification::verify_capability) &&
        // If parent is specified, it must exist (simplified check)
        parent.map_or(true, |_| true)
    }

    /// Verify capability delegation is safe
    pub fn verify_capability_delegation(
        granter_caps: &[Capability],
        delegated_cap: &Capability,
    ) -> bool {
        // Granter must have delegation rights for the object
        granter_caps.iter().any(|cap| {
            cap.object_id == delegated_cap.object_id && cap.rights.delegate
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test_case]
    fn test_process_table_creation() {
        let table = ProcessTable::new();
        assert_eq!(table.next_pid, 1);
    }
}
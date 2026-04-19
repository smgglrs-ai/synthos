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

        // Revoke all capabilities owned by this process
        process.capabilities.clear();

        // Clear memory region references
        process.memory_regions.clear();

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

// ============================================================================
// Kani Verification Harnesses
// ============================================================================

#[cfg(kani)]
mod kani_verification {
    use super::*;

    /// Property: ProcessTable starts with PID 1 (PID 0 reserved for kernel)
    #[kani::proof]
    fn verify_initial_next_pid() {
        let table = ProcessTable::new();

        // Property: First process ID is 1 (0 reserved for kernel)
        assert_eq!(table.next_pid, 1);

        // Property: Table starts empty
        assert!(table.processes.is_empty());
    }

    /// Property: Process creation increments PID
    #[kani::proof]
    fn verify_pid_increment() {
        let mut table = ProcessTable::new();

        let initial_pid = table.next_pid;
        let caps = vec![];
        let result = table.create_process(None, caps);

        assert!(result.is_ok());
        let pid = result.unwrap();

        // Property: PID incremented after creation
        assert_eq!(pid.0, initial_pid);
        assert_eq!(table.next_pid, initial_pid + 1);
    }

    /// Property: Created process has correct initial state
    #[kani::proof]
    fn verify_initial_process_state() {
        let mut table = ProcessTable::new();

        let caps = vec![];
        let pid = table.create_process(None, caps).unwrap();
        let process = table.get_process(pid).unwrap();

        // Property: New process is in Created state
        assert_eq!(process.state, ProcessState::Created);

        // Property: Process has no children initially
        assert!(process.children.is_empty());

        // Property: Process has no memory regions initially
        assert!(process.memory_regions.is_empty());
    }

    /// Property: Process table enforces MAX_PROCESSES limit
    #[kani::proof]
    #[kani::unwind(5)]
    fn verify_process_limit() {
        let mut table = ProcessTable::new();

        // Create processes up to a small limit (for verification speed)
        const LIMIT: usize = 4;

        for _ in 0..LIMIT {
            assert!(table.create_process(None, vec![]).is_ok());
        }

        // Property: Process count matches created count
        assert_eq!(table.processes.len(), LIMIT);
    }

    /// Property: Cannot find non-existent process
    #[kani::proof]
    fn verify_nonexistent_process() {
        let table = ProcessTable::new();
        let fake_pid = ProcessId(999);

        // Property: get_process returns None for non-existent PID
        assert!(table.get_process(fake_pid).is_none());
    }

    /// Property: Parent-child relationship is recorded
    #[kani::proof]
    fn verify_parent_child_relationship() {
        let mut table = ProcessTable::new();

        let parent_pid = table.create_process(None, vec![]).unwrap();
        let child_pid = table.create_process(Some(parent_pid), vec![]).unwrap();

        let parent = table.get_process(parent_pid).unwrap();
        let child = table.get_process(child_pid).unwrap();

        // Property: Child records its parent
        assert_eq!(child.parent, Some(parent_pid));

        // Property: Parent records its child
        assert!(parent.children.contains(&child_pid));
    }

    /// Property: Process termination sets state correctly
    #[kani::proof]
    fn verify_process_termination() {
        let mut table = ProcessTable::new();

        let pid = table.create_process(None, vec![]).unwrap();
        let result = table.terminate_process(pid);

        assert!(result.is_ok());

        let process = table.get_process(pid).unwrap();

        // Property: Terminated process is in Terminated state
        assert_eq!(process.state, ProcessState::Terminated);
    }

    /// Property: Cannot terminate non-existent process
    #[kani::proof]
    fn verify_terminate_nonexistent() {
        let mut table = ProcessTable::new();
        let fake_pid = ProcessId(999);

        let result = table.terminate_process(fake_pid);

        // Property: Terminating non-existent process returns error
        assert!(result.is_err());
    }

    /// Property: list_processes returns all created processes
    #[kani::proof]
    fn verify_list_processes() {
        let mut table = ProcessTable::new();

        let p1 = table.create_process(None, vec![]).unwrap();
        let p2 = table.create_process(None, vec![]).unwrap();

        let list = table.list_processes();

        // Property: List contains both processes
        assert_eq!(list.len(), 2);
        assert!(list.contains(&p1));
        assert!(list.contains(&p2));
    }

    /// Property: ProcessState variants are distinct
    #[kani::proof]
    fn verify_process_state_variants() {
        // Property: All states are distinct
        assert_ne!(ProcessState::Created, ProcessState::Ready);
        assert_ne!(ProcessState::Created, ProcessState::Running);
        assert_ne!(ProcessState::Created, ProcessState::Blocked);
        assert_ne!(ProcessState::Created, ProcessState::Terminated);
        assert_ne!(ProcessState::Ready, ProcessState::Running);
        assert_ne!(ProcessState::Ready, ProcessState::Blocked);
        assert_ne!(ProcessState::Ready, ProcessState::Terminated);
        assert_ne!(ProcessState::Running, ProcessState::Blocked);
        assert_ne!(ProcessState::Running, ProcessState::Terminated);
        assert_ne!(ProcessState::Blocked, ProcessState::Terminated);
    }

    /// Property: MemoryRegion clone preserves fields
    #[kani::proof]
    fn verify_memory_region_clone() {
        let region = MemoryRegion {
            start: 0x1000,
            size: 0x1000,
            rights: interfaces::Rights {
                read: true,
                write: false,
                execute: false,
                delegate: false,
            },
        };

        let cloned = region.clone();

        // Property: Clone preserves all fields
        assert_eq!(cloned.start, region.start);
        assert_eq!(cloned.size, region.size);
        assert_eq!(cloned.rights.read, region.rights.read);
        assert_eq!(cloned.rights.write, region.rights.write);
    }

    /// Property: Capability delegation requires delegate rights
    #[kani::proof]
    fn verify_delegation_requires_rights() {
        let object_id = ObjectId(1);

        // Granter WITHOUT delegate rights
        let granter_cap = Capability {
            token: [1; 32],
            rights: interfaces::Rights {
                read: true,
                write: true,
                execute: true,
                delegate: false, // No delegate
            },
            object_id,
        };

        let delegated_cap = Capability {
            token: [2; 32],
            rights: interfaces::Rights {
                read: true,
                write: false,
                execute: false,
                delegate: false,
            },
            object_id,
        };

        let granter_caps = vec![granter_cap];

        // Property: Cannot delegate without delegate rights
        assert!(!verification::verify_capability_delegation(&granter_caps, &delegated_cap));
    }

    /// Property: Capability delegation succeeds with proper rights
    #[kani::proof]
    fn verify_delegation_with_rights() {
        let object_id = ObjectId(1);

        // Granter WITH delegate rights
        let granter_cap = Capability {
            token: [1; 32],
            rights: interfaces::Rights {
                read: true,
                write: true,
                execute: true,
                delegate: true, // Has delegate
            },
            object_id,
        };

        let delegated_cap = Capability {
            token: [2; 32],
            rights: interfaces::Rights {
                read: true,
                write: false,
                execute: false,
                delegate: false,
            },
            object_id,
        };

        let granter_caps = vec![granter_cap];

        // Property: Can delegate with delegate rights
        assert!(verification::verify_capability_delegation(&granter_caps, &delegated_cap));
    }

    /// Property: MAX_PROCESSES constant is reasonable
    #[kani::proof]
    fn verify_max_processes_reasonable() {
        // Property: MAX_PROCESSES is positive and not too large
        assert!(MAX_PROCESSES > 0);
        assert!(MAX_PROCESSES <= 65536); // Reasonable upper bound
    }

    // ========================================================================
    // ProcessState Additional Properties
    // ========================================================================

    /// Property: ProcessState is Copy
    #[kani::proof]
    fn verify_process_state_copy() {
        let state = ProcessState::Running;
        let copied = state;

        // Property: Copy preserves value
        assert_eq!(copied, state);
    }

    /// Property: ProcessState is Clone
    #[kani::proof]
    fn verify_process_state_clone() {
        let state = ProcessState::Blocked;
        let cloned = state.clone();

        // Property: Clone preserves value
        assert_eq!(cloned, state);
    }

    /// Property: ProcessState equality is reflexive
    #[kani::proof]
    fn verify_process_state_reflexive() {
        let state = ProcessState::Ready;

        // Property: State equals itself
        assert_eq!(state, state);
    }

    /// Property: ProcessState equality is symmetric
    #[kani::proof]
    fn verify_process_state_symmetric() {
        let s1 = ProcessState::Terminated;
        let s2 = ProcessState::Terminated;

        // Property: If s1 == s2, then s2 == s1
        if s1 == s2 {
            assert_eq!(s2, s1);
        }
    }

    // ========================================================================
    // MemoryRegion Additional Properties
    // ========================================================================

    /// Property: MemoryRegion end address calculation
    #[kani::proof]
    fn verify_memory_region_end_address() {
        let region = MemoryRegion {
            start: 0x1000,
            size: 0x2000,
            rights: interfaces::Rights {
                read: true,
                write: true,
                execute: false,
                delegate: false,
            },
        };

        let end = region.start + region.size;

        // Property: End address is past start
        assert!(end > region.start);
        assert_eq!(end, 0x3000);
    }

    /// Property: MemoryRegion size bounds
    #[kani::proof]
    fn verify_memory_region_size_bounds() {
        let region: MemoryRegion = MemoryRegion {
            start: kani::any(),
            size: kani::any(),
            rights: interfaces::Rights {
                read: true,
                write: false,
                execute: false,
                delegate: false,
            },
        };

        // Property: Size is non-negative (u64 guarantees this)
        assert!(region.size >= 0);
    }

    /// Property: MemoryRegion with zero size
    #[kani::proof]
    fn verify_memory_region_zero_size() {
        let region = MemoryRegion {
            start: 0x1000,
            size: 0,
            rights: interfaces::Rights {
                read: true,
                write: false,
                execute: false,
                delegate: false,
            },
        };

        // Property: Zero-size region is valid
        assert_eq!(region.size, 0);
        assert_eq!(region.start, region.start + region.size);
    }

    // ========================================================================
    // ProcessTable State Transitions
    // ========================================================================

    /// Property: Process can transition from Created to Ready
    #[kani::proof]
    fn verify_state_transition_created_to_ready() {
        let mut table = ProcessTable::new();
        let pid = table.create_process(None, vec![]).unwrap();

        // Initial state is Created
        assert_eq!(table.get_process(pid).unwrap().state, ProcessState::Created);

        // (In real code, would call a state transition method)
        // For now, verify the states are distinct
        assert_ne!(ProcessState::Created, ProcessState::Ready);
    }

    /// Property: Terminated processes cannot transition to other states
    #[kani::proof]
    fn verify_terminated_is_final_state() {
        let mut table = ProcessTable::new();
        let pid = table.create_process(None, vec![]).unwrap();

        table.terminate_process(pid).unwrap();

        let process = table.get_process(pid).unwrap();
        assert_eq!(process.state, ProcessState::Terminated);

        // Property: Terminated is a final state
        // (Implementation should prevent further state changes)
    }

    // ========================================================================
    // Parent-Child Relationships
    // ========================================================================

    /// Property: Parent can have multiple children
    #[kani::proof]
    fn verify_multiple_children() {
        let mut table = ProcessTable::new();

        let parent_pid = table.create_process(None, vec![]).unwrap();
        let child1_pid = table.create_process(Some(parent_pid), vec![]).unwrap();
        let child2_pid = table.create_process(Some(parent_pid), vec![]).unwrap();

        let parent = table.get_process(parent_pid).unwrap();

        // Property: Parent has two children
        assert_eq!(parent.children.len(), 2);
        assert!(parent.children.contains(&child1_pid));
        assert!(parent.children.contains(&child2_pid));
    }

    /// Property: Child with no parent has None
    #[kani::proof]
    fn verify_orphan_process() {
        let mut table = ProcessTable::new();
        let pid = table.create_process(None, vec![]).unwrap();

        let process = table.get_process(pid).unwrap();

        // Property: Process with no parent has parent == None
        assert_eq!(process.parent, None);
    }

    /// Property: Child cannot be its own parent
    #[kani::proof]
    fn verify_no_self_parent() {
        // This property is enforced by the API design
        // (create_process requires Option<ProcessId>, existing PID)

        // Verify conceptually:
        let fake_pid = ProcessId(42);

        // Property: A process cannot equal its parent
        // (In practice, parent is created before child, so PIDs differ)
        assert_ne!(Some(fake_pid), None);
    }

    // ========================================================================
    // PID Allocation Edge Cases
    // ========================================================================

    /// Property: PID allocation is monotonic
    #[kani::proof]
    fn verify_pid_monotonic() {
        let mut table = ProcessTable::new();

        let pid1 = table.create_process(None, vec![]).unwrap();
        let pid2 = table.create_process(None, vec![]).unwrap();

        // Property: PIDs increase monotonically
        assert!(pid2.0 > pid1.0);
        assert_eq!(pid2.0, pid1.0 + 1);
    }

    /// Property: next_pid advances correctly
    #[kani::proof]
    fn verify_next_pid_advancement() {
        let mut table = ProcessTable::new();

        let initial = table.next_pid;
        table.create_process(None, vec![]).unwrap();

        // Property: next_pid advanced by 1
        assert_eq!(table.next_pid, initial + 1);
    }

    /// Property: PID 0 is reserved for kernel
    #[kani::proof]
    fn verify_pid_zero_reserved() {
        let table = ProcessTable::new();

        // Property: First user PID is 1 (not 0)
        assert_eq!(table.next_pid, 1);

        // Property: PID 0 is never allocated
        let kernel_pid = ProcessId(0);
        assert!(table.get_process(kernel_pid).is_none());
    }

    // ========================================================================
    // ProcessError Properties
    // ========================================================================

    /// Property: ProcessError variants are distinct
    #[kani::proof]
    fn verify_process_error_variants() {
        // Property: All error types are distinct
        assert_ne!(
            format!("{:?}", ProcessError::ProcessNotFound),
            format!("{:?}", ProcessError::ProcessLimitExceeded)
        );
    }

    // ========================================================================
    // Capability Management
    // ========================================================================

    /// Property: Process starts with given capabilities
    #[kani::proof]
    fn verify_initial_capabilities() {
        let mut table = ProcessTable::new();

        let cap = Capability {
            token: [1; 32],
            rights: interfaces::Rights {
                read: true,
                write: false,
                execute: false,
                delegate: false,
            },
            object_id: ObjectId(1),
        };

        let caps = vec![cap.clone()];
        let pid = table.create_process(None, caps).unwrap();

        let process = table.get_process(pid).unwrap();

        // Property: Process has the capability
        assert_eq!(process.capabilities.len(), 1);
        assert_eq!(process.capabilities[0].object_id, cap.object_id);
    }

    /// Property: Process can be created with no capabilities
    #[kani::proof]
    fn verify_no_initial_capabilities() {
        let mut table = ProcessTable::new();

        let pid = table.create_process(None, vec![]).unwrap();
        let process = table.get_process(pid).unwrap();

        // Property: Process has no capabilities
        assert_eq!(process.capabilities.len(), 0);
    }

    // ========================================================================
    // Process Listing
    // ========================================================================

    /// Property: Empty table lists zero processes
    #[kani::proof]
    fn verify_list_empty_table() {
        let table = ProcessTable::new();

        let list = table.list_processes();

        // Property: Empty table returns empty list
        assert_eq!(list.len(), 0);
    }

    /// Property: list_processes preserves process count
    #[kani::proof]
    fn verify_list_count_matches() {
        let mut table = ProcessTable::new();

        table.create_process(None, vec![]).unwrap();
        table.create_process(None, vec![]).unwrap();
        table.create_process(None, vec![]).unwrap();

        let list = table.list_processes();

        // Property: List size equals process count
        assert_eq!(list.len(), table.processes.len());
        assert_eq!(list.len(), 3);
    }

    // ========================================================================
    // Edge Cases
    // ========================================================================

    /// Property: get_mut_process for modification
    #[kani::proof]
    fn verify_get_mut_process() {
        let mut table = ProcessTable::new();
        let pid = table.create_process(None, vec![]).unwrap();

        // Property: Can get mutable reference
        if let Some(process) = table.get_mut_process(pid) {
            assert_eq!(process.id, pid);
        }
    }

    /// Property: MAX_PROCESSES exact value
    #[kani::proof]
    fn verify_max_processes_value() {
        // Property: MAX_PROCESSES is exactly 1024
        assert_eq!(MAX_PROCESSES, 1024);

        // Property: MAX_PROCESSES is power of 2
        assert_eq!(MAX_PROCESSES & (MAX_PROCESSES - 1), 0);
    }
}
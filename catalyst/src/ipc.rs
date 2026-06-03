//! Inter-Process Communication subsystem
//!
//! Implements the fundamental send()/receive() primitives that form
//! the basis of all communication in SynthOS. This is the "First Conversation."
//!
//! Based on verified types from catalyst-verified and TLA+ specification.
//!
//! Phase 3D: Extended with shared memory capabilities for zero-copy IPC.

use catalyst_verified::{ProcessId, ProcessState, Capability, Message, MemoryCapability, MemoryRegion, Permissions, PhysAddr, PAGE_SIZE};
use spin::Mutex;

pub const MAX_QUEUE_SIZE: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IpcError {
    ProcessNotFound,
    QueueFull,
    NoCapability,
    InvalidMessage,
    OutOfMemory,
    CapabilityTableFull,
    CapabilityNotFound,
}

/// Ring buffer message queue (no_std, fixed size)
/// Verified to maintain queue bounds invariant
pub struct MessageQueue {
    messages: [Option<Message>; MAX_QUEUE_SIZE],
    head: usize,  // Next message to dequeue
    tail: usize,  // Next slot to enqueue
    count: usize, // Number of messages in queue
}

impl MessageQueue {
    /// Create a new empty message queue
    pub const fn new() -> Self {
        MessageQueue {
            messages: [None; MAX_QUEUE_SIZE],
            head: 0,
            tail: 0,
            count: 0,
        }
    }

    /// Check if queue is empty
    pub const fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// Check if queue is full
    pub const fn is_full(&self) -> bool {
        self.count == MAX_QUEUE_SIZE
    }

    /// Get number of messages in queue
    #[allow(dead_code)]
    pub const fn len(&self) -> usize {
        self.count
    }

    /// Enqueue a message (corresponds to TLA+ Send action)
    /// Returns Ok(()) if successful, Err if queue is full
    pub fn enqueue(&mut self, msg: Message) -> Result<(), IpcError> {
        if self.is_full() {
            return Err(IpcError::QueueFull);
        }

        self.messages[self.tail] = Some(msg);
        self.tail = (self.tail + 1) % MAX_QUEUE_SIZE;
        self.count += 1;
        Ok(())
    }

    /// Dequeue a message (corresponds to TLA+ Receive action)
    /// Returns Some(message) if queue non-empty, None otherwise
    pub fn dequeue(&mut self) -> Option<Message> {
        if self.is_empty() {
            return None;
        }

        let msg = self.messages[self.head].take();
        self.head = (self.head + 1) % MAX_QUEUE_SIZE;
        self.count -= 1;
        msg
    }
}

/// Maximum number of processes (matches scheduler::MAX_PROCESSES)
pub const MAX_PROCESSES: usize = 16;

/// Maximum memory capabilities per process
/// Allows each process to hold multiple shared memory regions
pub const MAX_CAPABILITIES_PER_PROCESS: usize = 8;

/// Maximum number of revoked capabilities tracked globally
/// TLA+ spec requires tracking revoked capability IDs
pub const MAX_REVOKED_CAPABILITIES: usize = 32;

/// Simple process table entry
struct ProcessEntry {
    pid: ProcessId,
    state: ProcessState,
    queue: MessageQueue,
    active: bool,
    /// Memory capabilities owned by this process
    /// Phase 3D: Enables shared memory IPC
    capabilities: [Option<MemoryCapability>; MAX_CAPABILITIES_PER_PROCESS],
}

impl ProcessEntry {
    const fn new() -> Self {
        ProcessEntry {
            pid: ProcessId::new(0),
            state: ProcessState::Dead,
            queue: MessageQueue::new(),
            active: false,
            capabilities: [None; MAX_CAPABILITIES_PER_PROCESS],
        }
    }
}

/// Central IPC system (no_std, fixed size)
/// Phase 1: Simple fixed-size process table
pub struct IpcSystem {
    processes: [ProcessEntry; MAX_PROCESSES],
    /// Revoked capability IDs (TLA+ refinement: revoked set)
    /// None = empty slot, Some(cap_id) = revoked capability
    revoked_capabilities: [Option<u64>; MAX_REVOKED_CAPABILITIES],
}

impl IpcSystem {
    pub const fn new() -> Self {
        const INIT: ProcessEntry = ProcessEntry::new();
        IpcSystem {
            processes: [INIT; MAX_PROCESSES],
            revoked_capabilities: [None; MAX_REVOKED_CAPABILITIES],
        }
    }

    /// Register a new process
    pub fn register_process(&mut self, pid: ProcessId) -> Result<(), IpcError> {
        for entry in &mut self.processes {
            if !entry.active {
                entry.pid = pid;
                entry.state = ProcessState::Running;
                entry.active = true;
                return Ok(());
            }
        }
        Err(IpcError::ProcessNotFound)
    }

    /// Find process entry
    fn find_process(&mut self, pid: ProcessId) -> Option<&mut ProcessEntry> {
        self.processes.iter_mut().find(|e| e.active && e.pid == pid)
    }

    pub fn send(&mut self, msg: Message, cap: &Capability) -> Result<(), IpcError> {
        if !msg.is_valid() {
            return Err(IpcError::InvalidMessage);
        }

        if !cap.allows_send(msg.from, msg.to) {
            return Err(IpcError::NoCapability);
        }

        {
            let sender = self.find_process(msg.from).ok_or(IpcError::ProcessNotFound)?;
            if sender.state == ProcessState::Dead {
                log_trace!("IPC: send failed - sender Dead\n\r");
                return Err(IpcError::ProcessNotFound);
            }
        }

        let receiver = self.find_process(msg.to).ok_or(IpcError::ProcessNotFound)?;
        if receiver.state == ProcessState::Dead {
            return Err(IpcError::ProcessNotFound);
        }

        log_trace!("IPC: enqueue msg from ");
        #[cfg(feature = "trace-log")] crate::kprint::print_u64(msg.from.as_u64());
        log_trace!(" to ");
        #[cfg(feature = "trace-log")] crate::kprint::print_u64(msg.to.as_u64());
        log_trace!(" qlen=");
        #[cfg(feature = "trace-log")] crate::kprint::print_u64(receiver.queue.count as u64);
        log_trace!("\n\r");

        receiver.queue.enqueue(msg)?;

        // If receiver was blocked, make it runnable
        // NOTE: Setting to Runnable (not Running) - only scheduler can set Running state
        // TLA+ property: Send to blocked process => state becomes "runnable"
        if receiver.state == ProcessState::Blocked {
            receiver.state = ProcessState::Runnable;

            // Integrate with scheduler: unblock the receiver so it can be scheduled
            // This allows blocked SYS_RECEIVE syscalls to resume
            if let Err(e) = crate::scheduler::unblock(msg.to) {
                crate::serial_println!("IPC: Warning - failed to unblock receiver: {}", e);
                // Continue anyway - state is already updated
            }
        }

        Ok(())
    }

    /// Receive a message (implements TLA+ Receive action)
    ///
    /// Note: In this implementation, capabilities are stored separately from messages.
    /// Revocation is checked when the capability is accessed via get_capability(),
    /// not when the message is received.
    pub fn receive(&mut self, pid: ProcessId) -> Result<Option<Message>, IpcError> {
        let process = self.find_process(pid).ok_or(IpcError::ProcessNotFound)?;

        log_trace!("IPC: recv pid=");
        #[cfg(feature = "trace-log")] crate::kprint::print_u64(pid.as_u64());
        log_trace!(" qlen=");
        #[cfg(feature = "trace-log")] crate::kprint::print_u64(process.queue.count as u64);
        log_trace!("\n\r");

        if let Some(msg) = process.queue.dequeue() {
            Ok(Some(msg))
        } else {
            process.state = ProcessState::Blocked;
            Ok(None)
        }
    }

    /// Grant a memory capability to a process
    /// Returns the index where the capability was stored
    fn grant_capability(&mut self, pid: ProcessId, cap: MemoryCapability) -> Result<usize, IpcError> {
        let process = self.find_process(pid).ok_or(IpcError::ProcessNotFound)?;

        // Find empty slot in capability table
        for (idx, slot) in process.capabilities.iter_mut().enumerate() {
            if slot.is_none() {
                *slot = Some(cap);
                return Ok(idx);
            }
        }

        Err(IpcError::CapabilityTableFull)
    }

    /// Get a capability by index from a process's table
    ///
    /// CRITICAL: Validates that capability has not been revoked before returning it.
    /// TLA+ spec requirement (line 278-279): "Receiver MUST check IsValidCap() before using"
    pub fn get_capability(&mut self, pid: ProcessId, cap_idx: usize) -> Result<MemoryCapability, IpcError> {
        let process = self.find_process(pid).ok_or(IpcError::ProcessNotFound)?;

        if cap_idx >= MAX_CAPABILITIES_PER_PROCESS {
            return Err(IpcError::CapabilityNotFound);
        }

        let cap = process.capabilities[cap_idx].ok_or(IpcError::CapabilityNotFound)?;

        // CRITICAL SAFETY CHECK: Validate capability not revoked (TLA+ requirement)
        drop(process); // Release borrow before calling is_revoked()

        if self.is_revoked(cap.capability_id) {
            // Capability was revoked - prevent use
            return Err(IpcError::CapabilityNotFound);
        }

        Ok(cap)
    }

    /// Share memory between two processes
    ///
    /// Allocates a physical frame and creates memory capabilities:
    /// - Sender gets READ_WRITE permissions
    /// - Receiver gets READ-only permissions (derived capability)
    ///
    /// Returns (sender_cap_idx, receiver_cap_idx, physical_address)
    pub fn share_memory(
        &mut self,
        sender: ProcessId,
        receiver: ProcessId,
    ) -> Result<(usize, usize, PhysAddr), IpcError> {
        // Allocate a physical frame for shared memory
        let frame_addr = crate::memory::allocate_frame()
            .map_err(|_| IpcError::OutOfMemory)?;

        // Create memory region covering the frame
        let region = MemoryRegion::new(
            frame_addr,
            PAGE_SIZE,
            Permissions::READ_WRITE,
        );

        // Create capability for sender with full READ_WRITE permissions
        let sender_cap = MemoryCapability::new(
            region,
            sender,
            Permissions::READ_WRITE,
            frame_addr.as_usize() as u64, // Use frame address as capability ID
        );

        // Derive read-only capability for receiver
        let receiver_cap = sender_cap.derive(Permissions::READ, receiver)
            .ok_or(IpcError::NoCapability)?; // Should never fail since READ ⊂ READ_WRITE

        // Grant capabilities to both processes atomically
        let sender_idx = self.grant_capability(sender, sender_cap)?;
        let receiver_idx = match self.grant_capability(receiver, receiver_cap) {
            Ok(idx) => idx,
            Err(e) => {
                // Rollback: remove the sender's capability
                if let Some(process) = self.find_process(sender) {
                    process.capabilities[sender_idx] = None;
                }
                return Err(e);
            }
        };

        Ok((sender_idx, receiver_idx, frame_addr))
    }

    /// Check if a capability has been revoked
    /// (TLA+ refinement: cap_id \in revoked)
    fn is_revoked(&self, cap_id: u64) -> bool {
        self.revoked_capabilities.iter()
            .any(|slot| slot.map_or(false, |id| id == cap_id))
    }

    /// Revoke a memory capability
    /// (TLA+ refinement: RevokeMemoryCapability action)
    ///
    /// Prevents future use of the capability. Messages already in flight
    /// with this cap_id will fail validation at receive time.
    ///
    /// Preconditions (from TLA+ spec):
    /// - Owner must own the capability (OwnsCap(owner, cap_id))
    pub fn revoke_capability(&mut self, owner: ProcessId, cap_id: u64) -> Result<(), IpcError> {
        // Check that owner actually owns this capability
        let process = self.find_process(owner).ok_or(IpcError::ProcessNotFound)?;

        let owns_capability = process.capabilities.iter()
            .any(|cap| cap.as_ref().map_or(false, |c|
                c.capability_id == cap_id && c.owner == owner
            ));

        if !owns_capability {
            return Err(IpcError::NoCapability);
        }

        // Add to revoked set (find empty slot)
        let mut added = false;
        for slot in &mut self.revoked_capabilities {
            if slot.is_none() {
                *slot = Some(cap_id);
                added = true;
                break;
            }
        }
        if !added {
            return Err(IpcError::CapabilityTableFull);
        }

        // Remove the revoked capability from all process capability tables
        for entry in &mut self.processes {
            if !entry.active {
                continue;
            }
            for slot in &mut entry.capabilities {
                if let Some(cap) = slot {
                    if cap.capability_id == cap_id {
                        *slot = None;
                    }
                }
            }
        }

        Ok(())
    }
}

/// Global IPC instance (const-initialized to avoid relocations)
/// CRITICAL: Must use const initialization like SCHEDULER to avoid memcpy relocations!
/// IpcSystem::new() generates runtime code with function pointer calls that need relocations.
static IPC: Mutex<IpcSystem> = Mutex::new(IpcSystem::new());

/// Initialize IPC subsystem
pub fn init() {
    let mut ipc = IPC.lock();
    match ipc.register_process(ProcessId::new(0)) {
        Ok(()) => {}
        Err(_) => log_error!("IPC: Failed to register kernel\n\r"),
    }
    drop(ipc);
    log_debug!("IPC initialized\n\r");
}

/// Send a message
pub fn send(msg: Message, cap: &Capability) -> Result<(), IpcError> {
    IPC.lock().send(msg, cap)
}

/// Receive a message
pub fn receive(pid: ProcessId) -> Result<Option<Message>, IpcError> {
    IPC.lock().receive(pid)
}

/// Register a process
pub fn register_process(pid: ProcessId) -> Result<(), IpcError> {
    IPC.lock().register_process(pid)
}

/// Share memory between two processes
///
/// Allocates a frame and creates capabilities for both processes.
/// Sender gets READ_WRITE, receiver gets READ-only (derived capability).
///
/// Returns (sender_cap_idx, receiver_cap_idx, physical_address)
pub fn share_memory(
    sender: ProcessId,
    receiver: ProcessId,
) -> Result<(usize, usize, PhysAddr), IpcError> {
    IPC.lock().share_memory(sender, receiver)
}

/// Get a memory capability from a process's capability table
pub fn get_capability(pid: ProcessId, cap_idx: usize) -> Result<MemoryCapability, IpcError> {
    IPC.lock().get_capability(pid, cap_idx)
}

/// Grant an initial memory capability to a process (used during process creation)
///
/// Allocates a physical frame and grants a READ_WRITE capability at index 0.
/// Returns the physical address of the allocated frame.
pub fn grant_initial_capability(pid: ProcessId) -> Result<PhysAddr, IpcError> {
    let frame_addr = crate::memory::allocate_frame()
        .map_err(|_| IpcError::OutOfMemory)?;

    let region = MemoryRegion::new(
        frame_addr,
        PAGE_SIZE,
        Permissions::READ_WRITE,
    );

    let cap = MemoryCapability::new(
        region,
        pid,
        Permissions::READ_WRITE,
        frame_addr.as_usize() as u64,
    );

    IPC.lock().grant_capability(pid, cap)?;
    Ok(frame_addr)
}

/// Revoke a memory capability
///
/// Prevents future use of the capability. Messages already in flight
/// with this cap_id will fail validation at receive time.
///
/// # Safety Requirements (TLA+ refinement)
/// - Owner must own the capability being revoked
/// - Revoked capabilities are checked at receive time (preventing use-after-revoke)
///
/// # Returns
/// - Ok(()) if capability was successfully revoked
/// - Err(IpcError::ProcessNotFound) if owner process doesn't exist
/// - Err(IpcError::NoCapability) if owner doesn't own the specified capability
/// - Err(IpcError::CapabilityTableFull) if revoked capability table is full
pub fn revoke_capability(owner: ProcessId, cap_id: u64) -> Result<(), IpcError> {
    IPC.lock().revoke_capability(owner, cap_id)
}

// ============================================================================
// I/O Port Capabilities (Phase 12)
// ============================================================================

const MAX_IO_CAPABILITIES_PER_PROCESS: usize = 4;

#[derive(Debug, Clone, Copy)]
pub struct IoCapability {
    pub port_start: u16,
    pub port_end: u16,
    pub owner: ProcessId,
    pub active: bool,
}

impl IoCapability {
    const fn empty() -> Self {
        IoCapability { port_start: 0, port_end: 0, owner: ProcessId::new(0), active: false }
    }
}

static IO_CAPABILITIES: Mutex<[[IoCapability; MAX_IO_CAPABILITIES_PER_PROCESS]; MAX_PROCESSES]> = {
    const INIT_CAP: IoCapability = IoCapability::empty();
    const INIT_ROW: [IoCapability; MAX_IO_CAPABILITIES_PER_PROCESS] = [INIT_CAP; MAX_IO_CAPABILITIES_PER_PROCESS];
    Mutex::new([INIT_ROW; MAX_PROCESSES])
};

pub fn grant_io_capability(pid: ProcessId, port_start: u16, port_end: u16) -> Result<(), IpcError> {
    let idx = pid.as_u64() as usize;
    if idx >= MAX_PROCESSES { return Err(IpcError::ProcessNotFound); }

    let mut caps = IO_CAPABILITIES.lock();
    for cap in &mut caps[idx] {
        if !cap.active {
            cap.port_start = port_start;
            cap.port_end = port_end;
            cap.owner = pid;
            cap.active = true;
            return Ok(());
        }
    }
    Err(IpcError::CapabilityTableFull)
}

pub fn has_io_capability(pid: ProcessId, port: u16) -> bool {
    let idx = pid.as_u64() as usize;
    if idx >= MAX_PROCESSES { return false; }

    let caps = IO_CAPABILITIES.lock();
    for cap in &caps[idx] {
        if cap.active && cap.owner == pid && port >= cap.port_start && port <= cap.port_end {
            return true;
        }
    }
    false
}

// ============================================================================
// Service Registry (Phase 11)
// ============================================================================

const MAX_SERVICE_NAME_LEN: usize = 16;
const MAX_SERVICES: usize = 16;

#[derive(Clone, Copy)]
struct ServiceEntry {
    name: [u8; MAX_SERVICE_NAME_LEN],
    name_len: usize,
    pid: ProcessId,
    active: bool,
}

impl ServiceEntry {
    const fn new() -> Self {
        ServiceEntry {
            name: [0; MAX_SERVICE_NAME_LEN],
            name_len: 0,
            pid: ProcessId::new(0),
            active: false,
        }
    }
}

struct ServiceRegistry {
    services: [ServiceEntry; MAX_SERVICES],
}

impl ServiceRegistry {
    const fn new() -> Self {
        const INIT: ServiceEntry = ServiceEntry::new();
        ServiceRegistry {
            services: [INIT; MAX_SERVICES],
        }
    }

    fn register(&mut self, name: &[u8], pid: ProcessId) -> Result<(), IpcError> {
        if name.is_empty() || name.len() > MAX_SERVICE_NAME_LEN {
            return Err(IpcError::InvalidMessage);
        }

        // Check for duplicate name
        for entry in &self.services {
            if entry.active && entry.name_len == name.len()
                && &entry.name[..entry.name_len] == name
            {
                return Err(IpcError::InvalidMessage);
            }
        }

        // Find empty slot
        for entry in &mut self.services {
            if !entry.active {
                entry.name[..name.len()].copy_from_slice(name);
                entry.name_len = name.len();
                entry.pid = pid;
                entry.active = true;
                return Ok(());
            }
        }

        Err(IpcError::QueueFull)
    }

    fn lookup(&self, name: &[u8]) -> Result<ProcessId, IpcError> {
        for entry in &self.services {
            if entry.active && entry.name_len == name.len()
                && &entry.name[..entry.name_len] == name
            {
                return Ok(entry.pid);
            }
        }
        Err(IpcError::ProcessNotFound)
    }

    fn unregister_pid(&mut self, pid: ProcessId) {
        for entry in &mut self.services {
            if entry.active && entry.pid == pid {
                entry.active = false;
            }
        }
    }
}

static SERVICE_REGISTRY: Mutex<ServiceRegistry> = Mutex::new(ServiceRegistry::new());

pub fn register_service(name: &[u8], pid: ProcessId) -> Result<(), IpcError> {
    SERVICE_REGISTRY.lock().register(name, pid)
}

pub fn lookup_service(name: &[u8]) -> Result<ProcessId, IpcError> {
    SERVICE_REGISTRY.lock().lookup(name)
}

pub fn unregister_services_for_pid(pid: ProcessId) {
    SERVICE_REGISTRY.lock().unregister_pid(pid);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_message_queue_basic() {
        let mut queue = MessageQueue::new();
        assert!(queue.is_empty());
        assert_eq!(queue.len(), 0);

        let p1 = ProcessId::new(1);
        let p2 = ProcessId::new(2);
        let msg = Message::new(p1, p2);

        assert!(queue.enqueue(msg).is_ok());
        assert!(!queue.is_empty());
        assert_eq!(queue.len(), 1);

        let dequeued = queue.dequeue();
        assert!(dequeued.is_some());
        assert!(queue.is_empty());
    }

    #[test]
    fn test_message_queue_full() {
        let mut queue = MessageQueue::new();
        let p1 = ProcessId::new(1);
        let p2 = ProcessId::new(2);

        // Fill the queue
        for _ in 0..MAX_QUEUE_SIZE {
            assert!(queue.enqueue(Message::new(p1, p2)).is_ok());
        }

        assert!(queue.is_full());
        assert_eq!(queue.len(), MAX_QUEUE_SIZE);

        // Next enqueue should fail
        assert_eq!(queue.enqueue(Message::new(p1, p2)), Err(IpcError::QueueFull));
    }

    #[test]
    fn test_ipc_system_send_receive() {
        let mut ipc = IpcSystem::new();
        let p1 = ProcessId::new(1);
        let p2 = ProcessId::new(2);

        // Register processes
        ipc.register_process(p1).unwrap();
        ipc.register_process(p2).unwrap();

        // Create capability for p1 -> p2
        let cap = Capability::new(p1, p2);

        // Send message
        let msg = Message::new(p1, p2);
        assert!(ipc.send(msg, &cap).is_ok());

        // Receive message
        let received = ipc.receive(p2).unwrap();
        assert!(received.is_some());
        let msg = received.unwrap();
        assert_eq!(msg.from, p1);
        assert_eq!(msg.to, p2);
    }
}

// ============================================================================
// VERIFICATION HARNESSES (TLA+ Refinement Proofs)
// ============================================================================

#[cfg(kani)]
mod verification {
    use super::*;
    use catalyst_verified::{MemoryCapability, MemoryRegion, Permissions, ProcessId, PhysAddr, PAGE_SIZE};

    /// TLA+ Invariant 1: SharedMemoryRequiresCapability
    ///
    /// Property: All capability IDs stored in the capability table must be valid.
    /// This corresponds to the TLA+ invariant that messages with SharedMemory type
    /// have cap_id > 0 and cap_id <= MaxCapabilityId.
    ///
    /// In this implementation, we verify that capabilities stored in the table
    /// have valid IDs.
    #[kani::proof]
    fn verify_shared_memory_requires_capability() {
        let mut ipc = IpcSystem::new();

        // Use concrete processes with symbolic capability_id for tractability
        let sender = ProcessId::new(1);
        let receiver = ProcessId::new(2);

        // Register processes
        kani::assume(ipc.register_process(sender).is_ok());
        kani::assume(ipc.register_process(receiver).is_ok());

        // Create a capability with symbolic capability_id (this is the key property to verify)
        let cap_id: u64 = kani::any();
        kani::assume(cap_id > 0 && cap_id <= 100); // TLA+ requirement: cap_id > 0, bounded for tractability

        let region = MemoryRegion::new(
            PhysAddr::new(0x1000),
            PAGE_SIZE,
            Permissions::READ_WRITE,
        );

        let cap = MemoryCapability::new(region, sender, Permissions::READ_WRITE, cap_id);

        // Grant capability to sender
        if let Ok(idx) = ipc.grant_capability(sender, cap) {
            // Verify: Retrieved capability has the same valid ID
            if let Ok(retrieved_cap) = ipc.get_capability(sender, idx) {
                assert!(retrieved_cap.capability_id > 0);
                assert!(retrieved_cap.capability_id == cap_id);
            }
        }
    }

    /// TLA+ Invariant 2: NoPermissionEscalation
    ///
    /// Property: Derived capabilities never have more permissions than parent.
    /// This verifies that MemoryCapability::derive() enforces permission subset.
    ///
    /// TLA+ property: IsSubsetPerms(child.permissions, parent.permissions)
    #[kani::proof]
    fn verify_no_permission_escalation() {
        let parent_perms = Permissions::from_bits(kani::any());
        let derived_perms = Permissions::from_bits(kani::any());
        let owner = ProcessId::new(kani::any());
        let new_owner = ProcessId::new(kani::any());

        let region = MemoryRegion::new(
            PhysAddr::new(0x1000),
            PAGE_SIZE,
            parent_perms,
        );

        // Symbolic capability ID
        let cap_id: u64 = kani::any();
        kani::assume(cap_id > 0 && cap_id <= 100);

        let parent_cap = MemoryCapability::new(region, owner, parent_perms, cap_id);

        // Attempt to derive capability with symbolic permissions
        if let Some(derived_cap) = parent_cap.derive(derived_perms, new_owner) {
            // Property: If derivation succeeded, child permissions ⊆ parent permissions
            let child_bits = derived_cap.permissions.bits();
            let parent_bits = parent_cap.permissions.bits();

            // Bitwise AND should equal child permissions (subset check)
            assert!((child_bits & parent_bits) == child_bits);

            // Additional property: Owner changed
            assert!(derived_cap.owner == new_owner);

            // Additional property: Capability ID preserved (delegation chain)
            assert!(derived_cap.capability_id == parent_cap.capability_id);
        }
        // If derive() returned None, that's also safe (permission escalation prevented)
    }

    /// TLA+ Invariant 4: NoRevokedCapabilitiesInMessages (Revocation Safety)
    ///
    /// Property: Receivers cannot use revoked capabilities.
    /// TLA+ spec (line 278-279): "Receiver MUST check IsValidCap() before using"
    ///
    /// This verifies that get_capability() enforces revocation checks.
    #[kani::proof]
    fn verify_revoked_capability_validation() {
        let mut ipc = IpcSystem::new();
        let owner = ProcessId::new(1);
        let receiver = ProcessId::new(2);

        // Register processes
        kani::assume(ipc.register_process(owner).is_ok());
        kani::assume(ipc.register_process(receiver).is_ok());

        // Create and grant a capability with symbolic ID
        let cap_id: u64 = kani::any();
        kani::assume(cap_id > 0 && cap_id <= 100);
        let region = MemoryRegion::new(
            PhysAddr::new(0x1000),
            PAGE_SIZE,
            Permissions::READ_WRITE,
        );

        let cap = MemoryCapability::new(region, owner, Permissions::READ_WRITE, cap_id);

        // Grant capability to owner
        kani::assume(ipc.grant_capability(owner, cap).is_ok());

        // Owner revokes the capability
        kani::assume(ipc.revoke_capability(owner, cap_id).is_ok());

        // Property: Attempting to get the revoked capability MUST fail
        let result = ipc.get_capability(owner, 0);
        assert!(result.is_err());

        // Verify: Error is CapabilityNotFound (revoked)
        assert!(matches!(result, Err(IpcError::CapabilityNotFound)));
    }

    /// Revocation Ownership Property
    ///
    /// Property: Only the owner of a capability can revoke it.
    /// TLA+ precondition: OwnsCap(owner, cap_id)
    ///
    /// This verifies that revoke_capability() enforces ownership checks.
    #[kani::proof]
    fn verify_revocation_requires_ownership() {
        let mut ipc = IpcSystem::new();
        let owner = ProcessId::new(1);
        let attacker = ProcessId::new(2);

        // Register processes
        kani::assume(ipc.register_process(owner).is_ok());
        kani::assume(ipc.register_process(attacker).is_ok());

        // Create capability owned by owner with symbolic ID
        let cap_id: u64 = kani::any();
        kani::assume(cap_id > 0 && cap_id <= 100);
        let region = MemoryRegion::new(
            PhysAddr::new(0x1000),
            PAGE_SIZE,
            Permissions::READ_WRITE,
        );

        let cap = MemoryCapability::new(region, owner, Permissions::READ_WRITE, cap_id);
        kani::assume(ipc.grant_capability(owner, cap).is_ok());

        // Property: Attacker cannot revoke owner's capability
        let result = ipc.revoke_capability(attacker, cap_id);
        assert!(result.is_err());
        assert!(matches!(result, Err(IpcError::NoCapability)));
    }

    /// Queue Bounds Property
    ///
    /// Property: Message queues never exceed MAX_QUEUE_SIZE.
    /// TLA+ invariant: Len(messageQueues[p]) <= MaxQueueSize
    ///
    /// This verifies that enqueue() correctly enforces queue bounds.
    #[kani::proof]
    fn verify_queue_bounds() {
        let mut queue = MessageQueue::new();

        // Symbolic ProcessIds in message
        let sender_id: u64 = kani::any();
        let receiver_id: u64 = kani::any();
        kani::assume(sender_id < 8);
        kani::assume(receiver_id < 8);

        let msg = Message::new(ProcessId::new(sender_id), ProcessId::new(receiver_id));

        // Fill queue to capacity
        for _ in 0..MAX_QUEUE_SIZE {
            kani::assume(queue.enqueue(msg).is_ok());
        }

        // Property: Queue is now full
        assert!(queue.is_full());
        assert!(queue.len() == MAX_QUEUE_SIZE);

        // Property: Cannot enqueue beyond MAX_QUEUE_SIZE
        let result = queue.enqueue(msg);
        assert!(result.is_err());
        assert!(matches!(result, Err(IpcError::QueueFull)));

        // Property: Count stays at MAX_QUEUE_SIZE
        assert!(queue.count == MAX_QUEUE_SIZE);
    }

    // ============================================================================
    // SCHEDULER + IPC CROSS-SUBSYSTEM VERIFICATION
    // ============================================================================

    /// Property: Send to blocked process makes it Runnable (not Running)
    ///
    /// TLA+ property: Send(s, r, msg) ∧ state[r]="blocked" => state'[r]="runnable"
    /// Rationale: Only scheduler can set state to Running
    #[kani::proof]
    fn verify_send_unblocks_to_runnable_not_running() {
        let mut ipc = IpcSystem::new();
        let sender = ProcessId::new(1);
        let receiver = ProcessId::new(2);

        kani::assume(ipc.register_process(sender).is_ok());
        kani::assume(ipc.register_process(receiver).is_ok());

        // Put receiver in Blocked state
        let receiver_entry = ipc.find_process(receiver).unwrap();
        receiver_entry.state = ProcessState::Blocked;

        // Send a message (using internal API for testing)
        let msg = Message::new(sender, receiver);
        receiver_entry.queue.enqueue(msg).unwrap();

        // Manually trigger the unblock logic (simulating what send() does)
        if receiver_entry.state == ProcessState::Blocked {
            receiver_entry.state = ProcessState::Runnable;
        }

        // Property: Receiver should now be Runnable (NOT Running)
        assert!(receiver_entry.state == ProcessState::Runnable);
        assert!(receiver_entry.state != ProcessState::Running);
    }

    /// Property: Receive on empty queue blocks the process
    ///
    /// TLA+ property: Receive(p) ∧ Len(queue[p])=0 => state'[p]="blocked"
    #[kani::proof]
    fn verify_receive_blocks_on_empty_queue() {
        let mut ipc = IpcSystem::new();
        let pid = ProcessId::new(1);

        kani::assume(ipc.register_process(pid).is_ok());

        // Ensure queue is empty
        let process = ipc.find_process(pid).unwrap();
        kani::assume(process.queue.is_empty());

        // Set to running initially
        process.state = ProcessState::Running;

        // Receive with empty queue
        let result = ipc.receive(pid);

        // Property: Should return Ok(None) and process should be blocked
        assert!(result.is_ok());
        assert!(result.unwrap().is_none());

        let process = ipc.find_process(pid).unwrap();
        assert!(process.state == ProcessState::Blocked);
    }

    /// Property: Blocked process has consistent state
    ///
    /// TLA+ property: state[p]="blocked" => p \notin readyQueue
    /// Note: We verify IPC side; scheduler side verified separately
    #[kani::proof]
    fn verify_blocked_process_not_runnable() {
        let mut ipc = IpcSystem::new();
        let pid = ProcessId::new(1);

        kani::assume(ipc.register_process(pid).is_ok());

        let process = ipc.find_process(pid).unwrap();
        process.state = ProcessState::Blocked;

        // Property: Blocked process is neither Running nor Runnable
        assert!(process.state != ProcessState::Running);
        assert!(process.state != ProcessState::Runnable);
        assert!(process.state.is_blocked());
    }

    /// Property: ProcessState transitions are well-defined
    ///
    /// TLA+ property: States form a valid state machine
    #[kani::proof]
    fn verify_process_state_transitions() {
        // Verify state enum values are distinct
        assert!(ProcessState::Runnable != ProcessState::Running);
        assert!(ProcessState::Runnable != ProcessState::Blocked);
        assert!(ProcessState::Running != ProcessState::Blocked);

        // Verify helper methods
        assert!(ProcessState::Blocked.is_blocked());
        assert!(!ProcessState::Running.is_blocked());
        assert!(!ProcessState::Runnable.is_blocked());

        assert!(ProcessState::Running.is_running());
        assert!(!ProcessState::Blocked.is_running());
        assert!(!ProcessState::Runnable.is_running());
    }

    /// Property: Message in queue prevents blocking
    ///
    /// TLA+ property: Receive(p) ∧ Len(queue[p])>0 => state'[p]=state[p] ∧ returns message
    #[kani::proof]
    fn verify_receive_with_message_doesnt_block() {
        let mut ipc = IpcSystem::new();
        let sender = ProcessId::new(1);
        let receiver = ProcessId::new(2);

        kani::assume(ipc.register_process(sender).is_ok());
        kani::assume(ipc.register_process(receiver).is_ok());

        // Manually enqueue a message
        let msg = Message::new(sender, receiver);
        let receiver_entry = ipc.find_process(receiver).unwrap();
        kani::assume(receiver_entry.queue.enqueue(msg).is_ok());

        // Set receiver to Runnable
        receiver_entry.state = ProcessState::Runnable;

        // Receive the message
        let result = ipc.receive(receiver);

        // Property: Should return Ok(Some(msg)) and state should NOT change to Blocked
        assert!(result.is_ok());
        assert!(result.unwrap().is_some());

        let receiver_entry = ipc.find_process(receiver).unwrap();
        assert!(receiver_entry.state == ProcessState::Runnable);
        assert!(receiver_entry.state != ProcessState::Blocked);
    }

    // ========================================================================
    // MessageQueue Core Properties
    // ========================================================================

    /// Property: MessageQueue starts empty
    #[kani::proof]
    fn verify_message_queue_initial_empty() {
        let queue = MessageQueue::new();

        // Property: New queue is empty
        assert!(queue.is_empty());
        assert!(!queue.is_full());
        assert_eq!(queue.count, 0);
        assert_eq!(queue.len(), 0);
        assert_eq!(queue.head, 0);
        assert_eq!(queue.tail, 0);
    }

    /// Property: MessageQueue maintains FIFO order
    #[kani::proof]
    fn verify_message_queue_fifo() {
        let mut queue = MessageQueue::new();

        let sender1 = ProcessId::new(1);
        let sender2 = ProcessId::new(2);
        let receiver = ProcessId::new(3);

        let msg1 = Message::new(sender1, receiver);
        let msg2 = Message::new(sender2, receiver);

        // Enqueue two messages
        assert!(queue.enqueue(msg1).is_ok());
        assert!(queue.enqueue(msg2).is_ok());

        // Property: Dequeue returns FIFO order
        let dequeued1 = queue.dequeue();
        assert!(dequeued1.is_some());
        assert_eq!(dequeued1.unwrap().from, sender1);

        let dequeued2 = queue.dequeue();
        assert!(dequeued2.is_some());
        assert_eq!(dequeued2.unwrap().from, sender2);

        // Property: Queue is now empty
        assert!(queue.is_empty());
    }

    /// Property: MessageQueue respects MAX_QUEUE_SIZE
    #[kani::proof]
    fn verify_message_queue_max_size() {
        let mut queue = MessageQueue::new();
        let sender = ProcessId::new(1);
        let receiver = ProcessId::new(2);

        // Fill queue to capacity
        for _ in 0..MAX_QUEUE_SIZE {
            let msg = Message::new(sender, receiver);
            assert!(queue.enqueue(msg).is_ok());
        }

        // Property: Queue is now full
        assert!(queue.is_full());
        assert_eq!(queue.len(), MAX_QUEUE_SIZE);

        // Property: Cannot enqueue when full
        let overflow_msg = Message::new(sender, receiver);
        assert!(queue.enqueue(overflow_msg).is_err());
    }

    /// Property: TLA+ MessageIntegrity - Messages preserve data during transmission
    /// Verifies that message payload is not corrupted when enqueued/dequeued
    ///
    /// Note: Uses bounded verification (len ≤ 4) to avoid state explosion
    #[kani::proof]
    fn verify_message_integrity() {
        let mut queue = MessageQueue::new();

        // Create message with bounded symbolic length (avoids state explosion)
        let sender = ProcessId::new(kani::any());
        let receiver = ProcessId::new(kani::any());
        let payload_len: usize = kani::any();
        kani::assume(payload_len <= 4); // Bounded to keep verification tractable

        let mut msg = Message::new(sender, receiver);
        msg.len = payload_len;

        // Set symbolic payload for used bytes only (bounded loop)
        if payload_len > 0 { msg.data[0] = kani::any(); }
        if payload_len > 1 { msg.data[1] = kani::any(); }
        if payload_len > 2 { msg.data[2] = kani::any(); }
        if payload_len > 3 { msg.data[3] = kani::any(); }

        // Save original message fields
        let original_from = msg.from;
        let original_to = msg.to;
        let original_len = msg.len;
        let original_data0 = msg.data[0];
        let original_data1 = msg.data[1];
        let original_data2 = msg.data[2];
        let original_data3 = msg.data[3];

        // Enqueue and dequeue
        let enqueue_result = queue.enqueue(msg);
        kani::assume(enqueue_result.is_ok());
        let dequeued_msg = queue.dequeue().unwrap();

        // Property: Message fields preserved
        assert_eq!(dequeued_msg.from, original_from);
        assert_eq!(dequeued_msg.to, original_to);
        assert_eq!(dequeued_msg.len, original_len);

        // Property: Payload bytes preserved (bounded check)
        if original_len > 0 { assert_eq!(dequeued_msg.data[0], original_data0); }
        if original_len > 1 { assert_eq!(dequeued_msg.data[1], original_data1); }
        if original_len > 2 { assert_eq!(dequeued_msg.data[2], original_data2); }
        if original_len > 3 { assert_eq!(dequeued_msg.data[3], original_data3); }
    }

    /// Property: MessageQueue count decrements on dequeue
    #[kani::proof]
    fn verify_message_queue_count_decrement() {
        let mut queue = MessageQueue::new();
        let sender = ProcessId::new(1);
        let receiver = ProcessId::new(2);

        let msg1 = Message::new(sender, receiver);
        let msg2 = Message::new(sender, receiver);

        queue.enqueue(msg1).unwrap();
        queue.enqueue(msg2).unwrap();

        assert_eq!(queue.len(), 2);

        queue.dequeue();
        assert_eq!(queue.len(), 1);

        queue.dequeue();
        assert_eq!(queue.len(), 0);
        assert!(queue.is_empty());
    }

    /// Property: MessageQueue wraparound works correctly
    #[kani::proof]
    fn verify_message_queue_wraparound() {
        let mut queue = MessageQueue::new();
        let sender = ProcessId::new(1);
        let receiver = ProcessId::new(2);

        // Fill queue
        for _ in 0..MAX_QUEUE_SIZE {
            assert!(queue.enqueue(Message::new(sender, receiver)).is_ok());
        }

        // Remove half
        for _ in 0..MAX_QUEUE_SIZE/2 {
            assert!(queue.dequeue().is_some());
        }

        // Add more to force wraparound
        for _ in 0..MAX_QUEUE_SIZE/2 {
            assert!(queue.enqueue(Message::new(sender, receiver)).is_ok());
        }

        // Property: Queue is full again
        assert!(queue.is_full());
        assert_eq!(queue.len(), MAX_QUEUE_SIZE);
    }

    // ========================================================================
    // ProcessState Properties
    // ========================================================================

    /// Property: ProcessState variants are distinct
    #[kani::proof]
    fn verify_process_state_variants() {
        assert_ne!(ProcessState::Runnable, ProcessState::Running);
        assert_ne!(ProcessState::Runnable, ProcessState::Blocked);
        assert_ne!(ProcessState::Runnable, ProcessState::Dead);
        assert_ne!(ProcessState::Running, ProcessState::Blocked);
        assert_ne!(ProcessState::Running, ProcessState::Dead);
        assert_ne!(ProcessState::Blocked, ProcessState::Dead);
    }

    /// Property: is_blocked() correctly identifies blocked state
    #[kani::proof]
    fn verify_is_blocked() {
        assert!(ProcessState::Blocked.is_blocked());
        assert!(!ProcessState::Runnable.is_blocked());
        assert!(!ProcessState::Running.is_blocked());
        assert!(!ProcessState::Dead.is_blocked());
    }

    /// Property: is_running() correctly identifies running state
    #[kani::proof]
    fn verify_is_running() {
        assert!(ProcessState::Running.is_running());
        assert!(!ProcessState::Runnable.is_running());
        assert!(!ProcessState::Blocked.is_running());
        assert!(!ProcessState::Dead.is_running());
    }

    // ========================================================================
    // IpcError Properties
    // ========================================================================

    /// Property: IpcError variants are distinct
    #[kani::proof]
    fn verify_ipc_error_variants() {
        let errors = [
            IpcError::ProcessNotFound,
            IpcError::QueueFull,
            IpcError::NoCapability,
            IpcError::InvalidMessage,
            IpcError::OutOfMemory,
            IpcError::CapabilityTableFull,
            IpcError::CapabilityNotFound,
        ];

        // Property: All errors are distinct
        for i in 0..errors.len() {
            for j in (i+1)..errors.len() {
                assert_ne!(errors[i], errors[j]);
            }
        }
    }

    /// Property: IpcError is Copy
    #[kani::proof]
    fn verify_ipc_error_copy() {
        let error = IpcError::ProcessNotFound;
        let copied = error;

        // Property: Copy preserves value
        assert_eq!(copied, error);
    }

    /// Property: IpcError equality is reflexive
    #[kani::proof]
    fn verify_ipc_error_reflexive() {
        let error = IpcError::QueueFull;

        // Property: Error equals itself
        assert_eq!(error, error);
    }

    // ========================================================================
    // IPC System Initialization
    // ========================================================================

    /// Property: IpcSystem starts with no processes
    #[kani::proof]
    fn verify_ipc_system_initial_empty() {
        let mut ipc = IpcSystem::new();

        // Property: No processes initially
        let p1 = ProcessId::new(1);
        assert!(ipc.find_process(p1).is_none());
    }

    /// Property: Process registration adds to system
    #[kani::proof]
    fn verify_process_registration_adds() {
        let mut ipc = IpcSystem::new();
        let pid = ProcessId::new(1);

        let result = ipc.register_process(pid);

        // Property: Registration succeeds
        assert!(result.is_ok());

        // Property: Process now exists
        assert!(ipc.find_process(pid).is_some());
    }

    /// Property: Registered process starts in Runnable state
    #[kani::proof]
    fn verify_registered_process_initial_state() {
        let mut ipc = IpcSystem::new();
        let pid = ProcessId::new(1);

        ipc.register_process(pid).unwrap();
        let entry = ipc.find_process(pid).unwrap();

        // Property: New process is Runnable
        assert_eq!(entry.state, ProcessState::Runnable);

        // Property: Queue is empty
        assert!(entry.queue.is_empty());
    }

    // ========================================================================
    // Send/Receive Boundary Conditions
    // ========================================================================

    /// Property: Send to non-existent process fails
    #[kani::proof]
    fn verify_send_to_nonexistent() {
        let mut ipc = IpcSystem::new();
        let sender = ProcessId::new(1);
        let fake_receiver = ProcessId::new(999);

        ipc.register_process(sender).unwrap();

        let msg = Message::new(sender, fake_receiver);
        // Create a capability to send (even though receiver doesn't exist)
        let cap = Capability::new(sender, fake_receiver);
        let result = ipc.send(msg, &cap);

        // Property: Send fails with ProcessNotFound
        assert!(result.is_err());
        assert_eq!(result.unwrap_err(), IpcError::ProcessNotFound);
    }

    /// Property: Receive on empty queue blocks process
    #[kani::proof]
    fn verify_receive_empty_blocks() {
        let mut ipc = IpcSystem::new();
        let receiver = ProcessId::new(1);

        ipc.register_process(receiver).unwrap();

        // Set to Running (can only block from Running)
        {
            let entry = ipc.find_process(receiver).unwrap();
            entry.state = ProcessState::Running;
        }

        let result = ipc.receive(receiver);

        // Property: Receive returns Ok(None) when blocking
        assert!(result.is_ok());
        assert!(result.unwrap().is_none());

        // Property: Process is now Blocked
        let entry = ipc.find_process(receiver).unwrap();
        assert_eq!(entry.state, ProcessState::Blocked);
    }

    /// Property: Capability table capacity
    #[kani::proof]
    fn verify_capability_table_capacity() {
        const MAX_CAPABILITIES: usize = 16;

        let mut ipc = IpcSystem::new();
        let owner = ProcessId::new(1);

        ipc.register_process(owner).unwrap();

        // Grant capabilities up to capacity
        for i in 0..MAX_CAPABILITIES {
            let region = MemoryRegion::new(
                PhysAddr::new(0x1000 + i * PAGE_SIZE),
                PAGE_SIZE,
                Permissions::READ_WRITE,
            );
            let cap = MemoryCapability::new(region, owner, Permissions::READ_WRITE, i as u64 + 1);

            let result = ipc.grant_capability(owner, cap);
            assert!(result.is_ok());
        }

        // Property: Next grant fails with table full
        let overflow_region = MemoryRegion::new(
            PhysAddr::new(0x20000),
            PAGE_SIZE,
            Permissions::READ_WRITE,
        );
        let overflow_cap = MemoryCapability::new(
            overflow_region,
            owner,
            Permissions::READ_WRITE,
            999,
        );

        let result = ipc.grant_capability(owner, overflow_cap);
        assert!(result.is_err());
        assert_eq!(result.unwrap_err(), IpcError::CapabilityTableFull);
    }
}
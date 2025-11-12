//! Inter-Process Communication subsystem
//!
//! Implements the fundamental send()/receive() primitives that form
//! the basis of all communication in SynthOS. This is the "First Conversation."
//!
//! Based on verified types from catalyst-verified and TLA+ specification.
//!
//! Phase 3D: Extended with shared memory capabilities for zero-copy IPC.

use catalyst_verified::{ProcessId, Capability, Message, MemoryCapability, MemoryRegion, Permissions, PhysAddr, PAGE_SIZE};
use spin::Mutex;

/// Maximum number of queued messages per process
/// Reduced from 16 to 4 to avoid stack overflow
/// (16 messages × 64 bytes × 8 processes was causing issues)
pub const MAX_QUEUE_SIZE: usize = 4;

/// IPC error types
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IpcError {
    /// Target process not found
    ProcessNotFound,
    /// Message queue is full
    QueueFull,
    /// No capability to send to target
    NoCapability,
    /// Invalid message
    InvalidMessage,
    /// Memory allocation failed
    OutOfMemory,
    /// Capability table is full
    CapabilityTableFull,
    /// Capability not found
    CapabilityNotFound,
}

/// Process state for IPC
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcessState {
    Running,
    Blocked,
    Dead,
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

/// Maximum number of processes (Phase 1 limitation)
pub const MAX_PROCESSES: usize = 8;

/// Maximum memory capabilities per process
/// Allows each process to hold multiple shared memory regions
pub const MAX_CAPABILITIES_PER_PROCESS: usize = 8;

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
}

impl IpcSystem {
    pub const fn new() -> Self {
        const INIT: ProcessEntry = ProcessEntry::new();
        IpcSystem {
            processes: [INIT; MAX_PROCESSES],
        }
    }

    /// Register a new process
    pub fn register_process(&mut self, pid: ProcessId) -> Result<(), IpcError> {
        // Find empty slot
        for entry in &mut self.processes {
            if !entry.active {
                entry.pid = pid;
                entry.state = ProcessState::Running;
                entry.queue = MessageQueue::new();
                entry.active = true;
                return Ok(());
            }
        }
        Err(IpcError::ProcessNotFound) // No free slots
    }

    /// Find process entry
    fn find_process(&mut self, pid: ProcessId) -> Option<&mut ProcessEntry> {
        self.processes.iter_mut().find(|e| e.active && e.pid == pid)
    }

    /// Send a message (implements TLA+ Send action)
    pub fn send(&mut self, msg: Message, cap: &Capability) -> Result<(), IpcError> {
        // Validate message
        if !msg.is_valid() {
            return Err(IpcError::InvalidMessage);
        }

        // Check capability (TLA+ precondition: capabilities[from][to] = TRUE)
        if !cap.allows_send(msg.from, msg.to) {
            return Err(IpcError::NoCapability);
        }

        // Find sender and verify state
        {
            let sender = self.find_process(msg.from).ok_or(IpcError::ProcessNotFound)?;
            if sender.state != ProcessState::Running {
                return Err(IpcError::ProcessNotFound); // Sender must be running
            }
        }

        // Find receiver and enqueue
        let receiver = self.find_process(msg.to).ok_or(IpcError::ProcessNotFound)?;
        if receiver.state == ProcessState::Dead {
            return Err(IpcError::ProcessNotFound); // Can't send to dead process
        }

        receiver.queue.enqueue(msg)?;

        // If receiver was blocked, unblock it
        if receiver.state == ProcessState::Blocked {
            receiver.state = ProcessState::Running;
        }

        Ok(())
    }

    /// Receive a message (implements TLA+ Receive action)
    pub fn receive(&mut self, pid: ProcessId) -> Result<Option<Message>, IpcError> {
        let process = self.find_process(pid).ok_or(IpcError::ProcessNotFound)?;

        if let Some(msg) = process.queue.dequeue() {
            // Got a message, stay running
            Ok(Some(msg))
        } else {
            // No message, block process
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
    pub fn get_capability(&mut self, pid: ProcessId, cap_idx: usize) -> Result<MemoryCapability, IpcError> {
        let process = self.find_process(pid).ok_or(IpcError::ProcessNotFound)?;

        if cap_idx >= MAX_CAPABILITIES_PER_PROCESS {
            return Err(IpcError::CapabilityNotFound);
        }

        process.capabilities[cap_idx].ok_or(IpcError::CapabilityNotFound)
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

        // Grant capabilities to both processes
        let sender_idx = self.grant_capability(sender, sender_cap)?;
        let receiver_idx = self.grant_capability(receiver, receiver_cap)?;

        Ok((sender_idx, receiver_idx, frame_addr))
    }
}

/// IPC storage location (fixed BSS address - Polymer format doesn't support static relocations)
/// BSS section: 0x22A000-0x22D588
/// IDT: 0x22A000, PICS: 0x22B000, KEYBOARD: 0x22B200
const IPC_STORAGE_ADDR: usize = 0x22C000;
const IPC_INITIALIZED_ADDR: usize = 0x22D000;

/// Initialize IPC subsystem
pub fn init() {
    crate::kprint::print_str("IPC: Initializing...\n\r");

    crate::serial_write_byte(b'A');  // Before unsafe
    unsafe {
        crate::serial_write_byte(b'B');  // Start of unsafe
        // Initialize IPC at fixed BSS address
        let ipc_initialized = &mut *(IPC_INITIALIZED_ADDR as *mut bool);
        crate::serial_write_byte(b'C');  // After ipc_initialized pointer

        if !*ipc_initialized {
            crate::serial_write_byte(b'D');  // Inside if block
            let ipc_storage = &mut *(IPC_STORAGE_ADDR as *mut Mutex<IpcSystem>);
            crate::serial_write_byte(b'E');  // After ipc_storage pointer
            *ipc_storage = Mutex::new(IpcSystem::new());
            crate::serial_write_byte(b'F');  // After Mutex::new
            *ipc_initialized = true;
            crate::serial_write_byte(b'G');  // After setting initialized flag
        } else {
            crate::serial_write_byte(b'X');  // Already initialized path
        }
    }
    crate::serial_write_byte(b'H');  // After unsafe block

    // Register kernel process (PID 0)
    crate::kprint::print_str("IPC: About to acquire lock...\n\r");
    crate::serial_write_byte(b'I');  // Before lock
    let ipc_storage = unsafe { &mut *(IPC_STORAGE_ADDR as *mut Mutex<IpcSystem>) };
    crate::serial_write_byte(b'J');  // After storage pointer
    let mut ipc = ipc_storage.lock();
    crate::serial_write_byte(b'K');  // After lock
    crate::kprint::print_str("IPC: Lock acquired, registering kernel process...\n\r");

    // Manual register to avoid expect() panic
    match ipc.register_process(ProcessId::new(0)) {
        Ok(()) => crate::kprint::print_str("IPC: Kernel process registered\n\r"),
        Err(_) => crate::kprint::print_str("IPC: ERROR - Failed to register kernel\n\r"),
    }
    drop(ipc);

    crate::kprint::print_str("IPC: Initialized\n\r");
}

/// Send a message
pub fn send(msg: Message, cap: &Capability) -> Result<(), IpcError> {
    let ipc_storage = unsafe { &mut *(IPC_STORAGE_ADDR as *mut Mutex<IpcSystem>) };
    ipc_storage.lock().send(msg, cap)
}

/// Receive a message
pub fn receive(pid: ProcessId) -> Result<Option<Message>, IpcError> {
    let ipc_storage = unsafe { &mut *(IPC_STORAGE_ADDR as *mut Mutex<IpcSystem>) };
    ipc_storage.lock().receive(pid)
}

/// Register a process
pub fn register_process(pid: ProcessId) -> Result<(), IpcError> {
    let ipc_storage = unsafe { &mut *(IPC_STORAGE_ADDR as *mut Mutex<IpcSystem>) };
    ipc_storage.lock().register_process(pid)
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
    let ipc_storage = unsafe { &mut *(IPC_STORAGE_ADDR as *mut Mutex<IpcSystem>) };
    ipc_storage.lock().share_memory(sender, receiver)
}

/// Get a memory capability from a process's capability table
pub fn get_capability(pid: ProcessId, cap_idx: usize) -> Result<MemoryCapability, IpcError> {
    let ipc_storage = unsafe { &mut *(IPC_STORAGE_ADDR as *mut Mutex<IpcSystem>) };
    ipc_storage.lock().get_capability(pid, cap_idx)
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
//! Inter-Process Communication subsystem
//!
//! Implements the fundamental send()/receive() primitives that form
//! the basis of all communication in SynthOS. This is the "First Conversation."

use alloc::collections::{BTreeMap, VecDeque};
use alloc::vec::Vec;
use interfaces::{Message, ProcessId, Capability, ErrorCode};
use spin::Mutex;
use core::time::Duration;
use crate::println;

/// Maximum number of queued messages per process
const MAX_QUEUE_SIZE: usize = 64;

/// Global IPC message router
static MESSAGE_ROUTER: Mutex<MessageRouter> = Mutex::new(MessageRouter::new());

/// IPC error types
#[derive(Debug)]
pub enum IpcError {
    ProcessNotFound,
    QueueFull,
    InvalidMessage,
    CapabilityTransferFailed,
    Timeout,
}

/// Message queue for a process
#[derive(Debug)]
struct MessageQueue {
    messages: VecDeque<Message>,
    blocked_senders: Vec<ProcessId>,
}

impl MessageQueue {
    fn new() -> Self {
        Self {
            messages: VecDeque::new(),
            blocked_senders: Vec::new(),
        }
    }

    fn is_full(&self) -> bool {
        self.messages.len() >= MAX_QUEUE_SIZE
    }

    fn push(&mut self, message: Message) -> Result<(), IpcError> {
        if self.is_full() {
            return Err(IpcError::QueueFull);
        }
        self.messages.push_back(message);
        Ok(())
    }

    fn pop(&mut self) -> Option<Message> {
        self.messages.pop_front()
    }
}

/// Central message routing system
pub struct MessageRouter {
    queues: BTreeMap<ProcessId, MessageQueue>,
    blocked_receivers: BTreeMap<ProcessId, ProcessId>, // receiver -> sender they're waiting for
}

impl MessageRouter {
    pub const fn new() -> Self {
        Self {
            queues: BTreeMap::new(),
            blocked_receivers: BTreeMap::new(),
        }
    }

    /// Register a new process for IPC
    pub fn register_process(&mut self, pid: ProcessId) {
        self.queues.insert(pid, MessageQueue::new());
    }

    /// Unregister a process from IPC
    pub fn unregister_process(&mut self, pid: ProcessId) {
        self.queues.remove(&pid);
        self.blocked_receivers.remove(&pid);
    }

    /// Send a message from one process to another
    pub fn send_message(&mut self, message: Message) -> Result<(), IpcError> {
        // Validate the message
        #[cfg(feature = "verification")]
        if !interfaces::verification::verify_message(&message) {
            return Err(SendError::InvalidMessage);
        }
        #[cfg(not(feature = "verification"))]
        if false { // Simplified check for now
            return Err(IpcError::InvalidMessage);
        }

        // Get the receiver ID before moving the message
        let receiver_id = message.receiver;

        // Get the receiver's queue
        let queue = self.queues.get_mut(&receiver_id)
            .ok_or(IpcError::ProcessNotFound)?;

        // Try to deliver the message
        queue.push(message)?;

        // Wake up receiver if they were blocked waiting
        if self.blocked_receivers.contains_key(&receiver_id) {
            self.blocked_receivers.remove(&receiver_id);
            // TODO: Actually wake up the process via scheduler
        }

        Ok(())
    }

    /// Receive a message for a process
    pub fn receive_message(&mut self, receiver: ProcessId) -> Option<Message> {
        self.queues.get_mut(&receiver)?.pop()
    }

    /// Receive a message from a specific sender
    pub fn receive_from(&mut self, receiver: ProcessId, sender: ProcessId) -> Option<Message> {
        if let Some(queue) = self.queues.get_mut(&receiver) {
            // Find a message from the specific sender
            if let Some(pos) = queue.messages.iter().position(|msg| msg.sender == sender) {
                return queue.messages.remove(pos);
            }
        }
        None
    }
}

/// Initialize the IPC subsystem
pub fn init() {
    println!("Initializing IPC subsystem...");

    // Register the kernel process
    let mut router = MESSAGE_ROUTER.lock();
    router.register_process(interfaces::constants::KERNEL_PID);

    println!("IPC subsystem initialized");
}

/// Send a message (public API)
pub fn send(message: Message) -> Result<(), IpcError> {
    let mut router = MESSAGE_ROUTER.lock();
    router.send_message(message)
}

/// Receive any message (public API)
pub fn receive(receiver: ProcessId) -> Option<Message> {
    let mut router = MESSAGE_ROUTER.lock();
    router.receive_message(receiver)
}

/// Receive message from specific sender (public API)
pub fn receive_from(receiver: ProcessId, sender: ProcessId) -> Option<Message> {
    let mut router = MESSAGE_ROUTER.lock();
    router.receive_from(receiver, sender)
}

/// Register a process for IPC
pub fn register_process(pid: ProcessId) {
    let mut router = MESSAGE_ROUTER.lock();
    router.register_process(pid);
}

/// Unregister a process from IPC
pub fn unregister_process(pid: ProcessId) {
    let mut router = MESSAGE_ROUTER.lock();
    router.unregister_process(pid);
}

/// Capability transfer verification
fn verify_capability_transfer(
    sender: ProcessId,
    capabilities: &[Capability],
) -> Result<(), IpcError> {
    // In a real system, we would:
    // 1. Check that sender owns all capabilities being transferred
    // 2. Verify delegation rights where applicable
    // 3. Update capability ownership records

    // Simplified verification for now
    for cap in capabilities {
        #[cfg(feature = "verification")]
        if !interfaces::verification::verify_capability(cap) {
            return false;
        }
        #[cfg(not(feature = "verification"))]
        if false { // Simplified check for now
            return Err(IpcError::CapabilityTransferFailed);
        }
    }

    Ok(())
}

/// Verification helpers for formal methods
#[cfg(feature = "verification")]
pub mod verification {
    use super::*;

    /// Verify that message delivery preserves system invariants
    pub fn verify_message_delivery_safety(
        sender: ProcessId,
        receiver: ProcessId,
        message: &Message,
    ) -> bool {
        // Message source matches claimed sender
        message.sender == sender &&
        // Message target matches intended receiver
        message.receiver == receiver &&
        // Message is well-formed
        interfaces::verification::verify_message(message) &&
        // No self-messaging
        sender != receiver
    }

    /// Verify IPC queue operations maintain bounds
    pub fn verify_queue_bounds(queue_size: usize) -> bool {
        queue_size <= MAX_QUEUE_SIZE
    }

    /// Property: Messages are delivered in FIFO order for each sender-receiver pair
    pub fn verify_fifo_property(
        sent_messages: &[Message],
        received_messages: &[Message],
        sender: ProcessId,
        receiver: ProcessId,
    ) -> bool {
        let sent_filtered: Vec<_> = sent_messages.iter()
            .filter(|m| m.sender == sender && m.receiver == receiver)
            .collect();

        let received_filtered: Vec<_> = received_messages.iter()
            .filter(|m| m.sender == sender && m.receiver == receiver)
            .collect();

        // Check that received messages are a prefix of sent messages
        // (accounting for messages still in queue)
        received_filtered.len() <= sent_filtered.len() &&
        received_filtered.iter().zip(sent_filtered.iter()).all(|(r, s)| {
            // Compare message contents (simplified)
            r.sender == s.sender && r.receiver == s.receiver
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use interfaces::{MessagePayload, RequestPayload, ServiceType};

    #[test_case]
    fn test_message_router_creation() {
        let router = MessageRouter::new();
        assert!(router.queues.is_empty());
    }

    #[test_case]
    fn test_process_registration() {
        let mut router = MessageRouter::new();
        let pid = ProcessId(1);

        router.register_process(pid);
        assert!(router.queues.contains_key(&pid));
    }

    #[test_case]
    fn test_message_queue_bounds() {
        let mut queue = MessageQueue::new();
        assert!(!queue.is_full());

        // Fill queue to capacity
        for i in 0..MAX_QUEUE_SIZE {
            let msg = create_test_message(ProcessId(1), ProcessId(2));
            assert!(queue.push(msg).is_ok());
        }

        assert!(queue.is_full());

        // One more should fail
        let msg = create_test_message(ProcessId(1), ProcessId(2));
        assert!(queue.push(msg).is_err());
    }

    fn create_test_message(sender: ProcessId, receiver: ProcessId) -> Message {
        Message {
            sender,
            receiver,
            payload: MessagePayload::Request(RequestPayload {
                request_id: 1,
                service: ServiceType::VirtualFileSystem,
                data: heapless::Vec::new(),
            }),
            capabilities: heapless::Vec::new(),
        }
    }
}
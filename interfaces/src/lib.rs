#![no_std]
// NOTE: unsafe_code is denied for most of this crate to ensure formal verification
// However, boot_info.rs requires unsafe for raw pointer handling in bootloader↔kernel communication
// Using deny instead of forbid allows boot_info.rs to opt-in with #[allow(unsafe_code)]
#![deny(unsafe_code)]

//! # SynthOS Interface Definitions
//!
//! This crate defines the formal contracts between all system components.
//! All IPC communication must conform to these interfaces to ensure
//! type safety and enable formal verification.

use serde::{Deserialize, Serialize};

// Boot information structure (bootloader → kernel communication)
// Unsafe allowed in this module for raw pointer FFI with bootloader
#[allow(unsafe_code)]
pub mod boot_info;

pub mod ctp;
pub mod display_protocol;
pub mod input_event;
pub mod service_manifest;

/// Capability token - an unforgeable authorization to access a resource
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Capability {
    /// Cryptographic token proving authorization
    pub token: [u8; 32],
    /// The specific rights granted by this capability
    pub rights: Rights,
    /// Target object this capability grants access to
    pub object_id: ObjectId,
}

/// Rights that can be granted by a capability
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct Rights {
    pub read: bool,
    pub write: bool,
    pub execute: bool,
    pub delegate: bool,
}

/// Unique identifier for objects in the system
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ObjectId(pub u64);

/// Process identifier
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ProcessId(pub u64);

/// The fundamental IPC message format
#[derive(Debug, Serialize, Deserialize)]
pub struct Message {
    /// Source process
    pub sender: ProcessId,
    /// Target process
    pub receiver: ProcessId,
    /// Message type and payload
    pub payload: MessagePayload,
    /// Capabilities being transferred with this message
    pub capabilities: heapless::Vec<Capability, 8>,
}

/// All possible message types in the system
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Serialize, Deserialize)]
pub enum MessagePayload {
    /// Basic request/response pattern
    Request(RequestPayload),
    Response(ResponsePayload),

    /// Capability management
    CapabilityGrant {
        capability: Capability,
    },

    /// Process management
    ProcessCreate {
        program: heapless::Vec<u8, 4096>,
        initial_caps: heapless::Vec<Capability, 16>,
    },
    ProcessDestroy {
        target: ProcessId,
    },

    /// Memory management (Memory Monomer interface)
    MemoryAlloc {
        size: usize,
        alignment: usize,
        flags: MemoryFlags,
    },
    MemoryFree {
        address: u64,
        size: usize,
    },
    MemoryQuery {
        query_type: MemoryQueryType,
    },
    MemoryStats,

    /// AI workload management (Silicon Monomer interface)
    AiInference {
        model_id: ObjectId,
        input_data: heapless::Vec<u8, 1024>,
    },
    AiTraining {
        model_id: ObjectId,
        training_data: ObjectId,
    },
}

/// Generic request payload
#[derive(Debug, Serialize, Deserialize)]
pub struct RequestPayload {
    pub request_id: u64,
    pub service: ServiceType,
    pub data: heapless::Vec<u8, 1024>,
}

/// Generic response payload
#[derive(Debug, Serialize, Deserialize)]
pub struct ResponsePayload {
    pub request_id: u64,
    pub result: Result<heapless::Vec<u8, 1024>, ErrorCode>,
}

/// System services (Monomer types)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ServiceType {
    /// Memory Monomer - Heap and region management
    MemoryManagement,
    /// VFS Monomer - Virtual file system
    VirtualFileSystem,
    /// Process Monomer - Process lifecycle management
    ProcessManagement,
    /// Network Monomer - TCP/IP stack (Phase 3)
    NetworkFlow,
    /// Policy Monomer - Capability enforcement
    PolicyEnforcement,
    /// Device Monomer - Hardware abstraction (Phase 3)
    HardwareAccess,
    /// AI Monomer - Machine learning workloads (Phase 5)
    AiCompute,
}

/// Memory allocation flags
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct MemoryFlags {
    /// Memory must be zeroed
    pub zero: bool,
    /// Memory should be executable
    pub executable: bool,
    /// Memory is for DMA
    pub dma_accessible: bool,
    /// Memory must be physically contiguous
    pub contiguous: bool,
}

/// Memory query types
#[derive(Debug, Serialize, Deserialize)]
pub enum MemoryQueryType {
    /// Get total system memory
    TotalMemory,
    /// Get available memory
    AvailableMemory,
    /// Get allocations for a specific process
    ProcessAllocations(ProcessId),
}

/// Standard error codes
#[derive(Debug, Serialize, Deserialize)]
pub enum ErrorCode {
    InvalidCapability,
    InsufficientRights,
    ResourceNotFound,
    OutOfMemory,
    InvalidArgument,
    PermissionDenied,
    SystemOverload,
}

/// Constants for the system
pub mod constants {
    /// Maximum message size in bytes
    pub const MAX_MESSAGE_SIZE: usize = 4096;

    /// Maximum number of processes
    pub const MAX_PROCESSES: usize = 1024;

    /// Kernel process ID (always 0)
    pub const KERNEL_PID: super::ProcessId = super::ProcessId(0);
}

/// Verification helpers for formal methods
#[cfg(feature = "verification")]
pub mod verification {
    use super::*;

    /// Verify that a capability is well-formed
    pub fn verify_capability(cap: &Capability) -> bool {
        // Capability token must be non-zero
        cap.token != [0; 32] &&
        // Must have at least one right
        (cap.rights.read || cap.rights.write || cap.rights.execute || cap.rights.delegate)
    }

    /// Verify that a message is well-formed
    pub fn verify_message(msg: &Message) -> bool {
        // Sender and receiver must be different (no self-messages)
        msg.sender != msg.receiver &&
        // All transferred capabilities must be valid
        msg.capabilities.iter().all(verify_capability)
    }
}

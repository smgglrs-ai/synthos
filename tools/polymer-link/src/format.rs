//! Polymer Binary Format Type Definitions
//!
//! Implements the format specified in formal/BINARY_FORMAT.md

use serde::{Deserialize, Serialize};

/// Magic number: "POLYMER!" in ASCII
pub const POLYMER_MAGIC: u64 = 0x504F4C594D455221;

/// Current format version (must match polymer-format/src/types.rs)
pub const FORMAT_VERSION_MAJOR: u16 = 1;
pub const FORMAT_VERSION_MINOR: u16 = 0;

/// Header size (fixed 64 bytes)
pub const HEADER_SIZE: usize = 64;

/// Polymer binary header (64 bytes fixed)
#[repr(C)]
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct PolymerHeader {
    pub magic: u64,                    // 0x504F4C594D455221
    pub version_major: u16,            // Format version (0 for now)
    pub version_minor: u16,            // Format minor version
    pub format_flags: u32,             // Bit flags for format features
    pub arch_target: u16,              // Primary architecture
    pub section_count: u16,            // Number of sections
    pub section_table_offset: u64,     // Offset to section table
    pub signature_offset: u64,         // Offset to signature section
    pub entry_point_section: u16,      // Section index containing entry point
    pub entry_point_offset: u64,       // Offset within section
    pub required_capabilities: u32,    // Capability requirements bitfield
    pub reserved: [u8; 14],            // Future use, must be zero (14 bytes for 64-byte total)
}

/// Format flags
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FormatFlags(pub u32);

impl FormatFlags {
    pub const REQUIRES_SIGNATURE: u32 = 1 << 0;
    pub const POSITION_INDEPENDENT: u32 = 1 << 1;
    pub const DETERMINISTIC: u32 = 1 << 2;
    pub const CAPABILITY_NATIVE: u32 = 1 << 3;

    pub fn new() -> Self {
        FormatFlags(0)
    }

    pub fn with_signature(mut self) -> Self {
        self.0 |= Self::REQUIRES_SIGNATURE;
        self
    }

    pub fn with_pic(mut self) -> Self {
        self.0 |= Self::POSITION_INDEPENDENT;
        self
    }

    pub fn with_deterministic(mut self) -> Self {
        self.0 |= Self::DETERMINISTIC;
        self
    }

    pub fn with_capability_native(mut self) -> Self {
        self.0 |= Self::CAPABILITY_NATIVE;
        self
    }
}

/// Architecture identifiers
#[repr(u16)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Architecture {
    Agnostic = 0x0000,
    X86_64 = 0x0001,
    ARM64 = 0x0002,
    RiscV64 = 0x0003,
    MultiArch = 0xFFFF,
}

impl Architecture {
    pub fn from_u16(val: u16) -> Option<Self> {
        match val {
            0x0000 => Some(Architecture::Agnostic),
            0x0001 => Some(Architecture::X86_64),
            0x0002 => Some(Architecture::ARM64),
            0x0003 => Some(Architecture::RiscV64),
            0xFFFF => Some(Architecture::MultiArch),
            _ => None,
        }
    }
}

/// Section table entry
#[repr(C)]
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct SectionTableEntry {
    pub section_type: u32,       // Section type identifier
    pub section_flags: u32,      // Permission/attribute flags
    pub section_offset: u64,     // File offset to section data
    pub section_size: u64,       // Size in bytes
    pub virtual_addr: u64,       // Virtual address where section should be loaded
    pub section_align: u32,      // Required alignment (power of 2)
    pub section_name_offset: u32, // Optional: offset to name string
}

/// Section types
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SectionType {
    Invalid = 0x00,
    Signature = 0x01,
    Capabilities = 0x02,
    Architecture = 0x03,
    Code = 0x10,
    RoData = 0x11,
    Data = 0x12,
    Bss = 0x13,
    Resource = 0x20,
    DebugSymbols = 0x30,
    SourceMap = 0x31,
    Custom = 0xFF,
}

impl SectionType {
    pub fn from_u32(val: u32) -> Option<Self> {
        match val {
            0x00 => Some(SectionType::Invalid),
            0x01 => Some(SectionType::Signature),
            0x02 => Some(SectionType::Capabilities),
            0x03 => Some(SectionType::Architecture),
            0x10 => Some(SectionType::Code),
            0x11 => Some(SectionType::RoData),
            0x12 => Some(SectionType::Data),
            0x13 => Some(SectionType::Bss),
            0x20 => Some(SectionType::Resource),
            0x30 => Some(SectionType::DebugSymbols),
            0x31 => Some(SectionType::SourceMap),
            0xFF => Some(SectionType::Custom),
            _ => None,
        }
    }
}

/// Section flags
pub struct SectionFlags(pub u32);

impl SectionFlags {
    pub const READABLE: u32 = 1 << 0;
    pub const WRITABLE: u32 = 1 << 1;
    pub const EXECUTABLE: u32 = 1 << 2;
    pub const REQUIRED: u32 = 1 << 3;
    pub const INTEGRITY_PROTECTED: u32 = 1 << 4;

    pub fn new() -> Self {
        SectionFlags(0)
    }

    pub fn readable(mut self) -> Self {
        self.0 |= Self::READABLE;
        self
    }

    pub fn writable(mut self) -> Self {
        self.0 |= Self::WRITABLE;
        self
    }

    pub fn executable(mut self) -> Self {
        self.0 |= Self::EXECUTABLE;
        self
    }

    pub fn required(mut self) -> Self {
        self.0 |= Self::REQUIRED;
        self
    }

    pub fn integrity_protected(mut self) -> Self {
        self.0 |= Self::INTEGRITY_PROTECTED;
        self
    }
}

/// Signature section
#[repr(C)]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SignatureSection {
    pub algorithm_id: u32,           // 0x01 = Dilithium2
    pub public_key_offset: u64,      // Offset to public key
    pub signature_offset: u64,       // Offset to signature
    pub signed_region_start: u64,    // File offset of signed region start
    pub signed_region_length: u64,   // Length of signed region
    pub signature_timestamp: u64,    // Unix timestamp
}

/// Signature algorithms
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignatureAlgorithm {
    Dilithium2 = 0x01,
    Dilithium3 = 0x02,
    Dilithium5 = 0x03,
}

/// Capability descriptor
#[repr(C)]
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct CapabilityDescriptor {
    pub capability_type: u32,        // IPC, Memory, IO, etc.
    pub permissions: u64,            // Permission bits
    pub base_address: u64,           // Base virtual address
    pub length: u64,                 // Length in bytes
    pub metadata: u64,               // Capability-specific metadata
}

/// Capability types
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CapabilityType {
    Memory = 0x01,
    IpcEndpoint = 0x02,
    IoPort = 0x03,
    Interrupt = 0x04,
    ProcessManagement = 0x05,
    Custom = 0xFF,
}

/// Permission bits (matches SynthOS Permissions)
pub struct PermissionBits;

impl PermissionBits {
    pub const READ: u64 = 1 << 0;
    pub const WRITE: u64 = 1 << 1;
    pub const EXECUTE: u64 = 1 << 2;
}

/// Resource limits section
#[repr(C)]
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct ResourceSection {
    pub stack_size: u64,             // Stack size in bytes
    pub heap_max: u64,               // Maximum heap allocation
    pub execution_quantum: u64,      // Suggested CPU time quantum (microseconds)
    pub memory_limit: u64,           // Total memory limit
    pub ipc_queue_depth: u32,        // IPC message queue depth
    pub open_capabilities_max: u32,  // Maximum open capabilities
}

impl Default for ResourceSection {
    fn default() -> Self {
        ResourceSection {
            stack_size: 1024 * 1024,           // 1 MB stack
            heap_max: 16 * 1024 * 1024,        // 16 MB heap
            execution_quantum: 10_000,          // 10ms quantum
            memory_limit: 64 * 1024 * 1024,    // 64 MB total
            ipc_queue_depth: 16,                // 16 messages
            open_capabilities_max: 64,          // 64 capabilities
        }
    }
}

/// Architecture section
#[repr(C)]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArchitectureSection {
    pub primary_arch: u16,           // Primary architecture target
    pub minimum_isa_level: u16,      // Minimum ISA level
    pub required_features: u64,      // Bitfield of required CPU features
    pub code_model: u16,             // Code model (PIC, absolute)
    pub variant_count: u16,          // Number of architecture variants
}

/// Code models
#[repr(u16)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodeModel {
    PositionIndependent = 0x01,
    Absolute = 0x02,
}

/// x86-64 ISA levels
#[repr(u16)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum X86_64IsaLevel {
    V1 = 0x0001, // Baseline
    V2 = 0x0002, // SSE4.2, POPCNT
    V3 = 0x0003, // AVX2, BMI2, FMA
    V4 = 0x0004, // AVX-512
}

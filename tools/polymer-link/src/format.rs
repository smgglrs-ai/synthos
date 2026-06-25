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
    Manifest = 0x21,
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
            0x21 => Some(SectionType::Manifest),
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
    pub algorithm_id: u32,           // 0x04 = ML-DSA-44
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
    MlDsa44 = 0x04,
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

// --- Manifest TOML format (Phase 26) ---

/// Top-level manifest TOML file
#[derive(Debug, Deserialize)]
pub struct ManifestToml {
    pub manifest: ManifestHeader,
    #[serde(default)]
    pub ipc_targets: Vec<ManifestIpcTargetToml>,
    #[serde(default)]
    pub cap_types: Vec<ManifestCapTypeToml>,
    #[serde(default)]
    pub services: Vec<ManifestServiceToml>,
    #[serde(default)]
    pub service: Option<ManifestServiceGraphToml>,
}

#[derive(Debug, Deserialize)]
pub struct ManifestHeader {
    #[serde(default = "default_manifest_version")]
    pub version: u16,
    #[serde(default)]
    pub privileged: bool,
    #[serde(default)]
    pub security_label: u64,
}

fn default_manifest_version() -> u16 { 1 }

#[derive(Debug, Deserialize)]
pub struct ManifestIpcTargetToml {
    pub service: Option<String>,
    pub pid: Option<u16>,
    #[serde(default = "default_direction")]
    pub direction: String,
}

fn default_direction() -> String { "both".to_string() }

#[derive(Debug, Deserialize)]
pub struct ManifestCapTypeToml {
    #[serde(rename = "type")]
    pub cap_type: String,
    #[serde(default = "default_permissions")]
    pub permissions: String,
    #[serde(default = "default_max_count")]
    pub max_count: u8,
}

fn default_permissions() -> String { "rw".to_string() }
fn default_max_count() -> u8 { 8 }

#[derive(Debug, Deserialize)]
pub struct ManifestServiceToml {
    pub name: String,
}

#[derive(Debug, Deserialize)]
pub struct ManifestServiceGraphToml {
    pub provides: String,
    #[serde(default)]
    pub requires: Vec<String>,
    #[serde(default)]
    pub wants: Vec<String>,
    #[serde(default)]
    pub optional: bool,
}

impl ManifestToml {
    pub fn to_binary(&self) -> Result<Vec<u8>, String> {
        if self.ipc_targets.len() > 16 {
            return Err("Too many IPC targets (max 16)".into());
        }
        if self.cap_types.len() > 8 {
            return Err("Too many capability types (max 8)".into());
        }
        if self.services.len() > 8 {
            return Err("Too many services (max 8)".into());
        }
        if let Some(ref sg) = self.service {
            if sg.requires.len() > 8 {
                return Err("Too many service requires (max 8)".into());
            }
            if sg.wants.len() > 4 {
                return Err("Too many service wants (max 4)".into());
            }
        }

        let mut buf = Vec::new();

        // Header (16 bytes)
        buf.extend_from_slice(&self.manifest.version.to_le_bytes());
        let mut flags: u16 = if self.manifest.privileged { 0x0001 } else { 0 };
        if self.service.is_some() {
            flags |= 0x0004; // MANIFEST_FLAG_HAS_SERVICE_GRAPH
        }
        buf.extend_from_slice(&flags.to_le_bytes());
        buf.push(self.ipc_targets.len() as u8);
        buf.push(self.cap_types.len() as u8);
        buf.push(self.services.len() as u8);
        buf.push(0); // reserved
        buf.extend_from_slice(&self.manifest.security_label.to_le_bytes());

        // IPC targets (20 bytes each)
        for target in &self.ipc_targets {
            let mut name = [0u8; 16];
            if let Some(ref svc) = target.service {
                let bytes = svc.as_bytes();
                let len = bytes.len().min(15);
                name[..len].copy_from_slice(&bytes[..len]);
            }
            buf.extend_from_slice(&name);

            let pid = target.pid.unwrap_or(0);
            buf.extend_from_slice(&pid.to_le_bytes());

            let dir = match target.direction.as_str() {
                "send" => 0x01u8,
                "receive" => 0x02,
                "both" => 0x03,
                other => return Err(format!("Invalid direction: {}", other)),
            };
            buf.push(dir);
            buf.push(0); // reserved
        }

        // Capability types (4 bytes each)
        for cap in &self.cap_types {
            let ct = match cap.cap_type.as_str() {
                "Memory" => 0x01u8,
                "IoPort" => 0x02,
                "Interrupt" => 0x03,
                other => return Err(format!("Unknown capability type: {}", other)),
            };
            buf.push(ct);

            let mut perms = 0u8;
            for c in cap.permissions.chars() {
                match c {
                    'r' => perms |= 0x01,
                    'w' => perms |= 0x02,
                    'x' => perms |= 0x04,
                    other => return Err(format!("Unknown permission char: {}", other)),
                }
            }
            buf.push(perms);
            buf.push(cap.max_count);
            buf.push(0); // reserved
        }

        // Services (16 bytes each)
        for svc in &self.services {
            let mut name = [0u8; 16];
            let bytes = svc.name.as_bytes();
            let len = bytes.len().min(15);
            name[..len].copy_from_slice(&bytes[..len]);
            buf.extend_from_slice(&name);
        }

        // Service graph trailer (if [service] section present)
        if let Some(ref sg) = self.service {
            let mut provides = [0u8; 16];
            let bytes = sg.provides.as_bytes();
            let len = bytes.len().min(15);
            provides[..len].copy_from_slice(&bytes[..len]);
            buf.extend_from_slice(&provides);

            buf.push(sg.requires.len() as u8);
            buf.push(sg.wants.len() as u8);
            buf.push(if sg.optional { 1 } else { 0 });
            buf.push(0); // reserved

            for req in &sg.requires {
                let mut name = [0u8; 16];
                let bytes = req.as_bytes();
                let rlen = bytes.len().min(15);
                name[..rlen].copy_from_slice(&bytes[..rlen]);
                buf.extend_from_slice(&name);
            }
            for want in &sg.wants {
                let mut name = [0u8; 16];
                let bytes = want.as_bytes();
                let wlen = bytes.len().min(15);
                name[..wlen].copy_from_slice(&bytes[..wlen]);
                buf.extend_from_slice(&name);
            }
        }

        Ok(buf)
    }
}

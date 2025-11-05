//! Polymer Binary Format Type Definitions
//!
//! These types match the specification in formal/BINARY_FORMAT.md

/// Polymer magic number: "POLYMER!" in ASCII (little-endian)
pub const POLYMER_MAGIC: u64 = 0x504F4C594D455221;

/// Current format version
pub const POLYMER_VERSION_MAJOR: u16 = 1;
pub const POLYMER_VERSION_MINOR: u16 = 0;

/// Size constants
pub const HEADER_SIZE: usize = 64;
pub const SECTION_ENTRY_SIZE: usize = 40;

/// Polymer binary header (64 bytes)
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct PolymerHeader {
    pub magic: u64,                    // 0x504F4C594D455221  
    pub version_major: u16,            // Format version
    pub version_minor: u16,
    pub format_flags: u32,             // Bit flags
    pub arch_target: u16,              // Architecture
    pub section_count: u16,            // Number of sections
    pub section_table_offset: u64,     // Offset to section table
    pub signature_offset: u64,         // Offset to signature
    pub entry_point_section: u16,      // Section with entry point
    pub entry_point_offset: u64,       // Entry offset in section
    pub required_capabilities: u32,    // Capability requirements
    pub reserved: [u8; 14],            // Reserved (14 bytes for 64 total)
}

/// Architecture identifiers
#[repr(u16)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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

/// Section table entry (40 bytes)
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct SectionTableEntry {
    pub section_type: u32,
    pub section_flags: u32,
    pub section_offset: u64,
    pub section_size: u64,
    pub virtual_addr: u64,      // Virtual address where section should be loaded
    pub section_align: u32,
    pub section_name_offset: u32,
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

/// Resource limits from Resource section
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct ResourceLimits {
    pub stack_size: u64,
    pub heap_max: u64,
    pub execution_quantum: u64,
    pub memory_limit: u64,
    pub ipc_queue_depth: u32,
    pub open_capabilities_max: u32,
}

impl ResourceLimits {
    /// Parse resource limits from section data
    pub fn from_bytes(data: &[u8]) -> Option<Self> {
        if data.len() < 40 {
            return None;
        }

        Some(ResourceLimits {
            stack_size: u64::from_le_bytes(data[0..8].try_into().ok()?),
            heap_max: u64::from_le_bytes(data[8..16].try_into().ok()?),
            execution_quantum: u64::from_le_bytes(data[16..24].try_into().ok()?),
            memory_limit: u64::from_le_bytes(data[24..32].try_into().ok()?),
            ipc_queue_depth: u32::from_le_bytes(data[32..36].try_into().ok()?),
            open_capabilities_max: u32::from_le_bytes(data[36..40].try_into().ok()?),
        })
    }
}

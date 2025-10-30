//! Polymer Format Verification Harnesses
//!
//! Standard library wrapper for Kani verification of polymer-format parser.
//! This duplicates the parser code to avoid no_std conflicts with Kani.

// Copy types from polymer-format
pub const POLYMER_MAGIC: u64 = 0x504F4C594D455221;
pub const HEADER_SIZE: usize = 64;
pub const SECTION_ENTRY_SIZE: usize = 32;

#[repr(C)]
#[derive(PartialEq)]
#[derive(Debug, Clone, Copy)]
pub struct PolymerHeader {
    pub magic: u64,
    pub version_major: u16,
    pub version_minor: u16,
    pub format_flags: u32,
    pub arch_target: u16,
    pub section_count: u16,
    pub section_table_offset: u64,
    pub signature_offset: u64,
    pub entry_point_section: u16,
    pub entry_point_offset: u64,
    pub required_capabilities: u32,
    pub reserved: [u8; 14],
}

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParseError {
    TooSmall,
    InvalidMagic,
    UnsupportedVersion,
}

pub fn parse_header(data: &[u8]) -> Result<PolymerHeader, ParseError> {
    if data.len() < HEADER_SIZE {
        return Err(ParseError::TooSmall);
    }

    let magic = u64::from_le_bytes(data[0..8].try_into().unwrap());
    if magic != POLYMER_MAGIC {
        return Err(ParseError::InvalidMagic);
    }

    let version_major = u16::from_le_bytes(data[8..10].try_into().unwrap());
    if version_major != 1 {
        return Err(ParseError::UnsupportedVersion);
    }

    let version_minor = u16::from_le_bytes(data[10..12].try_into().unwrap());
    let format_flags = u32::from_le_bytes(data[12..16].try_into().unwrap());
    let arch_target = u16::from_le_bytes(data[16..18].try_into().unwrap());
    let section_count = u16::from_le_bytes(data[18..20].try_into().unwrap());
    let section_table_offset = u64::from_le_bytes(data[20..28].try_into().unwrap());
    let signature_offset = u64::from_le_bytes(data[28..36].try_into().unwrap());
    let entry_point_section = u16::from_le_bytes(data[36..38].try_into().unwrap());
    let entry_point_offset = u64::from_le_bytes(data[38..46].try_into().unwrap());
    let required_capabilities = u32::from_le_bytes(data[46..50].try_into().unwrap());

    let mut reserved = [0u8; 14];
    reserved.copy_from_slice(&data[50..64]);

    Ok(PolymerHeader {
        magic,
        version_major,
        version_minor,
        format_flags,
        arch_target,
        section_count,
        section_table_offset,
        signature_offset,
        entry_point_section,
        entry_point_offset,
        required_capabilities,
        reserved,
    })
}

#[cfg(kani)]
mod verify {
    use super::*;

    #[kani::proof]
    fn verify_magic_validation() {
        let magic: u64 = kani::any();
        let mut data = [0u8; HEADER_SIZE];
        data[0..8].copy_from_slice(&magic.to_le_bytes());
        data[8] = 1; // version_major = 1

        let result = parse_header(&data);

        if magic == POLYMER_MAGIC {
            assert!(result.is_ok());
        } else {
            assert_eq!(result, Err(ParseError::InvalidMagic));
        }
    }

    #[kani::proof]
    fn verify_section_type_conversion() {
        let val: u32 = kani::any();
        let result = SectionType::from_u32(val);

        match val {
            0x00 => assert_eq!(result, Some(SectionType::Invalid)),
            0x01 => assert_eq!(result, Some(SectionType::Signature)),
            0x02 => assert_eq!(result, Some(SectionType::Capabilities)),
            0x03 => assert_eq!(result, Some(SectionType::Architecture)),
            0x10 => assert_eq!(result, Some(SectionType::Code)),
            0x11 => assert_eq!(result, Some(SectionType::RoData)),
            0x12 => assert_eq!(result, Some(SectionType::Data)),
            0x13 => assert_eq!(result, Some(SectionType::Bss)),
            0x20 => assert_eq!(result, Some(SectionType::Resource)),
            0x30 => assert_eq!(result, Some(SectionType::DebugSymbols)),
            0x31 => assert_eq!(result, Some(SectionType::SourceMap)),
            0xFF => assert_eq!(result, Some(SectionType::Custom)),
            _ => assert_eq!(result, None),
        }
    }

    #[kani::proof]
    fn verify_architecture_conversion() {
        let val: u16 = kani::any();
        let result = Architecture::from_u16(val);

        match val {
            0x0000 => assert_eq!(result, Some(Architecture::Agnostic)),
            0x0001 => assert_eq!(result, Some(Architecture::X86_64)),
            0x0002 => assert_eq!(result, Some(Architecture::ARM64)),
            0x0003 => assert_eq!(result, Some(Architecture::RiscV64)),
            0xFFFF => assert_eq!(result, Some(Architecture::MultiArch)),
            _ => assert_eq!(result, None),
        }
    }

    #[kani::proof]
    fn verify_section_bounds_no_overflow() {
        let offset: u64 = kani::any();
        let size: u64 = kani::any();
        let binary_len: usize = kani::any();

        kani::assume(offset < 0x1000_0000);
        kani::assume(size < 0x1000_0000);
        kani::assume(binary_len < 0x1000_0000);

        let start = offset as usize;
        let len = size as usize;

        if let Some(end) = start.checked_add(len) {
            let valid = end <= binary_len;
            assert!(valid == (start <= binary_len && len <= binary_len - start));
        }
    }

    #[kani::proof]
    fn verify_section_table_bounds() {
        let table_offset: u64 = kani::any();
        let section_count: u16 = kani::any();
        let binary_len: usize = kani::any();

        kani::assume(table_offset < 0x1000_0000);
        kani::assume(section_count < 1024);
        kani::assume(binary_len < 0x1000_0000);

        let offset = table_offset as usize;
        let count = section_count as usize;

        if let Some(table_size) = count.checked_mul(SECTION_ENTRY_SIZE) {
            if let Some(end) = offset.checked_add(table_size) {
                if end <= binary_len {
                    assert!(offset <= binary_len);
                    assert!(table_size <= binary_len - offset);
                }
            }
        }
    }

    #[kani::proof]
    fn verify_header_size_check() {
        let len: usize = kani::any();
        kani::assume(len < 1024);

        if len < HEADER_SIZE {
            let data = vec![0u8; len];
            assert_eq!(parse_header(&data), Err(ParseError::TooSmall));
        }
    }
}

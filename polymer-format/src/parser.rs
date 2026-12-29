//! Polymer Binary Parser
//!
//! Parses and validates Polymer binaries. Requires `alloc` feature.

use crate::types::*;
use crate::ParseError;
use alloc::vec::Vec;

/// Parsed Polymer binary
#[derive(Debug)]
pub struct ParsedBinary {
    pub header: PolymerHeader,
    pub sections: Vec<SectionTableEntry>,
}

impl ParsedBinary {
    /// Parse a Polymer binary from raw bytes
    pub fn parse(data: &[u8]) -> Result<Self, ParseError> {
        // Validate minimum size
        if data.len() < HEADER_SIZE {
            return Err(ParseError::TooSmall);
        }

        // Parse and validate header
        let header = parse_header(data)?;

        // Parse section table
        let sections = parse_section_table(data, &header)?;

        Ok(ParsedBinary { header, sections })
    }

    /// Validate section bounds against binary size
    pub fn validate_sections(&self, binary_len: usize) -> Result<(), ParseError> {
        for section in &self.sections {
            // BSS sections are NOBITS - they have no data in the file
            // The section_size represents the runtime allocation size, not file data
            if section.section_type == 0x13 {
                // SectionType::Bss = 0x13
                continue;
            }

            let start = section.section_offset as usize;
            let size = section.section_size as usize;

            if let Some(end) = start.checked_add(size) {
                if end > binary_len {
                    return Err(ParseError::InvalidSectionTable);
                }
            } else {
                return Err(ParseError::InvalidSectionTable);
            }
        }
        Ok(())
    }
}

/// Parse header from binary data
#[cfg_attr(test, allow(dead_code))]
pub(crate) fn parse_header(data: &[u8]) -> Result<PolymerHeader, ParseError> {
    if data.len() < HEADER_SIZE {
        return Err(ParseError::TooSmall);
    }

    // Read magic number (little-endian)
    let magic = u64::from_le_bytes(data[0..8].try_into().unwrap());
    if magic != POLYMER_MAGIC {
        return Err(ParseError::InvalidMagic);
    }

    // Read version
    let version_major = u16::from_le_bytes(data[8..10].try_into().unwrap());
    let version_minor = u16::from_le_bytes(data[10..12].try_into().unwrap());

    if version_major != POLYMER_VERSION_MAJOR {
        return Err(ParseError::UnsupportedVersion);
    }

    // Read remaining header fields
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

/// Parse section table
fn parse_section_table(
    data: &[u8],
    header: &PolymerHeader,
) -> Result<Vec<SectionTableEntry>, ParseError> {
    let offset = header.section_table_offset as usize;
    let count = header.section_count as usize;
    let table_size = count * SECTION_ENTRY_SIZE;

    if offset + table_size > data.len() {
        return Err(ParseError::InvalidSectionTable);
    }

    let mut sections = Vec::with_capacity(count);

    for i in 0..count {
        let entry_offset = offset + (i * SECTION_ENTRY_SIZE);
        let entry_data = &data[entry_offset..entry_offset + SECTION_ENTRY_SIZE];

        let section_type = u32::from_le_bytes(entry_data[0..4].try_into().unwrap());
        let section_flags = u32::from_le_bytes(entry_data[4..8].try_into().unwrap());
        let section_offset = u64::from_le_bytes(entry_data[8..16].try_into().unwrap());
        let section_size = u64::from_le_bytes(entry_data[16..24].try_into().unwrap());
        let virtual_addr = u64::from_le_bytes(entry_data[24..32].try_into().unwrap());
        let section_align = u32::from_le_bytes(entry_data[32..36].try_into().unwrap());
        let section_name_offset = u32::from_le_bytes(entry_data[36..40].try_into().unwrap());

        sections.push(SectionTableEntry {
            section_type,
            section_flags,
            section_offset,
            section_size,
            virtual_addr,
            section_align,
            section_name_offset,
        });
    }

    Ok(sections)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_header_too_small() {
        let data = [0u8; 32]; // Too small
        assert_eq!(parse_header(&data), Err(ParseError::TooSmall));
    }

    #[test]
    fn test_invalid_magic() {
        let mut data = [0u8; 64];
        data[0..8].copy_from_slice(&0x1234567890ABCDEFu64.to_le_bytes());
        assert_eq!(parse_header(&data), Err(ParseError::InvalidMagic));
    }
}

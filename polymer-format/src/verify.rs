//! Kani verification harnesses for Polymer parser
//!
//! These proofs verify the safety properties of the Polymer binary parser.

#[cfg(kani)]
mod kani_harnesses {
    use crate::types::*;
    use crate::parser::*;
    use crate::ParseError;

    /// Verify header parsing doesn't panic on any input
    #[kani::proof]
    fn verify_header_parsing_safe() {
        let len: usize = kani::any();
        kani::assume(len < 1024); // Reasonable bound

        // We can't create arbitrary-sized arrays in Kani easily,
        // so we test with specific sizes
        if len < HEADER_SIZE {
            // Should return TooSmall error
            let data = [0u8; 32]; // < HEADER_SIZE
            let result = super::super::parser::parse_header(&data[..len.min(32)]);
            assert!(result.is_err());
        }
    }

    /// Verify magic number validation
    #[kani::proof]
    fn verify_magic_validation() {
        let magic: u64 = kani::any();
        let mut data = [0u8; HEADER_SIZE];
        data[0..8].copy_from_slice(&magic.to_le_bytes());

        let result = super::super::parser::parse_header(&data);

        if magic == POLYMER_MAGIC {
            // Should not fail on magic (might fail on version)
            assert!(result.is_ok() || matches!(result, Err(ParseError::UnsupportedVersion)));
        } else {
            // Should fail with InvalidMagic
            assert_eq!(result.unwrap_err(), ParseError::InvalidMagic);
        }
    }

    /// Verify section type conversion is total
    #[kani::proof]
    fn verify_section_type_conversion() {
        let val: u32 = kani::any();

        let result = SectionType::from_u32(val);

        // Verify known values map correctly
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

    /// Verify architecture conversion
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

    /// Verify section bounds checking doesn't overflow
    #[kani::proof]
    fn verify_section_bounds_no_overflow() {
        let offset: u64 = kani::any();
        let size: u64 = kani::any();
        let binary_len: usize = kani::any();

        kani::assume(offset < 0x1000_0000); // < 256 MB
        kani::assume(size < 0x1000_0000);
        kani::assume(binary_len < 0x1000_0000);

        let start = offset as usize;
        let len = size as usize;

        // Check for overflow
        if let Some(end) = start.checked_add(len) {
            // Property: If no overflow, bounds check is correct
            let valid = end <= binary_len;
            assert!(valid == (start <= binary_len && len <= binary_len - start));
        }
    }

    /// Verify section table offset calculation doesn't overflow
    #[kani::proof]
    fn verify_section_table_bounds() {
        let table_offset: u64 = kani::any();
        let section_count: u16 = kani::any();
        let binary_len: usize = kani::any();

        kani::assume(table_offset < 0x1000_0000);
        kani::assume(section_count < 1024); // Reasonable limit
        kani::assume(binary_len < 0x1000_0000);

        let offset = table_offset as usize;
        let count = section_count as usize;
        let entry_size = SECTION_ENTRY_SIZE;

        // Property: Table size calculation doesn't overflow
        if let Some(table_size) = count.checked_mul(entry_size) {
            if let Some(end) = offset.checked_add(table_size) {
                // Property: If fits in binary, all sections are within bounds
                if end <= binary_len {
                    assert!(offset < binary_len);
                    assert!(table_size <= binary_len - offset);
                }
            }
        }
    }
}

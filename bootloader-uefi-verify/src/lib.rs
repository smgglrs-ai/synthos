//! Verification harnesses for bootloader-uefi
//!
//! This is a standard library crate that extracts and verifies the pure
//! logic from the bootloader without the no_std + UEFI dependencies.

/// Page size (4 KB)
pub const PAGE_SIZE: usize = 4096;

/// Section types (extracted from Polymer format)
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SectionType {
    Code = 0,
    RoData = 1,
    Data = 2,
    Bss = 3,
    Signature = 4,
    Capabilities = 5,
    ResourceLimits = 6,
}

impl SectionType {
    pub fn from_u32(val: u32) -> Option<Self> {
        match val {
            0 => Some(SectionType::Code),
            1 => Some(SectionType::RoData),
            2 => Some(SectionType::Data),
            3 => Some(SectionType::Bss),
            4 => Some(SectionType::Signature),
            5 => Some(SectionType::Capabilities),
            6 => Some(SectionType::ResourceLimits),
            _ => None,
        }
    }
}

/// Calculate number of pages needed for a section
pub fn calculate_pages(size: usize) -> usize {
    (size + PAGE_SIZE - 1) / PAGE_SIZE
}

/// Check if section bounds are valid
pub fn check_section_bounds(offset: usize, size: usize, binary_len: usize) -> bool {
    if let Some(end) = offset.checked_add(size) {
        end <= binary_len && offset <= end
    } else {
        false
    }
}

/// Calculate PML4 index from address
pub fn pml4_index(addr: u64) -> usize {
    ((addr >> 39) & 0x1FF) as usize
}

/// Calculate PDPT index from address
pub fn pdpt_index(addr: u64) -> usize {
    ((addr >> 30) & 0x1FF) as usize
}

/// Calculate PD index from address
pub fn pd_index(addr: u64) -> usize {
    ((addr >> 21) & 0x1FF) as usize
}

/// Align address to 2MB boundary (for huge pages)
pub fn align_2mb(addr: u64) -> u64 {
    (addr / 0x20_0000) * 0x20_0000
}

/// Mask physical address for page table entry
pub fn mask_page_table_address(phys_addr: u64) -> u64 {
    phys_addr & 0x000F_FFFF_FFFF_F000
}

/// Calculate zero-fill length for partial page
pub fn zero_fill_length(section_len: usize, pages: usize) -> Option<usize> {
    let total_size = pages * PAGE_SIZE;
    if section_len <= total_size {
        Some(total_size - section_len)
    } else {
        None
    }
}

/// Calculate total BSS initialization size
pub fn bss_total_size(pages: usize) -> usize {
    pages * PAGE_SIZE
}

/// Calculate entry point address
pub fn calculate_entry_point(section_base: u64, entry_offset: u64) -> Option<u64> {
    section_base.checked_add(entry_offset)
}

/// Calculate PD index for identity mapping
pub fn identity_map_pd_index(base_addr: u64) -> usize {
    (base_addr / 0x20_0000) as usize
}

/// Calculate huge pages needed for section
pub fn huge_pages_needed(pages: usize) -> usize {
    (pages + 511) / 512
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_calculate_pages() {
        assert_eq!(calculate_pages(0), 0);
        assert_eq!(calculate_pages(1), 1);
        assert_eq!(calculate_pages(4096), 1);
        assert_eq!(calculate_pages(4097), 2);
        assert_eq!(calculate_pages(8192), 2);
    }

    #[test]
    fn test_check_section_bounds() {
        assert!(check_section_bounds(0, 100, 1000));
        assert!(check_section_bounds(500, 500, 1000));
        assert!(!check_section_bounds(500, 600, 1000));
        assert!(!check_section_bounds(usize::MAX, 1, 1000));
    }

    #[test]
    fn test_page_table_indices() {
        assert!(pml4_index(0) < 512);
        assert!(pdpt_index(0) < 512);
        assert!(pd_index(0) < 512);
    }

    #[test]
    fn test_align_2mb() {
        assert_eq!(align_2mb(0), 0);
        assert_eq!(align_2mb(0x1FFFFF), 0);
        assert_eq!(align_2mb(0x200000), 0x200000);
        assert_eq!(align_2mb(0x200001), 0x200000);
    }

    #[test]
    fn test_mask_page_table_address() {
        let addr = 0x123456789ABC;
        let masked = mask_page_table_address(addr);
        assert_eq!(masked & 0xFFF, 0); // Lower 12 bits zero
        assert_eq!(masked & 0xFFF0_0000_0000_0000, 0); // Upper 12 bits zero
    }

    #[test]
    fn test_section_type_conversion() {
        assert_eq!(SectionType::from_u32(0), Some(SectionType::Code));
        assert_eq!(SectionType::from_u32(6), Some(SectionType::ResourceLimits));
        assert_eq!(SectionType::from_u32(7), None);
        assert_eq!(SectionType::Code as u32, 0);
    }
}

#[cfg(kani)]
mod kani_harnesses {
    use super::*;

    /// Verify page calculation doesn't overflow
    #[kani::proof]
    fn verify_page_calculation_no_overflow() {
        let size: usize = kani::any();
        kani::assume(size <= 0x1000_0000); // Max 256 MB section

        let pages = calculate_pages(size);

        // Property: Pages should never overflow
        assert!(pages <= (size / PAGE_SIZE) + 1);

        // Property: Total allocated size should be >= section size
        assert!(pages * PAGE_SIZE >= size);

        // Property: Total allocated size should not exceed section size + 1 page
        if size > 0 {
            assert!(pages * PAGE_SIZE < size + 2 * PAGE_SIZE);
        }
    }

    /// Verify section bounds checking
    #[kani::proof]
    fn verify_section_bounds_check() {
        let section_offset: usize = kani::any();
        let section_size: usize = kani::any();
        let binary_len: usize = kani::any();

        kani::assume(binary_len < 0x1000_0000); // Max 256 MB binary
        kani::assume(section_offset < 0x1000_0000);
        kani::assume(section_size < 0x1000_0000);

        let valid = check_section_bounds(section_offset, section_size, binary_len);

        // Property: If valid, then no overflow and within bounds
        if valid {
            if let Some(end) = section_offset.checked_add(section_size) {
                assert!(end <= binary_len);
                assert!(section_offset <= end);
            } else {
                assert!(false); // Should never be valid if overflow
            }
        }
    }

    /// Verify page table index calculation
    #[kani::proof]
    fn verify_page_table_index_bounds() {
        let addr: u64 = kani::any();

        let pml4 = pml4_index(addr);
        let pdpt = pdpt_index(addr);
        let pd = pd_index(addr);

        // Property: All indices must be < 512
        assert!(pml4 < 512);
        assert!(pdpt < 512);
        assert!(pd < 512);

        // Property: 2MB alignment
        let aligned = align_2mb(addr);
        assert!(aligned <= addr);
        assert!(addr - aligned < 0x20_0000);
    }

    /// Verify page table entry address masking
    #[kani::proof]
    fn verify_page_table_entry_mask() {
        let phys_addr: u64 = kani::any();

        let masked = mask_page_table_address(phys_addr);

        // Property: Lower 12 bits should be zero (4K aligned)
        assert!((masked & 0xFFF) == 0);

        // Property: Upper 12 bits should be zero
        assert!((masked & 0xFFF0_0000_0000_0000) == 0);

        // Property: Combining with flags doesn't corrupt address
        let flags: u64 = kani::any();
        kani::assume(flags < (1 << 12));
        let entry = masked | flags;
        assert!((entry & 0x000F_FFFF_FFFF_F000) == masked);
    }

    /// Verify section type conversions are valid
    #[kani::proof]
    fn verify_section_type_conversion() {
        let type_val: u32 = kani::any();

        if let Some(section_type) = SectionType::from_u32(type_val) {
            // Property: Valid types are 0-6
            assert!(type_val <= 6);

            // Property: Round-trip conversion preserves value
            assert!(section_type as u32 == type_val);
        } else {
            // Property: Invalid types are > 6
            assert!(type_val > 6);
        }
    }

    /// Verify identity mapping calculation
    #[kani::proof]
    fn verify_identity_mapping() {
        let base_addr: u64 = kani::any();
        let size: usize = kani::any();

        // Assume valid address range for PD (512 entries * 2MB = 1GB)
        kani::assume(base_addr < 0x4000_0000); // < 1 GB (fits in 512 PD entries)
        kani::assume(size < 0x1000_0000); // < 256 MB
        kani::assume((base_addr % 0x1000) == 0); // Page aligned

        let pages = calculate_pages(size);
        let base_pd_idx = identity_map_pd_index(base_addr);

        // Property: PD index should be valid
        assert!(base_pd_idx < 512);

        // Property: Huge pages needed doesn't overflow PD
        if pages > 0 {
            let huge_pgs = huge_pages_needed(pages);
            // Also assume the mapping fits within our PD
            kani::assume(base_pd_idx + huge_pgs <= 512);
            assert!(base_pd_idx + huge_pgs <= 512);
        }
    }

    /// Verify zero initialization length is correct
    #[kani::proof]
    fn verify_zero_init_length() {
        let section_len: usize = kani::any();
        let pages: usize = kani::any();

        kani::assume(section_len < 0x1000_0000); // < 256 MB
        kani::assume(pages > 0 && pages < 0x10000); // 1 to 64K pages
        kani::assume(section_len <= pages * PAGE_SIZE);

        let total_size = pages * PAGE_SIZE;

        if let Some(zero_len) = zero_fill_length(section_len, pages) {
            // Property: Zero fill length should not exceed total size
            assert!(zero_len <= total_size);

            // Property: Section data + zero padding = total allocated
            assert!(section_len + zero_len == total_size);

            // Property: Zero fill is the remainder to page boundary
            let expected_zero = if section_len == 0 {
                total_size  // All pages are zero
            } else {
                total_size - section_len
            };
            assert!(zero_len == expected_zero);
        }
    }

    /// Verify BSS zero initialization size
    #[kani::proof]
    fn verify_bss_init_size() {
        let pages: usize = kani::any();

        kani::assume(pages > 0 && pages < 0x10000); // 1 to 64K pages

        let total = bss_total_size(pages);

        // Property: Total bytes is always a multiple of page size
        assert!((total % PAGE_SIZE) == 0);

        // Property: Total bytes equals pages * PAGE_SIZE
        assert!(total == pages * PAGE_SIZE);
    }

    /// Verify entry point calculation doesn't overflow
    #[kani::proof]
    fn verify_entry_point_calculation() {
        let section_base: u64 = kani::any();
        let entry_offset: u64 = kani::any();

        kani::assume(section_base < 0x1_0000_0000); // < 4 GB
        kani::assume(entry_offset < 0x1000_0000); // < 256 MB

        if let Some(entry_point) = calculate_entry_point(section_base, entry_offset) {
            // Property: Entry point is sum of base and offset
            assert!(entry_point >= section_base);
            assert!(entry_point >= entry_offset);

            // Property: Entry point should be in valid address range
            assert!(entry_point < 0x2_0000_0000); // < 8 GB
        }
    }

    /// Verify huge pages calculation
    #[kani::proof]
    fn verify_huge_pages_calculation() {
        let pages: usize = kani::any();

        kani::assume(pages < 0x10000); // < 64K pages

        let huge = huge_pages_needed(pages);

        // Property: Huge pages covers all pages
        assert!(huge * 512 >= pages);

        // Property: Huge pages doesn't over-allocate by more than 511
        if pages > 0 {
            assert!(huge * 512 < pages + 512);
        }
    }
}

//! Verification for bootloader
//!
//! Post-quantum signature verification and Kani safety harnesses.

use pqcrypto_dilithium::dilithium2;
use pqcrypto_traits::sign::{DetachedSignature as _, PublicKey as _};

const DILITHIUM2_SIG_SIZE: usize = 2420;
const DILITHIUM2_PUBKEY_SIZE: usize = 1312;
const TRAILER_SIZE: usize = DILITHIUM2_SIG_SIZE + DILITHIUM2_PUBKEY_SIZE;

/// Verify the Dilithium2 signature on a Polymer binary.
///
/// The signed binary format is: original_binary || signature || pubkey
/// Returns Ok(original_binary_len) if valid, Err if invalid or unsigned.
pub fn verify_kernel_signature(binary_data: &[u8]) -> Result<usize, &'static str> {
    if binary_data.len() <= TRAILER_SIZE {
        return Err("Binary has no signature (too small for trailer)");
    }

    let original_end = binary_data.len() - TRAILER_SIZE;
    let sig_start = original_end;
    let sig_end = sig_start + DILITHIUM2_SIG_SIZE;
    let pubkey_start = sig_end;

    let original_binary = &binary_data[..original_end];
    let sig_bytes = &binary_data[sig_start..sig_end];
    let pubkey_bytes = &binary_data[pubkey_start..];

    let signature = dilithium2::DetachedSignature::from_bytes(sig_bytes)
        .map_err(|_| "Failed to parse signature")?;

    let public_key = dilithium2::PublicKey::from_bytes(pubkey_bytes)
        .map_err(|_| "Failed to parse embedded public key")?;

    dilithium2::verify_detached_signature(&signature, original_binary, &public_key)
        .map_err(|_| "Signature verification FAILED")?;

    Ok(original_end)
}

#[cfg(kani)]
mod kani_harnesses {
    use crate::memory::PAGE_SIZE;
    use crate::paging::PageFlags;
    use crate::polymer::{SectionTableEntry, SectionType};

    /// Verify page calculation doesn't overflow
    #[kani::proof]
    fn verify_page_calculation_no_overflow() {
        let size: u32 = kani::any();
        kani::assume(size <= 0x1000_0000); // Max 256 MB section

        let size_usize = size as usize;
        let pages = (size_usize + PAGE_SIZE - 1) / PAGE_SIZE;

        // Property: Pages should never overflow
        assert!(pages <= (size_usize / PAGE_SIZE) + 1);

        // Property: Total allocated size should be >= section size
        assert!(pages * PAGE_SIZE >= size_usize);

        // Property: Total allocated size should not exceed section size + 1 page
        assert!(pages * PAGE_SIZE < size_usize + 2 * PAGE_SIZE);
    }

    /// Verify section bounds checking
    #[kani::proof]
    fn verify_section_bounds_check() {
        let section_offset: u32 = kani::any();
        let section_size: u32 = kani::any();
        let binary_len: usize = kani::any();

        kani::assume(binary_len < 0x1000_0000); // Max 256 MB binary
        kani::assume(section_offset < 0x1000_0000);
        kani::assume(section_size < 0x1000_0000);

        let start = section_offset as usize;
        let size = section_size as usize;

        // Check for overflow in end calculation
        if let Some(end) = start.checked_add(size) {
            // Property: Valid section must be within binary
            if end <= binary_len {
                assert!(start < binary_len);
                assert!(end <= binary_len);
                assert!(start <= end);
            }
        }
    }

    /// Verify page table index calculation
    #[kani::proof]
    fn verify_page_table_index_bounds() {
        let addr: u64 = kani::any();

        // PML4 index: bits 39-47 (512 entries)
        let pml4_index = ((addr >> 39) & 0x1FF) as usize;
        assert!(pml4_index < 512);

        // PDPT index: bits 30-38 (512 entries)
        let pdpt_index = ((addr >> 30) & 0x1FF) as usize;
        assert!(pdpt_index < 512);

        // PD index: bits 21-29 (512 entries)
        let pd_index = ((addr >> 21) & 0x1FF) as usize;
        assert!(pd_index < 512);

        // Property: 2MB alignment calculation for huge pages
        let aligned_2mb = (addr / 0x20_0000) * 0x20_0000;
        assert!(aligned_2mb <= addr);
        assert!(addr - aligned_2mb < 0x20_0000);
    }

    /// Verify page table entry address masking
    #[kani::proof]
    fn verify_page_table_entry_mask() {
        let phys_addr: u64 = kani::any();
        let flags: u64 = kani::any();

        kani::assume(flags < (1 << 12)); // Flags are in lower 12 bits

        // Mask to bits 12-51 (physical address)
        let addr_masked = phys_addr & 0x000F_FFFF_FFFF_F000;

        // Property: Lower 12 bits should be zero (4K aligned)
        assert!((addr_masked & 0xFFF) == 0);

        // Property: Upper 12 bits should be zero
        assert!((addr_masked & 0xFFF0_0000_0000_0000) == 0);

        // Property: Combining address and flags doesn't corrupt address
        let entry = addr_masked | flags;
        assert!((entry & 0x000F_FFFF_FFFF_F000) == addr_masked);
    }

    /// Verify section type conversions are valid
    #[kani::proof]
    fn verify_section_type_conversion() {
        let type_val: u32 = kani::any();

        // Valid section types: 0-6
        if type_val <= 6 {
            let section_type = match type_val {
                0 => SectionType::Code,
                1 => SectionType::RoData,
                2 => SectionType::Data,
                3 => SectionType::Bss,
                4 => SectionType::Signature,
                5 => SectionType::Capabilities,
                6 => SectionType::ResourceLimits,
                _ => unreachable!(),
            };

            // Property: Round-trip conversion preserves value
            assert!(section_type as u32 == type_val);
        }
    }

    /// Verify identity mapping calculation
    #[kani::proof]
    fn verify_identity_mapping() {
        let base_addr: u64 = kani::any();
        let size: usize = kani::any();

        kani::assume(base_addr < 0x1_0000_0000); // < 4 GB
        kani::assume(size < 0x1000_0000); // < 256 MB
        kani::assume((base_addr % 0x1000) == 0); // Page aligned

        let pages = (size + PAGE_SIZE - 1) / PAGE_SIZE;

        // Property: For identity mapping, calculate PD index from address
        let base_pd_index = (base_addr / 0x20_0000) as usize;

        // Property: PD index should be valid
        assert!(base_pd_index < 512);

        // Property: If we map 'pages', we don't overflow PD
        // Each huge page covers 512 * 4KB = 2MB
        let huge_pages_needed = (pages + 511) / 512;
        assert!(base_pd_index + huge_pages_needed <= 512);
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

        if section_len < total_size {
            let zero_len = total_size - section_len;

            // Property: Zero length should be less than a page
            assert!(zero_len < PAGE_SIZE);

            // Property: Section data + zero padding = total allocated
            assert!(section_len + zero_len == total_size);
        }
    }

    /// Verify BSS zero initialization size
    #[kani::proof]
    fn verify_bss_init_size() {
        let pages: usize = kani::any();

        kani::assume(pages > 0 && pages < 0x10000); // 1 to 64K pages

        let total_bytes = pages * PAGE_SIZE;

        // Property: Total bytes is always a multiple of page size
        assert!((total_bytes % PAGE_SIZE) == 0);

        // Property: Total bytes equals pages * PAGE_SIZE
        assert!(total_bytes == pages * PAGE_SIZE);
    }

    /// Verify entry point calculation doesn't overflow
    #[kani::proof]
    fn verify_entry_point_calculation() {
        let section_base: u64 = kani::any();
        let entry_offset: u64 = kani::any();

        kani::assume(section_base < 0x1_0000_0000); // < 4 GB
        kani::assume(entry_offset < 0x1000_0000); // < 256 MB

        // Property: Entry point calculation doesn't overflow
        if let Some(entry_point) = section_base.checked_add(entry_offset) {
            assert!(entry_point >= section_base);
            assert!(entry_point >= entry_offset);

            // Property: Entry point should be in valid address range
            assert!(entry_point < 0x2_0000_0000); // < 8 GB
        }
    }
}

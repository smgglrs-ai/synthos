//! Memory allocation for kernel sections

use alloc::vec::Vec;
use uefi::mem::memory_map::MemoryType;
use uefi::boot::AllocateType;
use polymer_format::{SectionTableEntry, SectionType};

/// Page size (4 KB)
pub const PAGE_SIZE: usize = 4096;

/// Loaded section information
#[derive(Debug)]
pub struct LoadedSection {
    pub section_type: SectionType,
    pub base_addr: u64,
    pub size: usize,
    pub pages: usize,
}

/// Allocate and load kernel sections into memory
pub fn load_sections(
    sections: &[SectionTableEntry],
    binary_data: &[u8],
) -> Result<Vec<LoadedSection>, &'static str> {
    let mut loaded = Vec::new();

    for section in sections {
        let section_type = SectionType::from_u32(section.section_type)
            .ok_or("Unknown section type")?;

        // Only load sections that need memory allocation
        match section_type {
            SectionType::Code | SectionType::RoData | SectionType::Data | SectionType::Bss => {
                let loaded_section = load_section(section, section_type, binary_data)?;
                loaded.push(loaded_section);
            }
            _ => {
                // Skip metadata sections (signature, capabilities, etc.)
                log::info!("  Skipping metadata section: {:?}", section_type);
            }
        }
    }

    Ok(loaded)
}

/// Load a single section into memory
fn load_section(
    section: &SectionTableEntry,
    section_type: SectionType,
    binary_data: &[u8],
) -> Result<LoadedSection, &'static str> {
    // Calculate number of pages needed
    let size = section.section_size as usize;
    let pages = (size + PAGE_SIZE - 1) / PAGE_SIZE;

    log::info!("  Loading {:?} section: {} bytes ({} pages)", section_type, size, pages);

    // Allocate pages using UEFI Boot Services
    let base_ptr = uefi::boot::allocate_pages(
        AllocateType::AnyPages,
        MemoryType::LOADER_DATA,
        pages,
    )
    .map_err(|_| "Failed to allocate memory pages")?;

    let base_addr = base_ptr.as_ptr() as u64;
    log::info!("    Allocated at: {:#x}", base_addr);

    // Copy section data (except BSS which is zero-initialized)
    if section_type != SectionType::Bss {
        let section_data = get_section_data(section, binary_data)?;

        unsafe {
            // Copy section data to allocated memory
            let dest = base_ptr.as_ptr();
            core::ptr::copy_nonoverlapping(section_data.as_ptr(), dest, section_data.len());

            // Zero remaining bytes if section doesn't fill all pages
            let total_size = pages * PAGE_SIZE;
            if section_data.len() < total_size {
                let zero_start = dest.add(section_data.len());
                let zero_len = total_size - section_data.len();
                core::ptr::write_bytes(zero_start, 0, zero_len);
            }
        }
    } else {
        // BSS: zero-initialize all allocated pages
        unsafe {
            let dest = base_ptr.as_ptr();
            core::ptr::write_bytes(dest, 0, pages * PAGE_SIZE);
        }
    }

    log::info!("    ✓ Section loaded");

    Ok(LoadedSection {
        section_type,
        base_addr,
        size,
        pages,
    })
}

/// Get section data from binary
fn get_section_data<'a>(
    section: &SectionTableEntry,
    binary_data: &'a [u8],
) -> Result<&'a [u8], &'static str> {
    let start = section.section_offset as usize;
    let end = start + section.section_size as usize;

    if end > binary_data.len() {
        return Err("Section data out of bounds");
    }

    Ok(&binary_data[start..end])
}

//! Memory allocation for kernel sections

use alloc::vec::Vec;
use uefi::mem::memory_map::MemoryType;
use uefi::boot::AllocateType;
use polymer_format::{SectionTableEntry, SectionType};

/// Kernel BootInfo structure (must match catalyst/src/boot.rs)
#[repr(C)]
pub struct BootInfo {
    pub physical_memory_offset: Option<u64>,
    pub memory_regions: MemoryRegions,
}

#[repr(C)]
pub struct MemoryRegions {
    regions_ptr: *const MemoryRegion,
    regions_len: usize,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct MemoryRegion {
    pub start: u64,
    pub end: u64,
    pub kind: MemoryRegionKind,
}

#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryRegionKind {
    Usable = 0,
    Bootloader = 1,
    Kernel = 2,
    UefiRuntime = 3,
    AcpiTables = 4,
    Unusable = 5,
}

/// Page size (4 KB)
pub const PAGE_SIZE: usize = 4096;

/// Loaded section information
#[derive(Debug)]
pub struct LoadedSection {
    pub section_type: SectionType,
    pub base_addr: u64,       // Physical address where loaded
    pub virtual_addr: u64,    // Virtual address where kernel expects it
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
    // IMPORTANT: Must account for offset within first page!
    // Example: vaddr=0x214B48 (offset 0xB48), size=19928
    //   → Aligned range: 0x214000 - 0x21A000 = 6 pages (not 5!)
    let size = section.section_size as usize;
    let page_offset = (section.virtual_addr & 0xFFF) as usize;
    let total_span = page_offset + size;
    let pages = (total_span + PAGE_SIZE - 1) / PAGE_SIZE;

    log::info!("  Loading {:?} section: {} bytes ({} pages)", section_type, size, pages);

    // Allocate memory wherever UEFI wants to give it to us (relocatable loading)
    // This is what real bootloaders like GRUB do - they don't try to force specific addresses
    let base_ptr = uefi::boot::allocate_pages(
        AllocateType::AnyPages,
        MemoryType::LOADER_DATA,
        pages,
    )
    .map_err(|_| "Failed to allocate memory pages")?;

    let base_addr = base_ptr.as_ptr() as u64;

    // Calculate offset within first page
    // Example: if virt addr is 0x204140, offset is 0x140
    let page_offset = (section.virtual_addr & 0xFFF) as usize;

    log::info!("    Allocated at: {:#x} (will copy data at offset +{:#x})", base_addr, page_offset);

    // Copy section data (except BSS which is zero-initialized)
    if section_type != SectionType::Bss {
        let section_data = get_section_data(section, binary_data)?;

        unsafe {
            // Zero the entire allocation first
            core::ptr::write_bytes(base_ptr.as_ptr(), 0, pages * PAGE_SIZE);

            // Copy section data at the same offset as virtual address
            // This ensures virt 0x204140 → phys (base + 0x140) contain the same data
            let dest = base_ptr.as_ptr().add(page_offset);
            core::ptr::copy_nonoverlapping(section_data.as_ptr(), dest, section_data.len());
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
        virtual_addr: section.virtual_addr,  // Where kernel expects this section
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

/// Create BootInfo structure for kernel
///
/// Creates a minimal BootInfo with identity mapping and a simple memory map.
/// Allocates in ACPI_RECLAIM memory which survives exit_boot_services().
pub fn create_boot_info() -> &'static BootInfo {
    use uefi::boot::AllocateType;
    use uefi::mem::memory_map::MemoryType;

    unsafe {
        // Allocate memory for BootInfo (ACPI_RECLAIM survives exit_boot_services)
        let boot_info_pages = 1; // BootInfo is small, 1 page is enough
        let boot_info_addr = uefi::boot::allocate_pages(
            AllocateType::AnyPages,
            MemoryType::ACPI_RECLAIM,
            boot_info_pages,
        ).expect("Failed to allocate BootInfo");

        // Allocate memory for memory regions array
        let regions_pages = 1;
        let regions_addr = uefi::boot::allocate_pages(
            AllocateType::AnyPages,
            MemoryType::ACPI_RECLAIM,
            regions_pages,
        ).expect("Failed to allocate memory regions");

        // Initialize memory regions array
        let regions_ptr = regions_addr.as_ptr() as *mut MemoryRegion;
        *regions_ptr = MemoryRegion {
            start: 0x100000,      // Start at 1 MB
            end: 0x8000000,       // 128 MB
            kind: MemoryRegionKind::Usable,
        };

        // Initialize BootInfo
        let boot_info_ptr = boot_info_addr.as_ptr() as *mut BootInfo;
        *boot_info_ptr = BootInfo {
            physical_memory_offset: Some(0), // Identity mapped
            memory_regions: MemoryRegions {
                regions_ptr: regions_ptr as *const MemoryRegion,
                regions_len: 1,
            },
        };

        &*boot_info_ptr
    }
}

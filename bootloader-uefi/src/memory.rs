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
    pub frame_allocator_addr: u64,
    pub frame_base_addr: u64,
    pub kernel_addr: KernelAddresses,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct KernelAddresses {
    pub virt_base: u64,
    pub phys_base: u64,
    pub size: u64,
    pub stack_virt: u64,
    pub stack_phys: u64,
    pub stack_size: u64,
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

    log::info!("  Loading {:?} section: {} bytes ({} pages), vaddr={:#x}", section_type, size, pages, section.virtual_addr);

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

    // CRITICAL: base_addr must point to where the data actually starts (with page offset)
    // Not the page-aligned allocation base! This ensures page table mappings are correct.
    let actual_data_addr = base_addr + page_offset as u64;

    Ok(LoadedSection {
        section_type,
        base_addr: actual_data_addr,  // Actual data location (not page-aligned base!)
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
///
/// # Parameters
/// - `sections`: Loaded kernel sections to mark as allocated
/// - `page_tables_start`: Start address of page table allocations
/// - `page_tables_size`: Total size of page table allocations
/// - `stack_start`: Start address of kernel stack
/// - `stack_size`: Size of kernel stack
pub fn create_boot_info(
    sections: &[LoadedSection],
    page_tables_start: u64,
    page_tables_size: u64,
    stack_start: u64,
    stack_size: u64,
) -> &'static BootInfo {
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
        let region_start = 0x100000u64;   // Start at 1 MB
        let region_end = 0x8000000u64;     // 128 MB
        *regions_ptr = MemoryRegion {
            start: region_start,
            end: region_end,
            kind: MemoryRegionKind::Usable,
        };

        // Capability Transfer: Pre-initialize PageFrameAllocator for kernel
        // This avoids 8KB stack allocation in kernel, enabling formal verification
        use catalyst_verified::PageFrameAllocator;

        // Calculate number of frames in usable region
        let region_size = (region_end - region_start) as usize;
        let num_frames = region_size / PAGE_SIZE;

        // Allocate 2 pages (8KB) for PageFrameAllocator struct
        let allocator_pages = 2;
        let allocator_addr = uefi::boot::allocate_pages(
            AllocateType::AnyPages,
            MemoryType::ACPI_RECLAIM,
            allocator_pages,
        ).expect("Failed to allocate PageFrameAllocator");

        // Initialize allocator in-place (zero-copy capability creation)
        let allocator_ptr = allocator_addr.as_ptr() as *mut PageFrameAllocator;
        core::ptr::write(allocator_ptr, PageFrameAllocator::new(num_frames));

        // Mark bootloader allocations as used to prevent kernel from reusing them
        // This is CRITICAL - otherwise kernel will corrupt page tables/stack/etc.
        let allocator = &mut *allocator_ptr;

        // Helper to mark a physical address range as allocated
        let mark_used = |allocator: &mut PageFrameAllocator, start_addr: u64, size_bytes: u64| {
            use catalyst_verified::{PhysAddr, PageFrame};
            let start_frame = PhysAddr::new((start_addr - region_start) as usize).to_page_frame();
            let num_frames_to_mark = ((size_bytes + PAGE_SIZE as u64 - 1) / PAGE_SIZE as u64) as usize;
            for i in 0..num_frames_to_mark {
                let frame = PageFrame::new(start_frame.as_usize() + i);
                allocator.mark_used(frame);
            }
        };

        log::info!("  Created PageFrameAllocator: {} frames ({} MB)", num_frames, region_size / 1048576);
        log::info!("  Allocator at: {:#x}", allocator_ptr as u64);
        log::info!("  Marking bootloader allocations as used...");

        // Mark bootinfo itself
        mark_used(allocator, boot_info_addr.as_ptr() as u64, (boot_info_pages * PAGE_SIZE as usize) as u64);
        mark_used(allocator, regions_addr.as_ptr() as u64, (regions_pages * PAGE_SIZE as usize) as u64);
        mark_used(allocator, allocator_addr.as_ptr() as u64, (allocator_pages * PAGE_SIZE as usize) as u64);

        // Mark kernel sections
        for section in sections {
            mark_used(allocator, section.base_addr, section.size as u64);
        }

        // Mark page tables
        mark_used(allocator, page_tables_start, page_tables_size);

        // Mark kernel stack
        mark_used(allocator, stack_start, stack_size);

        log::info!("  Marked {} frames as used", allocator.allocated_count());

        // Calculate kernel address bounds from sections
        let (virt_min, virt_max, phys_min, phys_max) = sections.iter().fold(
            (u64::MAX, 0u64, u64::MAX, 0u64),
            |(v_min, v_max, p_min, p_max), section| {
                let v_end = section.virtual_addr + section.size as u64;
                let p_end = section.base_addr + section.size as u64;
                (
                    v_min.min(section.virtual_addr),
                    v_max.max(v_end),
                    p_min.min(section.base_addr),
                    p_max.max(p_end),
                )
            }
        );

        let kernel_virt_base = virt_min;
        let kernel_phys_base = phys_min;
        let kernel_size = phys_max - phys_min;

        log::info!("  Kernel: virt {:#x}-{:#x}, phys {:#x}-{:#x}",
                   virt_min, virt_max, phys_min, phys_max);

        // Initialize BootInfo
        let boot_info_ptr = boot_info_addr.as_ptr() as *mut BootInfo;
        *boot_info_ptr = BootInfo {
            physical_memory_offset: Some(0), // Identity mapped
            memory_regions: MemoryRegions {
                regions_ptr: regions_ptr as *const MemoryRegion,
                regions_len: 1,
            },
            frame_allocator_addr: allocator_ptr as u64,
            frame_base_addr: region_start,
            kernel_addr: KernelAddresses {
                virt_base: kernel_virt_base,
                phys_base: kernel_phys_base,
                size: kernel_size,
                stack_virt: stack_start,
                stack_phys: stack_start, // Identity mapped
                stack_size,
            },
        };

        &*boot_info_ptr
    }
}

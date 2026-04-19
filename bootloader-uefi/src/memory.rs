//! Memory allocation for kernel sections

use alloc::vec::Vec;
use uefi::mem::memory_map::{MemoryMap as UefiMemoryMap, MemoryType};
use uefi::boot::AllocateType;
use polymer_format::{SectionTableEntry, SectionType};

// Use consolidated BootInfo from interfaces crate
pub use interfaces::boot_info::{BootInfo, KernelAddresses, MemoryRegion, MemoryRegionKind};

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
) -> &'static mut BootInfo {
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

        // Allocate memory for memory regions array (enough for many regions)
        let max_regions = PAGE_SIZE / core::mem::size_of::<MemoryRegion>();
        let regions_pages = 1;
        let regions_addr = uefi::boot::allocate_pages(
            AllocateType::AnyPages,
            MemoryType::ACPI_RECLAIM,
            regions_pages,
        ).expect("Failed to allocate memory regions");

        // Query real UEFI memory map and translate to kernel MemoryRegion format
        let regions_ptr = regions_addr.as_ptr() as *mut MemoryRegion;
        let mut region_count: usize = 0;

        // Get UEFI memory map (must re-query after all allocations)
        let mut map_buf = [0u8; 8192];
        let memory_map = uefi::boot::memory_map(MemoryType::ACPI_RECLAIM)
            .expect("Failed to get UEFI memory map");

        for descriptor in memory_map.entries() {
            if region_count >= max_regions {
                break;
            }

            let start = descriptor.phys_start;
            let size = descriptor.page_count * 4096;
            let end = start + size;

            // Translate UEFI memory types to kernel MemoryRegionKind
            let kind = match descriptor.ty {
                MemoryType::CONVENTIONAL => MemoryRegionKind::Usable,
                MemoryType::BOOT_SERVICES_CODE | MemoryType::BOOT_SERVICES_DATA => {
                    MemoryRegionKind::Usable // Reclaimable after ExitBootServices
                }
                MemoryType::LOADER_CODE | MemoryType::LOADER_DATA => {
                    MemoryRegionKind::Bootloader
                }
                MemoryType::ACPI_RECLAIM => MemoryRegionKind::AcpiTables,
                MemoryType::ACPI_NON_VOLATILE => MemoryRegionKind::AcpiTables,
                MemoryType::RUNTIME_SERVICES_CODE | MemoryType::RUNTIME_SERVICES_DATA => {
                    MemoryRegionKind::UefiRuntime
                }
                _ => MemoryRegionKind::Unusable,
            };

            // Skip tiny regions below 1MB (legacy PC artifacts)
            if end <= 0x100000 && kind == MemoryRegionKind::Usable {
                continue;
            }

            *regions_ptr.add(region_count) = MemoryRegion { start, end, kind };
            region_count += 1;
        }

        // Fall back to a safe default if memory map query produced nothing usable
        if region_count == 0 {
            let region_start = 0x100000u64;
            let region_end = 0x8000000u64;
            *regions_ptr = MemoryRegion {
                start: region_start,
                end: region_end,
                kind: MemoryRegionKind::Usable,
            };
            region_count = 1;
        }

        log::info!("  Memory map: {} regions from UEFI", region_count);

        // Capability Transfer: Pre-initialize PageFrameAllocator for kernel
        // This avoids 8KB stack allocation in kernel, enabling formal verification
        use catalyst_verified::PageFrameAllocator;

        // Find the largest usable region for the frame allocator
        let mut region_start = 0x100000u64;
        let mut region_end = 0x8000000u64;
        for i in 0..region_count {
            let r = &*regions_ptr.add(i);
            if r.kind == MemoryRegionKind::Usable && (r.end - r.start) > (region_end - region_start) {
                region_start = r.start;
                region_end = r.end;
            }
        }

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

        // Create a default BootInfo with zeroed program array
        let mut boot_info = BootInfo::new();

        // Set memory management fields
        boot_info.physical_memory_offset = Some(0); // Identity mapped
        boot_info.memory_regions = interfaces::boot_info::MemoryRegions::from_raw(regions_ptr as *const MemoryRegion, region_count);
        boot_info.frame_allocator_addr = allocator_ptr as u64;
        boot_info.frame_base_addr = region_start;
        boot_info.kernel_addr = KernelAddresses {
            virt_base: kernel_virt_base,
            phys_base: kernel_phys_base,
            size: kernel_size,
            stack_virt: stack_start,
            stack_phys: stack_start, // Identity mapped
            stack_size,
        };

        // Write to allocated memory
        *boot_info_ptr = boot_info;

        &mut *boot_info_ptr
    }
}

/// Load and allocate a user program binary
///
/// Allocates memory for the program and copies it into ACPI_RECLAIM memory
/// (which survives exit_boot_services).
///
/// # Arguments
/// * `program_data` - Binary data of the .poly program
///
/// # Returns
/// * `Ok((phys_addr, size))` - Physical address and size of loaded program
/// * `Err` - Allocation failure
pub fn load_user_program_binary(program_data: &[u8]) -> Result<(u64, u64), &'static str> {
    use uefi::boot::AllocateType;
    use uefi::mem::memory_map::MemoryType;

    let program_size = program_data.len();
    let pages_needed = (program_size + PAGE_SIZE - 1) / PAGE_SIZE;

    unsafe {
        // Allocate memory in ACPI_RECLAIM (survives exit_boot_services)
        let program_addr = uefi::boot::allocate_pages(
            AllocateType::AnyPages,
            MemoryType::ACPI_RECLAIM,
            pages_needed,
        )
        .map_err(|_| "Failed to allocate memory for user program")?;

        let phys_addr = program_addr.as_ptr() as u64;

        // Copy program data to allocated memory
        core::ptr::copy_nonoverlapping(
            program_data.as_ptr(),
            program_addr.as_ptr(),
            program_size,
        );

        log::info!("  Loaded program at: {:#x} ({} bytes, {} pages)",
                   phys_addr, program_size, pages_needed);

        Ok((phys_addr, program_size as u64))
    }
}

/// Add a loaded program to BootInfo
///
/// # Arguments
/// * `boot_info` - Mutable reference to BootInfo
/// * `program_data` - Physical address of loaded program binary
/// * `program_size` - Size of program in bytes
/// * `pid` - Process ID to assign (1-15)
///
/// # Returns
/// * `Ok(())` if added successfully
/// * `Err` if program array is full
pub fn add_program_to_boot_info(
    boot_info: &mut BootInfo,
    program_phys_addr: u64,
    program_size: u64,
    pid: u64,
) -> Result<(), &'static str> {
    if boot_info.add_program(program_phys_addr, program_size, pid) {
        Ok(())
    } else {
        Err("BootInfo program array full (MAX_BOOT_PROGRAMS exceeded)")
    }
}

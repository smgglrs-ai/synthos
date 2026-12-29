//! Memory allocation for kernel sections

use alloc::vec::Vec;
use polymer_format::{SectionTableEntry, SectionType};
use uefi::boot::AllocateType;
use uefi::mem::memory_map::{MemoryMap as _, MemoryType};

pub use interfaces::boot_info::{BootInfo, KernelAddresses, MemoryRegion, MemoryRegionKind};

pub const PAGE_SIZE: usize = 4096;

#[derive(Debug)]
pub struct LoadedSection {
    pub section_type: SectionType,
    pub base_addr: u64,
    pub virtual_addr: u64,
    pub size: usize,
    pub pages: usize,
}

pub fn load_sections(
    sections: &[SectionTableEntry],
    binary_data: &[u8],
) -> Result<Vec<LoadedSection>, &'static str> {
    let mut loaded = Vec::new();

    for section in sections {
        let section_type =
            SectionType::from_u32(section.section_type).ok_or("Unknown section type")?;

        match section_type {
            SectionType::Code | SectionType::RoData | SectionType::Data | SectionType::Bss => {
                let loaded_section = load_section(section, section_type, binary_data)?;
                loaded.push(loaded_section);
            }
            _ => {
                log::info!("  Skipping metadata section: {:?}", section_type);
            }
        }
    }

    Ok(loaded)
}

fn load_section(
    section: &SectionTableEntry,
    section_type: SectionType,
    binary_data: &[u8],
) -> Result<LoadedSection, &'static str> {
    let size = section.section_size as usize;
    let page_offset = (section.virtual_addr & 0xFFF) as usize;
    let total_span = page_offset + size;
    let pages = total_span.div_ceil(PAGE_SIZE);

    log::info!(
        "  Loading {:?} section: {} bytes ({} pages), vaddr={:#x}",
        section_type,
        size,
        pages,
        section.virtual_addr
    );

    let base_ptr =
        uefi::boot::allocate_pages(AllocateType::AnyPages, MemoryType::LOADER_DATA, pages)
            .map_err(|_| "Failed to allocate memory pages")?;

    let base_addr = base_ptr.as_ptr() as u64;
    let page_offset = (section.virtual_addr & 0xFFF) as usize;

    log::info!(
        "    Allocated at: {:#x} (will copy data at offset +{:#x})",
        base_addr,
        page_offset
    );

    if section_type != SectionType::Bss {
        let section_data = get_section_data(section, binary_data)?;
        unsafe {
            core::ptr::write_bytes(base_ptr.as_ptr(), 0, pages * PAGE_SIZE);
            let dest = base_ptr.as_ptr().add(page_offset);
            core::ptr::copy_nonoverlapping(section_data.as_ptr(), dest, section_data.len());
        }
    } else {
        unsafe {
            core::ptr::write_bytes(base_ptr.as_ptr(), 0, pages * PAGE_SIZE);
        }
    }

    log::info!("    ✓ Section loaded");

    let actual_data_addr = base_addr + page_offset as u64;

    Ok(LoadedSection {
        section_type,
        base_addr: actual_data_addr,
        virtual_addr: section.virtual_addr,
        size,
        pages,
    })
}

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

/// Create BootInfo structure for kernel.
/// Returns the physical address of the BootInfo struct.
///
/// IMPORTANT: #[inline(never)] prevents LTO from inlining this into efi_main,
/// which caused stack corruption with the uefi crate's internal allocator.
#[allow(dead_code)]
#[inline(never)]
pub fn create_boot_info(
    sections: &[LoadedSection],
    _page_tables_start: u64,
    _page_tables_size: u64,
    stack_start: u64,
    stack_size: u64,
) -> u64 {
    use crate::serial;

    let boot_info_addr =
        uefi::boot::allocate_pages(AllocateType::AnyPages, MemoryType::ACPI_RECLAIM, 1)
            .expect("alloc BootInfo");

    let regions_addr =
        uefi::boot::allocate_pages(AllocateType::AnyPages, MemoryType::ACPI_RECLAIM, 1)
            .expect("alloc regions");

    let bi_ptr = boot_info_addr.as_ptr() as u64;

    serial::write_str("  BootInfo page: ");
    serial::write_hex(bi_ptr);
    serial::write_str("\n");

    // Query UEFI memory map
    let regions_ptr = regions_addr.as_ptr() as *mut MemoryRegion;
    let max_regions = PAGE_SIZE / core::mem::size_of::<MemoryRegion>();
    let mut region_count: usize = 0;

    let memory_map = uefi::boot::memory_map(MemoryType::ACPI_RECLAIM).expect("get memory map");

    for descriptor in memory_map.entries() {
        if region_count >= max_regions {
            break;
        }

        let start = descriptor.phys_start;
        let end = start + descriptor.page_count * 4096;

        let kind = match descriptor.ty {
            MemoryType::CONVENTIONAL
            | MemoryType::BOOT_SERVICES_CODE
            | MemoryType::BOOT_SERVICES_DATA => MemoryRegionKind::Usable,
            MemoryType::LOADER_CODE | MemoryType::LOADER_DATA => MemoryRegionKind::Bootloader,
            MemoryType::ACPI_RECLAIM | MemoryType::ACPI_NON_VOLATILE => {
                MemoryRegionKind::AcpiTables
            }
            MemoryType::RUNTIME_SERVICES_CODE | MemoryType::RUNTIME_SERVICES_DATA => {
                MemoryRegionKind::UefiRuntime
            }
            _ => MemoryRegionKind::Unusable,
        };

        if end <= 0x100000 && kind == MemoryRegionKind::Usable {
            continue;
        }

        unsafe {
            *regions_ptr.add(region_count) = MemoryRegion { start, end, kind };
        }
        region_count += 1;
    }

    // Ensure at least one usable region
    if region_count == 0 {
        unsafe {
            *regions_ptr = MemoryRegion {
                start: 0x100000,
                end: 0x8000000,
                kind: MemoryRegionKind::Usable,
            };
        }
        region_count = 1;
    }

    serial::write_str("  Regions: ");
    serial::write_u64(region_count as u64);
    serial::write_str("\n");

    // Find largest usable region
    let mut region_start = 0x100000u64;
    let mut region_end = 0x8000000u64;
    for i in 0..region_count {
        let r = unsafe { &*regions_ptr.add(i) };
        if r.kind == MemoryRegionKind::Usable && (r.end - r.start) > (region_end - region_start) {
            region_start = r.start;
            region_end = r.end;
        }
    }

    let num_frames = ((region_end - region_start) as usize) / PAGE_SIZE;

    // Allocate dynamic frame allocator
    let bitmap_words = (num_frames + 63) / 64;
    let bitmap_bytes = bitmap_words * 8;
    let struct_pages = 1usize;
    let bitmap_pages = (bitmap_bytes + 4095) / 4096;
    let total_pages = struct_pages + bitmap_pages;
    let allocator_addr = uefi::boot::allocate_pages(
        AllocateType::AnyPages,
        MemoryType::ACPI_RECLAIM,
        total_pages,
    )
    .expect("alloc frame allocator");

    let allocator_ptr =
        allocator_addr.as_ptr() as *mut catalyst_verified::DynamicPageFrameAllocator;
    let bitmap_ptr = (allocator_addr.as_ptr() as usize + struct_pages * 4096) as *mut u64;
    unsafe {
        core::ptr::write_bytes(allocator_ptr, 0, 1);
        core::ptr::write_bytes(bitmap_ptr, 0, bitmap_words);
        (*allocator_ptr).init(bitmap_ptr, bitmap_words, num_frames);
    }

    serial::write_str("  Frames: ");
    serial::write_u64(num_frames as u64);
    serial::write_str("\n");

    // Compute kernel address bounds
    let (virt_min, phys_min, phys_max) =
        sections
            .iter()
            .fold((u64::MAX, u64::MAX, 0u64), |(v_min, p_min, p_max), s| {
                (
                    v_min.min(s.virtual_addr),
                    p_min.min(s.base_addr),
                    p_max.max(s.base_addr + s.size as u64),
                )
            });

    // Write BootInfo directly to allocated memory
    unsafe {
        let bi = boot_info_addr.as_ptr() as *mut BootInfo;
        core::ptr::write_bytes(bi, 0, 1);
        (*bi).physical_memory_offset = Some(0);
        (*bi).memory_regions = interfaces::boot_info::MemoryRegions::from_raw(
            regions_ptr as *const MemoryRegion,
            region_count,
        );
        (*bi).frame_allocator_addr = allocator_ptr as u64;
        (*bi).frame_base_addr = region_start;
        (*bi).kernel_addr = KernelAddresses {
            virt_base: virt_min,
            phys_base: phys_min,
            size: phys_max - phys_min,
            stack_virt: stack_start,
            stack_phys: stack_start,
            stack_size,
        };
    }

    serial::write_str("  Done\n");

    // Store result in a global to bypass the return path entirely
    BOOT_INFO_RESULT.store(bi_ptr, core::sync::atomic::Ordering::SeqCst);

    serial::write_str("  Stored result\n");
    bi_ptr
}

#[allow(dead_code)]
pub static BOOT_INFO_RESULT: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

pub fn load_user_program_binary(program_data: &[u8]) -> Result<(u64, u64), &'static str> {
    let program_size = program_data.len();
    let pages_needed = program_size.div_ceil(PAGE_SIZE);

    let program_addr = uefi::boot::allocate_pages(
        AllocateType::AnyPages,
        MemoryType::ACPI_RECLAIM,
        pages_needed,
    )
    .map_err(|_| "Failed to allocate memory for user program")?;

    let phys_addr = program_addr.as_ptr() as u64;
    unsafe {
        core::ptr::copy_nonoverlapping(program_data.as_ptr(), program_addr.as_ptr(), program_size);
    }

    Ok((phys_addr, program_size as u64))
}

pub fn add_program_to_boot_info(
    boot_info: &mut BootInfo,
    program_phys_addr: u64,
    program_size: u64,
    pid: u64,
    name: [u8; 16],
) -> Result<(), &'static str> {
    if boot_info.add_program(program_phys_addr, program_size, pid, name) {
        Ok(())
    } else {
        Err("BootInfo program array full")
    }
}

//! Polymer Binary Loader
//!
//! Loads .poly format executables into memory and creates processes.

use polymer_format::{Architecture, PolymerHeader, ResourceLimits, SectionTableEntry, SectionType, POLYMER_MAGIC, HEADER_SIZE, SECTION_ENTRY_SIZE};
use crate::memory;
use crate::paging::{self, PagingError};
use catalyst_verified::{PhysAddr, VirtAddr, ProcessId, PAGE_SIZE, Permissions, MemoryCapability, MemoryRegion};
use x86_64::structures::paging::{FrameAllocator, Mapper, Page, PageTableFlags, PhysFrame, Size4KiB};

/// Loader errors
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoadError {
    /// Binary data too small
    TooSmall,
    /// Invalid magic number
    InvalidMagic,
    /// Unsupported version
    UnsupportedVersion,
    /// Wrong architecture
    WrongArchitecture,
    /// Section table parse error
    InvalidSectionTable,
    /// Required section missing
    MissingRequiredSection,
    /// Memory allocation failed
    OutOfMemory,
    /// Page mapping failed
    MappingFailed,
    /// Signature verification failed
    SignatureInvalid,
    /// Invalid section alignment
    InvalidAlignment,
}

/// Parsed Polymer binary ready to load
pub struct ParsedBinary<'a> {
    header: PolymerHeader,
    binary_data: &'a [u8],
    sections: &'a [u8],  // Section table bytes
    resources: Option<ResourceLimits>,
}

impl<'a> ParsedBinary<'a> {
    /// Parse a Polymer binary from raw bytes
    pub fn parse(data: &'a [u8]) -> Result<Self, LoadError> {
        // Minimum size check
        if data.len() < HEADER_SIZE {
            return Err(LoadError::TooSmall);
        }

        // Parse header
        let header = parse_header(data)?;

        // Validate magic
        if header.magic != POLYMER_MAGIC {
            return Err(LoadError::InvalidMagic);
        }

        // Check version (only support 0.x for now)
        if header.version_major != 0 {
            return Err(LoadError::UnsupportedVersion);
        }

        // Check architecture (only x86-64 supported for now)
        let arch = Architecture::from_u16(header.arch_target)
            .ok_or(LoadError::WrongArchitecture)?;
        if arch != Architecture::X86_64 && arch != Architecture::Agnostic {
            return Err(LoadError::WrongArchitecture);
        }

        // Locate section table
        let section_table_offset = header.section_table_offset as usize;
        let section_table_size = header.section_count as usize * SECTION_ENTRY_SIZE;

        if section_table_offset + section_table_size > data.len() {
            return Err(LoadError::InvalidSectionTable);
        }

        let sections = &data[section_table_offset..section_table_offset + section_table_size];

        // Parse resource limits if present
        let resources = find_and_parse_resources(&header, data, sections)?;

        Ok(ParsedBinary {
            header,
            binary_data: data,
            sections,
            resources,
        })
    }

    /// Get section count
    pub fn section_count(&self) -> usize {
        self.header.section_count as usize
    }

    /// Get section at index
    pub fn section(&self, index: usize) -> Option<SectionTableEntry> {
        if index >= self.section_count() {
            return None;
        }

        let offset = index * SECTION_ENTRY_SIZE;
        parse_section_entry(&self.sections[offset..offset + SECTION_ENTRY_SIZE])
    }

    /// Get section data
    pub fn section_data(&self, entry: &SectionTableEntry) -> Option<&'a [u8]> {
        let start = entry.section_offset as usize;
        let end = start + entry.section_size as usize;

        if end > self.binary_data.len() {
            return None;
        }

        Some(&self.binary_data[start..end])
    }

    /// Get entry point
    pub fn entry_point(&self) -> (u16, u64) {
        (self.header.entry_point_section, self.header.entry_point_offset)
    }

    /// Get resource limits
    pub fn resources(&self) -> ResourceLimits {
        self.resources.unwrap_or(ResourceLimits {
            stack_size: 1024 * 1024,       // 1 MB default
            heap_max: 16 * 1024 * 1024,    // 16 MB default
            execution_quantum: 10_000,      // 10ms default
            memory_limit: 64 * 1024 * 1024, // 64 MB default
            ipc_queue_depth: 16,
            open_capabilities_max: 64,
        })
    }
}

/// Load a Polymer binary and create a process
pub fn load_binary(data: &[u8], process_id: ProcessId) -> Result<VirtAddr, LoadError> {
    crate::serial_println!("Loading Polymer binary for process {:?}...", process_id);

    // Parse binary
    let binary = ParsedBinary::parse(data)?;

    crate::serial_println!("  Header parsed: {} sections", binary.section_count());
    crate::serial_println!("  Architecture: {:?}", Architecture::from_u16(binary.header.arch_target));
    crate::serial_println!("  Entry point: section {}, offset {:#x}",
                          binary.header.entry_point_section,
                          binary.header.entry_point_offset);

    // Load sections into memory
    let mut entry_virt_addr = None;

    for i in 0..binary.section_count() {
        let section = binary.section(i).ok_or(LoadError::InvalidSectionTable)?;
        let section_type = SectionType::from_u32(section.section_type)
            .ok_or(LoadError::InvalidSectionTable)?;

        match section_type {
            SectionType::Code => {
                crate::serial_println!("  Loading code section: {} bytes", section.section_size);
                let virt_addr = load_code_section(&binary, &section, process_id)?;

                // Calculate entry point
                if binary.header.entry_point_section == i as u16 {
                    entry_virt_addr = Some(VirtAddr::new(
                        virt_addr.as_usize() + binary.header.entry_point_offset as usize
                    ));
                }
            }
            SectionType::RoData => {
                crate::serial_println!("  Loading rodata section: {} bytes", section.section_size);
                load_rodata_section(&binary, &section, process_id)?;
            }
            SectionType::Data => {
                crate::serial_println!("  Loading data section: {} bytes", section.section_size);
                load_data_section(&binary, &section, process_id)?;
            }
            SectionType::Bss => {
                crate::serial_println!("  Allocating BSS section: {} bytes", section.section_size);
                // BSS is zero-initialized, handled during mapping
            }
            SectionType::Resource => {
                crate::serial_println!("  Resource section found");
                // Already parsed
            }
            _ => {
                crate::serial_println!("  Skipping section type {:?}", section_type);
            }
        }
    }

    let entry = entry_virt_addr.ok_or(LoadError::MissingRequiredSection)?;

    crate::serial_println!("  Binary loaded successfully");
    crate::serial_println!("  Entry point: {:#x}", entry.as_usize());

    Ok(entry)
}

/// Load code section
fn load_code_section(
    binary: &ParsedBinary,
    section: &SectionTableEntry,
    _process_id: ProcessId,
) -> Result<VirtAddr, LoadError> {
    let data = binary.section_data(section).ok_or(LoadError::InvalidSectionTable)?;

    // Allocate physical frames
    let num_pages = (section.section_size as usize + PAGE_SIZE - 1) / PAGE_SIZE;
    let base_addr = allocate_and_map_section(
        data,
        num_pages,
        PageTableFlags::PRESENT | PageTableFlags::USER_ACCESSIBLE,  // READ + EXECUTE (no WRITABLE)
    )?;

    Ok(VirtAddr::new(base_addr))
}

/// Load read-only data section
fn load_rodata_section(
    binary: &ParsedBinary,
    section: &SectionTableEntry,
    _process_id: ProcessId,
) -> Result<VirtAddr, LoadError> {
    let data = binary.section_data(section).ok_or(LoadError::InvalidSectionTable)?;

    let num_pages = (section.section_size as usize + PAGE_SIZE - 1) / PAGE_SIZE;
    let base_addr = allocate_and_map_section(
        data,
        num_pages,
        PageTableFlags::PRESENT | PageTableFlags::USER_ACCESSIBLE | PageTableFlags::NO_EXECUTE,
    )?;

    Ok(VirtAddr::new(base_addr))
}

/// Load read-write data section
fn load_data_section(
    binary: &ParsedBinary,
    section: &SectionTableEntry,
    _process_id: ProcessId,
) -> Result<VirtAddr, LoadError> {
    let data = binary.section_data(section).ok_or(LoadError::InvalidSectionTable)?;

    let num_pages = (section.section_size as usize + PAGE_SIZE - 1) / PAGE_SIZE;
    let base_addr = allocate_and_map_section(
        data,
        num_pages,
        PageTableFlags::PRESENT | PageTableFlags::WRITABLE | PageTableFlags::USER_ACCESSIBLE | PageTableFlags::NO_EXECUTE,
    )?;

    Ok(VirtAddr::new(base_addr))
}

/// Allocate frames and map section (simplified for now)
fn allocate_and_map_section(
    data: &[u8],
    num_pages: usize,
    flags: PageTableFlags,
) -> Result<usize, LoadError> {
    // For now, use a simple virtual address allocation scheme
    // TODO: Implement proper virtual memory management per-process
    static mut NEXT_VIRT_ADDR: usize = 0x400000;  // Start at 4MB

    unsafe {
        let virt_base = NEXT_VIRT_ADDR;
        NEXT_VIRT_ADDR += num_pages * PAGE_SIZE;

        // Allocate and map each page
        for page_i in 0..num_pages {
            let virt_addr = virt_base + page_i * PAGE_SIZE;
            let page_offset = page_i * PAGE_SIZE;
            let page_data_size = core::cmp::min(PAGE_SIZE, data.len() - page_offset);

            // Allocate physical frame
            let phys_addr = memory::alloc_frame()
                .ok_or(LoadError::OutOfMemory)?;

            // Map page
            let page = Page::<Size4KiB>::containing_address(x86_64::VirtAddr::new(virt_addr as u64));
            let frame = PhysFrame::containing_address(x86_64::PhysAddr::new(phys_addr.as_usize() as u64));

            // Use simplified mapping for now (TODO: use per-process page tables)
            let mut frame_alloc = memory::BootstrapFrameAllocator;
            paging::map_page(page, frame, flags, &mut frame_alloc)
                .map_err(|_| LoadError::MappingFailed)?;

            // Copy data to physical frame (via bootloader identity mapping)
            if page_data_size > 0 {
                // Get physical memory offset from paging module
                let phys_offset = crate::paging::PHYS_MEM_OFFSET;
                let dest = (phys_offset as usize + phys_addr.as_usize()) as *mut u8;
                let src = &data[page_offset..page_offset + page_data_size];
                core::ptr::copy_nonoverlapping(src.as_ptr(), dest, src.len());

                // Zero rest of page if partial
                if page_data_size < PAGE_SIZE {
                    core::ptr::write_bytes(
                        dest.add(page_data_size),
                        0,
                        PAGE_SIZE - page_data_size
                    );
                }
            }
        }

        Ok(virt_base)
    }
}

/// Parse header from binary data
fn parse_header(data: &[u8]) -> Result<PolymerHeader, LoadError> {
    if data.len() < HEADER_SIZE {
        return Err(LoadError::TooSmall);
    }

    Ok(PolymerHeader {
        magic: read_u64_le(data, 0).ok_or(LoadError::TooSmall)?,
        version_major: read_u16_le(data, 8).ok_or(LoadError::TooSmall)?,
        version_minor: read_u16_le(data, 10).ok_or(LoadError::TooSmall)?,
        format_flags: read_u32_le(data, 12).ok_or(LoadError::TooSmall)?,
        arch_target: read_u16_le(data, 16).ok_or(LoadError::TooSmall)?,
        section_count: read_u16_le(data, 18).ok_or(LoadError::TooSmall)?,
        section_table_offset: read_u64_le(data, 20).ok_or(LoadError::TooSmall)?,
        signature_offset: read_u64_le(data, 28).ok_or(LoadError::TooSmall)?,
        entry_point_section: read_u16_le(data, 36).ok_or(LoadError::TooSmall)?,
        entry_point_offset: read_u64_le(data, 38).ok_or(LoadError::TooSmall)?,
        required_capabilities: read_u32_le(data, 46).ok_or(LoadError::TooSmall)?,
        reserved: {
            let mut reserved = [0u8; 14];
            reserved.copy_from_slice(&data[50..64]);
            reserved
        },
    })
}

/// Parse section table entry
fn parse_section_entry(data: &[u8]) -> Option<SectionTableEntry> {
    if data.len() < SECTION_ENTRY_SIZE {
        return None;
    }

    Some(SectionTableEntry {
        section_type: read_u32_le(data, 0)?,
        section_flags: read_u32_le(data, 4)?,
        section_offset: read_u64_le(data, 8)?,
        section_size: read_u64_le(data, 16)?,
        virtual_addr: read_u64_le(data, 24)?,
        section_align: read_u32_le(data, 32)?,
        section_name_offset: read_u32_le(data, 36)?,
    })
}

/// Find and parse resource section
fn find_and_parse_resources(
    header: &PolymerHeader,
    data: &[u8],
    sections: &[u8],
) -> Result<Option<ResourceLimits>, LoadError> {
    for i in 0..header.section_count as usize {
        let offset = i * SECTION_ENTRY_SIZE;
        if let Some(entry) = parse_section_entry(&sections[offset..offset + SECTION_ENTRY_SIZE]) {
            if let Some(SectionType::Resource) = SectionType::from_u32(entry.section_type) {
                let section_start = entry.section_offset as usize;
                let section_end = section_start + entry.section_size as usize;

                if section_end > data.len() {
                    return Err(LoadError::InvalidSectionTable);
                }

                let section_data = &data[section_start..section_end];
                return Ok(ResourceLimits::from_bytes(section_data));
            }
        }
    }

    Ok(None)
}

/// Helper: Parse u16 from little-endian bytes
fn read_u16_le(data: &[u8], offset: usize) -> Option<u16> {
    if offset + 2 > data.len() {
        return None;
    }
    Some(u16::from_le_bytes([data[offset], data[offset + 1]]))
}

/// Helper: Parse u32 from little-endian bytes
fn read_u32_le(data: &[u8], offset: usize) -> Option<u32> {
    if offset + 4 > data.len() {
        return None;
    }
    Some(u32::from_le_bytes(data[offset..offset + 4].try_into().ok()?))
}

/// Helper: Parse u64 from little-endian bytes
fn read_u64_le(data: &[u8], offset: usize) -> Option<u64> {
    if offset + 8 > data.len() {
        return None;
    }
    Some(u64::from_le_bytes(data[offset..offset + 8].try_into().ok()?))
}

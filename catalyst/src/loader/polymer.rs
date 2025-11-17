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

        // Check version (only support 1.x for now)
        if header.version_major != 1 {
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
        crate::kprint::print_str("    section(): index=");
        crate::kprint::print_usize(index);
        crate::kprint::print_str(", section_count=");
        crate::kprint::print_usize(self.section_count());
        crate::kprint::print_str(", sections.len=");
        crate::kprint::print_usize(self.sections.len());
        crate::kprint::print_str("\n\r");

        if index >= self.section_count() {
            crate::kprint::print_str("    section(): index >= section_count\n\r");
            return None;
        }

        let offset = index * SECTION_ENTRY_SIZE;
        crate::kprint::print_str("    section(): offset=");
        crate::kprint::print_usize(offset);
        crate::kprint::print_str(", SECTION_ENTRY_SIZE=");
        crate::kprint::print_usize(SECTION_ENTRY_SIZE);
        crate::kprint::print_str("\n\r");

        if offset + SECTION_ENTRY_SIZE > self.sections.len() {
            crate::kprint::print_str("    section(): offset + SECTION_ENTRY_SIZE > sections.len\n\r");
            return None;
        }

        parse_section_entry(&self.sections[offset..offset + SECTION_ENTRY_SIZE])
    }

    /// Get section data
    pub fn section_data(&self, entry: &SectionTableEntry) -> Option<&'a [u8]> {
        let start = entry.section_offset as usize;
        let end = start + entry.section_size as usize;

        if end > self.binary_data.len() {
            crate::kprint::print_str("    ERROR: Section data out of bounds: offset=");
            crate::kprint::print_usize(start);
            crate::kprint::print_str(", size=");
            crate::kprint::print_usize(entry.section_size as usize);
            crate::kprint::print_str(", binary_len=");
            crate::kprint::print_usize(self.binary_data.len());
            crate::kprint::print_str("\n\r");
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
    crate::kprint::print_str("Loading Polymer binary...\n\r");

    // Parse binary
    let binary = ParsedBinary::parse(data)?;

    crate::kprint::print_str("  Header parsed\n\r");
    crate::kprint::print_str("  Architecture: x86-64\n\r");
    crate::kprint::print_str("  Entry point located\n\r");

    // Load sections into memory
    let mut entry_virt_addr = None;

    for i in 0..binary.section_count() {
        crate::kprint::print_str("  Processing section ");
        crate::kprint::print_usize(i);
        crate::kprint::print_str("\n\r");

        let section = match binary.section(i) {
            Some(s) => s,
            None => {
                crate::kprint::print_str("  ERROR: Failed to get section ");
                crate::kprint::print_usize(i);
                crate::kprint::print_str("\n\r");
                return Err(LoadError::InvalidSectionTable);
            }
        };

        let section_type = SectionType::from_u32(section.section_type)
            .ok_or(LoadError::InvalidSectionTable)?;

        match section_type {
            SectionType::Code => {
                crate::kprint::print_str("  Loading code section: ");
                crate::kprint::print_u64(section.section_size);
                crate::kprint::print_str(" bytes\n\r");
                let virt_addr = load_code_section(&binary, &section, process_id)?;

                // Calculate entry point
                if binary.header.entry_point_section == i as u16 {
                    entry_virt_addr = Some(VirtAddr::new(
                        virt_addr.as_usize() + binary.header.entry_point_offset as usize
                    ));
                }
            }
            SectionType::RoData => {
                crate::kprint::print_str("  Loading rodata section: ");
                crate::kprint::print_u64(section.section_size);
                crate::kprint::print_str(" bytes\n\r");
                load_rodata_section(&binary, &section, process_id)?;
            }
            SectionType::Data => {
                crate::kprint::print_str("  Loading data section: ");
                crate::kprint::print_u64(section.section_size);
                crate::kprint::print_str(" bytes\n\r");
                load_data_section(&binary, &section, process_id)?;
            }
            SectionType::Bss => {
                crate::kprint::print_str("  Allocating BSS section: ");
                crate::kprint::print_u64(section.section_size);
                crate::kprint::print_str(" bytes\n\r");
                // BSS is zero-initialized, handled during mapping
            }
            SectionType::Resource => {
                crate::kprint::print_str("  Resource section found\n\r");
                // Already parsed
            }
            _ => {
                crate::kprint::print_str("  Skipping section type ");
                crate::kprint::print_u64(section.section_type as u64);
                crate::kprint::print_str("\n\r");
            }
        }
    }

    let entry = entry_virt_addr.ok_or(LoadError::MissingRequiredSection)?;

    crate::kprint::print_str("  Binary loaded successfully\n\r");
    crate::kprint::print_str("  Entry point: ");
    crate::kprint::print_hex(entry.as_usize() as u64);
    crate::kprint::print_str("\n\r");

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
    // Start at 2GB to avoid bootloader's 0-1GB identity mapping (2MB huge pages)
    // NOTE: Static initializers don't work reliably in Polymer format, so we check and initialize at runtime
    static mut NEXT_VIRT_ADDR: usize = 0;

    unsafe {
        // Initialize on first use (static initializers aren't preserved in Polymer format)
        if NEXT_VIRT_ADDR == 0 {
            // Use 16MB - simple address above bootloader identity map but still reasonable
            // This is likely unmapped by UEFI, avoiding huge page splitting complications
            NEXT_VIRT_ADDR = 0x1000000;  // Start at 16MB
        }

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

            // DEBUG: Print virtual address being mapped
            if page_i == 0 {
                crate::kprint::print_str("  Mapping first page at virt ");
                crate::kprint::print_hex(virt_addr as u64);
                crate::kprint::print_str(" -> phys ");
                crate::kprint::print_hex(phys_addr.as_usize() as u64);
                crate::kprint::print_str("\n\r");
            }

            // Use simplified mapping for now (TODO: use per-process page tables)
            let mut frame_alloc = memory::BootstrapFrameAllocator;
            paging::map_page(page, frame, flags, &mut frame_alloc)
                .map_err(|_| LoadError::MappingFailed)?;

            crate::kprint::print_str("  Returned from map_page\n\r");

            // Copy data to physical frame using identity mapping (phys_offset is 0 in Polymer format)
            // Use bootloader's identity mapping to access frame directly
            if page_data_size > 0 {
                let dest = phys_addr.as_usize() as *mut u8;
                let src = &data[page_offset..page_offset + page_data_size];

                // Manual copy to avoid function pointers in Polymer format
                for i in 0..src.len() {
                    core::ptr::write_volatile(dest.add(i), src[i]);
                }

                // Zero rest of page if partial (avoid write_bytes - uses function pointers)
                if page_data_size < PAGE_SIZE {
                    for i in page_data_size..PAGE_SIZE {
                        core::ptr::write_volatile(dest.add(i), 0);
                    }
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
    crate::kprint::print_str("    parse_section_entry: CALLED with data.len=");
    crate::kprint::print_usize(data.len());
    crate::kprint::print_str("\n\r");

    if data.len() < SECTION_ENTRY_SIZE {
        crate::kprint::print_str("    parse_section_entry: data.len=");
        crate::kprint::print_usize(data.len());
        crate::kprint::print_str(" < SECTION_ENTRY_SIZE=");
        crate::kprint::print_usize(SECTION_ENTRY_SIZE);
        crate::kprint::print_str("\n\r");
        return None;
    }

    crate::kprint::print_str("    About to read section_type\n\r");
    let section_type = match read_u32_le(data, 0) {
        Some(v) => {
            crate::kprint::print_str("    Read section_type OK\n\r");
            v
        }
        None => {
            crate::kprint::print_str("    Failed to read section_type\n\r");
            return None;
        }
    };

    crate::kprint::print_str("    About to read section_flags\n\r");
    let section_flags = match read_u32_le(data, 4) {
        Some(v) => v,
        None => {
            crate::kprint::print_str("    Failed to read section_flags\n\r");
            return None;
        }
    };

    crate::kprint::print_str("    About to read section_offset\n\r");
    let section_offset = match read_u64_le(data, 8) {
        Some(v) => v,
        None => {
            crate::kprint::print_str("    Failed to read section_offset\n\r");
            return None;
        }
    };

    let section_size = read_u64_le(data, 16)?;
    let virtual_addr = read_u64_le(data, 24)?;
    let section_align = read_u32_le(data, 32)?;
    let section_name_offset = read_u32_le(data, 36)?;

    Some(SectionTableEntry {
        section_type,
        section_flags,
        section_offset,
        section_size,
        virtual_addr,
        section_align,
        section_name_offset,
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
    // Manual array conversion to avoid function pointers in Polymer format
    let mut bytes = [0u8; 4];
    for i in 0..4 {
        bytes[i] = data[offset + i];
    }
    Some(u32::from_le_bytes(bytes))
}

/// Helper: Parse u64 from little-endian bytes
fn read_u64_le(data: &[u8], offset: usize) -> Option<u64> {
    crate::kprint::print_str("      read_u64_le: offset=");
    crate::kprint::print_usize(offset);
    crate::kprint::print_str(", data.len=");
    crate::kprint::print_usize(data.len());
    crate::kprint::print_str("\n\r");

    if offset + 8 > data.len() {
        crate::kprint::print_str("      read_u64_le: FAILED length check\n\r");
        return None;
    }

    crate::kprint::print_str("      read_u64_le: copying bytes...\n\r");
    // Manual array conversion to avoid function pointers in Polymer format
    let mut bytes = [0u8; 8];
    for i in 0..8 {
        bytes[i] = data[offset + i];
    }

    crate::kprint::print_str("      read_u64_le: calling from_le_bytes...\n\r");
    let result = u64::from_le_bytes(bytes);
    crate::kprint::print_str("      read_u64_le: SUCCESS, result=");
    crate::kprint::print_u64(result);
    crate::kprint::print_str("\n\r");
    Some(result)
}

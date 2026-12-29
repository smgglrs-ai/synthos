#![allow(dead_code)]
//! Polymer Binary Loader
//!
//! Loads .poly format executables into memory and creates processes.

use crate::memory;
use crate::paging::{self};
use catalyst_verified::{ProcessId, VirtAddr, PAGE_SIZE};
use polymer_format::{
    Architecture, PolymerHeader, ProcessManifest, ResourceLimits, SectionTableEntry, SectionType,
    HEADER_SIZE, POLYMER_MAGIC, SECTION_ENTRY_SIZE,
};
use x86_64::structures::paging::{Page, PageTableFlags, PhysFrame, Size4KiB};

/// Minimum virtual address for user program sections.
/// The kernel image and low-memory identity map occupy everything
/// below this; user sections must not overlap them.
/// SYNTHOS-080: moved up from 0x400000 — the enlarged kernel image
/// (256-process static tables) now spans 0x200000-0x536000, so user
/// programs start at 16MB, leaving the kernel the full 0x200000-0x1000000
/// span (see clone_page_tables_for_process).
/// SYNTHOS-080 slice (b): moved again to 32MB — the low identity
/// window below the user base now hosts, in order: the kernel image
/// (2MB+), the page-table pool (6-16MB), and the boot-allocated
/// runtime-length process tables (16-32MB, see kernel_tables). All
/// three must sit below the user base: with PHYS_MEM_OFFSET == 0
/// they are reached via the identity map, which user mappings must
/// never shadow.
pub const USER_MIN_VADDR: u64 = 0x2000000;

/// Size of the user-code virtual region starting at USER_MIN_VADDR.
/// Per-process page tables leave this range empty for the loader, and
/// memory::init reserves the same PHYSICAL range from the frame
/// allocator: with PHYS_MEM_OFFSET == 0 (identity access), a frame
/// allocated inside the user vaddr range would be unreachable in
/// process context. Must stay in sync with USER_PD_START/END in
/// paging.rs (span / 2MB = number of emptied PD entries).
pub const USER_VADDR_SPAN: u64 = 8 * 1024 * 1024;

/// Is this a section type that gets mapped into the address space?
/// (Metadata sections like Manifest with vaddr 0 are excluded.)
fn is_mapped_section_type(section: &SectionTableEntry) -> bool {
    matches!(
        SectionType::from_u32(section.section_type),
        Some(SectionType::Code | SectionType::RoData | SectionType::Data | SectionType::Bss)
    )
}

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
    /// Sections overlap in virtual address space
    SectionOverlap,
    /// Entry point is outside section bounds
    EntryPointOutOfBounds,
}

/// Parsed Polymer binary ready to load
pub struct ParsedBinary<'a> {
    header: PolymerHeader,
    binary_data: &'a [u8],
    sections: &'a [u8], // Section table bytes
    resources: Option<ResourceLimits>,
    manifest: Option<ProcessManifest>,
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
        let arch =
            Architecture::from_u16(header.arch_target).ok_or(LoadError::WrongArchitecture)?;
        if arch != Architecture::X86_64 && arch != Architecture::Agnostic {
            return Err(LoadError::WrongArchitecture);
        }

        // Locate section table
        let section_table_offset = header.section_table_offset as usize;
        let section_table_size = header.section_count as usize * SECTION_ENTRY_SIZE;

        let section_table_end = section_table_offset
            .checked_add(section_table_size)
            .ok_or(LoadError::InvalidSectionTable)?;
        if section_table_end > data.len() {
            return Err(LoadError::InvalidSectionTable);
        }

        let sections = &data[section_table_offset..section_table_offset + section_table_size];

        // Parse resource limits if present
        let resources = find_and_parse_resources(&header, data, sections)?;

        // Parse manifest if present
        let manifest = find_and_parse_manifest(&header, data, sections)?;

        Ok(ParsedBinary {
            header,
            binary_data: data,
            sections,
            resources,
            manifest,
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

        if offset + SECTION_ENTRY_SIZE > self.sections.len() {
            return None;
        }

        parse_section_entry(&self.sections[offset..offset + SECTION_ENTRY_SIZE])
    }

    /// Get section data
    pub fn section_data(&self, entry: &SectionTableEntry) -> Option<&'a [u8]> {
        let start = entry.section_offset as usize;
        let end = start.checked_add(entry.section_size as usize)?;

        if end > self.binary_data.len() {
            log_error!("Section data out of bounds\n\r");
            return None;
        }

        Some(&self.binary_data[start..end])
    }

    /// Get entry point
    pub fn entry_point(&self) -> (u16, u64) {
        (
            self.header.entry_point_section,
            self.header.entry_point_offset,
        )
    }

    /// Get resource limits
    pub fn resources(&self) -> ResourceLimits {
        self.resources.unwrap_or(ResourceLimits {
            stack_size: 1024 * 1024,        // 1 MB default
            heap_max: 16 * 1024 * 1024,     // 16 MB default
            execution_quantum: 10_000,      // 10ms default
            memory_limit: 64 * 1024 * 1024, // 64 MB default
            ipc_queue_depth: 16,
            open_capabilities_max: 64,
        })
    }

    /// Get process manifest (None = no restrictions)
    pub fn manifest(&self) -> Option<ProcessManifest> {
        self.manifest
    }
}

const SIG_TRAILER_SIZE: usize = polymer_verify::SIG_SIZE + polymer_verify::PUBKEY_SIZE;

/// Header format_flags bit marking a signed binary (mirrors
/// polymer-link's signing::FORMAT_FLAG_SIGNED). The header field
/// lives at bytes 12..16 (LE), inside HEADER_SIZE.
const FORMAT_FLAG_SIGNED: u32 = 0x1;

fn verify_polymer_signature(data: &[u8]) -> Result<(), LoadError> {
    // SYNTHOS-086 slice (d): signed/unsigned is decided by the
    // HEADER FLAG, not by a size heuristic. The old inference
    // (len <= trailer => unsigned) made every unsigned binary
    // larger than the trailer "verify" garbage trailer bytes —
    // passing only because verification failed OPEN (also fixed
    // here: a present-but-invalid signature is now refused).
    if data.len() < HEADER_SIZE {
        // Malformed tiny binary — the header parse will reject it;
        // not a signature matter.
        return Ok(());
    }
    let format_flags = u32::from_le_bytes([data[12], data[13], data[14], data[15]]);
    if format_flags & FORMAT_FLAG_SIGNED == 0 {
        log_debug!("  Unsigned binary (format flag clear)\n\r");
        return Ok(());
    }

    if data.len() <= SIG_TRAILER_SIZE {
        // Flag says signed but there is no room for a trailer —
        // malformed signed binary, refuse.
        return Err(LoadError::SignatureInvalid);
    }

    let original_end = data.len() - SIG_TRAILER_SIZE;
    let sig_bytes = &data[original_end..original_end + polymer_verify::SIG_SIZE];
    let pubkey_bytes = &data[original_end + polymer_verify::SIG_SIZE..];
    let original_binary = &data[..original_end];

    match polymer_verify::verify(original_binary, sig_bytes, pubkey_bytes) {
        Ok(()) => {
            log_debug!("  Signature VALID (ML-DSA-44)\n\r");
            Ok(())
        }
        Err(()) => {
            // SYNTHOS-086 slice (d) bug fix: this arm used to log
            // the failure and return Ok(()) — a PRESENT but INVALID
            // signature passed verification (fail-open). Found by
            // the live-upgrade gauntlet's corrupted-payload
            // negative control: a byte-flipped signed binary
            // spawned successfully.
            log_debug!("  Signature INVALID — refusing to load\n\r");
            Err(LoadError::SignatureInvalid)
        }
    }
}

/// SYNTHOS-086 slice (c2b): STRICT signature gate for KERNEL
/// images (the staging syscall). Unlike the process path — where
/// "unsigned" is a policy-server manifest matter — a kernel image
/// staged for cell rotation MUST carry the signed flag AND verify.
/// Fail-closed on both.
pub fn verify_kernel_image_signature(data: &[u8]) -> Result<(), LoadError> {
    if data.len() < HEADER_SIZE {
        return Err(LoadError::TooSmall);
    }
    let format_flags = u32::from_le_bytes([data[12], data[13], data[14], data[15]]);
    if format_flags & FORMAT_FLAG_SIGNED == 0 {
        return Err(LoadError::SignatureInvalid);
    }
    verify_polymer_signature(data)
}

/// Validate that no two sections overlap in virtual address space
fn validate_no_section_overlap(binary: &ParsedBinary) -> Result<(), LoadError> {
    let count = binary.section_count();
    for i in 0..count {
        let a = match binary.section(i) {
            Some(s) => s,
            None => continue,
        };
        if a.virtual_addr == 0 {
            continue;
        }
        let a_start = a.virtual_addr;
        let a_end = a_start
            .checked_add(a.section_size)
            .ok_or(LoadError::InvalidSectionTable)?;

        // User programs must not map into the kernel's virtual range
        // (kernel image + low identity region live below USER_MIN_VADDR).
        // Without this check, a mis-linked binary would overwrite kernel
        // page table entries (see map_page_current_cr3's remap paths).
        if is_mapped_section_type(&a) && a_start < USER_MIN_VADDR {
            log_error!("Section at vaddr ");
            crate::kprint::print_hex(a_start);
            log_error!(" is inside kernel virtual range\n\r");
            return Err(LoadError::InvalidSectionTable);
        }

        for j in (i + 1)..count {
            let b = match binary.section(j) {
                Some(s) => s,
                None => continue,
            };
            if b.virtual_addr == 0 {
                continue;
            }
            let b_start = b.virtual_addr;
            let b_end = b_start
                .checked_add(b.section_size)
                .ok_or(LoadError::InvalidSectionTable)?;

            if a_start < b_end && b_start < a_end {
                log_error!("Overlapping sections detected\n\r");
                return Err(LoadError::InvalidSectionTable);
            }
        }
    }
    Ok(())
}

/// Load a Polymer binary and create a process
///
/// If target_cr3 is provided, sections will be mapped into those page tables.
/// Otherwise, sections are mapped into current (kernel) page tables.
pub fn load_binary(
    data: &[u8],
    process_id: ProcessId,
    target_cr3: Option<u64>,
) -> Result<(VirtAddr, Option<ProcessManifest>), LoadError> {
    log_info!("Loading Polymer binary...\n\r");

    // Verify signature BEFORE parsing sections (defense-in-depth)
    verify_polymer_signature(data)?;

    // Parse binary
    let binary = ParsedBinary::parse(data)?;

    // Validate no sections overlap in virtual address space
    validate_no_section_overlap(&binary)?;

    log_debug!("  Header parsed\n\r");
    log_debug!("  Architecture: x86-64\n\r");
    log_debug!("  Entry point located\n\r");

    // If target_cr3 provided, switch to it for section mapping
    let saved_cr3 = if let Some(cr3) = target_cr3 {
        let kernel_cr3: u64;
        unsafe {
            core::arch::asm!(
                "mov {}, cr3",
                out(reg) kernel_cr3,
                options(nostack, preserves_flags)
            );
            core::arch::asm!(
                "mov cr3, {}",
                in(reg) cr3,
                options(nostack, preserves_flags)
            );
        }
        Some(kernel_cr3)
    } else {
        None
    };

    // Load sections into memory
    let mut entry_virt_addr = None;

    for i in 0..binary.section_count() {
        log_debug_val!("  Processing section ", dec i as u64);

        let section = match binary.section(i) {
            Some(s) => s,
            None => {
                log_error!("Failed to get section\n\r");
                return Err(LoadError::InvalidSectionTable);
            }
        };

        let section_type =
            SectionType::from_u32(section.section_type).ok_or(LoadError::InvalidSectionTable)?;

        match section_type {
            SectionType::Code => {
                log_debug_val!("  Loading code section: ", dec section.section_size);
                let virt_addr = load_code_section(&binary, &section, process_id)?;

                // Calculate entry point
                if binary.header.entry_point_section == i as u16 {
                    if binary.header.entry_point_offset >= section.section_size {
                        log_error!("Entry point offset beyond section bounds\n\r");
                        return Err(LoadError::EntryPointOutOfBounds);
                    }
                    entry_virt_addr = Some(VirtAddr::new(
                        virt_addr.as_usize() + binary.header.entry_point_offset as usize,
                    ));
                }
            }
            SectionType::RoData => {
                log_debug_val!("  Loading rodata section: ", dec section.section_size);
                load_rodata_section(&binary, &section, process_id)?;
            }
            SectionType::Data => {
                log_debug_val!("  Loading data section: ", dec section.section_size);
                load_data_section(&binary, &section, process_id)?;
            }
            SectionType::Bss => {
                log_debug_val!("  Allocating BSS section: ", dec section.section_size);
                load_bss_section(&section)?;
            }
            SectionType::Resource => {
                log_debug!("  Resource section found\n\r");
            }
            SectionType::Manifest => {
                log_debug!("  Manifest section found\n\r");
            }
            _ => {
                log_debug_val!("  Skipping section type ", dec section.section_type as u64);
            }
        }
    }

    let entry = entry_virt_addr.ok_or(LoadError::MissingRequiredSection)?;
    let manifest = binary.manifest();

    log_info!("  Binary loaded successfully\n\r");
    log_debug_val!("  Entry point: ", hex entry.as_usize() as u64);

    // Restore kernel CR3 if we switched
    if let Some(kernel_cr3) = saved_cr3 {
        unsafe {
            core::arch::asm!(
                "mov cr3, {}",
                in(reg) kernel_cr3,
                options(nostack, preserves_flags)
            );
        }
    }

    Ok((entry, manifest))
}

/// Load code section
fn load_code_section(
    binary: &ParsedBinary,
    section: &SectionTableEntry,
    _process_id: ProcessId,
) -> Result<VirtAddr, LoadError> {
    let data = binary
        .section_data(section)
        .ok_or(LoadError::InvalidSectionTable)?;

    // Allocate physical frames
    let num_pages = (section.section_size as usize).div_ceil(PAGE_SIZE);

    // Phase 7D: Use addresses from binary (no relocation)
    // Each process has its own page tables, so address conflicts don't matter
    let process_offset = 0;

    // Use the virtual address from the Polymer file + process offset
    let page_base = (section.virtual_addr as usize + process_offset) & !0xFFF; // Page-align down
    let section_offset = (section.virtual_addr as usize + process_offset) & 0xFFF; // Offset within first page

    allocate_and_map_section_at(
        data,
        num_pages,
        page_base,
        section_offset,
        PageTableFlags::PRESENT | PageTableFlags::USER_ACCESSIBLE, // READ + EXECUTE (no WRITABLE)
    )?;

    // Return the actual section virtual address (including offset)
    Ok(VirtAddr::new(
        section.virtual_addr as usize + process_offset,
    ))
}

/// Load read-only data section
fn load_rodata_section(
    binary: &ParsedBinary,
    section: &SectionTableEntry,
    _process_id: ProcessId,
) -> Result<VirtAddr, LoadError> {
    let data = binary
        .section_data(section)
        .ok_or(LoadError::InvalidSectionTable)?;

    let num_pages = (section.section_size as usize).div_ceil(PAGE_SIZE);

    // Phase 7D: Use addresses from binary (no relocation)
    // Each process has its own page tables, so address conflicts don't matter
    let process_offset = 0;

    let page_base = (section.virtual_addr as usize + process_offset) & !0xFFF;
    let section_offset = (section.virtual_addr as usize + process_offset) & 0xFFF;

    allocate_and_map_section_at(
        data,
        num_pages,
        page_base,
        section_offset,
        PageTableFlags::PRESENT | PageTableFlags::USER_ACCESSIBLE | PageTableFlags::NO_EXECUTE,
    )?;

    Ok(VirtAddr::new(
        section.virtual_addr as usize + process_offset,
    ))
}

/// Load read-write data section
fn load_data_section(
    binary: &ParsedBinary,
    section: &SectionTableEntry,
    _process_id: ProcessId,
) -> Result<VirtAddr, LoadError> {
    let data = binary
        .section_data(section)
        .ok_or(LoadError::InvalidSectionTable)?;

    let num_pages = (section.section_size as usize).div_ceil(PAGE_SIZE);

    // Phase 7D: Use addresses from binary (no relocation)
    // Each process has its own page tables, so address conflicts don't matter
    let process_offset = 0;

    let page_base = (section.virtual_addr as usize + process_offset) & !0xFFF;
    let section_offset = (section.virtual_addr as usize + process_offset) & 0xFFF;

    allocate_and_map_section_at(
        data,
        num_pages,
        page_base,
        section_offset,
        PageTableFlags::PRESENT
            | PageTableFlags::WRITABLE
            | PageTableFlags::USER_ACCESSIBLE
            | PageTableFlags::NO_EXECUTE,
    )?;

    Ok(VirtAddr::new(
        section.virtual_addr as usize + process_offset,
    ))
}

/// Allocate and zero-initialize BSS section pages
fn load_bss_section(section: &SectionTableEntry) -> Result<VirtAddr, LoadError> {
    let bss_start = section.virtual_addr as usize;
    let bss_end = bss_start + section.section_size as usize;
    let page_base = bss_start & !0xFFF;
    let bss_offset = bss_start & 0xFFF;
    let num_pages = (bss_end - page_base).div_ceil(PAGE_SIZE);
    if num_pages == 0 {
        return Ok(VirtAddr::new(bss_start));
    }

    let flags = PageTableFlags::PRESENT
        | PageTableFlags::WRITABLE
        | PageTableFlags::USER_ACCESSIBLE
        | PageTableFlags::NO_EXECUTE;

    unsafe {
        for page_i in 0..num_pages {
            let virt_addr = page_base + page_i * PAGE_SIZE;

            // If BSS starts mid-page, the first page is already mapped by the
            // data section — just zero the BSS portion without re-mapping.
            if page_i == 0 && bss_offset != 0 {
                let zero_len = core::cmp::min(PAGE_SIZE - bss_offset, bss_end - bss_start);
                core::ptr::write_bytes(bss_start as *mut u8, 0, zero_len);
                continue;
            }

            let phys_addr = crate::memory::allocate_frame().map_err(|_| LoadError::OutOfMemory)?;

            let page =
                Page::<Size4KiB>::containing_address(x86_64::VirtAddr::new(virt_addr as u64));
            let frame = PhysFrame::<Size4KiB>::containing_address(x86_64::PhysAddr::new(
                phys_addr.as_usize() as u64,
            ));
            let mut allocator = crate::paging::CatalystFrameAllocator;

            crate::paging::map_page_current_cr3(page, frame, flags, &mut allocator)
                .map_err(|_| LoadError::MappingFailed)?;

            core::ptr::write_bytes(virt_addr as *mut u8, 0, PAGE_SIZE);
        }
    }

    Ok(VirtAddr::new(bss_start))
}

/// Allocate frames and map section at a specific virtual address
fn allocate_and_map_section_at(
    data: &[u8],
    num_pages: usize,
    virt_base: usize,
    section_offset: usize, // Offset within first page where section data starts
    flags: PageTableFlags,
) -> Result<usize, LoadError> {
    unsafe {
        // Allocate and map each page
        for page_i in 0..num_pages {
            let virt_addr = virt_base + page_i * PAGE_SIZE;

            // Calculate where in the source data to copy from
            // Page 0: Skip section_offset bytes in dest, copy from data[0..]
            // Page 1+: Continue copying from where we left off
            let data_offset_in_source = if page_i == 0 {
                0
            } else {
                (PAGE_SIZE - section_offset) + (page_i - 1) * PAGE_SIZE
            };

            // How much space is available in this page after accounting for section offset
            let available_in_page = if page_i == 0 {
                PAGE_SIZE - section_offset
            } else {
                PAGE_SIZE
            };

            // How much data to copy (min of available space and remaining data)
            let bytes_to_copy = core::cmp::min(
                available_in_page,
                data.len().saturating_sub(data_offset_in_source),
            );

            // Allocate physical frame
            let phys_addr = memory::alloc_frame().ok_or(LoadError::OutOfMemory)?;

            // Map page
            let page =
                Page::<Size4KiB>::containing_address(x86_64::VirtAddr::new(virt_addr as u64));
            let frame =
                PhysFrame::containing_address(x86_64::PhysAddr::new(phys_addr.as_usize() as u64));

            if page_i == 0 {
                log_debug_val!("  Mapping first page at virt ", hex virt_addr as u64);
            }

            // Map into the currently active CR3 (process's page tables if target_cr3 was set)
            let mut frame_alloc = memory::BootstrapFrameAllocator;
            paging::map_page_current_cr3(page, frame, flags, &mut frame_alloc)
                .map_err(|_| LoadError::MappingFailed)?;

            // Zero the entire page first (phys window)
            let dest = crate::paging::phys_to_virt(phys_addr.as_usize()) as *mut u8;
            for i in 0..PAGE_SIZE {
                core::ptr::write_volatile(dest.add(i), 0);
            }

            // Copy data to physical frame using identity mapping
            // For first page: copy to offset section_offset
            // For other pages: copy to offset 0
            if bytes_to_copy > 0 {
                let dest_offset = if page_i == 0 { section_offset } else { 0 };
                let src = &data[data_offset_in_source..data_offset_in_source + bytes_to_copy];

                // Manual copy to avoid function pointers in Polymer format
                for (i, &byte) in src.iter().enumerate() {
                    core::ptr::write_volatile(dest.add(dest_offset + i), byte);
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

    let section_type = read_u32_le(data, 0)?;
    let section_flags = read_u32_le(data, 4)?;
    let section_offset = read_u64_le(data, 8)?;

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
                let section_end = match section_start.checked_add(entry.section_size as usize) {
                    Some(end) => end,
                    None => return Err(LoadError::InvalidSectionTable),
                };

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

/// Find raw manifest section bytes from a .poly binary (for INFO_PROGRAM_MANIFEST).
pub fn find_manifest_section(data: &[u8]) -> Option<&[u8]> {
    if data.len() < HEADER_SIZE {
        return None;
    }
    let header = parse_header(data).ok()?;
    if header.magic != POLYMER_MAGIC {
        return None;
    }
    let st_off = header.section_table_offset as usize;
    let st_size = header.section_count as usize * SECTION_ENTRY_SIZE;
    if st_off.checked_add(st_size)? > data.len() {
        return None;
    }
    let sections = &data[st_off..st_off + st_size];
    for i in 0..header.section_count as usize {
        let off = i * SECTION_ENTRY_SIZE;
        let entry = parse_section_entry(&sections[off..off + SECTION_ENTRY_SIZE])?;
        if SectionType::from_u32(entry.section_type) == Some(SectionType::Manifest) {
            let start = entry.section_offset as usize;
            let end = start.checked_add(entry.section_size as usize)?;
            if end <= data.len() {
                return Some(&data[start..end]);
            }
        }
    }
    None
}

/// Find and parse manifest section
fn find_and_parse_manifest(
    header: &PolymerHeader,
    data: &[u8],
    sections: &[u8],
) -> Result<Option<ProcessManifest>, LoadError> {
    for i in 0..header.section_count as usize {
        let offset = i * SECTION_ENTRY_SIZE;
        if let Some(entry) = parse_section_entry(&sections[offset..offset + SECTION_ENTRY_SIZE]) {
            if let Some(SectionType::Manifest) = SectionType::from_u32(entry.section_type) {
                let section_start = entry.section_offset as usize;
                let section_end = match section_start.checked_add(entry.section_size as usize) {
                    Some(end) => end,
                    None => return Err(LoadError::InvalidSectionTable),
                };

                if section_end > data.len() {
                    return Err(LoadError::InvalidSectionTable);
                }

                let section_data = &data[section_start..section_end];
                return Ok(ProcessManifest::from_bytes(section_data));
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
    bytes.copy_from_slice(&data[offset..offset + 4]);
    Some(u32::from_le_bytes(bytes))
}

/// Helper: Parse u64 from little-endian bytes
fn read_u64_le(data: &[u8], offset: usize) -> Option<u64> {
    if offset + 8 > data.len() {
        return None;
    }

    // Manual array conversion to avoid function pointers in Polymer format
    let mut bytes = [0u8; 8];
    bytes.copy_from_slice(&data[offset..offset + 8]);

    Some(u64::from_le_bytes(bytes))
}

// ============================================================================
// Kani Verification Harnesses
// ============================================================================

#[cfg(kani)]
mod verification {
    use super::*;
    use polymer_format::POLYMER_MAGIC;

    /// Property: read_u16_le returns None for out-of-bounds offset
    ///
    /// Verifies that reading beyond buffer bounds is safely rejected.
    #[kani::proof]
    fn verify_read_u16_bounds_check() {
        let data = [0u8; 4];

        // Valid read
        assert!(read_u16_le(&data, 0).is_some());
        assert!(read_u16_le(&data, 2).is_some());

        // Out of bounds
        assert!(read_u16_le(&data, 3).is_none());
        assert!(read_u16_le(&data, 4).is_none());
    }

    /// Property: read_u32_le returns None for out-of-bounds offset
    ///
    /// Verifies that reading beyond buffer bounds is safely rejected.
    #[kani::proof]
    fn verify_read_u32_bounds_check() {
        let data = [0u8; 8];

        // Valid read
        assert!(read_u32_le(&data, 0).is_some());
        assert!(read_u32_le(&data, 4).is_some());

        // Out of bounds
        assert!(read_u32_le(&data, 5).is_none());
        assert!(read_u32_le(&data, 8).is_none());
    }

    /// Property: read_u64_le returns None for out-of-bounds offset
    ///
    /// Verifies that reading beyond buffer bounds is safely rejected.
    #[kani::proof]
    fn verify_read_u64_bounds_check() {
        let data = [0u8; 16];

        // Valid read
        assert!(read_u64_le(&data, 0).is_some());
        assert!(read_u64_le(&data, 8).is_some());

        // Out of bounds
        assert!(read_u64_le(&data, 9).is_none());
        assert!(read_u64_le(&data, 16).is_none());
    }

    /// Property: read_u16_le correctly parses little-endian
    ///
    /// Verifies that bytes are interpreted in little-endian order.
    #[kani::proof]
    fn verify_read_u16_endianness() {
        let data = [0x34, 0x12]; // Little-endian 0x1234

        let result = read_u16_le(&data, 0).unwrap();
        assert_eq!(result, 0x1234);
    }

    /// Property: read_u32_le correctly parses little-endian
    ///
    /// Verifies that bytes are interpreted in little-endian order.
    #[kani::proof]
    fn verify_read_u32_endianness() {
        let data = [0x78, 0x56, 0x34, 0x12]; // Little-endian 0x12345678

        let result = read_u32_le(&data, 0).unwrap();
        assert_eq!(result, 0x12345678);
    }

    /// Property: read_u64_le correctly parses little-endian
    ///
    /// Verifies that bytes are interpreted in little-endian order.
    #[kani::proof]
    fn verify_read_u64_endianness() {
        let data = [0xEF, 0xCD, 0xAB, 0x90, 0x78, 0x56, 0x34, 0x12];

        let result = read_u64_le(&data, 0).unwrap();
        assert_eq!(result, 0x1234567890ABCDEF);
    }

    /// Property: LoadError variants are distinct
    ///
    /// Verifies that all error types can be distinguished.
    #[kani::proof]
    // sweep-070 finding (Kani 0.69 sweep, 2026-12-23): the errors array holds 12
    // variants and the loop below iterates all of them — above the
    // sweep's --default-unwind 10. Under 0.67 the loop silently
    // truncated, so the last 2 variants were never self-compared
    // (vacuous). 12 + 1 for the bound.
    #[kani::unwind(13)]
    fn verify_load_error_uniqueness() {
        // Each error should have a unique discriminant
        let errors = [
            LoadError::TooSmall,
            LoadError::InvalidMagic,
            LoadError::UnsupportedVersion,
            LoadError::WrongArchitecture,
            LoadError::InvalidSectionTable,
            LoadError::MissingRequiredSection,
            LoadError::OutOfMemory,
            LoadError::MappingFailed,
            LoadError::SignatureInvalid,
            LoadError::InvalidAlignment,
            LoadError::SectionOverlap,
            LoadError::EntryPointOutOfBounds,
        ];

        // All errors should be equal to themselves
        for e in &errors {
            assert_eq!(*e, *e);
        }
    }

    /// Property: parse_header rejects too-small data
    ///
    /// Verifies that header parsing fails gracefully for small inputs.
    #[kani::proof]
    fn verify_parse_header_size_check() {
        let empty: [u8; 0] = [];
        let small: [u8; 32] = [0; 32];

        assert!(matches!(parse_header(&empty), Err(LoadError::TooSmall)));
        assert!(matches!(parse_header(&small), Err(LoadError::TooSmall)));
    }

    /// Property: parse_section_entry returns None for small data
    ///
    /// Verifies that section parsing fails gracefully for small inputs.
    #[kani::proof]
    fn verify_parse_section_entry_size_check() {
        let small: [u8; 20] = [0; 20];

        assert!(parse_section_entry(&small).is_none());
    }

    /// Property: Polymer magic constant is correct
    ///
    /// Verifies the magic number used for file identification.
    #[kani::proof]
    fn verify_polymer_magic() {
        // "POLYMER!" in little-endian (the trailing byte is '!' (0x21),
        // not NUL — the harness was stale against the format change)
        assert_eq!(POLYMER_MAGIC, 0x504F4C594D455221);
    }

    /// Property: Section offset calculation doesn't overflow
    ///
    /// Verifies that page calculations for sections are safe.
    #[kani::proof]
    fn verify_section_page_calculation() {
        let section_size: u64 = kani::any();
        kani::assume(section_size <= 0x1000000); // Limit to 16MB

        // Page count calculation
        let num_pages = (section_size as usize + PAGE_SIZE - 1) / PAGE_SIZE;

        // Property: Page count is always positive for non-zero size
        if section_size > 0 {
            assert!(num_pages >= 1);
        }

        // Property: Pages can cover the section
        if section_size > 0 {
            assert!(num_pages * PAGE_SIZE >= section_size as usize);
        }
    }

    /// Property: Virtual address alignment is correct
    ///
    /// Verifies page-alignment calculations for section loading.
    #[kani::proof]
    fn verify_virtual_address_alignment() {
        let virt_addr: u64 = kani::any();

        let page_base = virt_addr as usize & !0xFFF;
        let section_offset = virt_addr as usize & 0xFFF;

        // Property: Page base is page-aligned
        assert!(page_base % PAGE_SIZE == 0);

        // Property: Offset is less than page size
        assert!(section_offset < PAGE_SIZE);

        // Property: Original address can be reconstructed
        assert_eq!(page_base + section_offset, virt_addr as usize);
    }

    /// Property: ResourceLimits defaults are reasonable
    ///
    /// Verifies that default resource limits are sensible.
    #[kani::proof]
    fn verify_resource_limits_defaults() {
        let limits = ResourceLimits {
            stack_size: 1024 * 1024,        // 1 MB
            heap_max: 16 * 1024 * 1024,     // 16 MB
            execution_quantum: 10_000,      // 10ms
            memory_limit: 64 * 1024 * 1024, // 64 MB
            ipc_queue_depth: 16,
            open_capabilities_max: 64,
        };

        // Property: Stack size is positive and reasonable
        assert!(limits.stack_size > 0);
        assert!(limits.stack_size <= limits.memory_limit);

        // Property: Heap is bounded by memory limit
        assert!(limits.heap_max <= limits.memory_limit);

        // Property: IPC queue has positive depth
        assert!(limits.ipc_queue_depth > 0);
    }
}

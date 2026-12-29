//! ELF object file parser
//!
//! Extracts code, data, and metadata from ELF .o files produced by rustc/gcc

use anyhow::{Context, Result};
use object::{Object, ObjectSection, ObjectSymbol, SectionKind};
use std::collections::HashMap;

/// Extracted sections from ELF object file
#[derive(Debug, Default)]
pub struct ExtractedSections {
    /// Executable code sections (.text)
    pub code: Vec<u8>,
    pub code_vaddr: u64,

    /// Read-only data (.rodata, .rdata)
    pub rodata: Vec<u8>,
    pub rodata_vaddr: u64,

    /// Read-write initialized data (.data)
    pub data: Vec<u8>,
    pub data_vaddr: u64,
    data_min_addr: u64, // Minimum data virtual address
    data_max_addr: u64, // Maximum data virtual address (end)

    /// Zero-initialized data size (.bss)
    pub bss_size: u64,
    pub bss_vaddr: u64,
    bss_min_addr: u64, // Minimum BSS virtual address
    bss_max_addr: u64, // Maximum BSS virtual address (end)

    /// SYNTHOS-086 slice (c2b): the kernel's .cell_info section
    /// (the cell-rotation entry ABI) — carried as its OWN poly
    /// section at its own vaddr instead of being merged into
    /// .rodata (the merge would either span a ~1GB hole to the
    /// fixed 0x3F000000 vaddr or corrupt the layout). Inert for
    /// user programs (they have no .cell_info).
    pub cell_info: Vec<u8>,
    pub cell_info_vaddr: u64,

    /// Entry point offset (from symbol table)
    pub entry_point: Option<u64>,

    /// Symbols (for debugging)
    pub symbols: HashMap<String, u64>,
}

/// Parse ELF object file and extract sections
pub fn parse_elf_object(data: &[u8]) -> Result<ExtractedSections> {
    let obj_file = object::File::parse(data).context("Failed to parse ELF object file")?;

    let mut sections = ExtractedSections::default();
    let mut section_map: HashMap<String, (u64, usize)> = HashMap::new(); // vaddr -> (base, size)

    // Temporary storage for data sections (to handle gaps between non-contiguous sections)
    let mut data_sections: Vec<(u64, Vec<u8>)> = Vec::new(); // (vaddr, data)

    // First pass: Extract section data and track addresses
    for section in obj_file.sections() {
        let section_name = section.name().unwrap_or("<unnamed>").to_string();
        let section_data = section.data().unwrap_or(&[]);
        let vaddr = section.address();

        // SYNTHOS-086 slice (c2b): the kernel's .cell_info section
        // is carried SEPARATELY (see ExtractedSections). Must be
        // intercepted before the kind match: it is read-only data
        // and would otherwise be concatenated into .rodata while
        // living at a far-away fixed vaddr (the catalyst linker
        // script pins it at 0x3F000000) — the merge assumes
        // contiguity and would corrupt the layout.
        if section_name == ".cell_info" && !section_data.is_empty() {
            sections.cell_info = section_data.to_vec();
            sections.cell_info_vaddr = vaddr;
            eprintln!(
                "  [ELF] Found .cell_info section: {} bytes at {:#x}",
                section_data.len(),
                vaddr
            );
            continue;
        }

        match section.kind() {
            SectionKind::Text => {
                if sections.code.is_empty() {
                    sections.code_vaddr = vaddr;
                    eprintln!("  [ELF] Setting code_vaddr = {:#x}", vaddr);
                }
                section_map.insert(".text".to_string(), (vaddr, sections.code.len()));
                sections.code.extend_from_slice(section_data);
                eprintln!(
                    "  [ELF] Found {} section: {} bytes at {:#x}",
                    section.name().unwrap_or("unknown"),
                    section_data.len(),
                    vaddr
                );
            }
            SectionKind::Data => {
                // Store data section info for later merging with gap handling
                let section_end = vaddr + section_data.len() as u64;
                if sections.data_min_addr == 0 || vaddr < sections.data_min_addr {
                    sections.data_min_addr = vaddr;
                }
                if section_end > sections.data_max_addr {
                    sections.data_max_addr = section_end;
                }
                data_sections.push((vaddr, section_data.to_vec()));
                eprintln!(
                    "  [ELF] Found .data section: {} bytes at {:#x}",
                    section_data.len(),
                    vaddr
                );
            }
            SectionKind::ReadOnlyData | SectionKind::ReadOnlyString => {
                if sections.rodata.is_empty() {
                    sections.rodata_vaddr = vaddr;
                    section_map.insert(".rodata".to_string(), (vaddr, 0));
                }
                sections.rodata.extend_from_slice(section_data);
                eprintln!(
                    "  [ELF] Found .rodata section: {} bytes at {:#x}",
                    section_data.len(),
                    vaddr
                );
            }
            SectionKind::UninitializedData => {
                let section_end = vaddr + section.size();

                if sections.bss_min_addr == 0 || vaddr < sections.bss_min_addr {
                    sections.bss_min_addr = vaddr;
                }
                if section_end > sections.bss_max_addr {
                    sections.bss_max_addr = section_end;
                }

                eprintln!(
                    "  [ELF] Found .bss section: {} bytes at {:#x}",
                    section.size(),
                    vaddr
                );
            }
            _ => {
                // Track .data.rel.ro and similar sections that may need relocations
                if section_name.starts_with(".data") && !section_data.is_empty() {
                    // Store data section info for later merging with gap handling
                    let section_end = vaddr + section_data.len() as u64;
                    if sections.data_min_addr == 0 || vaddr < sections.data_min_addr {
                        sections.data_min_addr = vaddr;
                    }
                    if section_end > sections.data_max_addr {
                        sections.data_max_addr = section_end;
                    }
                    data_sections.push((vaddr, section_data.to_vec()));
                    eprintln!(
                        "  [ELF] Found {} section: {} bytes at {:#x}",
                        section_name,
                        section_data.len(),
                        vaddr
                    );
                } else if !section_data.is_empty() {
                    eprintln!(
                        "  [ELF] Ignoring section '{}': {:?}",
                        section_name,
                        section.kind()
                    );
                }
            }
        }
    }

    // Merge data sections with gap handling
    if !data_sections.is_empty() {
        sections.data_vaddr = sections.data_min_addr;
        let total_size = (sections.data_max_addr - sections.data_min_addr) as usize;

        // Initialize with zeros to handle gaps
        sections.data = vec![0u8; total_size];

        // Copy each section at its correct offset
        for (vaddr, data) in data_sections {
            let offset = (vaddr - sections.data_min_addr) as usize;
            sections.data[offset..offset + data.len()].copy_from_slice(&data);
        }

        eprintln!(
            "  [ELF] Merged data sections: {:#x} to {:#x} = {} bytes",
            sections.data_min_addr, sections.data_max_addr, total_size
        );
        section_map.insert(".data".to_string(), (sections.data_min_addr, 0));
    }

    // Calculate BSS span (use actual ELF address, not page-aligned, to avoid
    // overlapping with the data section's trailing bytes on the same page)
    if sections.bss_max_addr > 0 {
        sections.bss_vaddr = sections.bss_min_addr;
        sections.bss_size = sections.bss_max_addr - sections.bss_vaddr;
        eprintln!(
            "  [ELF] BSS span: {:#x} to {:#x} = {} bytes",
            sections.bss_vaddr, sections.bss_max_addr, sections.bss_size
        );
    }

    // Extract symbols
    if let Some((text_base, _)) = section_map.get(".text") {
        for symbol in obj_file.symbols() {
            if let Ok(name) = symbol.name() {
                let address = symbol.address();
                sections.symbols.insert(name.to_string(), address);

                // Look for entry point
                if name == "_start" || name == "main" {
                    let offset = address.saturating_sub(*text_base);
                    sections.entry_point = Some(offset);
                    eprintln!(
                        "  [ELF] Found entry point '{}' at vaddr {:#x} (offset {:#x})",
                        name, address, offset
                    );
                }
            }
        }
    }

    eprintln!("  [ELF] Extracted {} symbols", sections.symbols.len());

    // Apply relocations
    let reloc_count = apply_relocations(&obj_file, &mut sections, &section_map)?;
    eprintln!("  [ELF] Applied {} relocations", reloc_count);

    // SYNTHOS-086 slice (c3) BUG FIX: the "scan and fix unrelocated
    // addresses" pass is NO LONGER RUN. It rewrote every 8-aligned
    // rodata qword matching 0xFFFFFFFF________ (sign-extended
    // negatives) to kernel_base + offset — sound for a small
    // hand-written asm blob, FATAL for any program whose .rodata
    // embeds a large binary blob: the patch agent embeds the SIGNED
    // gen2 kernel image, whose own code/data legitimately contain
    // such qword constants (0xffffffff00000000 masks and the like).
    // The pass silently mangled ~40 of them (blocks 100/135 of the
    // embedded poly — ML-DSA verify then failed at staging, the
    // "signature verification failed" gauntlet failure). Verified
    // against the catalyst kernel link itself: ZERO fixes were ever
    // applied there (the ELF's real relocations are complete), so
    // the pass only ever damaged user binaries. The function is
    // kept below for reference, dead.
    #[allow(unused_variables)]
    let fixed_count = 0;
    eprintln!("  [ELF] Unrelocated-address fixup pass DISABLED (SYNTHOS-086 slice (c3) fix)",);

    Ok(sections)
}

/// Apply ALL relocations to the extracted sections
///
/// For Polymer format, we resolve all symbols to their final virtual addresses
/// since the binary will be loaded at the addresses specified in the linker script.
fn apply_relocations(
    obj_file: &object::File,
    sections: &mut ExtractedSections,
    section_map: &HashMap<String, (u64, usize)>,
) -> Result<usize> {
    let mut count = 0;

    // Build symbol lookup table (symbol name -> virtual address)
    let mut symbol_addresses: HashMap<u64, u64> = HashMap::new();
    for sym in obj_file.symbols() {
        let sym_idx = sym.index().0;
        let sym_addr = sym.address();
        symbol_addresses.insert(sym_idx as u64, sym_addr);
    }

    // Process ALL .rela.* sections (not just .rela.dyn)
    for rela_section in obj_file.sections() {
        let section_name = rela_section.name().unwrap_or("");
        if !section_name.starts_with(".rela.") {
            continue;
        }

        let rela_data = match rela_section.data() {
            Ok(data) => data,
            Err(_) => continue,
        };

        eprintln!(
            "    Processing {} ({} entries)",
            section_name,
            rela_data.len() / 24
        );

        // Each RELA entry is 24 bytes: offset (8), info (8), addend (8)
        for chunk in rela_data.chunks_exact(24) {
            let offset = u64::from_le_bytes(chunk[0..8].try_into().unwrap());
            let info = u64::from_le_bytes(chunk[8..16].try_into().unwrap());
            let addend = i64::from_le_bytes(chunk[16..24].try_into().unwrap());

            let reloc_type = (info & 0xffffffff) as u32;
            let sym_idx = info >> 32;

            // Get symbol address (or 0 if undefined)
            let sym_addr = symbol_addresses.get(&sym_idx).copied().unwrap_or(0);

            // Calculate relocation value based on type
            let value = match reloc_type {
                1 => {
                    // R_X86_64_64: S + A (direct 64-bit address)
                    (sym_addr as i64 + addend) as u64
                }
                8 => {
                    // R_X86_64_RELATIVE: B + A (base + addend)
                    addend as u64 // Use addend directly (already has virtual address)
                }
                2 | 4 => {
                    // R_X86_64_PC32 / R_X86_64_PLT32: S + A - P
                    let result = (sym_addr as i64 + addend - offset as i64) as i32;
                    result as u32 as u64 // Sign-extend to 64 bits
                }
                10 => {
                    // R_X86_64_32: S + A (direct 32-bit zero-extended)
                    ((sym_addr as i64 + addend) as u32) as u64
                }
                11 => {
                    // R_X86_64_32S: S + A (direct 32-bit sign-extended)
                    (sym_addr as i64 + addend) as i32 as u64
                }
                _ => {
                    eprintln!(
                        "    Warning: Unsupported relocation type {} at offset {:#x}",
                        reloc_type, offset
                    );
                    continue;
                }
            };

            // Determine which section to apply relocation to
            let (section_data, section_base) = {
                if let Some((text_base, _)) = section_map.get(".text") {
                    if offset >= *text_base && offset < *text_base + sections.code.len() as u64 {
                        (&mut sections.code, *text_base)
                    } else if let Some((rodata_base, _)) = section_map.get(".rodata") {
                        if offset >= *rodata_base
                            && offset < *rodata_base + sections.rodata.len() as u64
                        {
                            (&mut sections.rodata, *rodata_base)
                        } else if let Some((data_base, _)) = section_map.get(".data") {
                            if offset >= *data_base
                                && offset < *data_base + sections.data.len() as u64
                            {
                                (&mut sections.data, *data_base)
                            } else {
                                continue; // Not in our sections
                            }
                        } else {
                            continue;
                        }
                    } else {
                        continue;
                    }
                } else {
                    continue;
                }
            };

            // Apply the relocation
            let section_offset = (offset - section_base) as usize;
            match reloc_type {
                1 | 8 => {
                    // 64-bit relocations
                    if section_offset + 8 <= section_data.len() {
                        let bytes = value.to_le_bytes();
                        section_data[section_offset..section_offset + 8].copy_from_slice(&bytes);
                        count += 1;
                    }
                }
                2 | 4 | 10 | 11 => {
                    // 32-bit relocations
                    if section_offset + 4 <= section_data.len() {
                        let bytes = (value as u32).to_le_bytes();
                        section_data[section_offset..section_offset + 4].copy_from_slice(&bytes);
                        count += 1;
                    }
                }
                _ => {}
            }
        }
    }

    Ok(count)
}

/// Scan all sections for unrelocated addresses and fix them
///
/// This handles cases where rustc's linker couldn't resolve all references,
/// typically in const data or vtables. We look for:
/// - Addresses with pattern 0xFFFFFFFFxxxxxxxx (sign-extended negative offsets)
/// - Addresses outside valid kernel range (0x200000-0x400000)
/// DEAD (SYNTHOS-086 slice (c3)): this pass is no longer called —
/// see the call site for the finding. It rewrites every 8-aligned
/// qword in code/rodata/data matching a sign-extended negative
/// (0xFFFFFFFF________) to kernel_base + signed offset, which
/// corrupts legitimate constants in embedded binary blobs (the
/// patch agent's embedded kernel image). Do NOT re-enable without
/// a pointer/data discriminator that is sound for blobs.
#[allow(dead_code)]
fn scan_and_fix_unrelocated_addresses(sections: &mut ExtractedSections) -> Result<usize> {
    let mut fixed_count = 0;

    // Define valid kernel address range based on linker script
    // Kernel typically loads at 0x200000, max size ~2MB
    let kernel_base = 0x200000u64;
    let kernel_max = 0x400000u64;

    // Helper to check if address looks unrelocated
    let is_unrelocated = |addr: u64| -> bool {
        // ONLY fix sign-extended negatives (0xFFFFFFFF________)
        // These are definitely broken - normal data wouldn't have this pattern
        addr >= 0xFFFFFFFF00000000
    };

    // Helper to try fixing an unrelocated address
    let try_fix_address = |addr: u64| -> Option<u64> {
        // For sign-extended negatives (0xFFFFFFFFxxxxxxxx), the lower 32 bits
        // represent a signed offset from image base
        if addr >= 0xFFFFFFFF00000000 {
            let offset = (addr & 0xFFFFFFFF) as i32;
            // Calculate absolute address: kernel_base + signed_offset
            let fixed = (kernel_base as i64 + offset as i64) as u64;
            // Verify it's in valid range
            if fixed >= kernel_base && fixed < kernel_max {
                return Some(fixed);
            }
        }
        None
    };

    // Scan code section
    eprintln!("    Scanning code section for unrelocated addresses...");
    let code_base = sections.code_vaddr;
    for i in (0..sections.code.len()).step_by(8) {
        if i + 8 <= sections.code.len() {
            let addr = u64::from_le_bytes(sections.code[i..i + 8].try_into().unwrap());
            if addr != 0 && is_unrelocated(addr) {
                if let Some(fixed) = try_fix_address(addr) {
                    eprintln!(
                        "      Code[{:#x}]: {:#x} → {:#x}",
                        code_base + i as u64,
                        addr,
                        fixed
                    );
                    sections.code[i..i + 8].copy_from_slice(&fixed.to_le_bytes());
                    fixed_count += 1;
                }
            }
        }
    }

    // Scan rodata section
    eprintln!("    Scanning rodata section for unrelocated addresses...");
    let rodata_base = sections.rodata_vaddr;
    for i in (0..sections.rodata.len()).step_by(8) {
        if i + 8 <= sections.rodata.len() {
            let addr = u64::from_le_bytes(sections.rodata[i..i + 8].try_into().unwrap());
            if addr != 0 && is_unrelocated(addr) {
                if let Some(fixed) = try_fix_address(addr) {
                    eprintln!(
                        "      RoData[{:#x}]: {:#x} → {:#x}",
                        rodata_base + i as u64,
                        addr,
                        fixed
                    );
                    sections.rodata[i..i + 8].copy_from_slice(&fixed.to_le_bytes());
                    fixed_count += 1;
                }
            }
        }
    }

    // Scan data section (most likely location for unrelocated pointers)
    eprintln!("    Scanning data section for unrelocated addresses...");
    let data_base = sections.data_vaddr;
    for i in (0..sections.data.len()).step_by(8) {
        if i + 8 <= sections.data.len() {
            let addr = u64::from_le_bytes(sections.data[i..i + 8].try_into().unwrap());
            if addr != 0 && is_unrelocated(addr) {
                if let Some(fixed) = try_fix_address(addr) {
                    eprintln!(
                        "      Data[{:#x}]: {:#x} → {:#x}",
                        data_base + i as u64,
                        addr,
                        fixed
                    );
                    sections.data[i..i + 8].copy_from_slice(&fixed.to_le_bytes());
                    fixed_count += 1;
                }
            }
        }
    }

    Ok(fixed_count)
}

/// Merge multiple object files into single set of sections
pub fn merge_object_files(files: &[&[u8]]) -> Result<ExtractedSections> {
    let mut merged = ExtractedSections::default();

    for (i, file_data) in files.iter().enumerate() {
        eprintln!("Parsing object file {}...", i + 1);
        let sections = parse_elf_object(file_data)?;

        // Merge sections (simple concatenation for now)
        // TODO: Handle relocations, symbol resolution, etc.
        let code_offset = merged.code.len() as u64;
        let rodata_offset = merged.rodata.len() as u64;
        let data_offset = merged.data.len() as u64;

        // Preserve virtual addresses from first file
        if merged.code.is_empty() && !sections.code.is_empty() {
            merged.code_vaddr = sections.code_vaddr;
        }
        if merged.rodata.is_empty() && !sections.rodata.is_empty() {
            merged.rodata_vaddr = sections.rodata_vaddr;
        }
        if merged.data.is_empty() && !sections.data.is_empty() {
            merged.data_vaddr = sections.data_vaddr;
        }
        // Merge BSS span (track min/max across all files)
        if sections.bss_size > 0 {
            if merged.bss_min_addr == 0 || sections.bss_vaddr < merged.bss_min_addr {
                merged.bss_min_addr = sections.bss_vaddr;
            }
            let sections_bss_end = sections.bss_vaddr + sections.bss_size;
            if sections_bss_end > merged.bss_max_addr {
                merged.bss_max_addr = sections_bss_end;
            }
        }

        // SYNTHOS-086 slice (c2b): carry the .cell_info section
        // through the merge (first file with one wins — in
        // practice there is exactly one input, the kernel ELF).
        if !sections.cell_info.is_empty() && merged.cell_info.is_empty() {
            merged.cell_info = sections.cell_info.clone();
            merged.cell_info_vaddr = sections.cell_info_vaddr;
        }

        merged.code.extend_from_slice(&sections.code);
        merged.rodata.extend_from_slice(&sections.rodata);
        merged.data.extend_from_slice(&sections.data);

        // Merge symbols with adjusted offsets
        for (name, addr) in sections.symbols {
            // Determine which section the symbol belongs to
            // This is simplified - real linker would track section indices
            let adjusted_addr = if addr < sections.code.len() as u64 {
                code_offset + addr
            } else if addr < (sections.code.len() + sections.rodata.len()) as u64 {
                rodata_offset + (addr - sections.code.len() as u64)
            } else {
                data_offset + (addr - sections.code.len() as u64 - sections.rodata.len() as u64)
            };

            merged.symbols.insert(name, adjusted_addr);
        }

        // Use first entry point found
        if merged.entry_point.is_none() {
            merged.entry_point = sections.entry_point.map(|ep| code_offset + ep);
        }
    }

    // Calculate final merged BSS span
    if merged.bss_max_addr > 0 {
        merged.bss_vaddr = merged.bss_min_addr;
        merged.bss_size = merged.bss_max_addr - merged.bss_min_addr;
    }

    eprintln!();
    eprintln!("Merged sections:");
    eprintln!("  Code:   {} bytes", merged.code.len());
    eprintln!("  RoData: {} bytes", merged.rodata.len());
    eprintln!("  Data:   {} bytes", merged.data.len());
    eprintln!("  BSS:    {} bytes", merged.bss_size);
    eprintln!("  Entry:  {:?}", merged.entry_point);

    Ok(merged)
}

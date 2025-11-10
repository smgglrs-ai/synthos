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

    /// Zero-initialized data size (.bss)
    pub bss_size: u64,
    pub bss_vaddr: u64,
    bss_min_addr: u64,  // Minimum BSS virtual address
    bss_max_addr: u64,  // Maximum BSS virtual address (end)

    /// Entry point offset (from symbol table)
    pub entry_point: Option<u64>,

    /// Symbols (for debugging)
    pub symbols: HashMap<String, u64>,
}

/// Parse ELF object file and extract sections
pub fn parse_elf_object(data: &[u8]) -> Result<ExtractedSections> {
    let obj_file = object::File::parse(data)
        .context("Failed to parse ELF object file")?;

    let mut sections = ExtractedSections::default();
    let mut section_map: HashMap<String, (u64, usize)> = HashMap::new(); // vaddr -> (base, size)

    // First pass: Extract section data and track addresses
    for section in obj_file.sections() {
        let section_name = section.name().unwrap_or("<unnamed>").to_string();
        let section_data = section.data().unwrap_or(&[]);
        let vaddr = section.address();

        match section.kind() {
            SectionKind::Text => {
                if sections.code.is_empty() {
                    sections.code_vaddr = vaddr;
                    eprintln!("  [ELF] Setting code_vaddr = {:#x}", vaddr);
                }
                section_map.insert(".text".to_string(), (vaddr, sections.code.len()));
                sections.code.extend_from_slice(section_data);
                eprintln!("  [ELF] Found {} section: {} bytes at {:#x}", section.name().unwrap_or("unknown"), section_data.len(), vaddr);
            }
            SectionKind::Data => {
                if sections.data.is_empty() {
                    sections.data_vaddr = vaddr;
                    section_map.insert(".data".to_string(), (vaddr, 0));
                }
                sections.data.extend_from_slice(section_data);
                eprintln!("  [ELF] Found .data section: {} bytes at {:#x}", section_data.len(), vaddr);
            }
            SectionKind::ReadOnlyData | SectionKind::ReadOnlyString => {
                if sections.rodata.is_empty() {
                    sections.rodata_vaddr = vaddr;
                    section_map.insert(".rodata".to_string(), (vaddr, 0));
                }
                sections.rodata.extend_from_slice(section_data);
                eprintln!("  [ELF] Found .rodata section: {} bytes at {:#x}", section_data.len(), vaddr);
            }
            SectionKind::UninitializedData => {
                let section_end = vaddr + section.size();

                if sections.bss_min_addr == 0 || vaddr < sections.bss_min_addr {
                    sections.bss_min_addr = vaddr;
                }
                if section_end > sections.bss_max_addr {
                    sections.bss_max_addr = section_end;
                }

                eprintln!("  [ELF] Found .bss section: {} bytes at {:#x}", section.size(), vaddr);
            }
            _ => {
                // Track .data.rel.ro and similar sections that may need relocations
                if section_name.starts_with(".data") && !section_data.is_empty() {
                    if sections.data.is_empty() {
                        sections.data_vaddr = vaddr;
                        section_map.insert(".data".to_string(), (vaddr, 0));
                    }
                    sections.data.extend_from_slice(section_data);
                    eprintln!("  [ELF] Found {} section: {} bytes at {:#x}", section_name, section_data.len(), vaddr);
                } else if section_data.len() > 0 {
                    eprintln!("  [ELF] Ignoring section '{}': {:?}", section_name, section.kind());
                }
            }
        }
    }

    // Calculate BSS span (page-aligned base to max address)
    if sections.bss_max_addr > 0 {
        // Align base to page boundary (4KB)
        let page_size = 4096u64;
        sections.bss_vaddr = (sections.bss_min_addr / page_size) * page_size;
        sections.bss_size = sections.bss_max_addr - sections.bss_vaddr;
        eprintln!("  [ELF] BSS span: {:#x} to {:#x} = {} bytes",
                  sections.bss_vaddr, sections.bss_max_addr, sections.bss_size);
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
                    eprintln!("  [ELF] Found entry point '{}' at vaddr {:#x} (offset {:#x})", name, address, offset);
                }
            }
        }
    }

    eprintln!("  [ELF] Extracted {} symbols", sections.symbols.len());

    // Apply relocations
    let reloc_count = apply_relocations(&obj_file, &mut sections, &section_map)?;
    eprintln!("  [ELF] Applied {} relocations", reloc_count);

    Ok(sections)
}

/// Apply R_X86_64_RELATIVE relocations to the extracted sections
///
/// For PIE executables, these relocations need base_address added to them.
/// Since we're creating a flat binary, we use the section's virtual address as the base.
fn apply_relocations(
    obj_file: &object::File,
    sections: &mut ExtractedSections,
    section_map: &HashMap<String, (u64, usize)>,
) -> Result<usize> {
    let mut count = 0;

    // Find the .rela.dyn section
    let rela_section = obj_file.sections()
        .find(|s| s.name() == Ok(".rela.dyn"));

    if let Some(rela_sec) = rela_section {
        let rela_data = rela_sec.data().context("Failed to read .rela.dyn data")?;

        // For Polymer format, we want relocations to be relative to offset 0
        // (the bootloader will load sections at specific addresses)
        // So we calculate the base as the minimum section address in the ELF
        let elf_base = section_map.values().map(|(addr, _)| *addr).min().unwrap_or(0);

        // Each RELA entry is 24 bytes: offset (8), info (8), addend (8)
        for chunk in rela_data.chunks_exact(24) {
            let offset = u64::from_le_bytes(chunk[0..8].try_into().unwrap());
            let info = u64::from_le_bytes(chunk[8..16].try_into().unwrap());
            let addend = i64::from_le_bytes(chunk[16..24].try_into().unwrap());

            // R_X86_64_RELATIVE is type 8
            let reloc_type = (info & 0xffffffff) as u32;
            if reloc_type == 8 {  // R_X86_64_RELATIVE
                // Determine which section this relocation applies to
                let (section_data, section_base) = {
                    if let Some((text_base, _)) = section_map.get(".text") {
                        if offset >= *text_base && offset < *text_base + sections.code.len() as u64 {
                            (&mut sections.code, *text_base)
                        } else if let Some((rodata_base, _)) = section_map.get(".rodata") {
                            if offset >= *rodata_base && offset < *rodata_base + sections.rodata.len() as u64 {
                                (&mut sections.rodata, *rodata_base)
                            } else if let Some((data_base, _)) = section_map.get(".data") {
                                if offset >= *data_base && offset < *data_base + sections.data.len() as u64 {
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

                // For R_X86_64_RELATIVE: value = base + addend
                // We convert from ELF virtual addresses to Polymer section offsets
                // The bootloader will add its load base to these offsets
                // So: value = (addend - elf_base) = offset within Polymer binary
                let value = (addend as u64).wrapping_sub(elf_base);

                // Apply the relocation
                let section_offset = (offset - section_base) as usize;
                if section_offset + 8 <= section_data.len() {
                    let bytes = value.to_le_bytes();
                    section_data[section_offset..section_offset + 8].copy_from_slice(&bytes);
                    count += 1;
                }
            }
        }
    }

    Ok(count)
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

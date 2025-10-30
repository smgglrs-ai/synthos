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

    /// Read-only data (.rodata, .rdata)
    pub rodata: Vec<u8>,

    /// Read-write initialized data (.data)
    pub data: Vec<u8>,

    /// Zero-initialized data size (.bss)
    pub bss_size: u64,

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

    // Extract sections
    for section in obj_file.sections() {
        let section_name = section.name().unwrap_or("<unnamed>");
        let section_data = section.data().unwrap_or(&[]);

        match section.kind() {
            SectionKind::Text => {
                // Executable code
                sections.code.extend_from_slice(section_data);
                eprintln!("  [ELF] Found .text section: {} bytes", section_data.len());
            }
            SectionKind::Data => {
                // Initialized data
                sections.data.extend_from_slice(section_data);
                eprintln!("  [ELF] Found .data section: {} bytes", section_data.len());
            }
            SectionKind::ReadOnlyData => {
                // Read-only data
                sections.rodata.extend_from_slice(section_data);
                eprintln!("  [ELF] Found .rodata section: {} bytes", section_data.len());
            }
            SectionKind::UninitializedData => {
                // BSS (zero-initialized)
                sections.bss_size += section.size();
                eprintln!("  [ELF] Found .bss section: {} bytes", section.size());
            }
            _ => {
                // Ignore other sections (debug, reloc, etc.)
                if section_data.len() > 0 {
                    eprintln!("  [ELF] Ignoring section '{}': {:?}", section_name, section.kind());
                }
            }
        }
    }

    // Extract symbols
    for symbol in obj_file.symbols() {
        if let Ok(name) = symbol.name() {
            let address = symbol.address();
            sections.symbols.insert(name.to_string(), address);

            // Look for entry point
            if name == "_start" || name == "main" {
                sections.entry_point = Some(address);
                eprintln!("  [ELF] Found entry point '{}' at offset {:#x}", name, address);
            }
        }
    }

    eprintln!("  [ELF] Extracted {} symbols", sections.symbols.len());

    Ok(sections)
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

        merged.code.extend_from_slice(&sections.code);
        merged.rodata.extend_from_slice(&sections.rodata);
        merged.data.extend_from_slice(&sections.data);
        merged.bss_size += sections.bss_size;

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

    eprintln!();
    eprintln!("Merged sections:");
    eprintln!("  Code:   {} bytes", merged.code.len());
    eprintln!("  RoData: {} bytes", merged.rodata.len());
    eprintln!("  Data:   {} bytes", merged.data.len());
    eprintln!("  BSS:    {} bytes", merged.bss_size);
    eprintln!("  Entry:  {:?}", merged.entry_point);

    Ok(merged)
}

//! Polymer binary builder
//!
//! Constructs Polymer format binaries from extracted sections

use crate::format::*;
use crate::elf_parser::ExtractedSections;
use anyhow::Result;
use std::io::Write;

/// In-memory Polymer binary being constructed
pub struct PolymerBuilder {
    header: PolymerHeader,
    sections: Vec<Section>,
    capabilities: Vec<CapabilityDescriptor>,
    resources: ResourceSection,
    manifest_data: Option<Vec<u8>>,
}

/// Internal section representation
struct Section {
    section_type: SectionType,
    flags: u32,
    alignment: u32,
    virtual_addr: u64,
    data: Vec<u8>,
    runtime_size: u64,  // For BSS: allocation size; For others: data.len()
}

impl PolymerBuilder {
    /// Create a new Polymer binary builder
    pub fn new() -> Self {
        PolymerBuilder {
            header: PolymerHeader {
                magic: POLYMER_MAGIC,
                version_major: FORMAT_VERSION_MAJOR,
                version_minor: FORMAT_VERSION_MINOR,
                format_flags: FormatFlags::new()
                    .with_pic()
                    .with_deterministic()
                    .with_capability_native()
                    .0,
                arch_target: Architecture::X86_64 as u16,
                section_count: 0,
                section_table_offset: 0,
                signature_offset: 0,
                entry_point_section: 0,
                entry_point_offset: 0,
                required_capabilities: 0,
                reserved: [0; 14],
            },
            sections: Vec::new(),
            capabilities: Vec::new(),
            resources: ResourceSection::default(),
            manifest_data: None,
        }
    }

    /// Set architecture
    pub fn architecture(mut self, arch: Architecture) -> Self {
        self.header.arch_target = arch as u16;
        self
    }

    /// Add code section
    pub fn code_section(mut self, code: Vec<u8>) -> Self {
        if !code.is_empty() {
            let code_size = code.len() as u64;
            self.sections.push(Section {
                section_type: SectionType::Code,
                flags: SectionFlags::new()
                    .readable()
                    .executable()
                    .required()
                    .integrity_protected()
                    .0,
                alignment: 64, // Cache line alignment
                virtual_addr: 0, // Will be set properly in from_elf
                data: code,
                runtime_size: code_size,
            });
        }
        self
    }

    /// Add read-only data section
    pub fn rodata_section(mut self, rodata: Vec<u8>) -> Self {
        if !rodata.is_empty() {
            let rodata_size = rodata.len() as u64;
            self.sections.push(Section {
                section_type: SectionType::RoData,
                flags: SectionFlags::new()
                    .readable()
                    .integrity_protected()
                    .0,
                alignment: 8,
                virtual_addr: 0,
                data: rodata,
                runtime_size: rodata_size,
            });
        }
        self
    }

    /// Add read-write data section
    pub fn data_section(mut self, data: Vec<u8>) -> Self {
        if !data.is_empty() {
            let data_size = data.len() as u64;
            self.sections.push(Section {
                section_type: SectionType::Data,
                flags: SectionFlags::new()
                    .readable()
                    .writable()
                    .0,
                alignment: 8,
                virtual_addr: 0,
                data,
                runtime_size: data_size,
            });
        }
        self
    }

    /// Add BSS section (zero-initialized data)
    pub fn bss_section(mut self, size: u64) -> Self {
        if size > 0 {
            // BSS doesn't have data in the file, just size
            let mut bss_data = Vec::new();
            bss_data.extend_from_slice(&size.to_le_bytes());

            self.sections.push(Section {
                section_type: SectionType::Bss,
                flags: SectionFlags::new()
                    .readable()
                    .writable()
                    .0,
                alignment: 8,
                virtual_addr: 0,
                data: bss_data,
                runtime_size: size,  // BSS runtime allocation size
            });
        }
        self
    }

    /// Set entry point
    pub fn entry_point(mut self, offset: u64) -> Self {
        self.header.entry_point_section = 0; // Assume entry is in first code section
        self.header.entry_point_offset = offset;
        self
    }

    /// Add capabilities
    pub fn capabilities(mut self, caps: Vec<CapabilityDescriptor>) -> Self {
        self.capabilities = caps;
        self
    }

    /// Set resource limits
    pub fn resources(mut self, resources: ResourceSection) -> Self {
        self.resources = resources;
        self
    }

    /// Set manifest data (serialized binary)
    pub fn manifest(mut self, data: Vec<u8>) -> Self {
        self.manifest_data = Some(data);
        self
    }

    /// Build from extracted ELF sections
    pub fn from_elf(sections: &ExtractedSections) -> Self {
        let mut builder = PolymerBuilder::new();

        // Add code section with virtual address
        if !sections.code.is_empty() {
            eprintln!("  [Builder] Code section: vaddr={:#x}", sections.code_vaddr);
            let code_size = sections.code.len() as u64;
            builder.sections.push(Section {
                section_type: SectionType::Code,
                flags: SectionFlags::new()
                    .readable()
                    .executable()
                    .required()
                    .integrity_protected()
                    .0,
                alignment: 64,
                virtual_addr: sections.code_vaddr,
                data: sections.code.clone(),
                runtime_size: code_size,
            });
        }

        // Add rodata section with virtual address
        if !sections.rodata.is_empty() {
            let rodata_size = sections.rodata.len() as u64;
            builder.sections.push(Section {
                section_type: SectionType::RoData,
                flags: SectionFlags::new()
                    .readable()
                    .integrity_protected()
                    .0,
                alignment: 8,
                virtual_addr: sections.rodata_vaddr,
                data: sections.rodata.clone(),
                runtime_size: rodata_size,
            });
        }

        // Add data section with virtual address
        if !sections.data.is_empty() {
            let data_size = sections.data.len() as u64;
            builder.sections.push(Section {
                section_type: SectionType::Data,
                flags: SectionFlags::new()
                    .readable()
                    .writable()
                    .0,
                alignment: 8,
                virtual_addr: sections.data_vaddr,
                data: sections.data.clone(),
                runtime_size: data_size,
            });
        }

        // Add BSS section with virtual address
        if sections.bss_size > 0 {
            let mut bss_data = Vec::new();
            bss_data.extend_from_slice(&sections.bss_size.to_le_bytes());

            builder.sections.push(Section {
                section_type: SectionType::Bss,
                flags: SectionFlags::new()
                    .readable()
                    .writable()
                    .0,
                alignment: 8,
                virtual_addr: sections.bss_vaddr,
                data: bss_data,
                runtime_size: sections.bss_size,  // BSS runtime allocation size
            });
        }

        // SYNTHOS-086 slice (c2b): the kernel's .cell_info entry
        // ABI — emitted as its own RoData section at its fixed
        // vaddr (see elf_parser). The bootloader maps it like any
        // other section; the OLD kernel's staging loader finds it
        // by that vaddr in a staged image's section table.
        if !sections.cell_info.is_empty() {
            let ci_size = sections.cell_info.len() as u64;
            builder.sections.push(Section {
                section_type: SectionType::RoData,
                flags: SectionFlags::new()
                    .readable()
                    .integrity_protected()
                    .0,
                alignment: 4096,
                virtual_addr: sections.cell_info_vaddr,
                data: sections.cell_info.clone(),
                runtime_size: ci_size,
            });
        }

        if let Some(entry) = sections.entry_point {
            builder = builder.entry_point(entry);
        }

        builder
    }

    /// Build the final binary
    pub fn build(mut self) -> Result<Vec<u8>> {
        let mut output = Vec::new();

        // Add capability section if we have capabilities
        if !self.capabilities.is_empty() {
            let mut cap_data = Vec::new();
            let count = self.capabilities.len() as u32;
            cap_data.extend_from_slice(&count.to_le_bytes());

            for cap in &self.capabilities {
                cap_data.extend_from_slice(&cap.capability_type.to_le_bytes());
                cap_data.extend_from_slice(&cap.permissions.to_le_bytes());
                cap_data.extend_from_slice(&cap.base_address.to_le_bytes());
                cap_data.extend_from_slice(&cap.length.to_le_bytes());
                cap_data.extend_from_slice(&cap.metadata.to_le_bytes());
            }

            let cap_size = cap_data.len() as u64;
            self.sections.insert(0, Section {
                section_type: SectionType::Capabilities,
                flags: SectionFlags::new().required().integrity_protected().0,
                alignment: 8,
                virtual_addr: 0,
                data: cap_data,
                runtime_size: cap_size,
            });
        }

        // Add resource section
        let mut resource_data = Vec::new();
        resource_data.extend_from_slice(&self.resources.stack_size.to_le_bytes());
        resource_data.extend_from_slice(&self.resources.heap_max.to_le_bytes());
        resource_data.extend_from_slice(&self.resources.execution_quantum.to_le_bytes());
        resource_data.extend_from_slice(&self.resources.memory_limit.to_le_bytes());
        resource_data.extend_from_slice(&self.resources.ipc_queue_depth.to_le_bytes());
        resource_data.extend_from_slice(&self.resources.open_capabilities_max.to_le_bytes());

        let resource_size = resource_data.len() as u64;
        self.sections.push(Section {
            section_type: SectionType::Resource,
            flags: SectionFlags::new().required().0,
            alignment: 8,
            virtual_addr: 0,
            data: resource_data,
            runtime_size: resource_size,
        });

        // Add manifest section if present
        if let Some(manifest_data) = self.manifest_data.take() {
            let manifest_size = manifest_data.len() as u64;
            self.sections.push(Section {
                section_type: SectionType::Manifest,
                flags: SectionFlags::new().required().integrity_protected().0,
                alignment: 8,
                virtual_addr: 0,
                data: manifest_data,
                runtime_size: manifest_size,
            });
        }

        // Update section count
        self.header.section_count = self.sections.len() as u16;

        // Calculate offsets
        let header_size = HEADER_SIZE;
        let section_table_size = self.sections.len() * std::mem::size_of::<SectionTableEntry>();
        let section_table_offset = header_size;
        let first_section_offset = align_up(section_table_offset + section_table_size, 64);

        self.header.section_table_offset = section_table_offset as u64;

        // Write header
        output.write_all(&self.header.magic.to_le_bytes())?;
        output.write_all(&self.header.version_major.to_le_bytes())?;
        output.write_all(&self.header.version_minor.to_le_bytes())?;
        output.write_all(&self.header.format_flags.to_le_bytes())?;
        output.write_all(&self.header.arch_target.to_le_bytes())?;
        output.write_all(&self.header.section_count.to_le_bytes())?;
        output.write_all(&self.header.section_table_offset.to_le_bytes())?;
        output.write_all(&self.header.signature_offset.to_le_bytes())?;
        output.write_all(&self.header.entry_point_section.to_le_bytes())?;
        output.write_all(&self.header.entry_point_offset.to_le_bytes())?;
        output.write_all(&self.header.required_capabilities.to_le_bytes())?;
        output.write_all(&self.header.reserved)?;

        assert_eq!(output.len(), HEADER_SIZE, "Header size mismatch");

        // Build section table
        let mut section_entries = Vec::new();
        let mut current_offset = first_section_offset;

        for section in &self.sections {
            // Align section
            current_offset = align_up(current_offset, section.alignment);

            let entry = SectionTableEntry {
                section_type: section.section_type as u32,
                section_flags: section.flags,
                section_offset: current_offset as u64,
                section_size: section.runtime_size,  // Use runtime size, not file data size
                virtual_addr: section.virtual_addr,
                section_align: section.alignment,
                section_name_offset: 0, // Not using names for now
            };

            section_entries.push(entry);
            current_offset += section.data.len();
        }

        // Write section table
        for entry in &section_entries {
            output.write_all(&entry.section_type.to_le_bytes())?;
            output.write_all(&entry.section_flags.to_le_bytes())?;
            output.write_all(&entry.section_offset.to_le_bytes())?;
            output.write_all(&entry.section_size.to_le_bytes())?;
            output.write_all(&entry.virtual_addr.to_le_bytes())?;
            output.write_all(&entry.section_align.to_le_bytes())?;
            output.write_all(&entry.section_name_offset.to_le_bytes())?;
        }

        // Pad to first section
        while output.len() < first_section_offset {
            output.write_all(&[0])?;
        }

        // Write sections
        for (section, entry) in self.sections.iter().zip(section_entries.iter()) {
            // Align to section offset
            while output.len() < entry.section_offset as usize {
                output.write_all(&[0])?;
            }

            // Write section data
            output.write_all(&section.data)?;
        }

        eprintln!();
        eprintln!("Built Polymer binary:");
        eprintln!("  Total size: {} bytes", output.len());
        eprintln!("  Sections: {}", self.header.section_count);
        eprintln!("  Entry point: section {}, offset {:#x}",
                 self.header.entry_point_section, self.header.entry_point_offset);

        Ok(output)
    }
}

/// Align value up to alignment boundary
fn align_up(val: usize, alignment: u32) -> usize {
    let alignment = alignment as usize;
    (val + alignment - 1) & !(alignment - 1)
}

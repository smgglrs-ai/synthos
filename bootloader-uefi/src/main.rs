#![no_std]
#![no_main]

extern crate alloc;

mod filesystem;
mod memory;
mod paging;

#[cfg(kani)]
mod verify;

use polymer_format::{ParsedBinary, ParseError, Architecture};
use uefi::prelude::*;
use uefi::boot::AllocateType;
use uefi::mem::memory_map::MemoryType;

#[entry]
fn efi_main() -> Status {
    // Initialize UEFI - sets up stdout/logger
    uefi::helpers::init().unwrap();

    // Output via UEFI logger (goes to ConOut)
    log::info!("========================================");
    log::info!("SynthOS UEFI Bootloader v0.1.0");
    log::info!("========================================");
    log::info!("Phase 4D: Custom UEFI Bootloader");
    log::info!("Phase 4: Memory Allocation");
    log::info!("");

    // Load and parse Polymer kernel from ESP
    let (kernel_data, parsed) = match load_and_parse_kernel() {
        Ok(data) => data,
        Err(e) => {
            log::error!("✗ Failed to load/parse kernel: {}", e);
            log::info!("");
            log::info!("Note: This is expected if catalyst.poly doesn't exist yet");
            return Status::LOAD_ERROR;
        }
    };

    log::info!("✓ Kernel loaded and parsed successfully");
    log::info!("");
    log::info!("Binary information:");
    log::info!("  Size: {} bytes", kernel_data.len());
    log::info!("  Architecture: {:?}", Architecture::from_u16(parsed.header.arch_target).unwrap());
    log::info!("  Version: {}.{}", parsed.header.version_major, parsed.header.version_minor);
    log::info!("  Sections: {}", parsed.sections.len());
    log::info!("  Entry point: section {}, offset {:#x}",
               parsed.header.entry_point_section, parsed.header.entry_point_offset);
    log::info!("");

    // Phase 4: Allocate memory for kernel sections
    log::info!("Allocating memory for kernel sections...");
    let loaded_sections = match memory::load_sections(&parsed.sections, &kernel_data) {
        Ok(sections) => sections,
        Err(e) => {
            log::error!("✗ Failed to load sections: {}", e);
            return Status::LOAD_ERROR;
        }
    };

    log::info!("");
    log::info!("✓ Memory allocation complete!");
    log::info!("  Loaded {} sections:", loaded_sections.len());
    for (i, section) in loaded_sections.iter().enumerate() {
        log::info!("    [{i}] {:?}: {:#x} ({} bytes, {} pages)",
                   section.section_type, section.base_addr, section.size, section.pages);
    }

    log::info!("");
    log::info!("Phase 4 COMPLETE - Sections loaded into memory!");

    // Phase 5: Set up page tables
    log::info!("");
    log::info!("Setting up page tables...");
    let page_tables = match paging::create_kernel_page_tables(&loaded_sections) {
        Ok(tables) => tables,
        Err(e) => {
            log::error!("✗ Failed to create page tables: {}", e);
            return Status::LOAD_ERROR;
        }
    };

    log::info!("");
    log::info!("✓ Page tables created!");
    log::info!("  PML4 (CR3): {:#x}", page_tables.pml4_addr());
    log::info!("");
    log::info!("Phase 5 COMPLETE - Page tables ready!");

    // Phase 6: Calculate entry point and exit boot services
    log::info!("");
    log::info!("Calculating kernel entry point...");

    // Find the entry point section
    let entry_section_idx = parsed.header.entry_point_section as usize;
    let entry_offset = parsed.header.entry_point_offset;

    if entry_section_idx >= loaded_sections.len() {
        log::error!("✗ Invalid entry point section: {}", entry_section_idx);
        return Status::LOAD_ERROR;
    }

    let entry_section = &loaded_sections[entry_section_idx];
    let kernel_entry = entry_section.virtual_addr + entry_offset;

    log::info!("  Entry section: {} (type: {:?})", entry_section_idx, entry_section.section_type);
    log::info!("  Section physical: {:#x}", entry_section.base_addr);
    log::info!("  Section virtual: {:#x}", entry_section.virtual_addr);
    log::info!("  Entry offset: {:#x}", entry_offset);
    log::info!("  Kernel entry (virtual): {:#x}", kernel_entry);
    log::info!("");

    log::info!("Preparing to exit boot services...");
    log::info!("WARNING: After this point, UEFI services will be unavailable!");
    log::info!("");

    // Create BootInfo for kernel
    let boot_info = memory::create_boot_info();
    let boot_info_ptr = boot_info as *const _ as u64;
    log::info!("BootInfo created at: {:#x}", boot_info_ptr);
    log::info!("");

    // Allocate kernel stack (64 KB) in ACPI_RECLAIM memory
    // Place it at 0x80000 (512 KB) to avoid conflicting with kernel code
    log::info!("Allocating kernel stack...");
    let stack_pages = 16; // 64 KB
    let stack_addr = 0x80000u64; // 512 KB - well away from kernel at ~100MB
    let stack_base = uefi::boot::allocate_pages(
        AllocateType::Address(stack_addr),
        MemoryType::ACPI_RECLAIM,
        stack_pages,
    ).expect("Failed to allocate kernel stack at 0x80000");

    // Stack grows down, so kernel_rsp = stack_base + size
    let kernel_rsp = stack_addr + (stack_pages as u64 * 4096);
    log::info!("  Kernel stack: {:#x} - {:#x} (64 KB)",
               stack_base.as_ptr() as u64, kernel_rsp);
    log::info!("");

    // Exit boot services and jump to kernel
    // SAFETY: We've prepared everything needed for the transition
    unsafe {
        // Exit boot services
        log::info!("Exiting boot services...");
        let _ = uefi::boot::exit_boot_services(Some(MemoryType::LOADER_DATA));

        // Jump to context switch function
        // Must be separate function to avoid Rust code after exit_boot_services
        context_switch(page_tables.pml4_addr(), kernel_entry, boot_info_ptr as u64, kernel_rsp);
    }
}

/// Context switch to kernel - separate function to avoid Rust code after exit_boot_services
#[unsafe(naked)]
unsafe extern "C" fn context_switch(cr3: u64, entry_point: u64, boot_info: u64, kernel_rsp: u64) -> ! {
    core::arch::naked_asm!(
        // Context switch (args in RCX, RDX, R8, R9 per Microsoft x64 calling convention)
        // RCX = cr3, RDX = entry_point, R8 = boot_info, R9 = kernel_rsp

        // Load CR3 from RCX argument (passed by caller)
        "mov cr3, rcx",     // Load custom page tables (arg 1: cr3)

        // Now set up kernel stack (safe because it's mapped in our page tables)
        "mov rsp, r9",      // Load kernel stack pointer (arg 4)
        "xor rbp, rbp",     // Clear frame pointer
        "push 0",           // Align stack to 16-byte boundary

        // Set up kernel entry
        "mov rcx, r8",      // Move boot_info from R8 to RCX for kernel (System V convention)
        "jmp rdx",          // Jump to kernel entry point (arg 2)
    )
}

/// Load and parse Polymer kernel from ESP
fn load_and_parse_kernel() -> Result<(alloc::vec::Vec<u8>, ParsedBinary), &'static str> {
    log::info!("Loading Polymer kernel from ESP...");
    log::info!("  Path: \\EFI\\SYNTHOS\\CATALYST.POLY");

    // Load from standard path
    let kernel_data = filesystem::load_catalyst()
        .map_err(|_| "Failed to load kernel file")?;

    log::info!("  Loaded {} bytes", kernel_data.len());
    log::info!("");
    log::info!("Parsing Polymer binary...");

    // Parse Polymer binary
    let parsed = ParsedBinary::parse(&kernel_data)
        .map_err(|e| match e {
            ParseError::TooSmall => "Binary too small",
            ParseError::InvalidMagic => "Invalid magic number (not a Polymer binary)",
            ParseError::UnsupportedVersion => "Unsupported Polymer version",
            ParseError::WrongArchitecture => "Wrong architecture",
            ParseError::InvalidSectionTable => "Invalid section table",
        })?;

    // Validate section bounds
    parsed.validate_sections(kernel_data.len())
        .map_err(|_| "Section bounds validation failed")?;

    log::info!("  Header validated");
    log::info!("  {} sections parsed", parsed.sections.len());

    Ok((kernel_data, parsed))
}

/// Jump to kernel entry point
///
/// # Safety
/// Entry point must be valid executable code
unsafe fn jump_to_kernel(entry_addr: u64, boot_info_ptr: u64) -> ! {
    // Pass BootInfo pointer in RCX and jump to kernel entry
    // Use explicit register names to ensure correct values
    core::arch::asm!(
        "jmp rax",  // Jump to entry point in RAX
        in("rax") entry_addr,        // Entry address in RAX
        in("rcx") boot_info_ptr,     // BootInfo pointer in RCX
        options(noreturn)
    )
}

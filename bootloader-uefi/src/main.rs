#![no_std]
#![no_main]

extern crate alloc;

mod filesystem;
mod memory;
mod paging;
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

    // NOTE: We create custom page tables but DON'T load them into CR3 yet
    // UEFI needs its page tables during exit_boot_services()
    // Since kernel is identity mapped, we can just keep using UEFI's page tables

    log::info!("");
    log::info!("✓ Page tables created!");
    log::info!("  PML4 (CR3): {:#x} (NOT loaded - using UEFI's tables)", page_tables.pml4_addr());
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

    if entry_offset as usize >= entry_section.size {
        log::error!("✗ Entry point offset {:#x} exceeds section size {:#x}", entry_offset, entry_section.size);
        return Status::LOAD_ERROR;
    }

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

    // Allocate kernel stack (256 KB) in ACPI_RECLAIM memory BEFORE creating BootInfo
    // Place it at 0x100000 (1 MB) - above legacy PC reserved regions (VGA, BIOS ROM)
    log::info!("Allocating kernel stack...");
    let stack_pages = 64; // 256 KB (increased from 64KB due to stack-heavy init)
    let stack_addr = 0x100000u64; // 1 MB - safe location above legacy regions
    let stack_base = uefi::boot::allocate_pages(
        AllocateType::Address(stack_addr),
        MemoryType::ACPI_RECLAIM,
        stack_pages,
    ).expect("Failed to allocate kernel stack at 0x100000");

    // Stack grows down, so kernel_rsp = stack_base + size
    let kernel_rsp = stack_addr + (stack_pages as u64 * 4096);
    log::info!("  Kernel stack: {:#x} - {:#x} (256 KB)",
               stack_base.as_ptr() as u64, kernel_rsp);
    log::info!("");

    // Create BootInfo for kernel (with all allocation info)
    // Page tables: PML4 + PDPT0 + PD0 + PT_kernel = 4 pages = 16KB
    let page_tables_size = 4 * 4096;
    let boot_info = memory::create_boot_info(
        &loaded_sections,
        page_tables.pml4_addr(),
        page_tables_size,
        stack_addr,
        (stack_pages * 4096) as u64,
    );
    let boot_info_ptr = boot_info as *const _ as u64;
    log::info!("BootInfo created at: {:#x}", boot_info_ptr);
    log::info!("");

    // Load user programs from ESP
    log::info!("Loading user programs...");
    let user_programs = filesystem::get_user_programs();
    log::info!("  Found {} programs to load", user_programs.len());

    for (pid, path) in user_programs {
        log::info!("  Loading program for PID {}: {:?}", pid, path);

        match filesystem::load_user_program(path) {
            Ok(program_data) => {
                log::info!("    Loaded {} bytes", program_data.len());

                // Allocate memory and copy program
                match memory::load_user_program_binary(&program_data) {
                    Ok((phys_addr, size)) => {
                        // Add to BootInfo
                        if let Err(e) = memory::add_program_to_boot_info(boot_info, phys_addr, size, *pid) {
                            log::error!("    ✗ Failed to add program to BootInfo: {}", e);
                        } else {
                            log::info!("    ✓ Program registered with PID {}", pid);
                        }
                    }
                    Err(e) => {
                        log::error!("    ✗ Failed to allocate program memory: {}", e);
                    }
                }
            }
            Err(e) => {
                log::error!("    ✗ Failed to load program file: {:?}", e);
            }
        }
    }

    log::info!("");
    log::info!("✓ User program loading complete!");
    log::info!("  Total programs in BootInfo: {}", boot_info.program_count);
    log::info!("");

    // Exit boot services and jump to kernel
    // SAFETY: We've prepared everything needed for the transition
    log::info!("About to context switch:");
    log::info!("  CR3 (new): {:#x}", page_tables.pml4_addr());
    log::info!("  Entry: {:#x}", kernel_entry);
    log::info!("  BootInfo: {:#x}", boot_info_ptr);
    log::info!("  Stack: {:#x}", kernel_rsp);
    log::info!("");

    // CRITICAL: After exit_boot_services, we must JMP to the identity-mapped trampoline
    // The context_switch function is identity-mapped in both UEFI's and our page tables,
    // so it can safely switch CR3 without causing a page fault.

    log::info!("Exiting boot services...");
    log::info!("DEBUG: About to exit UEFI and jump to trampoline at {:#x}", context_switch as *const () as u64);

    // Prepare arguments in local variables to avoid any code after exit_boot_services
    let cr3_val = page_tables.pml4_addr();
    let entry_val = kernel_entry;
    let boot_info_val = boot_info_ptr as u64;
    let stack_val = kernel_rsp;

    unsafe {
        // Exit boot services - this is the last Rust function call!
        let _ = uefi::boot::exit_boot_services(Some(MemoryType::LOADER_DATA));

        // IMMEDIATELY jump to trampoline - NO Rust code can execute here!
        // Use volatile asm to prevent compiler reordering
        core::arch::asm!(
            "jmp {trampoline}",
            trampoline = sym context_switch,
            in("rcx") cr3_val,
            in("rdx") entry_val,
            in("r8") boot_info_val,
            in("r9") stack_val,
            options(noreturn)
        );
    }
}

/// Context switch to kernel - separate function to avoid Rust code after exit_boot_services
#[unsafe(naked)]
unsafe extern "C" fn context_switch(cr3: u64, entry_point: u64, boot_info: u64, kernel_rsp: u64) -> ! {
    core::arch::naked_asm!(
        // Context switch (args in RCX, RDX, R8, R9 per Microsoft x64 calling convention)
        // RCX = cr3, RDX = entry_point, R8 = boot_info, R9 = kernel_rsp

        // Load CR3 with our custom page tables (after exit_boot_services)
        // UEFI has exited, so its mappings are gone - use our kernel mappings
        "mov cr3, rcx",     // Load kernel page tables (arg 1: cr3)

        // Set up kernel stack (safe because it's mapped in our page tables)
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

    // Verify signature before trusting the binary
    match verify::verify_kernel_signature(&kernel_data) {
        Ok(original_len) => {
            log::info!("  ✓ Dilithium2 signature VALID (signed {} bytes)", original_len);
        }
        Err(e) => {
            log::warn!("  ⚠ Signature verification skipped: {}", e);
            log::warn!("  Running unsigned kernel — sign with: polymer-link link --sign <key>");
        }
    }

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

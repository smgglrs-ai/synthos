#![no_std]
#![no_main]
#![allow(unexpected_cfgs)]

extern crate alloc;

#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    unsafe {
        for &b in b"\r\n!!! PANIC: " {
            core::arch::asm!("out dx, al", in("dx") 0x3F8u16, in("al") b, options(nomem, nostack));
        }
        if let Some(loc) = info.location() {
            for &b in loc.file().as_bytes() {
                core::arch::asm!("out dx, al", in("dx") 0x3F8u16, in("al") b, options(nomem, nostack));
            }
            for &b in b":" {
                core::arch::asm!("out dx, al", in("dx") 0x3F8u16, in("al") b, options(nomem, nostack));
            }
            let mut line = loc.line();
            let mut buf = [0u8; 10];
            let mut i = 0;
            if line == 0 {
                buf[0] = b'0';
                i = 1;
            }
            while line > 0 {
                buf[i] = b'0' + (line % 10) as u8;
                line /= 10;
                i += 1;
            }
            while i > 0 {
                i -= 1;
                core::arch::asm!("out dx, al", in("dx") 0x3F8u16, in("al") buf[i], options(nomem, nostack));
            }
        }
        for &b in b"\r\n" {
            core::arch::asm!("out dx, al", in("dx") 0x3F8u16, in("al") b, options(nomem, nostack));
        }
    }
    loop {
        unsafe {
            core::arch::asm!("hlt");
        }
    }
}

mod filesystem;
mod getrandom_impl;
mod memory;
mod paging;
mod serial;
mod verify;

use polymer_format::{Architecture, ParseError, ParsedBinary};
use uefi::boot::AllocateType;
use uefi::mem::memory_map::MemoryType;
use uefi::prelude::*;

#[entry]
fn efi_main() -> Status {
    unsafe {
        for &b in b"SERIAL-EARLY: efi_main entered\r\n" {
            core::arch::asm!("out dx, al", in("dx") 0x3F8u16, in("al") b, options(nomem, nostack));
        }
    }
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
    log::info!(
        "  Architecture: {:?}",
        Architecture::from_u16(parsed.header.arch_target).unwrap()
    );
    log::info!(
        "  Version: {}.{}",
        parsed.header.version_major,
        parsed.header.version_minor
    );
    log::info!("  Sections: {}", parsed.sections.len());
    log::info!(
        "  Entry point: section {}, offset {:#x}",
        parsed.header.entry_point_section,
        parsed.header.entry_point_offset
    );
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
        log::info!(
            "    [{i}] {:?}: {:#x} ({} bytes, {} pages)",
            section.section_type,
            section.base_addr,
            section.size,
            section.pages
        );
    }

    log::info!("Phase 4 COMPLETE - Sections loaded into memory!");

    // =========================================================================
    // SWITCH TO DIRECT SERIAL OUTPUT
    // The UEFI logger uses ConOut which becomes unreliable during late boot.
    // Pattern borrowed from Limine (BSD-2-Clause): direct port I/O only.
    // =========================================================================

    serial::write_str("\n=== Switching to direct serial output ===\n");

    // Phase 5: Set up page tables
    serial::write_str("Setting up page tables...\n");
    let page_tables = match paging::create_kernel_page_tables(&loaded_sections) {
        Ok(tables) => tables,
        Err(_) => {
            serial::write_str("FATAL: Failed to create page tables\n");
            return Status::LOAD_ERROR;
        }
    };
    serial::write_str("  PML4 (CR3): ");
    serial::write_hex(page_tables.pml4_addr());
    serial::write_str("\n");

    // Phase 6: Calculate entry point
    let entry_section_idx = parsed.header.entry_point_section as usize;
    let entry_offset = parsed.header.entry_point_offset;

    if entry_section_idx >= loaded_sections.len() {
        serial::write_str("FATAL: Invalid entry section index\n");
        return Status::LOAD_ERROR;
    }

    let entry_section = &loaded_sections[entry_section_idx];
    let kernel_entry = entry_section.virtual_addr + entry_offset;
    serial::write_str("  Kernel entry: ");
    serial::write_hex(kernel_entry);
    serial::write_str("\n");

    // Allocate kernel stack (256 KB) in ACPI_RECLAIM
    serial::write_str("Allocating kernel stack...\n");
    let stack_pages = 64;
    let stack_addr = 0x100000u64;
    let _stack_base = uefi::boot::allocate_pages(
        AllocateType::Address(stack_addr),
        MemoryType::ACPI_RECLAIM,
        stack_pages,
    )
    .expect("Failed to allocate kernel stack");
    let kernel_rsp = stack_addr + (stack_pages as u64 * 4096);

    // BootInfo setup — inlined into efi_main because calling create_boot_info
    // as a function triggers a code generation bug where the uefi crate's
    // MemoryMapOwned destructor corrupts UEFI pool state on function return.
    // See: Limine (BSD-2-Clause) common/lib/misc.c for reference patterns.
    serial::write_str("Allocating BootInfo...\n");
    let boot_info_ptr;
    let _page_tables_size: u64 = 4 * 4096;
    unsafe {
        let bi_page =
            uefi::boot::allocate_pages(AllocateType::AnyPages, MemoryType::ACPI_RECLAIM, 1)
                .expect("alloc BootInfo");
        let regions_page =
            uefi::boot::allocate_pages(AllocateType::AnyPages, MemoryType::ACPI_RECLAIM, 1)
                .expect("alloc regions");

        let bi = bi_page.as_ptr() as *mut BootInfo;
        core::ptr::write_bytes(bi, 0, 1);
        boot_info_ptr = bi as u64;

        // Query UEFI memory map
        let regions_ptr = regions_page.as_ptr() as *mut memory::MemoryRegion;
        let max_regions = memory::PAGE_SIZE / core::mem::size_of::<memory::MemoryRegion>();
        let mut region_count: usize = 0;

        {
            let mmap = uefi::boot::memory_map(MemoryType::ACPI_RECLAIM).expect("get memory map");
            use uefi::mem::memory_map::MemoryMap as _;
            for desc in mmap.entries() {
                if region_count >= max_regions {
                    break;
                }
                let start = desc.phys_start;
                let end = start + desc.page_count * 4096;
                let kind = match desc.ty {
                    MemoryType::CONVENTIONAL
                    | MemoryType::BOOT_SERVICES_CODE
                    | MemoryType::BOOT_SERVICES_DATA => memory::MemoryRegionKind::Usable,
                    MemoryType::LOADER_CODE | MemoryType::LOADER_DATA => {
                        memory::MemoryRegionKind::Bootloader
                    }
                    MemoryType::ACPI_RECLAIM | MemoryType::ACPI_NON_VOLATILE => {
                        memory::MemoryRegionKind::AcpiTables
                    }
                    MemoryType::RUNTIME_SERVICES_CODE | MemoryType::RUNTIME_SERVICES_DATA => {
                        memory::MemoryRegionKind::UefiRuntime
                    }
                    _ => memory::MemoryRegionKind::Unusable,
                };
                if end <= 0x100000 && kind == memory::MemoryRegionKind::Usable {
                    continue;
                }
                *regions_ptr.add(region_count) = memory::MemoryRegion { start, end, kind };
                region_count += 1;
            }
            // mmap dropped here, inside the block, before we touch bi
        }

        if region_count == 0 {
            *regions_ptr = memory::MemoryRegion {
                start: 0x100000,
                end: 0x8000000,
                kind: memory::MemoryRegionKind::Usable,
            };
            region_count = 1;
        }

        serial::write_str("  Regions: ");
        serial::write_u64(region_count as u64);
        serial::write_str("\n");

        // Find largest usable region for frame allocator
        let mut region_start = 0x100000u64;
        let mut region_end = 0x8000000u64;
        for i in 0..region_count {
            let r = &*regions_ptr.add(i);
            if r.kind == memory::MemoryRegionKind::Usable
                && (r.end - r.start) > (region_end - region_start)
            {
                region_start = r.start;
                region_end = r.end;
            }
        }
        let num_frames = ((region_end - region_start) as usize) / memory::PAGE_SIZE;

        // Allocate and init dynamic frame allocator
        let bitmap_words = (num_frames + 63) / 64;
        let bitmap_bytes = bitmap_words * 8;
        let struct_pages = 1usize; // DynamicPageFrameAllocator struct
        let bitmap_pages = (bitmap_bytes + 4095) / 4096;
        let total_pages = struct_pages + bitmap_pages;
        let alloc_page = uefi::boot::allocate_pages(
            AllocateType::AnyPages,
            MemoryType::ACPI_RECLAIM,
            total_pages,
        )
        .expect("alloc frame allocator");
        let allocator_ptr =
            alloc_page.as_ptr() as *mut catalyst_verified::DynamicPageFrameAllocator;
        let bitmap_ptr = (alloc_page.as_ptr() as usize + struct_pages * 4096) as *mut u64;
        core::ptr::write_bytes(allocator_ptr, 0, 1);
        core::ptr::write_bytes(bitmap_ptr, 0, bitmap_words);
        (*allocator_ptr).init(bitmap_ptr, bitmap_words, num_frames);

        serial::write_str("  Frames: ");
        serial::write_u64(num_frames as u64);
        serial::write_str("\n");

        // Compute kernel address bounds
        let (virt_min, phys_min, phys_max) =
            loaded_sections
                .iter()
                .fold((u64::MAX, u64::MAX, 0u64), |(v_min, p_min, p_max), s| {
                    (
                        v_min.min(s.virtual_addr),
                        p_min.min(s.base_addr),
                        p_max.max(s.base_addr + s.size as u64),
                    )
                });

        // Mark kernel physical frames as allocated so alloc_frame never
        // returns a frame that overlaps with kernel code/data/BSS.
        {
            let page_size = 4096u64;
            let first_frame = (phys_min - region_start) / page_size;
            let last_frame = (phys_max - region_start).div_ceil(page_size);
            for f in first_frame..last_frame {
                (*allocator_ptr).mark_used(catalyst_verified::PageFrame::new(f as usize));
            }
            serial::write_str("  Kernel frames reserved: ");
            serial::write_u64(last_frame - first_frame);
            serial::write_str(" (");
            serial::write_hex(phys_min);
            serial::write_str("-");
            serial::write_hex(phys_max);
            serial::write_str(")\n");
        }

        // Find ACPI RSDP from UEFI configuration table
        let rsdp_addr: u64 = uefi::system::with_config_table(|entries| {
            use uefi::table::cfg::ConfigTableEntry;
            let mut found: u64 = 0;
            for entry in entries {
                if entry.guid == ConfigTableEntry::ACPI2_GUID {
                    return entry.address as u64;
                }
                if entry.guid == ConfigTableEntry::ACPI_GUID && found == 0 {
                    found = entry.address as u64;
                }
            }
            found
        });

        if rsdp_addr != 0 {
            serial::write_str("  ACPI RSDP at: ");
            serial::write_hex(rsdp_addr);
            serial::write_str("\n");
        }

        // Populate BootInfo
        (*bi).acpi_rsdp_addr = rsdp_addr;
        // SYNTHOS-080 slice (m): the kernel's physical memory window
        // (mapped at PML4[256] in create_kernel_page_tables).
        (*bi).physical_memory_offset = Some(0xFFFF_8000_0000_0000);
        (*bi).memory_regions = interfaces::boot_info::MemoryRegions::from_raw(
            regions_ptr as *const memory::MemoryRegion,
            region_count,
        );
        (*bi).frame_allocator_addr = allocator_ptr as u64;
        (*bi).frame_base_addr = region_start;
        (*bi).kernel_addr = memory::KernelAddresses {
            virt_base: virt_min,
            phys_base: phys_min,
            size: phys_max - phys_min,
            stack_virt: stack_addr,
            stack_phys: stack_addr,
            stack_size: (stack_pages * 4096) as u64,
        };
        (*bi).boot_flags = 0;
    }

    // Query GOP framebuffer (before ExitBootServices)
    {
        use uefi::proto::console::gop::GraphicsOutput;
        let bi = unsafe { &mut *(boot_info_ptr as *mut BootInfo) };
        match uefi::boot::get_handle_for_protocol::<GraphicsOutput>() {
            Ok(handle) => {
                let mut gop = uefi::boot::open_protocol_exclusive::<GraphicsOutput>(handle)
                    .expect("Failed to open GOP");
                let mode_info = gop.current_mode_info();
                let (w, h) = mode_info.resolution();
                let pf_raw = mode_info.pixel_format();
                if pf_raw == uefi::proto::console::gop::PixelFormat::BltOnly {
                    serial::write_str("  GOP: BltOnly mode (no direct framebuffer)\n");
                    serial::write_str("  GOP: ");
                    serial::write_u64(w as u64);
                    serial::write_str("x");
                    serial::write_u64(h as u64);
                    serial::write_str(" (virtio-gpu)\n");
                } else {
                    let mut fb = gop.frame_buffer();
                    let fb_addr = fb.as_mut_ptr() as u64;
                    let pf = match pf_raw {
                        uefi::proto::console::gop::PixelFormat::Rgb => 0u8,
                        uefi::proto::console::gop::PixelFormat::Bgr => 1u8,
                        _ => 0u8,
                    };
                    bi.fb_present = 1;
                    bi.framebuffer = interfaces::boot_info::FramebufferInfo {
                        base_addr: fb_addr,
                        stride: (mode_info.stride() * 4) as u32,
                        width: w as u32,
                        height: h as u32,
                        bpp: 32,
                        pixel_format: pf,
                        _pad: [0; 2],
                    };
                    serial::write_str("  GOP: ");
                    serial::write_u64(w as u64);
                    serial::write_str("x");
                    serial::write_u64(h as u64);
                    serial::write_str(" fb=");
                    serial::write_hex(fb_addr);
                    serial::write_str("\n");
                }
            }
            Err(_) => {
                serial::write_str("  GOP: not available\n");
            }
        }
    }

    // Check for trace flag file on ESP
    if filesystem::load_file_cstr(cstr16!("\\EFI\\SYNTHOS\\TRACE")).is_ok() {
        serial::write_str("  Boot flag: TRACE enabled\n");
        unsafe {
            (*(boot_info_ptr as *mut BootInfo)).boot_flags |=
                interfaces::boot_info::BOOT_FLAG_TRACE;
        }
    }

    serial::write_str("  BootInfo at: ");
    serial::write_hex(boot_info_ptr);
    serial::write_str("\n");

    // Load user programs from ESP
    serial::write_str("Loading user programs...\n");
    let boot_info = unsafe { &mut *(boot_info_ptr as *mut BootInfo) };
    let user_programs = filesystem::get_user_programs();
    for (pid, path, name) in user_programs {
        match filesystem::load_user_program(path) {
            Ok(program_data) => match memory::load_user_program_binary(&program_data) {
                Ok((phys_addr, size)) => {
                    let mut name_buf = [0u8; 16];
                    let copy_len = if name.len() > 15 { 15 } else { name.len() };
                    name_buf[..copy_len].copy_from_slice(&name[..copy_len]);
                    if memory::add_program_to_boot_info(boot_info, phys_addr, size, *pid, name_buf)
                        .is_err()
                    {
                        serial::write_str("  WARN: Failed to add program to BootInfo\n");
                    } else {
                        serial::write_str("  Loaded PID ");
                        serial::write_u64(*pid);
                        serial::write_str("\n");
                    }
                }
                Err(_) => serial::write_str("  WARN: Failed to allocate program memory\n"),
            },
            Err(_) => serial::write_str("  WARN: Failed to load program file\n"),
        }
    }

    // Prepare for ExitBootServices
    let cr3_val = page_tables.pml4_addr();
    let entry_val = kernel_entry;
    let boot_info_val = boot_info_ptr;
    let stack_val = kernel_rsp;

    serial::write_str("Exiting boot services...\n");

    unsafe {
        // ExitBootServices — after this, UEFI is gone.
        // Leak the MemoryMapOwned to prevent its destructor from calling
        // FreePool after boot services are no longer available.
        let mmap = uefi::boot::exit_boot_services(Some(MemoryType::LOADER_DATA));
        core::mem::forget(mmap);

        serial::write_str("Jumping to kernel...\n");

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

use interfaces::boot_info::BootInfo;

/// Context switch to kernel - separate function to avoid Rust code after exit_boot_services
#[unsafe(naked)]
unsafe extern "C" fn context_switch(
    cr3: u64,
    entry_point: u64,
    boot_info: u64,
    kernel_rsp: u64,
) -> ! {
    core::arch::naked_asm!(
        // Context switch (args in RCX, RDX, R8, R9 per Microsoft x64 calling convention)
        // RCX = cr3, RDX = entry_point, R8 = boot_info, R9 = kernel_rsp

        // Load CR3 with our custom page tables (after exit_boot_services)
        // UEFI has exited, so its mappings are gone - use our kernel mappings
        "mov cr3, rcx", // Load kernel page tables (arg 1: cr3)
        // Set up kernel stack (safe because it's mapped in our page tables)
        "mov rsp, r9",  // Load kernel stack pointer (arg 4)
        "xor rbp, rbp", // Clear frame pointer
        "push 0",       // Align stack to 16-byte boundary
        // Set up kernel entry
        "mov rcx, r8", // Move boot_info from R8 to RCX for kernel (System V convention)
        "jmp rdx",     // Jump to kernel entry point (arg 2)
    )
}

/// Load and parse Polymer kernel from ESP
fn load_and_parse_kernel() -> Result<(alloc::vec::Vec<u8>, ParsedBinary), &'static str> {
    log::info!("Loading Polymer kernel from ESP...");
    log::info!("  Path: \\EFI\\SYNTHOS\\CATALYST.POLY");

    // Load from standard path
    let kernel_data = filesystem::load_catalyst().map_err(|_| "Failed to load kernel file")?;

    log::info!("  Loaded {} bytes", kernel_data.len());
    log::info!("");
    log::info!("Parsing Polymer binary...");

    // Parse Polymer binary
    let parsed = ParsedBinary::parse(&kernel_data).map_err(|e| match e {
        ParseError::TooSmall => "Binary too small",
        ParseError::InvalidMagic => "Invalid magic number (not a Polymer binary)",
        ParseError::UnsupportedVersion => "Unsupported Polymer version",
        ParseError::WrongArchitecture => "Wrong architecture",
        ParseError::InvalidSectionTable => "Invalid section table",
    })?;

    // Validate section bounds
    parsed
        .validate_sections(kernel_data.len())
        .map_err(|_| "Section bounds validation failed")?;

    log::info!("  Header validated");
    log::info!("  {} sections parsed", parsed.sections.len());

    // Verify post-quantum signature — MANDATORY
    match verify::verify_kernel_signature(&kernel_data) {
        Ok(original_len) => {
            log::info!("  ✓ ML-DSA-44 signature VALID ({} bytes)", original_len);
        }
        Err(e) => {
            log::error!("  ✗ Signature verification FAILED: {}", e);
            log::error!("  Sign with: polymer-link link --sign <key>");
            return Err("Unsigned or invalid kernel rejected");
        }
    }

    Ok((kernel_data, parsed))
}

/// Jump to kernel entry point
///
/// # Safety
/// Entry point must be valid executable code
#[allow(dead_code)]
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

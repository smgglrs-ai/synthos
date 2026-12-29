//! ACPI MADT parser for CPU topology discovery
//!
//! Parses the RSDP → RSDT/XSDT → MADT to find local APIC entries,
//! which tells us how many CPUs are available and their APIC IDs.

pub const MAX_CPUS: usize = 4;

#[derive(Debug, Clone, Copy)]
pub struct CpuInfo {
    pub apic_id: u8,
    #[allow(dead_code)]
    pub processor_id: u8,
    #[allow(dead_code)]
    pub enabled: bool,
}

impl CpuInfo {
    const fn empty() -> Self {
        CpuInfo {
            apic_id: 0,
            processor_id: 0,
            enabled: false,
        }
    }
}

#[derive(Debug)]
pub struct AcpiInfo {
    pub cpus: [CpuInfo; MAX_CPUS],
    pub cpu_count: usize,
    pub local_apic_addr: u64,
    pub ioapic_addr: u64,
    pub ioapic_gsi_base: u32,
}

impl AcpiInfo {
    const fn new() -> Self {
        AcpiInfo {
            cpus: [CpuInfo::empty(); MAX_CPUS],
            cpu_count: 0,
            local_apic_addr: 0xFEE0_0000,
            ioapic_addr: 0,
            ioapic_gsi_base: 0,
        }
    }
}

static mut ACPI_INFO: AcpiInfo = AcpiInfo::new();

pub fn cpu_count() -> usize {
    // SYNTHOS-086 slice (e): host tests and Kani harnesses run
    // with no ACPI parse — the static map's FULL topology stands
    // in (all MAX_CPUS online), preserving the pre-(e) pin
    // behavior under test (the cells::id() precedent).
    #[cfg(any(kani, test))]
    {
        crate::acpi::MAX_CPUS
    }

    #[cfg(not(any(kani, test)))]
    {
        unsafe { ACPI_INFO.cpu_count }
    }
}

pub fn get_cpu_info(index: usize) -> Option<CpuInfo> {
    unsafe {
        if index < ACPI_INFO.cpu_count {
            Some(ACPI_INFO.cpus[index])
        } else {
            None
        }
    }
}

#[allow(dead_code)]
pub fn local_apic_addr() -> u64 {
    unsafe { ACPI_INFO.local_apic_addr }
}

/// Parse ACPI tables starting from the RSDP address provided by the bootloader.
pub fn init(rsdp_addr: u64) {
    if rsdp_addr == 0 {
        log_info!("ACPI: No RSDP address from bootloader\n\r");
        // Default: assume 1 CPU (BSP only)
        unsafe {
            ACPI_INFO.cpu_count = 1;
            ACPI_INFO.cpus[0] = CpuInfo {
                apic_id: 0,
                processor_id: 0,
                enabled: true,
            };
        }
        return;
    }

    log_info!("ACPI: Parsing RSDP at ");
    crate::kprint::print_hex(rsdp_addr);
    log_info!("\n\r");

    // SYNTHOS-080 slice (m): ACPI tables are physical — parse through
    // the kernel's phys window, not the identity map.
    unsafe {
        parse_rsdp(crate::paging::phys_to_virt(rsdp_addr as usize) as u64);
    }

    log_info!("ACPI: Found ");
    crate::kprint::print_u64(unsafe { ACPI_INFO.cpu_count } as u64);
    log_info!(" CPU(s)\n\r");
}

#[repr(C, packed)]
struct RsdpDescriptor {
    signature: [u8; 8],
    checksum: u8,
    oem_id: [u8; 6],
    revision: u8,
    rsdt_address: u32,
}

#[repr(C, packed)]
struct RsdpDescriptor20 {
    base: RsdpDescriptor,
    length: u32,
    xsdt_address: u64,
    extended_checksum: u8,
    reserved: [u8; 3],
}

#[repr(C, packed)]
struct AcpiSdtHeader {
    signature: [u8; 4],
    length: u32,
    revision: u8,
    checksum: u8,
    oem_id: [u8; 6],
    oem_table_id: [u8; 8],
    oem_revision: u32,
    creator_id: u32,
    creator_revision: u32,
}

#[repr(C, packed)]
struct MadtHeader {
    header: AcpiSdtHeader,
    local_apic_addr: u32,
    flags: u32,
}

unsafe fn parse_rsdp(rsdp_addr: u64) {
    let rsdp = &*(rsdp_addr as *const RsdpDescriptor);

    if &rsdp.signature != b"RSD PTR " {
        log_info!("ACPI: Invalid RSDP signature\n\r");
        ACPI_INFO.cpu_count = 1;
        ACPI_INFO.cpus[0] = CpuInfo {
            apic_id: 0,
            processor_id: 0,
            enabled: true,
        };
        return;
    }

    // Use XSDT if revision >= 2, otherwise RSDT
    if rsdp.revision >= 2 {
        let rsdp20 = &*(rsdp_addr as *const RsdpDescriptor20);
        let xsdt_addr = rsdp20.xsdt_address;
        if xsdt_addr != 0 {
            parse_xsdt(xsdt_addr);
            return;
        }
    }

    let rsdt_addr = rsdp.rsdt_address as u64;
    if rsdt_addr != 0 {
        parse_rsdt(rsdt_addr);
    }
}

unsafe fn parse_rsdt(rsdt_addr: u64) {
    let header = &*(rsdt_addr as *const AcpiSdtHeader);
    if &header.signature != b"RSDT" {
        return;
    }

    let entries_start = rsdt_addr + core::mem::size_of::<AcpiSdtHeader>() as u64;
    let entries_len = (header.length as usize - core::mem::size_of::<AcpiSdtHeader>()) / 4;

    for i in 0..entries_len {
        let entry_ptr = (entries_start + (i * 4) as u64) as *const u32;
        let table_addr = core::ptr::read_unaligned(entry_ptr) as u64;
        try_parse_madt(table_addr);
    }
}

unsafe fn parse_xsdt(xsdt_addr: u64) {
    let header = &*(xsdt_addr as *const AcpiSdtHeader);
    if &header.signature != b"XSDT" {
        return;
    }

    let entries_start = xsdt_addr + core::mem::size_of::<AcpiSdtHeader>() as u64;
    let entries_len = (header.length as usize - core::mem::size_of::<AcpiSdtHeader>()) / 8;

    for i in 0..entries_len {
        let entry_ptr = (entries_start + (i * 8) as u64) as *const u64;
        let table_addr = core::ptr::read_unaligned(entry_ptr);
        try_parse_madt(table_addr);
    }
}

unsafe fn try_parse_madt(table_addr: u64) {
    if table_addr == 0 {
        return;
    }
    let header = &*(table_addr as *const AcpiSdtHeader);
    if &header.signature == b"APIC" {
        parse_madt(table_addr);
    }
}

unsafe fn parse_madt(madt_addr: u64) {
    let madt = &*(madt_addr as *const MadtHeader);
    ACPI_INFO.local_apic_addr = madt.local_apic_addr as u64;

    let entries_start = madt_addr + core::mem::size_of::<MadtHeader>() as u64;
    let entries_end = madt_addr + madt.header.length as u64;
    let mut offset = entries_start;

    while offset + 2 <= entries_end {
        let entry_type = *(offset as *const u8);
        let entry_len = *((offset + 1) as *const u8);
        if entry_len < 2 {
            break;
        }

        match entry_type {
            0 => {
                // Local APIC entry
                if entry_len >= 8 && ACPI_INFO.cpu_count < MAX_CPUS {
                    let processor_id = *((offset + 2) as *const u8);
                    let apic_id = *((offset + 3) as *const u8);
                    let flags = core::ptr::read_unaligned((offset + 4) as *const u32);
                    let enabled = (flags & 1) != 0;

                    if enabled {
                        ACPI_INFO.cpus[ACPI_INFO.cpu_count] = CpuInfo {
                            apic_id,
                            processor_id,
                            enabled,
                        };
                        ACPI_INFO.cpu_count += 1;
                    }
                }
            }
            1
                // I/O APIC entry
                if entry_len >= 12 => {
                    ACPI_INFO.ioapic_addr = core::ptr::read_unaligned((offset + 4) as *const u32) as u64;
                    ACPI_INFO.ioapic_gsi_base = core::ptr::read_unaligned((offset + 8) as *const u32);
                }
            _ => {}
        }

        offset += entry_len as u64;
    }

    if ACPI_INFO.cpu_count == 0 {
        ACPI_INFO.cpu_count = 1;
        ACPI_INFO.cpus[0] = CpuInfo {
            apic_id: 0,
            processor_id: 0,
            enabled: true,
        };
    }
}

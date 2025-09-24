//! Boot and initialization routines

use x86_64::VirtAddr;

/// Boot information passed from the bootloader
pub struct BootInfo {
    pub memory_map: &'static [MemoryRegion],
    pub kernel_start: VirtAddr,
    pub kernel_end: VirtAddr,
}

/// Memory region descriptor
#[derive(Debug, Clone, Copy)]
pub struct MemoryRegion {
    pub start: u64,
    pub size: u64,
    pub region_type: MemoryRegionType,
}

/// Types of memory regions
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryRegionType {
    Usable,
    Reserved,
    AcpiReclaimable,
    AcpiNvs,
    BadMemory,
    Bootloader,
    Kernel,
}
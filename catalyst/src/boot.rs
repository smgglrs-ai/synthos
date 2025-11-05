//! Boot handoff structures for custom UEFI bootloader

/// Boot information passed from bootloader to kernel
#[repr(C)]
pub struct BootInfo {
    /// Physical memory offset for accessing physical memory
    /// If 0, uses identity mapping (phys == virt)
    pub physical_memory_offset: Option<u64>,

    /// Memory regions from UEFI memory map
    pub memory_regions: MemoryRegions,
}

/// Memory map wrapper (matches bootloader format)
pub struct MemoryRegions {
    regions_ptr: *const MemoryRegion,
    regions_len: usize,
}

impl MemoryRegions {
    /// Create from raw pointer and length
    pub const unsafe fn from_raw(ptr: *const MemoryRegion, len: usize) -> Self {
        MemoryRegions {
            regions_ptr: ptr,
            regions_len: len,
        }
    }

    /// Iterator over regions
    pub fn iter(&self) -> core::slice::Iter<'_, MemoryRegion> {
        if self.regions_ptr.is_null() || self.regions_len == 0 {
            [].iter()
        } else {
            unsafe {
                core::slice::from_raw_parts(self.regions_ptr, self.regions_len).iter()
            }
        }
    }
}

/// Memory region from UEFI memory map
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct MemoryRegion {
    pub start: u64,
    pub end: u64,
    pub kind: MemoryRegionKind,
}

/// Memory region types (from UEFI)
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryRegionKind {
    /// Usable RAM
    Usable = 0,
    /// Bootloader-reserved
    Bootloader = 1,
    /// Kernel image
    Kernel = 2,
    /// UEFI runtime services
    UefiRuntime = 3,
    /// ACPI tables
    AcpiTables = 4,
    /// Bad memory
    Unusable = 5,
}
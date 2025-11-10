//! Boot handoff structures for custom UEFI bootloader

/// Boot information passed from bootloader to kernel
#[repr(C)]
pub struct BootInfo {
    /// Physical memory offset for accessing physical memory
    /// If 0, uses identity mapping (phys == virt)
    pub physical_memory_offset: Option<u64>,

    /// Memory regions from UEFI memory map
    pub memory_regions: MemoryRegions,

    /// Pre-initialized PageFrameAllocator (capability transfer)
    /// Bootloader creates the 8KB allocator to avoid kernel stack issues
    pub frame_allocator_addr: u64,

    /// Base physical address of managed memory region
    pub frame_base_addr: u64,

    /// Kernel mapping information (for creating fresh page tables)
    pub kernel_addr: KernelAddresses,
}

/// Kernel address layout
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct KernelAddresses {
    /// Kernel virtual base address (where sections start)
    pub virt_base: u64,
    /// Kernel physical base address (where sections are in RAM)
    pub phys_base: u64,
    /// Total kernel size (all sections)
    pub size: u64,
    /// Stack virtual address
    pub stack_virt: u64,
    /// Stack physical address
    pub stack_phys: u64,
    /// Stack size
    pub stack_size: u64,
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
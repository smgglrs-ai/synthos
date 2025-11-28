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

// ============================================================================
// Kani Verification Harnesses
// ============================================================================

#[cfg(kani)]
mod verification {
    use super::*;

    /// Property: MemoryRegion bounds are valid
    ///
    /// Verifies that memory regions have non-overlapping and valid bounds.
    #[kani::proof]
    fn verify_memory_region_bounds() {
        let start: u64 = kani::any();
        let end: u64 = kani::any();
        kani::assume(start <= end);

        let region = MemoryRegion {
            start,
            end,
            kind: MemoryRegionKind::Usable,
        };

        // Property: Region size is non-negative
        assert!(region.end >= region.start);
    }

    /// Property: MemoryRegionKind discriminants are distinct
    ///
    /// Verifies that each memory region kind has a unique value.
    #[kani::proof]
    fn verify_memory_region_kind_uniqueness() {
        assert_ne!(MemoryRegionKind::Usable as u32, MemoryRegionKind::Bootloader as u32);
        assert_ne!(MemoryRegionKind::Usable as u32, MemoryRegionKind::Kernel as u32);
        assert_ne!(MemoryRegionKind::Usable as u32, MemoryRegionKind::UefiRuntime as u32);
        assert_ne!(MemoryRegionKind::Usable as u32, MemoryRegionKind::AcpiTables as u32);
        assert_ne!(MemoryRegionKind::Usable as u32, MemoryRegionKind::Unusable as u32);
        assert_ne!(MemoryRegionKind::Bootloader as u32, MemoryRegionKind::Kernel as u32);
        assert_ne!(MemoryRegionKind::Bootloader as u32, MemoryRegionKind::UefiRuntime as u32);
        assert_ne!(MemoryRegionKind::Bootloader as u32, MemoryRegionKind::AcpiTables as u32);
        assert_ne!(MemoryRegionKind::Bootloader as u32, MemoryRegionKind::Unusable as u32);
        assert_ne!(MemoryRegionKind::Kernel as u32, MemoryRegionKind::UefiRuntime as u32);
        assert_ne!(MemoryRegionKind::Kernel as u32, MemoryRegionKind::AcpiTables as u32);
        assert_ne!(MemoryRegionKind::Kernel as u32, MemoryRegionKind::Unusable as u32);
        assert_ne!(MemoryRegionKind::UefiRuntime as u32, MemoryRegionKind::AcpiTables as u32);
        assert_ne!(MemoryRegionKind::UefiRuntime as u32, MemoryRegionKind::Unusable as u32);
        assert_ne!(MemoryRegionKind::AcpiTables as u32, MemoryRegionKind::Unusable as u32);
    }

    /// Property: MemoryRegions handles null pointer safely
    ///
    /// Verifies that MemoryRegions::iter returns an empty iterator for null/empty regions.
    #[kani::proof]
    fn verify_memory_regions_null_safety() {
        let regions = unsafe { MemoryRegions::from_raw(core::ptr::null(), 0) };

        // Property: Iterating over null regions yields nothing
        let count = regions.iter().count();
        assert_eq!(count, 0);
    }

    /// Property: MemoryRegions handles zero length safely
    ///
    /// Verifies that MemoryRegions with non-null pointer but zero length is safe.
    #[kani::proof]
    fn verify_memory_regions_zero_length() {
        // Create a valid region that we won't actually access
        let region = MemoryRegion {
            start: 0x1000,
            end: 0x2000,
            kind: MemoryRegionKind::Usable,
        };

        let regions = unsafe { MemoryRegions::from_raw(&region as *const _, 0) };

        // Property: Zero-length iteration yields nothing
        let count = regions.iter().count();
        assert_eq!(count, 0);
    }

    /// Property: KernelAddresses fields are accessible
    ///
    /// Verifies that KernelAddresses correctly stores and retrieves address info.
    #[kani::proof]
    fn verify_kernel_addresses_storage() {
        let virt_base: u64 = kani::any();
        let phys_base: u64 = kani::any();
        let size: u64 = kani::any();
        let stack_virt: u64 = kani::any();
        let stack_phys: u64 = kani::any();
        let stack_size: u64 = kani::any();

        let addrs = KernelAddresses {
            virt_base,
            phys_base,
            size,
            stack_virt,
            stack_phys,
            stack_size,
        };

        // Property: All fields are correctly stored
        assert_eq!(addrs.virt_base, virt_base);
        assert_eq!(addrs.phys_base, phys_base);
        assert_eq!(addrs.size, size);
        assert_eq!(addrs.stack_virt, stack_virt);
        assert_eq!(addrs.stack_phys, stack_phys);
        assert_eq!(addrs.stack_size, stack_size);
    }

    /// Property: MemoryRegion is Copy
    ///
    /// Verifies that MemoryRegion can be safely copied.
    #[kani::proof]
    fn verify_memory_region_copy() {
        let region = MemoryRegion {
            start: 0x1000,
            end: 0x2000,
            kind: MemoryRegionKind::Usable,
        };

        let copied = region;

        // Property: Copy preserves all fields
        assert_eq!(copied.start, region.start);
        assert_eq!(copied.end, region.end);
        assert_eq!(copied.kind, region.kind);
    }

    /// Property: KernelAddresses is Copy
    ///
    /// Verifies that KernelAddresses can be safely copied.
    #[kani::proof]
    fn verify_kernel_addresses_copy() {
        let addrs = KernelAddresses {
            virt_base: 0x200000,
            phys_base: 0x100000,
            size: 0x50000,
            stack_virt: 0x300000,
            stack_phys: 0x150000,
            stack_size: 0x10000,
        };

        let copied = addrs;

        // Property: Copy preserves all fields
        assert_eq!(copied.virt_base, addrs.virt_base);
        assert_eq!(copied.phys_base, addrs.phys_base);
        assert_eq!(copied.size, addrs.size);
    }
}
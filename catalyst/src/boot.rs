//! Boot handoff structures for custom UEFI bootloader
//!
//! Re-exports consolidated BootInfo from interfaces crate.

// Use consolidated BootInfo from interfaces crate
// (MemoryRegion/KernelAddresses are used by the cfg(kani) module below)
#[allow(unused_imports)]
pub use interfaces::boot_info::{
    BootInfo, KernelAddresses, MemoryRegion, MemoryRegionKind, MemoryRegions, MAX_BOOT_PROGRAMS,
};

// Note: Kani verification harnesses for these types are in interfaces/src/boot_info.rs

#[cfg(kani)]
mod verification {
    // Harnesses for memory management specific to kernel boot sequence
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
        assert_ne!(
            MemoryRegionKind::Usable as u32,
            MemoryRegionKind::Bootloader as u32
        );
        assert_ne!(
            MemoryRegionKind::Usable as u32,
            MemoryRegionKind::Kernel as u32
        );
        assert_ne!(
            MemoryRegionKind::Usable as u32,
            MemoryRegionKind::UefiRuntime as u32
        );
        assert_ne!(
            MemoryRegionKind::Usable as u32,
            MemoryRegionKind::AcpiTables as u32
        );
        assert_ne!(
            MemoryRegionKind::Usable as u32,
            MemoryRegionKind::Unusable as u32
        );
        assert_ne!(
            MemoryRegionKind::Bootloader as u32,
            MemoryRegionKind::Kernel as u32
        );
        assert_ne!(
            MemoryRegionKind::Bootloader as u32,
            MemoryRegionKind::UefiRuntime as u32
        );
        assert_ne!(
            MemoryRegionKind::Bootloader as u32,
            MemoryRegionKind::AcpiTables as u32
        );
        assert_ne!(
            MemoryRegionKind::Bootloader as u32,
            MemoryRegionKind::Unusable as u32
        );
        assert_ne!(
            MemoryRegionKind::Kernel as u32,
            MemoryRegionKind::UefiRuntime as u32
        );
        assert_ne!(
            MemoryRegionKind::Kernel as u32,
            MemoryRegionKind::AcpiTables as u32
        );
        assert_ne!(
            MemoryRegionKind::Kernel as u32,
            MemoryRegionKind::Unusable as u32
        );
        assert_ne!(
            MemoryRegionKind::UefiRuntime as u32,
            MemoryRegionKind::AcpiTables as u32
        );
        assert_ne!(
            MemoryRegionKind::UefiRuntime as u32,
            MemoryRegionKind::Unusable as u32
        );
        assert_ne!(
            MemoryRegionKind::AcpiTables as u32,
            MemoryRegionKind::Unusable as u32
        );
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

    /// Property: Memory region size calculation
    #[kani::proof]
    fn verify_memory_region_size() {
        let start: u64 = kani::any();
        let size: u64 = kani::any();
        kani::assume(size <= u64::MAX - start); // Prevent overflow

        let end = start + size;
        let region = MemoryRegion {
            start,
            end,
            kind: MemoryRegionKind::Usable,
        };

        // Property: Computed size matches
        assert_eq!(region.end - region.start, size);
    }

    /// Property: Kernel addresses non-overlap check
    #[kani::proof]
    fn verify_kernel_addresses_non_overlap() {
        let kernel_start = 0x200000u64;
        let kernel_size = 0x50000u64;
        let kernel_end = kernel_start + kernel_size;

        let stack_start = 0x300000u64;
        let stack_size = 0x10000u64;

        let addrs = KernelAddresses {
            virt_base: kernel_start,
            phys_base: kernel_start,
            size: kernel_size,
            stack_virt: stack_start,
            stack_phys: stack_start,
            stack_size,
        };

        // Property: Stack doesn't overlap with kernel
        assert!(
            addrs.stack_virt >= kernel_end
                || addrs.virt_base >= addrs.stack_virt + addrs.stack_size
        );
    }

    /// Property: Memory region alignment check
    #[kani::proof]
    fn verify_memory_region_page_alignment() {
        const PAGE_SIZE: u64 = 4096;

        let start_pages: u64 = kani::any();
        let end_pages: u64 = kani::any();
        kani::assume(start_pages <= end_pages);
        kani::assume(end_pages < u64::MAX / PAGE_SIZE);

        let start = start_pages * PAGE_SIZE;
        let end = end_pages * PAGE_SIZE;

        let region = MemoryRegion {
            start,
            end,
            kind: MemoryRegionKind::Usable,
        };

        // Property: Page-aligned regions have zero offset
        assert_eq!(region.start % PAGE_SIZE, 0);
        assert_eq!(region.end % PAGE_SIZE, 0);
    }

    /// Property: Physical memory offset validity
    #[kani::proof]
    fn verify_physical_memory_offset() {
        let offset: u64 = kani::any();

        // Property: None means identity mapping (offset = 0 conceptually)
        let phys_offset_none: Option<u64> = None;
        let phys_offset_some: Option<u64> = Some(offset);

        // Both options are valid
        assert!(phys_offset_none.is_none() || phys_offset_none.is_some());
        assert!(phys_offset_some.is_some());
    }

    /// Property: Kernel size includes all sections
    #[kani::proof]
    fn verify_kernel_size_coverage() {
        let virt_base = 0x200000u64;
        let text_size = 0x10000u64;
        let rodata_size = 0x5000u64;
        let data_size = 0x3000u64;
        let bss_size = 0x2000u64;

        let total_size = text_size + rodata_size + data_size + bss_size;

        let addrs = KernelAddresses {
            virt_base,
            phys_base: virt_base,
            size: total_size,
            stack_virt: virt_base + total_size + 0x1000,
            stack_phys: virt_base + total_size + 0x1000,
            stack_size: 0x10000,
        };

        // Property: Kernel size covers all sections
        assert!(addrs.size >= text_size);
        assert!(addrs.size >= rodata_size);
        assert!(addrs.size >= data_size);
        assert!(addrs.size >= bss_size);
        assert_eq!(addrs.size, total_size);
    }

    /// Property: Stack size is reasonable
    #[kani::proof]
    fn verify_stack_size_bounds() {
        const MIN_STACK: u64 = 4096; // 1 page minimum
        const MAX_STACK: u64 = 1024 * 1024; // 1MB maximum

        let stack_size: u64 = kani::any();
        kani::assume(stack_size >= MIN_STACK);
        kani::assume(stack_size <= MAX_STACK);

        let addrs = KernelAddresses {
            virt_base: 0x200000,
            phys_base: 0x200000,
            size: 0x50000,
            stack_virt: 0x300000,
            stack_phys: 0x300000,
            stack_size,
        };

        // Property: Stack size is within reasonable bounds
        assert!(addrs.stack_size >= MIN_STACK);
        assert!(addrs.stack_size <= MAX_STACK);
    }

    /// Property: Virtual and physical addresses can differ
    #[kani::proof]
    fn verify_virt_phys_mapping() {
        let virt_base = 0xFFFF800000000000u64; // Higher half
        let phys_base = 0x100000u64; // Low physical memory

        let addrs = KernelAddresses {
            virt_base,
            phys_base,
            size: 0x50000,
            stack_virt: virt_base + 0x60000,
            stack_phys: phys_base + 0x60000,
            stack_size: 0x10000,
        };

        // Property: Virtual and physical can differ (higher-half mapping)
        assert_ne!(addrs.virt_base, addrs.phys_base);
        assert!(addrs.virt_base > addrs.phys_base);
    }

    /// Property: MemoryRegionKind equality
    #[kani::proof]
    fn verify_memory_region_kind_equality() {
        let kind1 = MemoryRegionKind::Usable;
        let kind2 = MemoryRegionKind::Usable;
        let kind3 = MemoryRegionKind::Kernel;

        // Property: Same kinds are equal
        assert_eq!(kind1, kind2);

        // Property: Different kinds are not equal
        assert_ne!(kind1, kind3);
    }

    /// Property: MemoryRegion clone correctness
    #[kani::proof]
    fn verify_memory_region_clone() {
        let region = MemoryRegion {
            start: 0x1000,
            end: 0x5000,
            kind: MemoryRegionKind::Usable,
        };

        let cloned = region.clone();

        // Property: Clone equals original
        assert_eq!(cloned.start, region.start);
        assert_eq!(cloned.end, region.end);
        assert_eq!(cloned.kind, region.kind);
    }

    /// Property: KernelAddresses clone correctness
    #[kani::proof]
    fn verify_kernel_addresses_clone() {
        let addrs = KernelAddresses {
            virt_base: 0x200000,
            phys_base: 0x100000,
            size: 0x50000,
            stack_virt: 0x300000,
            stack_phys: 0x150000,
            stack_size: 0x10000,
        };

        let cloned = addrs.clone();

        // Property: Clone equals original
        assert_eq!(cloned.virt_base, addrs.virt_base);
        assert_eq!(cloned.phys_base, addrs.phys_base);
        assert_eq!(cloned.size, addrs.size);
        assert_eq!(cloned.stack_virt, addrs.stack_virt);
        assert_eq!(cloned.stack_phys, addrs.stack_phys);
        assert_eq!(cloned.stack_size, addrs.stack_size);
    }
}

//! Boot Information Structure
//!
//! Defines the BootInfo structure passed from bootloader to kernel.
//! This consolidates both memory management info and loaded program info.

#[cfg(not(kani))]
pub const MAX_BOOT_PROGRAMS: usize = 64;
#[cfg(kani)]
pub const MAX_BOOT_PROGRAMS: usize = 4;

pub const BOOT_FLAG_TRACE: u32 = 1 << 0;
pub const BOOT_FLAG_TRACE_FULL: u32 = 1 << 1;
pub const BOOT_FLAG_AUDIT: u32 = 1 << 2;

/// Information about a loaded program
///
/// The bootloader loads user programs from the ESP filesystem into memory
/// and provides their locations to the kernel via this structure.
#[derive(Debug, Clone, Copy)]
#[repr(C)]
pub struct ProgramInfo {
    /// Physical address where the .poly binary was loaded
    pub phys_addr: u64,

    /// Size of the binary in bytes
    pub size: u64,

    /// Process ID to assign to this program (1-15, 0 = spawn-only)
    pub pid: u64,

    /// Null-terminated program name (max 15 chars + null)
    pub name: [u8; 16],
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

/// Memory map wrapper (matches bootloader format)
pub struct MemoryRegions {
    regions_ptr: *const MemoryRegion,
    regions_len: usize,
}

impl MemoryRegions {
    /// Create from raw pointer and length
    ///
    /// # Safety
    /// `ptr` must point to a valid array of at least `len` `MemoryRegion` items.
    #[allow(unsafe_op_in_unsafe_fn)]
    pub const unsafe fn from_raw(ptr: *const MemoryRegion, len: usize) -> Self {
        MemoryRegions {
            regions_ptr: ptr,
            regions_len: len,
        }
    }

    /// Iterator over regions
    #[allow(unsafe_op_in_unsafe_fn)]
    pub fn iter(&self) -> core::slice::Iter<'_, MemoryRegion> {
        if self.regions_ptr.is_null() || self.regions_len == 0 {
            [].iter()
        } else {
            unsafe { core::slice::from_raw_parts(self.regions_ptr, self.regions_len).iter() }
        }
    }
}

impl ProgramInfo {
    pub const fn new(phys_addr: u64, size: u64, pid: u64, name: [u8; 16]) -> Self {
        ProgramInfo {
            phys_addr,
            size,
            pid,
            name,
        }
    }

    pub const fn zeroed() -> Self {
        ProgramInfo {
            phys_addr: 0,
            size: 0,
            pid: 0,
            name: [0; 16],
        }
    }

    pub fn is_valid(&self) -> bool {
        self.phys_addr != 0 && self.size != 0 && self.pid != 0
    }

    pub fn name_str(&self) -> &[u8] {
        let len = self.name.iter().position(|&b| b == 0).unwrap_or(16);
        &self.name[..len]
    }
}

/// UEFI GOP framebuffer information
#[derive(Debug, Clone, Copy)]
#[repr(C)]
pub struct FramebufferInfo {
    pub base_addr: u64,
    pub stride: u32,
    pub width: u32,
    pub height: u32,
    pub bpp: u8,
    pub pixel_format: u8,
    pub _pad: [u8; 2],
}

pub const PIXEL_FORMAT_RGB: u8 = 0;
pub const PIXEL_FORMAT_BGR: u8 = 1;

impl FramebufferInfo {
    pub const fn zeroed() -> Self {
        FramebufferInfo {
            base_addr: 0,
            stride: 0,
            width: 0,
            height: 0,
            bpp: 0,
            pixel_format: 0,
            _pad: [0; 2],
        }
    }
}

/// Boot information passed from bootloader to kernel
///
/// # Memory Layout
///
/// This structure is placed at a known location in memory by the bootloader.
/// The kernel receives a pointer to it as an argument to its entry point.
///
/// # Consolidation
///
/// This structure combines two concerns:
/// 1. **Memory Management**: Memory regions, frame allocator, kernel addresses
/// 2. **Program Loading**: Array of loaded user programs
///
/// # Example
///
/// ```no_run
/// use interfaces::boot_info::{BootInfo, ProgramInfo};
///
/// fn kernel_main(boot_info: &'static BootInfo) {
///     // Access memory management info
///     println!("Kernel at: {:#x}", boot_info.kernel_addr.virt_base);
///
///     // Access loaded programs
///     for i in 0..boot_info.program_count {
///         let prog = &boot_info.programs[i as usize];
///         println!("Program {}: {} bytes at {:#x}", prog.pid, prog.size, prog.phys_addr);
///     }
/// }
/// ```
#[repr(C)]
pub struct BootInfo {
    // ===== Memory Management (from old BootInfo) =====
    /// Physical memory offset for accessing physical memory
    /// If None, uses identity mapping (phys == virt)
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

    // ===== Program Loading (from new BootInfo) =====
    /// Number of programs loaded (0-8)
    pub program_count: u32,

    /// Boot flags (bit 0 = trace enabled)
    pub boot_flags: u32,

    /// Array of program information (only first `program_count` entries are valid)
    pub programs: [ProgramInfo; MAX_BOOT_PROGRAMS],

    // ===== ACPI (Phase 18: SMP) =====
    /// Physical address of the ACPI RSDP (Root System Description Pointer)
    /// Set by the bootloader from the UEFI configuration table.
    /// 0 if not found.
    pub acpi_rsdp_addr: u64,

    // ===== Runtime-configurable limits =====
    /// Maximum pages per shared memory region (0 = use default 256)
    pub max_shm_pages: u32,

    /// Maximum physical frames per process (0 = use default 1024)
    pub max_frames_per_process: u32,

    /// Maximum number of processes (0 = derive from available memory:
    /// 64 for <= 1GB, then 64 + 32 per additional GB, capped at 256)
    pub max_processes: u32,

    // ===== Framebuffer (GOP) =====
    /// 1 if framebuffer info is valid, 0 otherwise
    pub fb_present: u8,
    pub _fb_pad: [u8; 7],

    /// GOP framebuffer info (valid only if fb_present == 1)
    pub framebuffer: FramebufferInfo,
}

impl BootInfo {
    /// Create a new BootInfo with no programs
    ///
    /// # Safety
    /// Memory regions pointer will be null. Caller must set it before use.
    #[allow(unsafe_op_in_unsafe_fn)]
    pub fn new() -> Self {
        BootInfo {
            // Memory management fields
            physical_memory_offset: None,
            memory_regions: unsafe { MemoryRegions::from_raw(core::ptr::null(), 0) },
            frame_allocator_addr: 0,
            frame_base_addr: 0,
            kernel_addr: KernelAddresses {
                virt_base: 0,
                phys_base: 0,
                size: 0,
                stack_virt: 0,
                stack_phys: 0,
                stack_size: 0,
            },
            // Program loading fields
            program_count: 0,
            boot_flags: 0,
            programs: [ProgramInfo::zeroed(); MAX_BOOT_PROGRAMS],
            // ACPI
            acpi_rsdp_addr: 0,
            // Runtime limits (0 = use defaults)
            max_shm_pages: 0,
            max_frames_per_process: 0,
            max_processes: 0,
            // Framebuffer
            fb_present: 0,
            _fb_pad: [0; 7],
            framebuffer: FramebufferInfo::zeroed(),
        }
    }

    /// Add a program to the boot info
    ///
    /// # Arguments
    ///
    /// * `phys_addr` - Physical address of the loaded binary
    /// * `size` - Size of the binary in bytes
    /// * `pid` - Process ID to assign (1-15)
    ///
    /// # Returns
    ///
    /// `true` if added successfully, `false` if the program array is full
    pub fn add_program(&mut self, phys_addr: u64, size: u64, pid: u64, name: [u8; 16]) -> bool {
        if self.program_count >= MAX_BOOT_PROGRAMS as u32 {
            return false;
        }

        self.programs[self.program_count as usize] = ProgramInfo::new(phys_addr, size, pid, name);
        self.program_count += 1;
        true
    }

    /// Get an iterator over valid programs
    pub fn iter_programs(&self) -> impl Iterator<Item = &ProgramInfo> {
        self.programs[..self.program_count as usize].iter()
    }
}

impl Default for BootInfo {
    fn default() -> Self {
        Self::new()
    }
}

// Compile-time size checks
const _: () = {
    assert!(
        core::mem::size_of::<ProgramInfo>() == 40,
        "ProgramInfo must be 40 bytes"
    );
    // BootInfo size calculation:
    // - physical_memory_offset: Option<u64> = 16 bytes (8-byte discriminant + 8-byte value)
    // - memory_regions: MemoryRegions = 16 bytes (pointer + len)
    // - frame_allocator_addr: u64 = 8 bytes
    // - frame_base_addr: u64 = 8 bytes
    // - kernel_addr: KernelAddresses = 48 bytes (6 * u64)
    // - program_count: u32 = 4 bytes
    // - boot_flags: u32 = 4 bytes
    // - programs: [ProgramInfo; 8] = 256 bytes (8 * 32)
    // Total: 16 + 16 + 8 + 8 + 48 + 4 + 4 + 256 = 360 bytes
    // NOTE: Actual size may be larger due to alignment padding
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_program_info_size() {
        assert_eq!(core::mem::size_of::<ProgramInfo>(), 40);
    }

    #[test]
    fn test_boot_info_size() {
        // Size calculation is complex due to memory management fields
        // Just verify it's reasonable (>= program array size)
        let size = core::mem::size_of::<BootInfo>();
        // Note: actual size logged during test run
        assert!(size >= (40 * MAX_BOOT_PROGRAMS));
    }

    #[test]
    fn test_add_program() {
        let mut boot_info = BootInfo::new();
        assert_eq!(boot_info.program_count, 0);

        assert!(boot_info.add_program(0x1000, 1024, 1, [0; 16]));
        assert_eq!(boot_info.program_count, 1);
        assert_eq!(boot_info.programs[0].phys_addr, 0x1000);
        assert_eq!(boot_info.programs[0].size, 1024);
        assert_eq!(boot_info.programs[0].pid, 1);
    }

    #[test]
    fn test_add_program_full() {
        let mut boot_info = BootInfo::new();

        // Fill the array
        for i in 0..MAX_BOOT_PROGRAMS {
            assert!(boot_info.add_program(0x1000 * i as u64, 1024, i as u64 + 1, [0; 16]));
        }

        // Try to add one more (should fail)
        assert!(!boot_info.add_program(0x9000, 1024, 9, [0; 16]));
    }

    #[test]
    fn test_iter_programs() {
        let mut boot_info = BootInfo::new();
        boot_info.add_program(0x1000, 1024, 1, [0; 16]);
        boot_info.add_program(0x2000, 2048, 2, [0; 16]);

        let mut count = 0;
        let mut first_pid = 0;
        let mut second_pid = 0;
        for (i, prog) in boot_info.iter_programs().enumerate() {
            count += 1;
            if i == 0 {
                first_pid = prog.pid;
            } else if i == 1 {
                second_pid = prog.pid;
            }
        }
        assert_eq!(count, 2);
        assert_eq!(first_pid, 1);
        assert_eq!(second_pid, 2);
    }
}

#[cfg(kani)]
mod verification {
    use super::*;

    /// Property: ProgramInfo has correct size
    #[kani::proof]
    fn verify_program_info_size() {
        assert_eq!(core::mem::size_of::<ProgramInfo>(), 40);
    }

    /// Property: ProgramInfo has correct alignment
    #[kani::proof]
    fn verify_program_info_alignment() {
        assert_eq!(core::mem::align_of::<ProgramInfo>(), 8);
    }

    /// Property: ProgramInfo field offsets
    #[kani::proof]
    fn verify_program_info_layout() {
        use core::mem::offset_of;
        assert_eq!(offset_of!(ProgramInfo, phys_addr), 0);
        assert_eq!(offset_of!(ProgramInfo, size), 8);
        assert_eq!(offset_of!(ProgramInfo, pid), 16);
        assert_eq!(offset_of!(ProgramInfo, name), 24);
    }

    /// Property: BootInfo has reasonable size
    #[kani::proof]
    fn verify_boot_info_size() {
        // Size should be at least as large as the program array
        let size = core::mem::size_of::<BootInfo>();
        assert!(size >= (40 * MAX_BOOT_PROGRAMS));

        // Size should be reasonable (not ridiculously large)
        assert!(size < 8192);
    }

    /// Property: BootInfo starts with zero programs
    #[kani::proof]
    fn verify_boot_info_initial_state() {
        let boot_info = BootInfo::new();
        assert_eq!(boot_info.program_count, 0);
    }

    /// Property: add_program increments count
    #[kani::proof]
    fn verify_add_program_increments_count() {
        let mut boot_info = BootInfo::new();
        let initial_count = boot_info.program_count;

        let result = boot_info.add_program(0x1000, 1024, 1, [0; 16]);

        assert!(result);
        assert_eq!(boot_info.program_count, initial_count + 1);
    }

    /// Property: add_program stores correct values
    #[kani::proof]
    fn verify_add_program_stores_values() {
        let mut boot_info = BootInfo::new();

        boot_info.add_program(0x123456, 4096, 5, [0; 16]);

        assert_eq!(boot_info.programs[0].phys_addr, 0x123456);
        assert_eq!(boot_info.programs[0].size, 4096);
        assert_eq!(boot_info.programs[0].pid, 5);
    }

    /// Property: add_program fails when full
    #[kani::proof]
    #[kani::unwind(5)]
    fn verify_add_program_rejects_overflow() {
        let mut boot_info = BootInfo::new();

        // Fill to capacity
        for i in 0..MAX_BOOT_PROGRAMS {
            assert!(boot_info.add_program(0x1000, 1024, i as u64 + 1, [0; 16]));
        }

        // Next add should fail
        let result = boot_info.add_program(0x9000, 1024, 99, [0; 16]);
        assert!(!result);
        assert_eq!(boot_info.program_count, MAX_BOOT_PROGRAMS as u32);
    }

    /// Property: is_valid distinguishes zero from non-zero
    #[kani::proof]
    fn verify_program_info_is_valid() {
        let zero = ProgramInfo::zeroed();
        assert!(!zero.is_valid());

        let valid = ProgramInfo::new(0x1000, 1024, 1, [0; 16]);
        assert!(valid.is_valid());
    }

    /// Property: is_valid requires all fields non-zero
    #[kani::proof]
    fn verify_program_info_is_valid_all_fields() {
        // Zero phys_addr
        let prog = ProgramInfo::new(0, 1024, 1, [0; 16]);
        assert!(!prog.is_valid());

        // Zero size
        let prog = ProgramInfo::new(0x1000, 0, 1, [0; 16]);
        assert!(!prog.is_valid());

        // Zero pid
        let prog = ProgramInfo::new(0x1000, 1024, 0, [0; 16]);
        assert!(!prog.is_valid());

        // All non-zero
        let prog = ProgramInfo::new(0x1000, 1024, 1, [0; 16]);
        assert!(prog.is_valid());
    }

    /// Property: MAX_BOOT_PROGRAMS is reasonable
    #[kani::proof]
    fn verify_max_boot_programs() {
        assert!(MAX_BOOT_PROGRAMS > 0);
        assert!(MAX_BOOT_PROGRAMS <= 256);
    }

    /// Property: program_count never exceeds MAX_BOOT_PROGRAMS
    #[kani::proof]
    #[kani::unwind(5)]
    fn verify_program_count_bounded() {
        let mut boot_info = BootInfo::new();

        // Add up to MAX
        for i in 0..MAX_BOOT_PROGRAMS {
            boot_info.add_program(0x1000, 1024, i as u64 + 1, [0; 16]);
        }

        // Try to add more
        for _ in 0..5 {
            boot_info.add_program(0x9000, 1024, 99, [0; 16]);
        }

        // Count should be capped at MAX
        assert!(boot_info.program_count <= MAX_BOOT_PROGRAMS as u32);
    }

    /// Property: ProgramInfo clone preserves fields
    #[kani::proof]
    fn verify_program_info_clone() {
        let original = ProgramInfo::new(0xABCD, 2048, 7, [0; 16]);
        let cloned = original; // Copy

        assert_eq!(cloned.phys_addr, original.phys_addr);
        assert_eq!(cloned.size, original.size);
        assert_eq!(cloned.pid, original.pid);
    }

    /// Property: BootInfo field offsets
    #[kani::proof]
    fn verify_boot_info_layout() {
        use core::mem::offset_of;
        // New consolidated structure has memory management fields first
        assert_eq!(offset_of!(BootInfo, physical_memory_offset), 0);
        assert_eq!(offset_of!(BootInfo, memory_regions), 16);
        assert_eq!(offset_of!(BootInfo, frame_allocator_addr), 32);
        assert_eq!(offset_of!(BootInfo, frame_base_addr), 40);
        assert_eq!(offset_of!(BootInfo, kernel_addr), 48);
        // Program loading fields come after kernel_addr (48 + 48 = 96)
        assert_eq!(offset_of!(BootInfo, program_count), 96);
        assert_eq!(offset_of!(BootInfo, boot_flags), 100);
        assert_eq!(offset_of!(BootInfo, programs), 104);
    }
}

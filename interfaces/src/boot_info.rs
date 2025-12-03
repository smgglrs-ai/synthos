//! Boot Information Structure
//!
//! Defines the BootInfo structure passed from bootloader to kernel.
//! This allows the bootloader to communicate loaded program locations
//! to the kernel for multi-process initialization.

/// Maximum number of programs that can be loaded at boot
pub const MAX_BOOT_PROGRAMS: usize = 8;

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

    /// Process ID to assign to this program (1-15)
    pub pid: u64,

    /// Reserved for future use (padding to 32 bytes)
    _reserved: u64,
}

impl ProgramInfo {
    /// Create a new ProgramInfo
    pub const fn new(phys_addr: u64, size: u64, pid: u64) -> Self {
        ProgramInfo {
            phys_addr,
            size,
            pid,
            _reserved: 0,
        }
    }

    /// Create a zeroed (unused) ProgramInfo
    pub const fn zeroed() -> Self {
        ProgramInfo {
            phys_addr: 0,
            size: 0,
            pid: 0,
            _reserved: 0,
        }
    }

    /// Check if this program info is valid (non-zero)
    pub fn is_valid(&self) -> bool {
        self.phys_addr != 0 && self.size != 0 && self.pid != 0
    }
}

/// Boot information passed from bootloader to kernel
///
/// # Memory Layout
///
/// This structure is placed at a known location in memory by the bootloader.
/// The kernel receives a pointer to it as an argument to its entry point.
///
/// # Example
///
/// ```no_run
/// use interfaces::boot_info::{BootInfo, ProgramInfo};
///
/// fn kernel_main(boot_info: &'static BootInfo) {
///     for i in 0..boot_info.program_count {
///         let prog = &boot_info.programs[i as usize];
///         println!("Program {}: {} bytes at {:#x}", prog.pid, prog.size, prog.phys_addr);
///     }
/// }
/// ```
#[derive(Debug)]
#[repr(C)]
pub struct BootInfo {
    /// Number of programs loaded (0-8)
    pub program_count: u32,

    /// Reserved for alignment and future use
    _reserved: u32,

    /// Array of program information (only first `program_count` entries are valid)
    pub programs: [ProgramInfo; MAX_BOOT_PROGRAMS],
}

impl BootInfo {
    /// Create a new BootInfo with no programs
    pub const fn new() -> Self {
        BootInfo {
            program_count: 0,
            _reserved: 0,
            programs: [ProgramInfo::zeroed(); MAX_BOOT_PROGRAMS],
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
    pub fn add_program(&mut self, phys_addr: u64, size: u64, pid: u64) -> bool {
        if self.program_count >= MAX_BOOT_PROGRAMS as u32 {
            return false;
        }

        self.programs[self.program_count as usize] = ProgramInfo::new(phys_addr, size, pid);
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
    assert!(core::mem::size_of::<ProgramInfo>() == 32, "ProgramInfo must be 32 bytes");
    assert!(core::mem::size_of::<BootInfo>() == 8 + (32 * MAX_BOOT_PROGRAMS), "BootInfo size mismatch");
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_program_info_size() {
        assert_eq!(core::mem::size_of::<ProgramInfo>(), 32);
    }

    #[test]
    fn test_boot_info_size() {
        assert_eq!(core::mem::size_of::<BootInfo>(), 8 + (32 * 8));
    }

    #[test]
    fn test_add_program() {
        let mut boot_info = BootInfo::new();
        assert_eq!(boot_info.program_count, 0);

        assert!(boot_info.add_program(0x1000, 1024, 1));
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
            assert!(boot_info.add_program(0x1000 * i as u64, 1024, i as u64 + 1));
        }

        // Try to add one more (should fail)
        assert!(!boot_info.add_program(0x9000, 1024, 9));
    }

    #[test]
    fn test_iter_programs() {
        let mut boot_info = BootInfo::new();
        boot_info.add_program(0x1000, 1024, 1);
        boot_info.add_program(0x2000, 2048, 2);

        let programs: Vec<_> = boot_info.iter_programs().collect();
        assert_eq!(programs.len(), 2);
        assert_eq!(programs[0].pid, 1);
        assert_eq!(programs[1].pid, 2);
    }
}

#[cfg(kani)]
mod verification {
    use super::*;

    /// Property: ProgramInfo has correct size
    #[kani::proof]
    fn verify_program_info_size() {
        assert_eq!(core::mem::size_of::<ProgramInfo>(), 32);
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
        assert_eq!(offset_of!(ProgramInfo, _reserved), 24);
    }

    /// Property: BootInfo has correct size
    #[kani::proof]
    fn verify_boot_info_size() {
        // program_count (4) + _reserved (4) + programs array (8 * 32)
        assert_eq!(core::mem::size_of::<BootInfo>(), 8 + (32 * MAX_BOOT_PROGRAMS));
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

        let result = boot_info.add_program(0x1000, 1024, 1);

        assert!(result);
        assert_eq!(boot_info.program_count, initial_count + 1);
    }

    /// Property: add_program stores correct values
    #[kani::proof]
    fn verify_add_program_stores_values() {
        let mut boot_info = BootInfo::new();

        boot_info.add_program(0x123456, 4096, 5);

        assert_eq!(boot_info.programs[0].phys_addr, 0x123456);
        assert_eq!(boot_info.programs[0].size, 4096);
        assert_eq!(boot_info.programs[0].pid, 5);
    }

    /// Property: add_program fails when full
    #[kani::proof]
    #[kani::unwind(9)]
    fn verify_add_program_rejects_overflow() {
        let mut boot_info = BootInfo::new();

        // Fill to capacity
        for i in 0..MAX_BOOT_PROGRAMS {
            assert!(boot_info.add_program(0x1000, 1024, i as u64 + 1));
        }

        // Next add should fail
        let result = boot_info.add_program(0x9000, 1024, 99);
        assert!(!result);
        assert_eq!(boot_info.program_count, MAX_BOOT_PROGRAMS as u32);
    }

    /// Property: is_valid distinguishes zero from non-zero
    #[kani::proof]
    fn verify_program_info_is_valid() {
        let zero = ProgramInfo::zeroed();
        assert!(!zero.is_valid());

        let valid = ProgramInfo::new(0x1000, 1024, 1);
        assert!(valid.is_valid());
    }

    /// Property: is_valid requires all fields non-zero
    #[kani::proof]
    fn verify_program_info_is_valid_all_fields() {
        // Zero phys_addr
        let prog = ProgramInfo::new(0, 1024, 1);
        assert!(!prog.is_valid());

        // Zero size
        let prog = ProgramInfo::new(0x1000, 0, 1);
        assert!(!prog.is_valid());

        // Zero pid
        let prog = ProgramInfo::new(0x1000, 1024, 0);
        assert!(!prog.is_valid());

        // All non-zero
        let prog = ProgramInfo::new(0x1000, 1024, 1);
        assert!(prog.is_valid());
    }

    /// Property: MAX_BOOT_PROGRAMS is reasonable
    #[kani::proof]
    fn verify_max_boot_programs() {
        assert_eq!(MAX_BOOT_PROGRAMS, 8);
        assert!(MAX_BOOT_PROGRAMS > 0);
        assert!(MAX_BOOT_PROGRAMS <= 256);
    }

    /// Property: program_count never exceeds MAX_BOOT_PROGRAMS
    #[kani::proof]
    #[kani::unwind(9)]
    fn verify_program_count_bounded() {
        let mut boot_info = BootInfo::new();

        // Add up to MAX
        for i in 0..MAX_BOOT_PROGRAMS {
            boot_info.add_program(0x1000, 1024, i as u64 + 1);
        }

        // Try to add more
        for _ in 0..5 {
            boot_info.add_program(0x9000, 1024, 99);
        }

        // Count should be capped at MAX
        assert!(boot_info.program_count <= MAX_BOOT_PROGRAMS as u32);
    }

    /// Property: ProgramInfo clone preserves fields
    #[kani::proof]
    fn verify_program_info_clone() {
        let original = ProgramInfo::new(0xABCD, 2048, 7);
        let cloned = original;  // Copy

        assert_eq!(cloned.phys_addr, original.phys_addr);
        assert_eq!(cloned.size, original.size);
        assert_eq!(cloned.pid, original.pid);
    }

    /// Property: BootInfo field offsets
    #[kani::proof]
    fn verify_boot_info_layout() {
        use core::mem::offset_of;
        assert_eq!(offset_of!(BootInfo, program_count), 0);
        assert_eq!(offset_of!(BootInfo, _reserved), 4);
        assert_eq!(offset_of!(BootInfo, programs), 8);
    }
}

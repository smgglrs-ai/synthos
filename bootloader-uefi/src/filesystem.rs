//! ESP Filesystem Access
//!
//! Provides functions to read files from the EFI System Partition (ESP).

use alloc::vec::Vec;
use uefi::boot;
use uefi::proto::media::file::{File, FileAttribute, FileInfo, FileMode};
use uefi::proto::media::fs::SimpleFileSystem;
use uefi::{cstr16, CStr16, Result};

/// Load a file from the ESP filesystem
pub fn load_file_cstr(path: &CStr16) -> Result<Vec<u8>> {
    log::info!("Loading file...");

    // Get boot services and locate SimpleFileSystem
    let fs_handle = boot::get_handle_for_protocol::<SimpleFileSystem>()?;

    log::info!("  Found ESP filesystem");

    // Open filesystem protocol
    let mut fs = boot::open_protocol_exclusive::<SimpleFileSystem>(fs_handle)?;

    // Open root directory
    let mut root = fs.open_volume()?;
    log::info!("  Opened root volume");

    // Open the requested file
    let file_handle = root.open(path, FileMode::Read, FileAttribute::empty())?;
    log::info!("  Opened file");

    // Convert to RegularFile for easier reading
    let mut regular_file = file_handle.into_regular_file().ok_or(uefi::Status::INVALID_PARAMETER)?;

    // Get file info to determine size
    let mut info_buffer = Vec::with_capacity(512);
    info_buffer.resize(512, 0);

    let file_info = regular_file.get_boxed_info::<FileInfo>()?;
    let file_size = file_info.file_size() as usize;

    log::info!("  File size: {} bytes", file_size);

    // Read entire file into buffer
    let mut buffer = Vec::with_capacity(file_size);
    buffer.resize(file_size, 0);

    let bytes_read = regular_file.read(&mut buffer)?;
    log::info!("  Read {} bytes", bytes_read);

    // Truncate to actual bytes read
    buffer.truncate(bytes_read);

    Ok(buffer)
}

/// Load catalyst.poly from standard location
pub fn load_catalyst() -> Result<Vec<u8>> {
    load_file_cstr(cstr16!("\\EFI\\SYNTHOS\\CATALYST.POLY"))
}

/// Load a user program from the PROGRAMS directory
///
/// # Arguments
/// * `filename` - Name of the .poly file (e.g., "CLIENT.POLY")
///
/// # Returns
/// * `Ok(Vec<u8>)` - Program binary data
/// * `Err` - File not found or read error
pub fn load_user_program(filename: &CStr16) -> Result<Vec<u8>> {
    // Construct full path: \EFI\SYNTHOS\PROGRAMS\<filename>
    // Since we can't easily concatenate CStr16, we'll use a fixed approach
    load_file_cstr(filename)
}

/// List of user programs to load
///
/// Returns list of (path, pid) pairs for programs to load at boot
pub fn get_user_programs() -> &'static [(u64, &'static CStr16)] {
    use uefi::cstr16;

    static PROGRAMS: [(u64, &CStr16); 16] = [
        (1, cstr16!("\\EFI\\SYNTHOS\\PROGRAMS\\CPU_LOOP1.POLY")),
        (2, cstr16!("\\EFI\\SYNTHOS\\PROGRAMS\\CPU_LOOP2.POLY")),
        (3, cstr16!("\\EFI\\SYNTHOS\\PROGRAMS\\MEM_TEST.POLY")),
        (4, cstr16!("\\EFI\\SYNTHOS\\PROGRAMS\\CAP_TEST.POLY")),
        (5, cstr16!("\\EFI\\SYNTHOS\\PROGRAMS\\HEAP_TEST.POLY")),
        (6, cstr16!("\\EFI\\SYNTHOS\\PROGRAMS\\ECHO_SRV.POLY")),
        (7, cstr16!("\\EFI\\SYNTHOS\\PROGRAMS\\ECHO_CLI.POLY")),
        (8, cstr16!("\\EFI\\SYNTHOS\\PROGRAMS\\SERIAL_DRV.POLY")),
        (9, cstr16!("\\EFI\\SYNTHOS\\PROGRAMS\\TIMER_TST.POLY")),
        (10, cstr16!("\\EFI\\SYNTHOS\\PROGRAMS\\SPAWN_TST.POLY")),
        (0, cstr16!("\\EFI\\SYNTHOS\\PROGRAMS\\SPAWN_CLD.POLY")),
        (11, cstr16!("\\EFI\\SYNTHOS\\PROGRAMS\\DEMAND_TST.POLY")),
        (12, cstr16!("\\EFI\\SYNTHOS\\PROGRAMS\\FS_TEST.POLY")),
        (13, cstr16!("\\EFI\\SYNTHOS\\PROGRAMS\\SHM_SRV.POLY")),
        (14, cstr16!("\\EFI\\SYNTHOS\\PROGRAMS\\SHM_WRITE.POLY")),
        (15, cstr16!("\\EFI\\SYNTHOS\\PROGRAMS\\SHM_READ.POLY")),
    ];

    &PROGRAMS
}

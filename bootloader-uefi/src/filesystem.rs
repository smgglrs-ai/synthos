//! ESP Filesystem Access
//!
//! Provides functions to read files from the EFI System Partition (ESP).

use alloc::vec;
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
    let mut regular_file = file_handle
        .into_regular_file()
        .ok_or(uefi::Status::INVALID_PARAMETER)?;

    // Get file info to determine size
    let mut info_buffer = vec![0u8; 512];

    let file_info = regular_file.get_boxed_info::<FileInfo>()?;
    let file_size = file_info.file_size() as usize;

    log::info!("  File size: {} bytes", file_size);

    // Read entire file into buffer
    let mut buffer = vec![0u8; file_size];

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
/// Returns list of (pid, path, name) tuples for programs to load at boot.
/// Names are lowercase identifiers used by Primer for dependency resolution.
pub fn get_user_programs() -> &'static [(u64, &'static CStr16, &'static [u8])] {
    use uefi::cstr16;

    static PROGRAMS: [(u64, &CStr16, &[u8]); 37] = [
        (
            0,
            cstr16!("\\EFI\\SYNTHOS\\PROGRAMS\\CPU_LOOP1.POLY"),
            b"cpu_loop1",
        ),
        (
            0,
            cstr16!("\\EFI\\SYNTHOS\\PROGRAMS\\CPU_LOOP2.POLY"),
            b"cpu_loop2",
        ),
        (
            0,
            cstr16!("\\EFI\\SYNTHOS\\PROGRAMS\\MEM_TEST.POLY"),
            b"mem_test",
        ),
        (
            0,
            cstr16!("\\EFI\\SYNTHOS\\PROGRAMS\\CAP_TEST.POLY"),
            b"cap_test",
        ),
        (
            0,
            cstr16!("\\EFI\\SYNTHOS\\PROGRAMS\\HEAP_TEST.POLY"),
            b"heap_test",
        ),
        (
            0,
            cstr16!("\\EFI\\SYNTHOS\\PROGRAMS\\ECHO_SRV.POLY"),
            b"echo_srv",
        ),
        (
            0,
            cstr16!("\\EFI\\SYNTHOS\\PROGRAMS\\ECHO_CLI.POLY"),
            b"echo_cli",
        ),
        (
            0,
            cstr16!("\\EFI\\SYNTHOS\\PROGRAMS\\SERIAL_DRV.POLY"),
            b"serial_drv",
        ),
        (
            0,
            cstr16!("\\EFI\\SYNTHOS\\PROGRAMS\\TIMER_TST.POLY"),
            b"timer_tst",
        ),
        (
            0,
            cstr16!("\\EFI\\SYNTHOS\\PROGRAMS\\SPAWN_TST.POLY"),
            b"spawn_tst",
        ),
        (
            0,
            cstr16!("\\EFI\\SYNTHOS\\PROGRAMS\\SPAWN_CLD.POLY"),
            b"spawn_cld",
        ),
        (
            0,
            cstr16!("\\EFI\\SYNTHOS\\PROGRAMS\\DEMAND_TST.POLY"),
            b"demand_tst",
        ),
        (
            0,
            cstr16!("\\EFI\\SYNTHOS\\PROGRAMS\\FS_TEST.POLY"),
            b"fs_test",
        ),
        (
            0,
            cstr16!("\\EFI\\SYNTHOS\\PROGRAMS\\SHM_SRV.POLY"),
            b"shm_srv",
        ),
        (
            0,
            cstr16!("\\EFI\\SYNTHOS\\PROGRAMS\\SHM_WRITE.POLY"),
            b"shm_write",
        ),
        (
            0,
            cstr16!("\\EFI\\SYNTHOS\\PROGRAMS\\SHM_READ.POLY"),
            b"shm_read",
        ),
        (
            0,
            cstr16!("\\EFI\\SYNTHOS\\PROGRAMS\\INTENT_TST.POLY"),
            b"intent_tst",
        ),
        (
            0,
            cstr16!("\\EFI\\SYNTHOS\\PROGRAMS\\BLK_DRV.POLY"),
            b"blk_drv",
        ),
        (
            0,
            cstr16!("\\EFI\\SYNTHOS\\PROGRAMS\\NET_DRV.POLY"),
            b"net_drv",
        ),
        (
            0,
            cstr16!("\\EFI\\SYNTHOS\\PROGRAMS\\BLK_TEST.POLY"),
            b"blk_test",
        ),
        (
            0,
            cstr16!("\\EFI\\SYNTHOS\\PROGRAMS\\STORAGE.POLY"),
            b"storage",
        ),
        (
            0,
            cstr16!("\\EFI\\SYNTHOS\\PROGRAMS\\IFC_TEST.POLY"),
            b"ifc_test",
        ),
        (
            0,
            cstr16!("\\EFI\\SYNTHOS\\PROGRAMS\\NET_TEST.POLY"),
            b"net_test",
        ),
        (
            0,
            cstr16!("\\EFI\\SYNTHOS\\PROGRAMS\\FS_STRESS.POLY"),
            b"fs_stres",
        ),
        (
            0,
            cstr16!("\\EFI\\SYNTHOS\\PROGRAMS\\POLICY.POLY"),
            b"policy",
        ),
        (
            0,
            cstr16!("\\EFI\\SYNTHOS\\PROGRAMS\\FB_TEST.POLY"),
            b"fb_test",
        ),
        (
            0,
            cstr16!("\\EFI\\SYNTHOS\\PROGRAMS\\KBD_DRV.POLY"),
            b"kbd_drv",
        ),
        (
            0,
            cstr16!("\\EFI\\SYNTHOS\\PROGRAMS\\KBD_TEST.POLY"),
            b"kbd_test",
        ),
        (
            0,
            cstr16!("\\EFI\\SYNTHOS\\PROGRAMS\\CONSOLE.POLY"),
            b"console",
        ),
        (
            0,
            cstr16!("\\EFI\\SYNTHOS\\PROGRAMS\\CON_TEST.POLY"),
            b"con_test",
        ),
        (0, cstr16!("\\EFI\\SYNTHOS\\PROGRAMS\\SHELL.POLY"), b"shell"),
        (0, cstr16!("\\EFI\\SYNTHOS\\PROGRAMS\\CREDS.POLY"), b"creds"),
        (0, cstr16!("\\EFI\\SYNTHOS\\PROGRAMS\\LOGIN.POLY"), b"login"),
        (
            1,
            cstr16!("\\EFI\\SYNTHOS\\PROGRAMS\\PRIMER.POLY"),
            b"primer",
        ),
        // SYNTHOS-080 slice (a): process-limit flood test. Auto-starts
        // as PID 2 ONLY when present on the ESP (test-process-limit.sh);
        // the standard boot test does not copy it, so the entry is
        // skipped there. Listed last so BootInfo indices of the other
        // programs are unchanged.
        (
            2,
            cstr16!("\\EFI\\SYNTHOS\\PROGRAMS\\FLOOD_TST.POLY"),
            b"floodtest",
        ),
        // SYNTHOS-080 slice (n): PT-recycling churn test. Same PID-2
        // auto-start slot as the flood test (only one of the two is
        // ever on an ESP); skipped when absent.
        // SYNTHOS-080 slice (n): PT-recycling churn test. Takes the
        // PID-1 (init) slot: on the churn ESP there is no primer, and
        // children spawned by the churn parent must never receive PID 1
        // (its exit is special-cased as system shutdown). Skipped when
        // absent, like the flood entry.
        (
            1,
            cstr16!("\\EFI\\SYNTHOS\\PROGRAMS\\FLOOD_CHR.POLY"),
            b"churn_tst",
        ),
        // SYNTHOS-087: the boot-time AP-scheduling evidence
        // process. pid 0 = don't auto-start; kernel_main's
        // boot-migration block loads it kernel-side, detaches it
        // from cell 0, and publishes it into the shared
        // migration slot for cell 1's gated-loop intake (the 086
        // c3 machinery, exercised by the NORMAL image). Absent on
        // older ESPs and single-CPU gauntlet images — the entry
        // is skipped when the file is missing (the flood/churn
        // precedent). Listed last so BootInfo indices of the
        // other programs are unchanged.
        (
            0,
            cstr16!("\\EFI\\SYNTHOS\\PROGRAMS\\MIGRANT.POLY"),
            b"migrant",
        ),
    ];

    &PROGRAMS
}

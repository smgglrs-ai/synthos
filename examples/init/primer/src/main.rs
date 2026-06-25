//! Primer — SynthOS init process
//!
//! First user-space process. Boots core services from the boot image,
//! then loads additional programs from persistent storage.
//!
//! Boot order:
//! 1. PolicyServer (from boot image, holds subsequent spawns)
//! 2. Block driver (from boot image, provides blk0)
//! 3. Network driver (from boot image, provides net0)
//! 4. StorageServer (from boot image, provides fs)
//! 4. Programs from /data/programs/ (read from disk, spawn via SYS_SPAWN_DATA)
//! 5. Programs from boot image (fallback for anything not on disk)

#![no_std]
#![no_main]

use libsynthos::{process, programs, services, fs, memory, ipc};

fn starts_with(name: &[u8], prefix: &[u8]) -> bool {
    name.len() >= prefix.len() && &name[..prefix.len()] == prefix
}

fn name_eq(buf: &[u8; 16], target: &[u8]) -> bool {
    let len = buf.iter().position(|&b| b == 0).unwrap_or(16);
    &buf[..len] == target
}

fn wait_for_service(svc: &[u8]) {
    loop {
        match services::lookup(svc) {
            Ok(_) => return,
            Err(_) => process::yield_now(),
        }
    }
}

fn try_spawn(index: u64) {
    if process::spawn(index).is_err() {
        process::debug_print(b"[PRIMER] spawn failed\n").ok();
    }
}

fn print_str(s: &[u8]) {
    process::debug_print(s).ok();
}

// Virtual address for the program load buffer (32 pages = 128KB)
// Incremented after each use to avoid remapping already-mapped pages
const LOAD_BUF_BASE: u64 = 0x50_0000;
const LOAD_BUF_PAGES: u64 = 128;
static mut LOAD_BUF_NEXT: u64 = LOAD_BUF_BASE;

/// Spawn a service: try boot programs (ESP) first, fall back to disk.
/// Returns true if the service registered successfully.
fn spawn_service(boot_count: u64, boot_name: &[u8], disk_name: &[u8], service_name: &[u8]) -> bool {
    // Try boot programs first
    let mut found_boot = false;
    for i in 0..boot_count {
        let mut name = [0u8; 16];
        programs::name(i, &mut name).ok();
        if name_eq(&name, boot_name) {
            print_str(b"[PRIMER] Spawning ");
            print_str(boot_name);
            print_str(b" (boot)\n");
            try_spawn(i);
            found_boot = true;
            break;
        }
    }
    // Fall back to disk
    if !found_boot {
        print_str(b"[PRIMER] Spawning ");
        print_str(disk_name);
        print_str(b" (disk)\n");
        if !spawn_from_disk(disk_name) {
            return false;
        }
    }
    // Wait for service registration
    for _ in 0..5000 {
        if services::lookup(service_name).is_ok() {
            print_str(b"[PRIMER] ");
            print_str(service_name);
            print_str(b" service ready\n");
            return true;
        }
        process::yield_now();
    }
    print_str(b"[PRIMER] WARN: ");
    print_str(service_name);
    print_str(b" did not register\n");
    false
}

/// Try to load a .poly file from persistent storage and spawn it.
/// Uses shared memory for zero-copy bulk read (1 IPC round trip).
fn spawn_from_disk(name: &[u8]) -> bool {
    let mut path = [0u8; 64];
    let prefix = b"/data/programs/";
    let suffix = b".poly";
    let total = prefix.len() + name.len() + suffix.len();
    if total > 64 { return false; }

    path[..prefix.len()].copy_from_slice(prefix);
    path[prefix.len()..prefix.len() + name.len()].copy_from_slice(name);
    path[prefix.len() + name.len()..total].copy_from_slice(suffix);

    // Open the file
    let fd = match fs::open(&path[..total], fs::O_RDONLY) {
        Ok(fd) => fd,
        Err(_) => {
            print_str(b"[PRIMER] disk open failed: ");
            print_str(&path[..total]);
            print_str(b"\n");
            return false;
        }
    };

    // Get file size
    let file_size = match fs::stat(&path[..total]) {
        Ok((size, _)) => size as usize,
        Err(_) => {
            print_str(b"[PRIMER] disk stat failed\n");
            fs::close(fd).ok(); return false;
        }
    };
    print_str(b"[PRIMER] file size: ");
    print_u64(file_size as u64);
    print_str(b"\n");

    let pages_needed = ((file_size + 4095) / 4096) as u64;
    if file_size == 0 || pages_needed > LOAD_BUF_PAGES {
        print_str(b"[PRIMER] file too large: ");
        print_u64(pages_needed);
        print_str(b" pages (max ");
        print_u64(LOAD_BUF_PAGES);
        print_str(b")\n");
        fs::close(fd).ok();
        return false;
    }

    let load_vaddr = unsafe { LOAD_BUF_NEXT };
    unsafe { LOAD_BUF_NEXT += pages_needed * 4096; }

    // Allocate shared memory for the file data
    let (cap_idx, phys) = match memory::shm_create(load_vaddr, pages_needed) {
        Ok(r) => r,
        Err(_) => {
            print_str(b"[PRIMER] shm_create failed\n");
            fs::close(fd).ok(); return false;
        }
    };

    // One IPC call: StorageServer maps our pages and reads file into them
    let bytes_read = match fs::read_into(fd, phys, cap_idx, file_size as u32) {
        Ok(n) => n,
        Err(_) => {
            print_str(b"[PRIMER] read_into failed\n");
            fs::close(fd).ok(); return false;
        }
    };
    fs::close(fd).ok();

    if bytes_read == 0 { return false; }

    print_str(b"[PRIMER] Spawning from disk: ");
    print_str(name);
    print_str(b" (");
    print_u64(bytes_read as u64);
    print_str(b" bytes)\n");

    // Spawn from the loaded binary in our shared memory
    let data = unsafe {
        core::slice::from_raw_parts(load_vaddr as *const u8, bytes_read)
    };
    match process::spawn_data(data) {
        Ok(_pid) => true,
        Err(_) => {
            print_str(b"[PRIMER] spawn_data failed\n");
            false
        }
    }
}

fn print_u64(val: u64) {
    let mut buf = [b'0'; 10];
    let mut v = val;
    if v == 0 { process::debug_print(b"0").ok(); return; }
    let mut i = 9;
    while v > 0 {
        buf[i] = b'0' + (v % 10) as u8;
        v /= 10;
        if i == 0 { break; }
        i -= 1;
    }
    process::debug_print(&buf[i + 1..]).ok();
}

#[no_mangle]
pub extern "C" fn _start() -> ! {
    print_str(b"[PRIMER] Starting\n");

    // Register mount points
    fs::mount(b"/tmp/", b"ramfs").ok();
    fs::mount(b"/data/", b"fs").ok();

    let count = programs::count();
    print_str(b"[PRIMER] Boot programs: ");
    print_u64(count);
    print_str(b"\n");

    // Phase 0: PolicyServer (must be first — holds all subsequent spawns)
    for i in 0..count {
        let mut name = [0u8; 16];
        programs::name(i, &mut name).ok();
        if name_eq(&name, b"policy") {
            print_str(b"[PRIMER] Spawning PolicyServer\n");
            try_spawn(i);
            wait_for_service(b"policy");
            print_str(b"[PRIMER] PolicyServer ready\n");
            break;
        }
    }

    // Phase 1: Block driver (from boot image)
    for i in 0..count {
        let mut name = [0u8; 16];
        programs::name(i, &mut name).ok();
        if name_eq(&name, b"blk_drv") {
            print_str(b"[PRIMER] Spawning block driver\n");
            try_spawn(i);
            wait_for_service(b"blk0");
            print_str(b"[PRIMER] blk0 service ready\n");
            break;
        }
    }

    // Phase 2: Network driver (from boot image, optional)
    for i in 0..count {
        let mut name = [0u8; 16];
        programs::name(i, &mut name).ok();
        if name_eq(&name, b"net_drv") {
            print_str(b"[PRIMER] Spawning network driver\n");
            try_spawn(i);
            // Wait with timeout — NIC may not be present
            let mut found = false;
            for _ in 0..1000 {
                if services::lookup(b"net0").is_ok() {
                    found = true;
                    break;
                }
                process::yield_now();
            }
            if found {
                print_str(b"[PRIMER] net0 service ready\n");
            } else {
                print_str(b"[PRIMER] net0 not available (continuing)\n");
            }
            break;
        }
    }

    // Phase 3: StorageServer (from boot image)
    for i in 0..count {
        let mut name = [0u8; 16];
        programs::name(i, &mut name).ok();
        if name_eq(&name, b"storage") {
            print_str(b"[PRIMER] Spawning StorageServer\n");
            try_spawn(i);
            wait_for_service(b"fs");
            print_str(b"[PRIMER] fs service ready\n");
            break;
        }
    }

    // Phase 4: Keyboard + Console (from boot image, optional)
    spawn_service(count, b"kbd_drv", b"kbd_driver", b"kbd0");
    spawn_service(count, b"console", b"console_server", b"console");

    // Phase 5: CredentialStore + LoginService (optional, for session support)
    let mut has_login = false;
    if spawn_service(count, b"creds", b"credential_store", b"creds") {
        has_login = spawn_service(count, b"login", b"login_service", b"login");
    }

    // Phase 5: Load programs from /data/programs/ on persistent storage
    // Try known program names from disk first
    print_str(b"[PRIMER] Checking /data/programs/...\n");
    for i in 0..count {
        let mut name = [0u8; 16];
        programs::name(i, &mut name).ok();
        let name_len = name.iter().position(|&b| b == 0).unwrap_or(16);
        let name_str = &name[..name_len];

        // Skip boot services (already spawned), self, and login-managed programs
        if name_eq(&name, b"primer") { continue; }
        if name_eq(&name, b"policy") { continue; }
        if name_eq(&name, b"blk_drv") { continue; }
        if name_eq(&name, b"net_drv") { continue; }
        if name_eq(&name, b"storage") { continue; }
        if name_eq(&name, b"kbd_drv") { continue; }
        if name_eq(&name, b"console") { continue; }
        if name_eq(&name, b"shell") { continue; }
        if name_eq(&name, b"login") { continue; }
        if name_eq(&name, b"creds") { continue; }

        // Try loading from disk; fall back to boot image
        if !spawn_from_disk(name_str) {
            try_spawn(i);
        }
    }

    // Phase 6: Discover and spawn additional programs from /data/programs/
    // Paginate readdir to find all programs on disk
    let skip_names: &[&[u8]] = &[
        b"primer", b"policy_server", b"blk_driver", b"net_driver",
        b"storage_server", b"shm_server",
        b"kbd_driver", b"console_server", b"credential_store",
        b"login_service", b"shell",
    ];

    let mut offset: u8 = 0;
    print_str(b"[PRIMER] Scanning disk for programs...\n");
    loop {
        let mut disk_names = [[0u8; 64]; 8];
        let mut disk_lens = [0u8; 8];
        let found = match fs::readdir(b"/data/programs/", offset, &mut disk_names, &mut disk_lens) {
            Ok(n) => {
                print_str(b"[PRIMER] readdir found ");
                print_u64(n as u64);
                print_str(b" entries at offset ");
                print_u64(offset as u64);
                print_str(b"\n");
                n as usize
            }
            Err(_) => {
                print_str(b"[PRIMER] readdir failed\n");
                break;
            }
        };
        if found == 0 { break; }

        for i in 0..found {
            let name_len = disk_lens[i] as usize;
            if name_len == 0 { continue; }
            let name = &disk_names[i][..name_len];

            let stripped = if starts_with(name, b"programs/") {
                &name[9..name_len]
            } else {
                name
            };
            let stripped_len = stripped.len();
            let base_name = if stripped_len > 5 && &stripped[stripped_len-5..] == b".poly" {
                &stripped[..stripped_len - 5]
            } else {
                stripped
            };

            let mut skip = false;
            for s in skip_names {
                if base_name == *s { skip = true; break; }
            }
            if skip { continue; }

            print_str(b"[PRIMER] Spawning from disk: ");
            process::debug_print(base_name).ok();
            print_str(b" (");
            print_u64(base_name.len() as u64);
            print_str(b" bytes)\n");
            spawn_from_disk(base_name);
        }

        offset += found as u8;
    }

    print_str(b"[PRIMER] All spawned, waiting for shutdown\n");

    // PID 1 stays alive. Yield until the kernel sends a shutdown
    // message (when all client processes have exited).
    loop {
        match ipc::receive() {
            Ok(msg) => {
                if msg.data[0] == 0xFF {
                    print_str(b"[PRIMER] Shutdown signal received\n");
                    process::exit(0);
                }
            }
            Err(_) => process::yield_now(),
        }
    }
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    print_str(b"[PRIMER] PANIC!\n");
    loop { core::hint::spin_loop(); }
}

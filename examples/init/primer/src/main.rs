//! Primer — SynthOS init process
//!
//! First user-space process. Discovers all programs from the BootInfo
//! table via SYS_GET_INFO, then spawns them in dependency order.

#![no_std]
#![no_main]

use libsynthos::{process, programs, services};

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

#[no_mangle]
pub extern "C" fn _start() -> ! {
    process::debug_print(b"[PRIMER] Starting\n").ok();

    let count = programs::count();
    process::debug_print(b"[PRIMER] Programs: ").ok();
    print_u64(count);
    process::debug_print(b"\n").ok();

    // Phase 0: PolicyServer (must be first — holds all subsequent spawns)
    for i in 0..count {
        let mut name = [0u8; 16];
        programs::name(i, &mut name).ok();
        if name_eq(&name, b"policy") {
            process::debug_print(b"[PRIMER] Spawning PolicyServer\n").ok();
            try_spawn(i);
            wait_for_service(b"policy");
            process::debug_print(b"[PRIMER] PolicyServer ready\n").ok();
            break;
        }
    }

    // Phase 1: Spawn independent programs (not services, not clients, not self)
    for i in 0..count {
        let mut name = [0u8; 16];
        programs::name(i, &mut name).ok();
        if name_eq(&name, b"primer") { continue; }
        if name_eq(&name, b"policy") { continue; }
        if name_eq(&name, b"echo_srv") { continue; }
        if name_eq(&name, b"echo_cli") { continue; }
        if name_eq(&name, b"shm_srv") { continue; }
        if starts_with(&name, b"shm_") { continue; }
        if name_eq(&name, b"nvme_drv") { continue; }
        if name_eq(&name, b"blk_test") { continue; }
        if name_eq(&name, b"storage") { continue; }
        if name_eq(&name, b"fs_test") { continue; }
        try_spawn(i);
    }

    // Phase 2: Echo service
    for i in 0..count {
        let mut name = [0u8; 16];
        programs::name(i, &mut name).ok();
        if name_eq(&name, b"echo_srv") {
            try_spawn(i);
            wait_for_service(b"echo");
            break;
        }
    }
    for i in 0..count {
        let mut name = [0u8; 16];
        programs::name(i, &mut name).ok();
        if name_eq(&name, b"echo_cli") {
            try_spawn(i);
            break;
        }
    }

    // Phase 3: Shared memory service
    for i in 0..count {
        let mut name = [0u8; 16];
        programs::name(i, &mut name).ok();
        if name_eq(&name, b"shm_srv") {
            try_spawn(i);
            wait_for_service(b"shm");
            break;
        }
    }
    for i in 0..count {
        let mut name = [0u8; 16];
        programs::name(i, &mut name).ok();
        if starts_with(&name, b"shm_") && !name_eq(&name, b"shm_srv") {
            try_spawn(i);
        }
    }

    // Phase 4: Block device driver (NVMe), then test
    for i in 0..count {
        let mut name = [0u8; 16];
        programs::name(i, &mut name).ok();
        if name_eq(&name, b"nvme_drv") {
            process::debug_print(b"[PRIMER] Spawning NVMe driver\n").ok();
            try_spawn(i);
            wait_for_service(b"blk0");
            process::debug_print(b"[PRIMER] blk0 service ready\n").ok();
            break;
        }
    }
    for i in 0..count {
        let mut name = [0u8; 16];
        programs::name(i, &mut name).ok();
        if name_eq(&name, b"blk_test") {
            try_spawn(i);
            break;
        }
    }

    // Phase 5: StorageServer (needs blk0), then fs_test (needs fs)
    for i in 0..count {
        let mut name = [0u8; 16];
        programs::name(i, &mut name).ok();
        if name_eq(&name, b"storage") {
            process::debug_print(b"[PRIMER] Spawning StorageServer\n").ok();
            try_spawn(i);
            wait_for_service(b"fs");
            process::debug_print(b"[PRIMER] fs service ready\n").ok();
            break;
        }
    }
    for i in 0..count {
        let mut name = [0u8; 16];
        programs::name(i, &mut name).ok();
        if name_eq(&name, b"fs_test") {
            process::debug_print(b"[PRIMER] Spawning fs_test\n").ok();
            try_spawn(i);
            break;
        }
    }

    process::debug_print(b"[PRIMER] All spawned, yielding\n").ok();

    // PID 1 must stay alive — its exit triggers system shutdown.
    // Yield forever; the kernel exits when all other processes exit.
    loop {
        process::yield_now();
    }
}

fn print_u64(val: u64) {
    let mut buf = [b'0'; 3];
    let mut v = val;
    for i in (0..3).rev() {
        buf[i] = b'0' + (v % 10) as u8;
        v /= 10;
    }
    let start = buf.iter().position(|&b| b != b'0').unwrap_or(2);
    process::debug_print(&buf[start..]).ok();
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    process::debug_print(b"[PRIMER] PANIC!\n").ok();
    loop { core::hint::spin_loop(); }
}

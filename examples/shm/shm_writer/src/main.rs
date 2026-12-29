//! Shared memory writer — creates a shared region, writes a pattern,
//! then waits for the reader to verify it.

#![no_std]
#![no_main]

use libsynthos::{ipc, process, services, shm, ProcessId};

#[no_mangle]
pub extern "C" fn _start() -> ! {
    process::debug_print(b"[SHM-W] Starting shared memory writer\n").ok();

    // Wait for shm_server to register
    for _ in 0..3 {
        process::yield_now();
    }

    // Create a 1-page shared memory region
    let handle = match shm::shm_create(1) {
        Ok(h) => h,
        Err(_) => {
            process::debug_print(b"[SHM-W] FAIL: shm_create\n").ok();
            process::exit(1);
        }
    };

    process::debug_print(b"[SHM-W] Created shared region\n").ok();

    // Register early so the reader can find us while we attach
    match services::register(b"shm_writer") {
        Ok(()) => {}
        Err(_) => {
            process::debug_print(b"[SHM-W] FAIL: register\n").ok();
            process::exit(1);
        }
    };

    // Attach to get our own mapping
    let ptr = match shm::shm_attach(handle, shm::PERM_READ_WRITE) {
        Ok(p) => p,
        Err(_) => {
            process::debug_print(b"[SHM-W] FAIL: shm_attach\n").ok();
            process::exit(1);
        }
    };

    // Write pattern to shared memory
    let pattern = b"SHARED!";
    unsafe {
        for (i, &byte) in pattern.iter().enumerate() {
            core::ptr::write_volatile(ptr.add(i), byte);
        }
    }

    process::debug_print(b"[SHM-W] Wrote pattern to shared memory\n").ok();

    // Wait for reader's "ready" message
    let msg = match ipc::receive() {
        Ok(m) => m,
        Err(_) => {
            process::debug_print(b"[SHM-W] FAIL: receive ready\n").ok();
            process::exit(1);
        }
    };

    // Reply with the handle
    let reader = ProcessId::new(msg.from);
    let hb = handle.to_le_bytes();
    match ipc::reply(reader, &hb) {
        Ok(()) => {}
        Err(_) => {
            process::debug_print(b"[SHM-W] FAIL: reply handle\n").ok();
            process::exit(1);
        }
    };

    // Wait for reader's "done" message
    let _ = ipc::receive();

    // Cleanup
    shm::shm_detach(handle).ok();
    shm::shm_destroy(handle).ok();

    process::debug_print(b"SHM_WRITE_OK\n").ok();
    process::exit(0);
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    process::debug_print(b"[SHM-W] PANIC!\n").ok();
    loop {
        core::hint::spin_loop();
    }
}

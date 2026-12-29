//! Shared memory reader — attaches to a shared region created by shm_writer,
//! reads and verifies the pattern written there.

#![no_std]
#![no_main]

use libsynthos::{ipc, process, services, shm, ProcessId};

#[no_mangle]
pub extern "C" fn _start() -> ! {
    process::debug_print(b"[SHM-R] Starting shared memory reader\n").ok();

    // Wait for shm_server and shm_writer to register
    for _ in 0..5 {
        process::yield_now();
    }

    // Find the writer
    let writer_pid = match services::lookup(b"shm_writer") {
        Ok(pid) => pid,
        Err(_) => {
            process::debug_print(b"[SHM-R] FAIL: lookup shm_writer\n").ok();
            process::exit(1);
        }
    };

    // Ask writer for the handle via synchronous call
    let reply = match ipc::call(ProcessId::new(writer_pid), b"ready") {
        Ok(m) => m,
        Err(_) => {
            process::debug_print(b"[SHM-R] FAIL: call writer\n").ok();
            process::exit(1);
        }
    };

    let handle = u32::from_le_bytes([reply.data[0], reply.data[1], reply.data[2], reply.data[3]]);

    process::debug_print(b"[SHM-R] Got handle from writer\n").ok();

    // Attach to the shared region
    let ptr = match shm::shm_attach(handle, shm::PERM_READ_WRITE) {
        Ok(p) => p,
        Err(_) => {
            process::debug_print(b"[SHM-R] FAIL: shm_attach\n").ok();
            process::exit(1);
        }
    };

    // Read and verify the pattern
    let expected = b"SHARED!";
    let mut ok = true;
    unsafe {
        for (i, &byte) in expected.iter().enumerate() {
            let read = core::ptr::read_volatile(ptr.add(i));
            if read != byte {
                ok = false;
                break;
            }
        }
    }

    if ok {
        process::debug_print(b"SHM_READ_OK\n").ok();
    } else {
        process::debug_print(b"[SHM-R] FAIL: pattern mismatch\n").ok();
    }

    // Notify writer we're done
    ipc::send(ProcessId::new(writer_pid), b"done").ok();

    // Cleanup
    shm::shm_detach(handle).ok();

    process::exit(0);
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    process::debug_print(b"[SHM-R] PANIC!\n").ok();
    loop {
        core::hint::spin_loop();
    }
}

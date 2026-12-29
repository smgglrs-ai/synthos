//! Echo client — looks up "echo" service, sends message, verifies reply
//!
//! 1. Yields a few times to let the server register
//! 2. Looks up "echo" service
//! 3. Sends "ping" to the server
//! 4. Yields to let server process the message
//! 5. Receives the echoed reply
//! 6. Prints SERVICE_OK

#![no_std]
#![no_main]

use libsynthos::{ipc, process, services, ProcessId};

#[no_mangle]
pub extern "C" fn _start() -> ! {
    process::debug_print(b"[ECHO-CLI] Starting echo client\n").ok();

    // Yield a few times to let the server register
    for _ in 0..3 {
        process::yield_now();
    }

    // Look up the "echo" service
    let server_pid = match services::lookup(b"echo") {
        Ok(pid) => {
            process::debug_print(b"[ECHO-CLI] Found 'echo' service\n").ok();
            ProcessId::new(pid)
        }
        Err(_) => {
            process::debug_print(b"[ECHO-CLI] FAIL: lookup 'echo'\n").ok();
            process::exit(1);
        }
    };

    // Send "ping" to the server
    match ipc::send(server_pid, b"ping") {
        Ok(()) => process::debug_print(b"[ECHO-CLI] Sent 'ping'\n").ok(),
        Err(_) => {
            process::debug_print(b"[ECHO-CLI] FAIL: send\n").ok();
            process::exit(1);
        }
    };

    // Yield to let server process and reply
    process::yield_now();

    // Receive the echoed reply
    let msg = match ipc::receive() {
        Ok(m) => m,
        Err(_) => {
            process::debug_print(b"[ECHO-CLI] FAIL: receive\n").ok();
            process::exit(1);
        }
    };

    // Verify the reply contains "ping"
    if msg.len >= 4 && &msg.data[..4] == b"ping" {
        process::debug_print(b"[ECHO-CLI] Got echo reply: 'ping'\n").ok();
        process::debug_print(b"SERVICE_OK\n").ok();
    } else {
        process::debug_print(b"[ECHO-CLI] FAIL: unexpected reply\n").ok();
        process::exit(1);
    }

    process::exit(0);
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    process::debug_print(b"[ECHO-CLI] PANIC!\n").ok();
    loop {
        core::hint::spin_loop();
    }
}

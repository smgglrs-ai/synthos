//! Echo server — registers as "echo" service, echoes messages back
//!
//! 1. Registers as the "echo" service
//! 2. Waits for a message via receive()
//! 3. Sends the same data back via send()
//! 4. Exits

#![no_std]
#![no_main]

use libsynthos::{ipc, process, services, ProcessId};

#[no_mangle]
pub extern "C" fn _start() -> ! {
    process::debug_print(b"[ECHO-SRV] Starting echo server\n").ok();

    // Register as "echo" service
    match services::register(b"echo") {
        Ok(()) => process::debug_print(b"[ECHO-SRV] Registered as 'echo'\n").ok(),
        Err(_) => {
            process::debug_print(b"[ECHO-SRV] FAIL: register\n").ok();
            process::exit(1);
        }
    };

    // Wait for message (blocks until received)
    process::debug_print(b"[ECHO-SRV] Waiting for message...\n").ok();
    let msg = match ipc::receive() {
        Ok(m) => m,
        Err(_) => {
            process::debug_print(b"[ECHO-SRV] FAIL: receive\n").ok();
            process::exit(1);
        }
    };

    process::debug_print(b"[ECHO-SRV] Got message, echoing back\n").ok();

    // Echo the data back to the sender
    let sender = ProcessId::new(msg.from);
    match ipc::send(sender, &msg.data[..msg.len as usize]) {
        Ok(()) => process::debug_print(b"[ECHO-SRV] Reply sent\n").ok(),
        Err(_) => {
            process::debug_print(b"[ECHO-SRV] FAIL: send reply\n").ok();
            process::exit(1);
        }
    };

    process::debug_print(b"[ECHO-SRV] Done\n").ok();
    process::exit(0);
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    process::debug_print(b"[ECHO-SRV] PANIC!\n").ok();
    loop {
        core::hint::spin_loop();
    }
}

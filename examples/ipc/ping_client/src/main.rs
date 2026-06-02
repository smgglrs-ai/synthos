//! Ping Client - Asynchronous IPC Example
//!
//! Demonstrates async send/receive pattern:
//! 1. Send "ping" to server (PID 2)
//! 2. Receive reply from server
//! 3. Print reply and exit

#![no_std]
#![no_main]

use libsynthos::{ipc, process, ProcessId, SyscallError};

#[no_mangle]
pub extern "C" fn _start() -> ! {
    // FIRST THING: Try to print something
    process::debug_print(b"[PID 1] _start() ENTRY\n").ok();

    // Log startup
    if let Err(e) = process::debug_print(b"[PID 1] Ping Client starting...\n") {
        handle_error("debug_print startup", e);
    }

    // Target server
    let server = ProcessId::new(2);

    // Send ping message
    if let Err(e) = process::debug_print(b"[PID 1] Sending 'ping' to server (PID 2)...\n") {
        handle_error("debug_print send", e);
    }

    if let Err(e) = ipc::send(server, b"ping") {
        process::debug_print(b"[PID 1] ERROR: Failed to send ping: ").ok();
        print_error(e);
        process::exit(1);
    }

    // Yield to allow server to run
    // Yield to let server run, then poll for reply
    process::debug_print(b"[PID 1] Waiting for reply...\n").ok();
    let mut attempts = 0u32;
    let msg = loop {
        process::yield_now();
        match ipc::receive() {
            Ok(m) => break m,
            Err(SyscallError::OutOfResources) => {
                attempts += 1;
                if attempts > 1000 {
                    process::debug_print(b"[PID 1] Timed out waiting for reply\n").ok();
                    process::exit(1);
                }
            }
            Err(e) => {
                process::debug_print(b"[PID 1] ERROR: Failed to receive: ").ok();
                print_error(e);
                process::exit(1);
            }
        }
    };

    // Print received message
    process::debug_print(b"[PID 1] Received reply: '").ok();
    process::debug_print(msg.payload()).ok();
    process::debug_print(b"'\n").ok();

    // Success
    process::debug_print(b"[PID 1] Ping-pong complete! Exiting.\n").ok();
    process::exit(0);
}

/// Handle non-critical errors (log but continue)
fn handle_error(_context: &str, _e: SyscallError) {
    // Can't print error if debug_print itself failed, just continue
}

/// Print error type
fn print_error(e: SyscallError) {
    match e {
        SyscallError::InvalidSyscall => process::debug_print(b"InvalidSyscall\n").ok(),
        SyscallError::InvalidCapability => process::debug_print(b"InvalidCapability\n").ok(),
        SyscallError::PermissionDenied => process::debug_print(b"PermissionDenied\n").ok(),
        SyscallError::InvalidArgument => process::debug_print(b"InvalidArgument\n").ok(),
        SyscallError::OutOfResources => process::debug_print(b"OutOfResources\n").ok(),
        SyscallError::Unknown(code) => {
            process::debug_print(b"Unknown(").ok();
            print_u64(code);
            process::debug_print(b")\n").ok()
        }
    };
}

/// Print u64 value (simple decimal)
fn print_u64(mut n: u64) {
    if n == 0 {
        process::debug_print(b"0").ok();
        return;
    }

    let mut buf = [0u8; 20];
    let mut i = 0;
    while n > 0 {
        buf[i] = b'0' + (n % 10) as u8;
        n /= 10;
        i += 1;
    }

    // Reverse and print
    for j in (0..i).rev() {
        process::debug_print(&buf[j..j+1]).ok();
    }
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    process::debug_print(b"[PID 1] PANIC!\n").ok();
    process::exit(1);
}

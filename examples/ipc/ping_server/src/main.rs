//! Ping Server - Asynchronous IPC Example
//!
//! Demonstrates async receive/send pattern:
//! 1. Receive "ping" from client
//! 2. Extract sender PID from message
//! 3. Send "pong" reply back to sender
//! 4. Exit

#![no_std]
#![no_main]

use libsynthos::{ipc, process, ProcessId, SyscallError};

#[no_mangle]
pub extern "C" fn _start() -> ! {
    // Log startup
    if let Err(e) = process::debug_print(b"[PID 2] Ping Server starting...\n") {
        handle_error("debug_print startup", e);
    }

    // Wait for message from client (blocking)
    if let Err(e) = process::debug_print(b"[PID 2] Waiting for ping message...\n") {
        handle_error("debug_print wait", e);
    }

    let msg = match ipc::receive() {
        Ok(m) => m,
        Err(e) => {
            process::debug_print(b"[PID 2] ERROR: Failed to receive: ").ok();
            print_error(e);
            process::exit(1);
        }
    };

    // Print received message
    process::debug_print(b"[PID 2] Received from PID ").ok();
    print_u64(msg.from);
    process::debug_print(b": '").ok();
    process::debug_print(msg.payload()).ok();
    process::debug_print(b"'\n").ok();

    // Extract sender PID
    let sender = msg.sender();

    // Send pong reply
    if let Err(e) = process::debug_print(b"[PID 2] Sending 'pong' reply...\n") {
        handle_error("debug_print reply", e);
    }

    if let Err(e) = ipc::send(sender, b"pong") {
        process::debug_print(b"[PID 2] ERROR: Failed to send pong: ").ok();
        print_error(e);
        process::exit(1);
    }

    // Yield to allow client to receive
    process::yield_now();

    // Success
    process::debug_print(b"[PID 2] Reply sent! Exiting.\n").ok();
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
        process::debug_print(&buf[j..j + 1]).ok();
    }
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    process::debug_print(b"[PID 2] PANIC!\n").ok();
    process::exit(1);
}

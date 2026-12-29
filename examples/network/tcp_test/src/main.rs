//! tcp_test -- TCP stack integration test
//!
//! Listens on port 7777 via the net-driver's smoltcp TCP stack.
//! Waits for a connection from the host (via QEMU port forwarding).
//! Reads data, echoes it back, prints what was received.
//!
//! Host side: echo "hello synthos" | nc localhost 17777

#![no_std]
#![no_main]

use libsynthos::types::ProcessId;
use libsynthos::{ipc, print, process, services};

const NET_CMD_TCP_LISTEN: u8 = 0x10;
const NET_CMD_TCP_STATUS: u8 = 0x15;
const NET_CMD_TCP_READ: u8 = 0x12;
const NET_CMD_TCP_WRITE: u8 = 0x13;
const NET_CMD_TCP_CLOSE: u8 = 0x14;

#[no_mangle]
pub extern "C" fn _start() -> ! {
    print::str(b"[TCP_TEST] Starting TCP test\n");
    let mut passed = 0u32;
    let mut failed = 0u32;

    // Connect to net0
    let net_pid = match services::lookup(b"net0") {
        Ok(pid) => ProcessId::new(pid),
        Err(_) => {
            print::str(b"[TCP_TEST] FAIL: net0 not found\n");
            process::exit(1);
        }
    };

    // Test 1: TCP_LISTEN on port 7777
    print::str(b"  Test 1: TCP_LISTEN(7777)...");
    let port: u16 = 7777;
    let port_bytes = port.to_le_bytes();
    let reply = match ipc::call(net_pid, &[NET_CMD_TCP_LISTEN, port_bytes[0], port_bytes[1]]) {
        Ok(r) => r,
        Err(_) => {
            print::str(b" FAIL (IPC)\n");
            print::str(b"[TCP_TEST] TESTS FAILED\n");
            process::exit(1);
        }
    };

    if reply.data[0] != 0 {
        print::str(b" FAIL (listen rejected)\n");
        print::str(b"[TCP_TEST] TESTS FAILED\n");
        process::exit(1);
    }
    let socket_idx = reply.data[1];
    print::str(b" OK (socket ");
    print::u64(socket_idx as u64);
    print::str(b")\n");
    passed += 1;

    // Test 2: Wait for TCP connection (poll status)
    print::str(b"  Test 2: Wait for connection...");
    let mut connected = false;
    for _ in 0..5000 {
        let status = ipc::call(net_pid, &[NET_CMD_TCP_STATUS, socket_idx]);
        match status {
            Ok(r) if r.data[1] == 1 => {
                connected = true;
                break;
            }
            _ => {}
        }
        for _ in 0..50 {
            process::yield_now();
        }
    }

    if connected {
        print::str(b" OK (connected)\n");
        passed += 1;
    } else {
        print::str(b" TIMEOUT (no connection -- run: echo hello | nc localhost 17777)\n");
        // Not a failure -- host may not send data in headless CI
        print::str(b"  Results: ");
        print::u64(passed as u64);
        print::str(b" passed, ");
        print::u64(failed as u64);
        print::str(b" failed\n");
        print::str(b"[TCP_TEST] SKIPPED (no host connection)\n");
        process::exit(0);
    }

    // Test 3: Read data
    print::str(b"  Test 3: TCP_READ...");
    let mut total_read = 0usize;
    let mut read_buf = [0u8; 128];
    for _ in 0..100 {
        let reply = match ipc::call(net_pid, &[NET_CMD_TCP_READ, socket_idx]) {
            Ok(r) => r,
            Err(_) => break,
        };
        if reply.data[0] == 0 && reply.data[1] > 0 {
            let n = reply.data[1] as usize;
            let copy = n.min(128 - total_read);
            read_buf[total_read..total_read + copy].copy_from_slice(&reply.data[2..2 + copy]);
            total_read += copy;
            break;
        }
        for _ in 0..20 {
            process::yield_now();
        }
    }

    if total_read > 0 {
        print::str(b" OK (");
        print::u64(total_read as u64);
        print::str(b" bytes: [");
        process::debug_print(&read_buf[..total_read]).ok();
        print::str(b"])\n");
        passed += 1;
    } else {
        print::str(b" FAIL (no data)\n");
        failed += 1;
    }

    // Test 4: Echo back
    print::str(b"  Test 4: TCP_WRITE (echo)...");
    if total_read > 0 {
        let write_len = total_read.min(48);
        let mut write_msg = [0u8; 52];
        write_msg[0] = NET_CMD_TCP_WRITE;
        write_msg[1] = socket_idx;
        write_msg[2] = write_len as u8;
        write_msg[3..3 + write_len].copy_from_slice(&read_buf[..write_len]);
        match ipc::call(net_pid, &write_msg[..3 + write_len]) {
            Ok(r) if r.data[0] == 0 => {
                print::str(b" OK (");
                print::u64(r.data[1] as u64);
                print::str(b" bytes sent)\n");
                passed += 1;
            }
            _ => {
                print::str(b" FAIL\n");
                failed += 1;
            }
        }
    } else {
        print::str(b" SKIP\n");
    }

    // Test 5: Close
    print::str(b"  Test 5: TCP_CLOSE...");
    match ipc::call(net_pid, &[NET_CMD_TCP_CLOSE, socket_idx]) {
        Ok(r) if r.data[0] == 0 => {
            print::str(b" OK\n");
            passed += 1;
        }
        _ => {
            print::str(b" FAIL\n");
            failed += 1;
        }
    }

    print::str(b"  Results: ");
    print::u64(passed as u64);
    print::str(b" passed, ");
    print::u64(failed as u64);
    print::str(b" failed\n");

    if failed > 0 {
        print::str(b"[TCP_TEST] TESTS FAILED\n");
        process::exit(1);
    } else {
        print::str(b"[TCP_TEST] ALL TESTS PASSED\n");
    }

    process::exit(0);
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    print::str(b"tcp_test: PANIC!\n");
    loop {
        core::hint::spin_loop();
    }
}

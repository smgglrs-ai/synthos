//! ctp_test — CTP protocol integration test
//!
//! Exercises the full CTP handshake and IPC proxying pipeline:
//! 1. Connect to CTP server
//! 2. Send HELLO, receive HELLO_REPLY
//! 3. Send capability token (grants access to "blk0" service)
//! 4. Receive TOKEN_ACCEPT
//! 5. Send IPC request to "blk0" via CTP (read capacity)
//! 6. Verify response
//! 7. Send IPC request to "fs" (NOT in token) — expect denied
//! 8. Disconnect

#![no_std]
#![no_main]

use libsynthos::{process, ipc, services, print};
use libsynthos::types::ProcessId;

const CTP_CMD_FRAME: u8 = 0x30;

const CHANNEL_CONTROL: u8 = 0;
const CHANNEL_IPC: u8 = 1;

const CTRL_HELLO: u8 = 0x01;
const CTRL_HELLO_REPLY: u8 = 0x02;
const CTRL_TOKEN: u8 = 0x03;
const CTRL_TOKEN_ACCEPT: u8 = 0x04;
const CTRL_DISCONNECT: u8 = 0x08;

const IPC_REQUEST: u8 = 0x10;
const IPC_RESPONSE: u8 = 0x11;

const CTP_VERSION: u16 = 1;
const MAX_TOKEN_SUBJECT: usize = 32;

fn send_frame(ctp: ProcessId, channel: u8, payload: &[u8]) -> Result<[u8; 64], ()> {
    let mut msg = [0u8; 64];
    msg[0] = CTP_CMD_FRAME;
    msg[1] = channel;
    let copy_len = payload.len().min(62);
    msg[2..2 + copy_len].copy_from_slice(&payload[..copy_len]);
    match ipc::call(ctp, &msg[..2 + copy_len]) {
        Ok(reply) => {
            let mut buf = [0u8; 64];
            let len = (reply.len as usize).min(64);
            buf[..len].copy_from_slice(&reply.data[..len]);
            Ok(buf)
        }
        Err(_) => Err(()),
    }
}

#[no_mangle]
pub extern "C" fn _start() -> ! {
    print::str(b"[CTP_TEST] Starting CTP protocol test\n");
    let mut passed = 0u32;
    let mut failed = 0u32;

    // Test 1: Connect to CTP server
    print::str(b"  Test 1: Connect to CTP...");
    let ctp_pid = match services::lookup(b"ctp") {
        Ok(pid) => {
            print::str(b" OK\n");
            passed += 1;
            ProcessId::new(pid)
        }
        Err(_) => {
            print::str(b" FAIL\n");
            print::str(b"[CTP_TEST] TESTS FAILED\n");
            process::exit(1);
        }
    };

    // Test 2: Send HELLO
    print::str(b"  Test 2: HELLO...");
    let mut hello = [0u8; 35];
    hello[0] = CTRL_HELLO;
    hello[1..3].copy_from_slice(&CTP_VERSION.to_le_bytes());
    // client_random: zeros for test
    match send_frame(ctp_pid, CHANNEL_CONTROL, &hello) {
        Ok(reply) if reply[0] == CTRL_HELLO_REPLY => {
            let version = u16::from_le_bytes([reply[1], reply[2]]);
            print::str(b" OK (v");
            print::u64(version as u64);
            print::str(b")\n");
            passed += 1;
        }
        _ => {
            print::str(b" FAIL\n");
            failed += 1;
        }
    }

    // Test 3: Send TOKEN (grants access to "blk0" only)
    print::str(b"  Test 3: TOKEN...");
    let mut token_msg = [0u8; 62];
    token_msg[0] = CTRL_TOKEN;
    // subject = "test_client"
    let subject = b"test_client";
    token_msg[1..1 + subject.len()].copy_from_slice(subject);
    // service_count = 1
    token_msg[1 + MAX_TOKEN_SUBJECT] = 1;
    // service[0] = "blk0"
    let svc_off = 1 + MAX_TOKEN_SUBJECT + 1;
    token_msg[svc_off..svc_off + 4].copy_from_slice(b"blk0");

    match send_frame(ctp_pid, CHANNEL_CONTROL, &token_msg) {
        Ok(reply) if reply[0] == CTRL_TOKEN_ACCEPT => {
            print::str(b" OK (session=");
            print::u64(reply[1] as u64);
            print::str(b")\n");
            passed += 1;
        }
        Ok(reply) => {
            print::str(b" FAIL (rejected, reason=");
            print::u64(reply[1] as u64);
            print::str(b")\n");
            failed += 1;
        }
        _ => {
            print::str(b" FAIL (IPC error)\n");
            failed += 1;
        }
    }

    // Test 4: IPC to "blk0" via CTP (should succeed — in token scope)
    print::str(b"  Test 4: IPC to blk0 (scoped)...");
    let mut ipc_req = [0u8; 48];
    ipc_req[0] = IPC_REQUEST;
    // target_service = "blk0"
    ipc_req[1..5].copy_from_slice(b"blk0");
    // ipc_data = [CMD_GET_CAPACITY(3)]
    ipc_req[17] = 3; // BLK_CMD_CAPACITY

    match send_frame(ctp_pid, CHANNEL_IPC, &ipc_req[..18]) {
        Ok(reply) if reply[0] == IPC_RESPONSE && reply[1] == 0x00 => {
            print::str(b" OK (proxied)\n");
            passed += 1;
        }
        Ok(reply) => {
            print::str(b" FAIL (status=");
            print::u64(reply[1] as u64);
            print::str(b")\n");
            failed += 1;
        }
        _ => {
            print::str(b" FAIL (IPC error)\n");
            failed += 1;
        }
    }

    // Test 5: IPC to "fs" via CTP (should be DENIED — not in token scope)
    print::str(b"  Test 5: IPC to fs (out of scope)...");
    let mut ipc_deny = [0u8; 48];
    ipc_deny[0] = IPC_REQUEST;
    ipc_deny[1..3].copy_from_slice(b"fs");
    ipc_deny[17] = 1;

    match send_frame(ctp_pid, CHANNEL_IPC, &ipc_deny[..18]) {
        Ok(reply) if reply[0] == IPC_RESPONSE && reply[1] == 0xFD => {
            print::str(b" OK (denied as expected)\n");
            passed += 1;
        }
        Ok(reply) => {
            print::str(b" FAIL (status=");
            print::u64(reply[1] as u64);
            print::str(b", expected 0xFD)\n");
            failed += 1;
        }
        _ => {
            print::str(b" FAIL\n");
            failed += 1;
        }
    }

    // Test 6: Disconnect
    print::str(b"  Test 6: Disconnect...");
    match send_frame(ctp_pid, CHANNEL_CONTROL, &[CTRL_DISCONNECT]) {
        Ok(_) => {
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
        print::str(b"[CTP_TEST] TESTS FAILED\n");
        process::exit(1);
    } else {
        print::str(b"[CTP_TEST] ALL TESTS PASSED\n");
    }

    process::exit(0);
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    print::str(b"ctp_test: PANIC!\n");
    loop { core::hint::spin_loop(); }
}

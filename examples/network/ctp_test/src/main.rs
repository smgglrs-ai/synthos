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

use libsynthos::types::ProcessId;
use libsynthos::{ipc, print, process, services};

use fips203::ml_kem_768;
use fips203::traits::{Decaps, KeyGen, SerDes};

use aes_gcm::aead::AeadInPlace;
use aes_gcm::{Aes256Gcm, KeyInit};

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

const CTP_CMD_KEY_CHUNK: u8 = 0x31;
const CTP_CMD_KEY_DONE: u8 = 0x32;
const CTP_CMD_CT_CHUNK: u8 = 0x33;
const MLKEM768_EK_SIZE: usize = 1184;
const MLKEM768_CT_SIZE: usize = 1088;
const CHUNK_SIZE: usize = 56;
const CTP_CMD_ENCRYPTED_FRAME: u8 = 0x34;
const AES_TAG_SIZE: usize = 16;

struct RdtscRng;

impl rand_core::RngCore for RdtscRng {
    fn next_u32(&mut self) -> u32 {
        let lo: u32;
        unsafe {
            core::arch::asm!("rdtsc", out("eax") lo, out("edx") _);
        }
        lo
    }
    fn next_u64(&mut self) -> u64 {
        let lo: u32;
        let hi: u32;
        unsafe {
            core::arch::asm!("rdtsc", out("eax") lo, out("edx") hi);
        }
        (hi as u64) << 32 | lo as u64
    }
    fn fill_bytes(&mut self, dest: &mut [u8]) {
        for chunk in dest.chunks_mut(8) {
            let val = self.next_u64().to_le_bytes();
            let len = chunk.len();
            chunk.copy_from_slice(&val[..len]);
        }
    }
    fn try_fill_bytes(&mut self, dest: &mut [u8]) -> Result<(), rand_core::Error> {
        self.fill_bytes(dest);
        Ok(())
    }
}
impl rand_core::CryptoRng for RdtscRng {}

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

    // Test 6: Disconnect (from first session)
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

    // Test 7: ML-KEM-768 key exchange
    print::str(b"  Test 7: ML-KEM-768 keygen...");
    let (ek, dk) = match ml_kem_768::KG::try_keygen_with_rng(&mut RdtscRng) {
        Ok(pair) => {
            print::str(b" OK\n");
            passed += 1;
            pair
        }
        Err(_) => {
            print::str(b" FAIL\n");
            failed += 1;
            print::str(b"  Results: ");
            print::u64(passed as u64);
            print::str(b" passed, ");
            print::u64(failed as u64);
            print::str(b" failed\n");
            if failed > 0 {
                print::str(b"[CTP_TEST] TESTS FAILED\n");
                process::exit(1);
            }
            print::str(b"[CTP_TEST] ALL TESTS PASSED\n");
            process::exit(0);
        }
    };

    // Test 8: Send encap key in chunks to CTP server
    print::str(b"  Test 8: Send encap key (");
    print::u64(MLKEM768_EK_SIZE as u64);
    print::str(b" bytes)...");
    let ek_bytes = ek.into_bytes();
    let conn_id: u8 = 0; // Will get a new connection slot

    // First do a new HELLO to get a fresh connection
    let mut hello2 = [0u8; 35];
    hello2[0] = CTRL_HELLO;
    hello2[1..3].copy_from_slice(&CTP_VERSION.to_le_bytes());
    send_frame(ctp_pid, CHANNEL_CONTROL, &hello2).ok();

    let mut offset = 0usize;
    let mut send_ok = true;
    while offset < MLKEM768_EK_SIZE {
        let chunk = (MLKEM768_EK_SIZE - offset).min(CHUNK_SIZE);
        let mut msg = [0u8; 64];
        msg[0] = CTP_CMD_KEY_CHUNK;
        msg[1] = conn_id;
        msg[2..4].copy_from_slice(&(offset as u16).to_le_bytes());
        msg[4..4 + chunk].copy_from_slice(&ek_bytes[offset..offset + chunk]);
        match ipc::call(ctp_pid, &msg[..4 + chunk]) {
            Ok(reply) if reply.data[0] == 0x00 => {}
            _ => {
                send_ok = false;
                break;
            }
        }
        offset += chunk;
    }
    if send_ok {
        print::str(b" OK\n");
        passed += 1;
    } else {
        print::str(b" FAIL\n");
        failed += 1;
    }

    // Test 9: Trigger encapsulation and receive ciphertext
    print::str(b"  Test 9: Key exchange (encaps)...");
    let mut ct_bytes = [0u8; MLKEM768_CT_SIZE];
    let mut key_done = false;
    let done_msg = [CTP_CMD_KEY_DONE, conn_id];
    match ipc::call(ctp_pid, &done_msg) {
        Ok(reply) if reply.data[0] == CTP_CMD_CT_CHUNK => {
            // First ciphertext chunk in the reply
            let ct_off = u16::from_le_bytes([reply.data[2], reply.data[3]]) as usize;
            let ct_chunk = ((reply.len as usize) - 4).min(CHUNK_SIZE);
            if ct_off + ct_chunk <= MLKEM768_CT_SIZE {
                ct_bytes[ct_off..ct_off + ct_chunk].copy_from_slice(&reply.data[4..4 + ct_chunk]);
            }
            let mut ct_received = ct_off + ct_chunk;

            // Receive remaining chunks
            while ct_received < MLKEM768_CT_SIZE {
                // Send ACK
                match ipc::call(ctp_pid, &[0x00]) {
                    Ok(reply) if reply.data[0] == CTP_CMD_CT_CHUNK => {
                        let off = u16::from_le_bytes([reply.data[2], reply.data[3]]) as usize;
                        let chunk = ((reply.len as usize) - 4).min(CHUNK_SIZE);
                        if off + chunk <= MLKEM768_CT_SIZE {
                            ct_bytes[off..off + chunk].copy_from_slice(&reply.data[4..4 + chunk]);
                        }
                        ct_received = off + chunk;
                    }
                    _ => break,
                }
            }
            key_done = ct_received >= MLKEM768_CT_SIZE;
        }
        _ => {}
    }

    if key_done {
        // Decapsulate to get shared secret
        let ct = ml_kem_768::CipherText::try_from_bytes(ct_bytes);
        match ct {
            Ok(ct) => match dk.try_decaps(&ct) {
                Ok(ss) => {
                    let ss_bytes = ss.into_bytes();
                    let nonzero = ss_bytes.iter().any(|&b| b != 0);
                    if nonzero {
                        print::str(b" OK (shared secret derived, ");
                        print::u64(ss_bytes.len() as u64);
                        print::str(b" bytes)\n");
                        passed += 1;
                    } else {
                        print::str(b" FAIL (zero shared secret)\n");
                        failed += 1;
                    }
                }
                Err(_) => {
                    print::str(b" FAIL (decaps failed)\n");
                    failed += 1;
                }
            },
            Err(_) => {
                print::str(b" FAIL (invalid ciphertext)\n");
                failed += 1;
            }
        }
    } else {
        print::str(b" FAIL (incomplete ciphertext)\n");
        failed += 1;
    }

    // Test 10: Encrypted TOKEN + IPC via AES-256-GCM
    print::str(b"  Test 10: Encrypted IPC...");

    if key_done {
        let ct_obj = match ml_kem_768::CipherText::try_from_bytes(ct_bytes) {
            Ok(ct) => ct,
            Err(_) => {
                print::str(b" FAIL (ct parse)\n");
                failed += 1;
                print::str(b"  Results: ");
                print::u64(passed as u64);
                print::str(b" passed, ");
                print::u64(failed as u64);
                print::str(b" failed\n");
                print::str(b"[CTP_TEST] TESTS FAILED\n");
                process::exit(1);
            }
        };
        let ss2 = match dk.try_decaps(&ct_obj) {
            Ok(ss) => ss,
            Err(_) => {
                print::str(b" FAIL (decaps)\n");
                failed += 1;
                print::str(b"  Results: ");
                print::u64(passed as u64);
                print::str(b" passed, ");
                print::u64(failed as u64);
                print::str(b" failed\n");
                print::str(b"[CTP_TEST] TESTS FAILED\n");
                process::exit(1);
            }
        };
        let ss_bytes = ss2.into_bytes();
        let cipher = Aes256Gcm::new((&ss_bytes).into());

        // Send encrypted TOKEN on the control channel
        let mut token_plain = [0u8; 46];
        token_plain[0] = CTRL_TOKEN;
        let subject = b"enc_user";
        token_plain[1..1 + subject.len()].copy_from_slice(subject);
        token_plain[1 + MAX_TOKEN_SUBJECT] = 1; // svc_count at index 33
        let svc_off = 1 + MAX_TOKEN_SUBJECT + 1; // = 34
        token_plain[svc_off..svc_off + 4].copy_from_slice(b"blk0");
        let token_len = svc_off + 4; // only 4 bytes for service name, not 16

        let mut nonce_bytes = [0u8; 12]; // counter 0
        let nonce = aes_gcm::Nonce::from_slice(&nonce_bytes);

        let mut ct_buf = [0u8; 46];
        ct_buf[..token_len].copy_from_slice(&token_plain[..token_len]);
        match cipher.encrypt_in_place_detached(nonce, &[], &mut ct_buf[..token_len]) {
            Ok(tag) => {
                let mut enc_msg = [0u8; 64];
                enc_msg[0] = CTP_CMD_ENCRYPTED_FRAME;
                enc_msg[1] = CHANNEL_CONTROL;
                enc_msg[2..18].copy_from_slice(&tag);
                enc_msg[18..18 + token_len].copy_from_slice(&ct_buf[..token_len]);
                match ipc::call(ctp_pid, &enc_msg[..18 + token_len]) {
                    Ok(reply) => {
                        if reply.data[0] == CTP_CMD_ENCRYPTED_FRAME {
                            // Decrypt server reply (server nonce counter = 1)
                            let rtag: [u8; 16] = reply.data[1..17].try_into().unwrap_or([0; 16]);
                            let rct_len = (reply.len as usize).saturating_sub(17);
                            let mut rplain = [0u8; 46];
                            rplain[..rct_len].copy_from_slice(&reply.data[17..17 + rct_len]);
                            let mut rnonce = [0u8; 12];
                            rnonce[..8].copy_from_slice(&1u64.to_le_bytes());
                            match cipher.decrypt_in_place_detached(
                                aes_gcm::Nonce::from_slice(&rnonce),
                                &[],
                                &mut rplain[..rct_len],
                                aes_gcm::Tag::from_slice(&rtag),
                            ) {
                                Ok(()) if rplain[0] == CTRL_TOKEN_ACCEPT => {
                                    print::str(b" OK (encrypted session established)\n");
                                    passed += 1;
                                }
                                Ok(_) => {
                                    print::str(b" FAIL (token rejected)\n");
                                    failed += 1;
                                }
                                Err(_) => {
                                    print::str(b" FAIL (decrypt)\n");
                                    failed += 1;
                                }
                            }
                        } else {
                            print::str(b" FAIL (not encrypted reply)\n");
                            failed += 1;
                        }
                    }
                    Err(_) => {
                        print::str(b" FAIL (IPC)\n");
                        failed += 1;
                    }
                }
            }
            Err(_) => {
                print::str(b" FAIL (encrypt)\n");
                failed += 1;
            }
        }
    } else {
        print::str(b" SKIP\n");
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
    loop {
        core::hint::spin_loop();
    }
}

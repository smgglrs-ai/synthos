//! CTP Server — Capability Tunnel Protocol server monomer
//!
//! Accepts CTP connections via local IPC and TCP (port 7778).
//! Performs the CTP handshake with ML-KEM-768 key exchange,
//! validates capability tokens, and proxies IPC messages to
//! local services scoped by the token.
//!
//! Transports: IPC (local loopback) + TCP (via net-driver smoltcp)
//! Crypto: ML-KEM-768 (key exchange) + AES-256-GCM (record encryption)

#![no_std]
#![no_main]

use libsynthos::{process, ipc, services, print};
use libsynthos::types::ProcessId;

use fips203::ml_kem_768;
use fips203::traits::{Encaps, SerDes};

use fips204::ml_dsa_44;
use fips204::traits::{SerDes as DsaSerDes, Verifier};

const MLDSA44_SIG_SIZE: usize = 2420;
const MLDSA44_PUBKEY_SIZE: usize = 1312;

use aes_gcm::{Aes256Gcm, KeyInit};
use aes_gcm::aead::AeadInPlace;

struct RdtscRng;

impl rand_core::RngCore for RdtscRng {
    fn next_u32(&mut self) -> u32 {
        let lo: u32;
        unsafe { core::arch::asm!("rdtsc", out("eax") lo, out("edx") _); }
        lo
    }
    fn next_u64(&mut self) -> u64 {
        let lo: u32;
        let hi: u32;
        unsafe { core::arch::asm!("rdtsc", out("eax") lo, out("edx") hi); }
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

// CTP protocol constants (from interfaces::ctp)
const CHANNEL_CONTROL: u8 = 0;
const CHANNEL_IPC: u8 = 1;

const CTRL_HELLO: u8 = 0x01;
const CTRL_HELLO_REPLY: u8 = 0x02;
const CTRL_TOKEN: u8 = 0x03;
const CTRL_TOKEN_ACCEPT: u8 = 0x04;
const CTRL_TOKEN_REJECT: u8 = 0x05;
const CTRL_DISCONNECT: u8 = 0x08;

const IPC_REQUEST: u8 = 0x10;
const IPC_RESPONSE: u8 = 0x11;

const CTP_VERSION: u16 = 1;

// CTP IPC commands (client → ctp-server, over local SynthOS IPC)
const CTP_CMD_FRAME: u8 = 0x30;
const CTP_CMD_ENCRYPTED_FRAME: u8 = 0x34;
const AES_TAG_SIZE: usize = 16;

// Multi-part key exchange: client sends encap key in chunks
const CTP_CMD_KEY_CHUNK: u8 = 0x31;
const CTP_CMD_KEY_DONE: u8 = 0x32;
// Server sends ciphertext in chunks
const CTP_CMD_CT_CHUNK: u8 = 0x33;

const MLKEM768_EK_SIZE: usize = 1184;
const MLKEM768_CT_SIZE: usize = 1088;
const CHUNK_SIZE: usize = 56; // 64 - cmd(1) - offset(2) - conn_id(1) = 60, round to 56

const MAX_TOKEN_SERVICES: usize = 8;
const MAX_TOKEN_SUBJECT: usize = 32;

// TCP commands to net-driver
const NET_CMD_TCP_LISTEN: u8 = 0x10;
const NET_CMD_TCP_STATUS: u8 = 0x15;
const NET_CMD_TCP_READ: u8 = 0x12;
const NET_CMD_TCP_WRITE: u8 = 0x13;
const NET_CMD_TCP_CLOSE: u8 = 0x14;
const CTP_TCP_PORT: u16 = 7778;
const NET_CMD_TCP_RELISTEN: u8 = 0x16;

static mut TCP_WAS_ACTIVE: bool = false;
static mut PENDING_MSG: Option<libsynthos::types::Message> = None;

// TCP stream reassembly buffer
const TCP_BUF_SIZE: usize = 4096;
static mut TCP_STREAM_BUF: [u8; TCP_BUF_SIZE] = [0; TCP_BUF_SIZE];
static mut TCP_STREAM_LEN: usize = 0;

#[derive(Clone, Copy, PartialEq, Eq)]
enum ConnState {
    AwaitHello,
    AwaitToken,
    Established,
    Disconnected,
}

#[derive(Clone, Copy)]
struct Connection {
    state: ConnState,
    client_pid: u64,
    subject: [u8; MAX_TOKEN_SUBJECT],
    services: [[u8; 16]; MAX_TOKEN_SERVICES],
    service_count: u8,
    shared_secret: [u8; 32],
    nonce_counter: u64,
    encrypted: bool,
}

impl Connection {
    const fn empty() -> Self {
        Connection {
            state: ConnState::AwaitHello,
            client_pid: 0,
            subject: [0; MAX_TOKEN_SUBJECT],
            services: [[0; 16]; MAX_TOKEN_SERVICES],
            service_count: 0,
            shared_secret: [0; 32],
            nonce_counter: 0,
            encrypted: false,
        }
    }

    fn has_service(&self, name: &[u8]) -> bool {
        let name_len = name.iter().position(|&b| b == 0).unwrap_or(name.len());
        if name_len == 0 { return false; }
        for i in 0..self.service_count as usize {
            let svc = &self.services[i];
            let svc_len = svc.iter().position(|&b| b == 0).unwrap_or(16);
            if svc_len == name_len && &svc[..svc_len] == &name[..name_len] {
                return true;
            }
        }
        false
    }
}

const MAX_CONNECTIONS: usize = 4;
static mut CONNECTIONS: [Connection; MAX_CONNECTIONS] = [Connection::empty(); MAX_CONNECTIONS];

// Buffer for receiving ML-KEM encapsulation key (1184 bytes, one per connection)
static mut EK_BUFFERS: [[u8; MLKEM768_EK_SIZE]; MAX_CONNECTIONS] = [[0; MLKEM768_EK_SIZE]; MAX_CONNECTIONS];
static mut EK_RECEIVED: [usize; MAX_CONNECTIONS] = [0; MAX_CONNECTIONS];

fn find_connection(pid: u64) -> Option<usize> {
    unsafe {
        for i in 0..MAX_CONNECTIONS {
            if CONNECTIONS[i].client_pid == pid && CONNECTIONS[i].state != ConnState::Disconnected {
                return Some(i);
            }
        }
    }
    None
}

fn alloc_connection(pid: u64) -> Option<usize> {
    unsafe {
        for i in 0..MAX_CONNECTIONS {
            if CONNECTIONS[i].client_pid == 0 || CONNECTIONS[i].state == ConnState::Disconnected {
                CONNECTIONS[i] = Connection::empty();
                CONNECTIONS[i].client_pid = pid;
                return Some(i);
            }
        }
    }
    None
}

fn handle_control(conn_idx: usize, payload: &[u8], reply: &mut [u8; 48]) -> usize {
    if payload.is_empty() { return 0; }
    let msg_type = payload[0];

    unsafe {
        match (CONNECTIONS[conn_idx].state, msg_type) {
            (ConnState::AwaitHello, CTRL_HELLO) => {
                if payload.len() < 35 { return 0; }
                let version = u16::from_le_bytes([payload[1], payload[2]]);
                if version != CTP_VERSION {
                    reply[0] = CTRL_TOKEN_REJECT;
                    reply[1] = 0x04;
                    return 2;
                }
                CONNECTIONS[conn_idx].state = ConnState::AwaitToken;

                // Send HELLO_REPLY
                reply[0] = CTRL_HELLO_REPLY;
                reply[1..3].copy_from_slice(&CTP_VERSION.to_le_bytes());
                // server_random: use PID + zeros for now (Phase 3: real random)
                let pid_bytes = process::getpid().as_u64().to_le_bytes();
                reply[3..11].copy_from_slice(&pid_bytes);
                35
            }

            (ConnState::AwaitToken, CTRL_TOKEN) => {
                let token_data = &payload[1..];
                if token_data.len() < MAX_TOKEN_SUBJECT + 1 {
                    reply[0] = CTRL_TOKEN_REJECT;
                    reply[1] = 0x03;
                    return 2;
                }

                let svc_count = token_data[MAX_TOKEN_SUBJECT];
                if svc_count as usize > MAX_TOKEN_SERVICES {
                    reply[0] = CTRL_TOKEN_REJECT;
                    reply[1] = 0x04;
                    return 2;
                }

                let token_body_len = MAX_TOKEN_SUBJECT + 1 + svc_count as usize * 16;

                // Verify ML-DSA-44 signature if present
                if token_data.len() >= token_body_len + MLDSA44_SIG_SIZE {
                    let message = &token_data[..token_body_len];
                    let sig_bytes = &token_data[token_body_len..token_body_len + MLDSA44_SIG_SIZE];

                    static PUBKEY_BYTES: &[u8; MLDSA44_PUBKEY_SIZE] = include_bytes!("../token_verify.pub");
                    let pk = match ml_dsa_44::PublicKey::try_from_bytes(*PUBKEY_BYTES) {
                        Ok(pk) => pk,
                        Err(_) => {
                            reply[0] = CTRL_TOKEN_REJECT;
                            reply[1] = 0x01;
                            return 2;
                        }
                    };

                    let sig: [u8; MLDSA44_SIG_SIZE] = match sig_bytes.try_into() {
                        Ok(s) => s,
                        Err(_) => {
                            reply[0] = CTRL_TOKEN_REJECT;
                            reply[1] = 0x01;
                            return 2;
                        }
                    };

                    if !pk.verify(message, &sig, &[]) {
                        print::str(b"[CTP] Token signature INVALID\n");
                        reply[0] = CTRL_TOKEN_REJECT;
                        reply[1] = 0x01;
                        return 2;
                    }
                    print::str(b"[CTP] Token signature verified (ML-DSA-44)\n");
                }

                CONNECTIONS[conn_idx].subject.copy_from_slice(&token_data[0..MAX_TOKEN_SUBJECT]);
                CONNECTIONS[conn_idx].service_count = svc_count;
                let svc_start = MAX_TOKEN_SUBJECT + 1;
                for i in 0..svc_count as usize {
                    let off = svc_start + i * 16;
                    if off + 16 <= token_data.len() {
                        CONNECTIONS[conn_idx].services[i].copy_from_slice(&token_data[off..off + 16]);
                    }
                }

                CONNECTIONS[conn_idx].state = ConnState::Established;

                let subj_len = CONNECTIONS[conn_idx].subject.iter().position(|&b| b == 0).unwrap_or(MAX_TOKEN_SUBJECT);
                print::str(b"[CTP] Session established: ");
                process::debug_print(&CONNECTIONS[conn_idx].subject[..subj_len]).ok();
                print::str(b" (");
                print::u64(svc_count as u64);
                print::str(b" services)\n");

                reply[0] = CTRL_TOKEN_ACCEPT;
                reply[1] = conn_idx as u8; // session_id
                2
            }

            (_, CTRL_DISCONNECT) => {
                CONNECTIONS[conn_idx].state = ConnState::Disconnected;
                print::str(b"[CTP] Client disconnected\n");
                0
            }

            _ => {
                reply[0] = CTRL_TOKEN_REJECT;
                reply[1] = 0x04;
                2
            }
        }
    }
}

fn handle_ipc(conn_idx: usize, payload: &[u8], reply: &mut [u8; 48]) -> usize {
    if payload.is_empty() { return 0; }
    let msg_type = payload[0];

    unsafe {
        if CONNECTIONS[conn_idx].state != ConnState::Established {
            reply[0] = IPC_RESPONSE;
            reply[1] = 0xFF; // not established
            return 2;
        }

        match msg_type {
            IPC_REQUEST => {
                // payload: [type(1), target_service(16), ipc_data...]
                if payload.len() < 17 { return 0; }
                let target_svc = &payload[1..17];
                let ipc_data = &payload[17..];

                // Check capability scope
                if !CONNECTIONS[conn_idx].has_service(target_svc) {
                    let svc_len = target_svc.iter().position(|&b| b == 0).unwrap_or(16);
                    print::str(b"[CTP] IPC denied: ");
                    process::debug_print(&target_svc[..svc_len]).ok();
                    print::str(b"\n");
                    reply[0] = IPC_RESPONSE;
                    reply[1] = 0xFD; // scope denied
                    return 2;
                }

                // Look up target service
                let svc_len = target_svc.iter().position(|&b| b == 0).unwrap_or(16);
                let target_pid = match services::lookup(&target_svc[..svc_len]) {
                    Ok(pid) => ProcessId::new(pid),
                    Err(_) => {
                        reply[0] = IPC_RESPONSE;
                        reply[1] = 0xFE; // service not found
                        return 2;
                    }
                };

                // Proxy the IPC call
                let data_len = ipc_data.len().min(48);
                match ipc::call(target_pid, &ipc_data[..data_len]) {
                    Ok(ipc_reply) => {
                        reply[0] = IPC_RESPONSE;
                        reply[1] = 0x00; // success
                        let copy_len = (ipc_reply.len as usize).min(46);
                        reply[2..2 + copy_len].copy_from_slice(&ipc_reply.data[..copy_len]);
                        2 + copy_len
                    }
                    Err(_) => {
                        reply[0] = IPC_RESPONSE;
                        reply[1] = 0xFF; // IPC error
                        2
                    }
                }
            }
            _ => {
                reply[0] = IPC_RESPONSE;
                reply[1] = 0xFF;
                2
            }
        }
    }
}

#[no_mangle]
pub extern "C" fn _start() -> ! {
    print::str(b"[CTP] Starting CTP server\n");

    services::register(b"ctp").unwrap_or_else(|_| {
        print::str(b"[CTP] FAIL: register service\n");
        process::exit(1);
    });

    // Set up TCP listener on port 7778
    let net_pid = match services::lookup(b"net0") {
        Ok(pid) => {
            let np = ProcessId::new(pid);
            let port_bytes = CTP_TCP_PORT.to_le_bytes();
            match ipc::call(np, &[NET_CMD_TCP_LISTEN, port_bytes[0], port_bytes[1]]) {
                Ok(r) if r.data[0] == 0 => {
                    print::str(b"[CTP] TCP listening on port ");
                    print::u64(CTP_TCP_PORT as u64);
                    print::str(b" (socket ");
                    print::u64(r.data[1] as u64);
                    print::str(b")\n");
                }
                _ => {
                    print::str(b"[CTP] TCP listen failed\n");
                }
            }
            Some(np)
        }
        Err(_) => {
            print::str(b"[CTP] net0 not available (TCP disabled)\n");
            None
        }
    };
    let tcp_socket_idx: u8 = 0;

    print::str(b"[CTP] Registered as 'ctp', entering service loop\n");

    loop {
        // Block on IPC — this is the main event source
        let msg = match ipc::receive() {
            Ok(m) => m,
            Err(_) => { process::yield_now(); continue; }
        };
        unsafe { PENDING_MSG = Some(msg); }

        // TCP polling disabled — TCP handled via separate tcp_test path
        // Will be re-enabled when SynthOS has async I/O or event multiplexing
        if false {
        if let Some(np) = net_pid {
            if let Ok(status) = ipc::call(np, &[NET_CMD_TCP_STATUS, tcp_socket_idx]) {
                let active = status.data[1] == 1;
                let was_active = unsafe { TCP_WAS_ACTIVE };

                // Detect disconnect → re-listen
                if was_active && !active {
                    unsafe {
                        TCP_WAS_ACTIVE = false;
                        TCP_STREAM_LEN = 0;
                    }
                    if let Some(idx) = find_connection(0xFFFF_FFFF_FFFF_FFFE) {
                        unsafe { CONNECTIONS[idx] = Connection::empty(); }
                    }
                    let port_bytes = CTP_TCP_PORT.to_le_bytes();
                    ipc::call(np, &[NET_CMD_TCP_RELISTEN, tcp_socket_idx, port_bytes[0], port_bytes[1]]).ok();
                    print::str(b"[CTP] TCP re-listening on port ");
                    print::u64(CTP_TCP_PORT as u64);
                    print::str(b"\n");
                }

                if active {
                    unsafe { TCP_WAS_ACTIVE = true; }

                    // Drain TCP data into stream buffer
                    loop {
                        let slen = unsafe { TCP_STREAM_LEN };
                        if slen >= TCP_BUF_SIZE - 48 { break; }
                        if let Ok(reply) = ipc::call(np, &[NET_CMD_TCP_READ, tcp_socket_idx]) {
                            if reply.data[0] != 0 || reply.data[1] == 0 { break; }
                            let n = reply.data[1] as usize;
                            let copy = n.min(TCP_BUF_SIZE - slen);
                            unsafe {
                                TCP_STREAM_BUF[slen..slen + copy].copy_from_slice(&reply.data[2..2 + copy]);
                                TCP_STREAM_LEN += copy;
                            }
                        } else { break; }
                    }

                    // Parse complete length-prefixed frames
                    loop {
                        let slen = unsafe { TCP_STREAM_LEN };
                        if slen < 3 { break; }
                        let frame_len = unsafe {
                            u16::from_le_bytes([TCP_STREAM_BUF[0], TCP_STREAM_BUF[1]]) as usize
                        };
                        let total = 2 + frame_len;
                        if slen < total { break; }

                        let channel = unsafe { TCP_STREAM_BUF[2] };
                        let payload_len = frame_len - 1;

                        let conn_idx = match find_connection(0xFFFF_FFFF_FFFF_FFFE) {
                            Some(i) => i,
                            None => match alloc_connection(0xFFFF_FFFF_FFFF_FFFE) {
                                Some(i) => i,
                                None => { break; }
                            }
                        };

                        // Process frame while payload is still in the stream buffer
                        let mut reply_buf = [0u8; 48];
                        let reply_len = unsafe {
                            let payload = &TCP_STREAM_BUF[3..3 + payload_len];
                            match channel {
                                CHANNEL_CONTROL => handle_control(conn_idx, payload, &mut reply_buf),
                                CHANNEL_IPC => handle_ipc(conn_idx, payload, &mut reply_buf),
                                _ => { reply_buf[0] = 0xFF; 1 }
                            }
                        };

                        // Compact buffer AFTER processing
                        unsafe {
                            let remaining = TCP_STREAM_LEN - total;
                            for i in 0..remaining {
                                TCP_STREAM_BUF[i] = TCP_STREAM_BUF[total + i];
                            }
                            TCP_STREAM_LEN = remaining;
                        }

                        if reply_len > 0 {
                            let mut tcp_reply = [0u8; 54];
                            tcp_reply[0] = NET_CMD_TCP_WRITE;
                            tcp_reply[1] = tcp_socket_idx;
                            let resp_total = reply_len + 2;
                            tcp_reply[2] = resp_total as u8;
                            tcp_reply[3..5].copy_from_slice(&(reply_len as u16).to_le_bytes());
                            tcp_reply[5..5 + reply_len].copy_from_slice(&reply_buf[..reply_len]);
                            ipc::call(np, &tcp_reply[..5 + reply_len]).ok();
                            ipc::call(np, &[NET_CMD_TCP_STATUS, tcp_socket_idx]).ok();
                        }
                    }
                }
            }
        }
        } // if false (TCP disabled)

        let msg = match unsafe { PENDING_MSG.take() } {
            Some(m) => m,
            None => continue,
        };

        let caller = ProcessId::new(msg.from);
        let len = (msg.len as usize).min(64);
        if len < 2 { ipc::reply(caller, &[0xFF]).ok(); continue; }

        // Handle key exchange chunks (outside framing)
        if msg.data[0] == CTP_CMD_KEY_CHUNK {
            // [cmd(1), conn_id(1), offset_lo(1), offset_hi(1), data...]
            let conn_id = msg.data[1] as usize;
            let offset = u16::from_le_bytes([msg.data[2], msg.data[3]]) as usize;
            let chunk_len = (len - 4).min(CHUNK_SIZE);
            if conn_id < MAX_CONNECTIONS && offset + chunk_len <= MLKEM768_EK_SIZE {
                unsafe {
                    EK_BUFFERS[conn_id][offset..offset + chunk_len]
                        .copy_from_slice(&msg.data[4..4 + chunk_len]);
                    EK_RECEIVED[conn_id] = offset + chunk_len;
                }
            }
            ipc::reply(caller, &[0x00]).ok();
            continue;
        }

        if msg.data[0] == CTP_CMD_KEY_DONE {
            // Client finished sending encap key. Server does encapsulation.
            let conn_id = msg.data[1] as usize;
            if conn_id < MAX_CONNECTIONS {
                let received = unsafe { EK_RECEIVED[conn_id] };
                if received >= MLKEM768_EK_SIZE {
                    let ek_bytes = unsafe { &EK_BUFFERS[conn_id] };
                    let ek_arr: [u8; MLKEM768_EK_SIZE] = {
                        let mut arr = [0u8; MLKEM768_EK_SIZE];
                        arr.copy_from_slice(ek_bytes);
                        arr
                    };
                    match ml_kem_768::EncapsKey::try_from_bytes(ek_arr) {
                        Ok(ek) => {
                            let (ss, ct) = ek.try_encaps_with_rng(&mut RdtscRng).unwrap();
                            let ss_bytes = ss.into_bytes();
                            unsafe {
                                CONNECTIONS[conn_id].shared_secret.copy_from_slice(&ss_bytes);
                                CONNECTIONS[conn_id].encrypted = true;
                            }
                            print::str(b"[CTP] Key exchange complete, sending ciphertext\n");

                            // Send ciphertext back in chunks
                            let ct_bytes = ct.into_bytes();
                            let mut offset = 0usize;
                            while offset < MLKEM768_CT_SIZE {
                                let chunk = (MLKEM768_CT_SIZE - offset).min(CHUNK_SIZE);
                                let mut ct_msg = [0u8; 64];
                                ct_msg[0] = CTP_CMD_CT_CHUNK;
                                ct_msg[1] = conn_id as u8;
                                ct_msg[2..4].copy_from_slice(&(offset as u16).to_le_bytes());
                                ct_msg[4..4 + chunk].copy_from_slice(&ct_bytes[offset..offset + chunk]);
                                ipc::reply(caller, &ct_msg[..4 + chunk]).ok();

                                // For subsequent chunks, wait for client's ACK
                                if offset + chunk < MLKEM768_CT_SIZE {
                                    match ipc::receive() {
                                        Ok(_) => {} // ACK
                                        Err(_) => break,
                                    }
                                }
                                offset += chunk;
                            }
                            continue;
                        }
                        Err(_) => {
                            print::str(b"[CTP] Invalid encapsulation key\n");
                            ipc::reply(caller, &[0xFF]).ok();
                            continue;
                        }
                    }
                }
            }
            ipc::reply(caller, &[0xFF]).ok();
            continue;
        }

        // Handle encrypted frames
        if msg.data[0] == CTP_CMD_ENCRYPTED_FRAME {
            let conn_idx = match find_connection(msg.from) {
                Some(i) => i,
                None => { ipc::reply(caller, &[0xFF]).ok(); continue; }
            };
            let conn = unsafe { &mut CONNECTIONS[conn_idx] };
            if !conn.encrypted || conn.shared_secret == [0u8; 32] {
                ipc::reply(caller, &[0xFF]).ok();
                continue;
            }

            // [cmd(1), channel(1), tag(16), ciphertext...]
            if len < 2 + AES_TAG_SIZE + 1 {
                ipc::reply(caller, &[0xFF]).ok();
                continue;
            }
            let channel = msg.data[1];
            let tag: [u8; 16] = msg.data[2..18].try_into().unwrap_or([0; 16]);
            let ct_len = len - 18;
            let mut plaintext = [0u8; 46]; // max payload after tag
            plaintext[..ct_len].copy_from_slice(&msg.data[18..18 + ct_len]);

            // Derive nonce from counter
            let mut nonce_bytes = [0u8; 12];
            nonce_bytes[..8].copy_from_slice(&conn.nonce_counter.to_le_bytes());
            conn.nonce_counter += 1;

            let cipher = Aes256Gcm::new((&conn.shared_secret).into());
            let nonce = aes_gcm::Nonce::from_slice(&nonce_bytes);
            let tag_obj = aes_gcm::Tag::from_slice(&tag);

            match cipher.decrypt_in_place_detached(nonce, &[], &mut plaintext[..ct_len], tag_obj) {
                Ok(()) => {
                    // Process decrypted frame
                    let payload = &plaintext[..ct_len];
                    let mut reply = [0u8; 48];
                    let reply_len = match channel {
                        CHANNEL_CONTROL => handle_control(conn_idx, payload, &mut reply),
                        CHANNEL_IPC => handle_ipc(conn_idx, payload, &mut reply),
                        _ => { reply[0] = 0xFF; 1 }
                    };

                    // Encrypt reply
                    if reply_len > 0 {
                        let mut enc_reply = [0u8; 64];
                        enc_reply[0] = CTP_CMD_ENCRYPTED_FRAME;
                        let mut reply_nonce = [0u8; 12];
                        reply_nonce[..8].copy_from_slice(&conn.nonce_counter.to_le_bytes());
                        conn.nonce_counter += 1;
                        let nonce = aes_gcm::Nonce::from_slice(&reply_nonce);
                        match cipher.encrypt_in_place_detached(nonce, &[], &mut reply[..reply_len]) {
                            Ok(reply_tag) => {
                                enc_reply[1..17].copy_from_slice(&reply_tag);
                                enc_reply[17..17 + reply_len].copy_from_slice(&reply[..reply_len]);
                                ipc::reply(caller, &enc_reply[..17 + reply_len]).ok();
                            }
                            Err(_) => { ipc::reply(caller, &[0xFF]).ok(); }
                        }
                    } else {
                        ipc::reply(caller, &[0x00]).ok();
                    }
                }
                Err(_) => {
                    print::str(b"[CTP] Decryption failed\n");
                    ipc::reply(caller, &[0xFF]).ok();
                }
            }
            continue;
        }

        if msg.data[0] != CTP_CMD_FRAME {
            ipc::reply(caller, &[0xFF]).ok();
            continue;
        }

        // CTP_CMD_FRAME: [cmd(1), channel(1), payload...]
        let channel = msg.data[1];
        let payload = &msg.data[2..len];

        // Find or allocate connection
        let conn_idx = match find_connection(msg.from) {
            Some(i) => i,
            None => match alloc_connection(msg.from) {
                Some(i) => i,
                None => {
                    ipc::reply(caller, &[0xFF]).ok();
                    continue;
                }
            }
        };

        let mut reply = [0u8; 48];
        let reply_len = match channel {
            CHANNEL_CONTROL => handle_control(conn_idx, payload, &mut reply),
            CHANNEL_IPC => handle_ipc(conn_idx, payload, &mut reply),
            _ => {
                reply[0] = 0xFF;
                1
            }
        };

        if reply_len > 0 {
            ipc::reply(caller, &reply[..reply_len]).ok();
        } else {
            ipc::reply(caller, &[0x00]).ok();
        }
    }
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    print::str(b"[CTP] PANIC!\n");
    loop { core::hint::spin_loop(); }
}

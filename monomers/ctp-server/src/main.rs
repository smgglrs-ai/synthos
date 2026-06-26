//! CTP Server — Capability Tunnel Protocol server monomer
//!
//! Accepts CTP connections via local IPC (loopback transport for Phase 2).
//! Performs the CTP handshake, validates capability tokens, and proxies
//! IPC messages to local services scoped by the token.
//!
//! Transport: IPC-based loopback (Phase 2). Network transport (Phase 4).
//! Crypto: Unencrypted (Phase 2). ML-KEM + AES-256-GCM (Phase 3).

#![no_std]
#![no_main]

use libsynthos::{process, ipc, services, print};
use libsynthos::types::ProcessId;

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

const MAX_TOKEN_SERVICES: usize = 8;
const MAX_TOKEN_SUBJECT: usize = 32;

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
}

impl Connection {
    const fn empty() -> Self {
        Connection {
            state: ConnState::AwaitHello,
            client_pid: 0,
            subject: [0; MAX_TOKEN_SUBJECT],
            services: [[0; 16]; MAX_TOKEN_SERVICES],
            service_count: 0,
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
                // Parse capability token from payload[1..]
                let token_data = &payload[1..];
                if token_data.len() < MAX_TOKEN_SUBJECT + 1 {
                    reply[0] = CTRL_TOKEN_REJECT;
                    reply[1] = 0x03;
                    return 2;
                }

                CONNECTIONS[conn_idx].subject.copy_from_slice(&token_data[0..MAX_TOKEN_SUBJECT]);
                let svc_count = token_data[MAX_TOKEN_SUBJECT];
                if svc_count as usize > MAX_TOKEN_SERVICES {
                    reply[0] = CTRL_TOKEN_REJECT;
                    reply[1] = 0x04;
                    return 2;
                }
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

    print::str(b"[CTP] Registered as 'ctp', entering service loop\n");

    loop {
        let msg = match ipc::receive() {
            Ok(m) => m,
            Err(_) => { process::yield_now(); continue; }
        };

        let caller = ProcessId::new(msg.from);
        let len = (msg.len as usize).min(64);
        if len < 2 { ipc::reply(caller, &[0xFF]).ok(); continue; }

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

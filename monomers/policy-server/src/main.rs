//! PolicyServer — dynamic policy enforcement monomer
//!
//! Registers as the system's PolicyServer, receives spawn notifications
//! from the kernel, manages session lifecycle for LoginService, and is
//! the capability broker for router configuration.
//!
//! The kernel tracks the PolicyServer PID through a privileged syscall
//! (`register_policy_server`) and clears it on exit. The net-driver asks
//! the kernel for that PID on every control message, so this process is
//! the only principal whose route/NAT/NAPT commands it will apply.
//! Ordinary clients never hold that authority: they send a mediated
//! `NET_CONFIG` request here, and this server forwards it only when the
//! caller belongs to a session created by LoginService.

#![no_std]
#![no_main]

use libsynthos::net::{NetControl, RouteConfig};
use libsynthos::policy::SessionTable;
use libsynthos::types::Message;
use libsynthos::{ipc, policy, process, services};

const CMD_SPAWN_NOTIFY: u8 = 0x01;
const CMD_CREATE_SESSION: u8 = 0x10;
const CMD_SET_PROCESS_SESSION: u8 = 0x11;
const CMD_TERMINATE_SESSION: u8 = 0x12;
const CMD_NET_CONFIG: u8 = 0x30;
const CMD_NET_READY: u8 = 0xA1;

const STATUS_OK: u8 = 0;
const STATUS_DENIED: u8 = 1;
const STATUS_TABLE_FULL: u8 = 2;
const STATUS_MALFORMED: u8 = 4;
/// Broker-local failure (could not reach `net0`). Kept distinct from
/// the driver's table-full status so a transport error is not reported
/// as a full table.
const STATUS_UNAVAILABLE: u8 = 5;

/// Boot routing policy. The interface address belongs to the net-driver
/// (`NET_CMD_INFO`); the default gateway is a deployment choice, so it
/// lives here rather than as a compile-time route in the driver.
const BOOT_GATEWAY: [u8; 4] = [10, 0, 2, 2];

fn is_service(name: &[u8], pid: u64) -> bool {
    services::lookup(name)
        .map(|service_pid| service_pid == pid)
        .unwrap_or(false)
}

fn read_u64(bytes: &[u8]) -> u64 {
    let mut buf = [0u8; 8];
    buf.copy_from_slice(&bytes[..8]);
    u64::from_le_bytes(buf)
}

/// The only operation classes the broker forwards. Restricting the
/// forwarded opcode keeps the policy server a configuration broker
/// rather than a general proxy for the driver's command surface.
fn is_config_opcode(cmd: u8) -> bool {
    matches!(cmd, 0x20..=0x33)
}

fn send_status(caller: libsynthos::ProcessId, status: u8) {
    ipc::reply(caller, &[status]).ok();
}

/// Boot routing policy, applied when the dataplane announces readiness.
fn install_boot_route() {
    let control = match NetControl::connect() {
        Ok(control) => control,
        Err(_) => {
            process::debug_print(b"[POLICY] net0 unavailable for boot route\n").ok();
            return;
        }
    };

    let route = RouteConfig {
        network: [0, 0, 0, 0],
        prefix_len: 0,
        next_hop: BOOT_GATEWAY,
        port: 0,
        vrf: 0,
    };

    match control.route_add(&route) {
        Ok(()) => process::debug_print(b"[POLICY] net0 boot route installed\n").ok(),
        Err(_) => process::debug_print(b"[POLICY] net0 boot route failed\n").ok(),
    };
}

/// Forward an authenticated session member's request to the driver.
fn handle_net_config(sessions: &SessionTable, msg: &Message) {
    let caller = libsynthos::ProcessId::new(msg.from);

    if !sessions.is_member(msg.from) {
        send_status(caller, STATUS_DENIED);
        return;
    }

    let net_pid = match services::lookup(b"net0") {
        Ok(pid) => pid,
        Err(_) => {
            send_status(caller, STATUS_UNAVAILABLE);
            return;
        }
    };

    let len = msg.len.min(64) as usize;
    if len < 2 || !is_config_opcode(msg.data[1]) {
        send_status(caller, STATUS_MALFORMED);
        return;
    }

    match ipc::call(libsynthos::ProcessId::new(net_pid), &msg.data[1..len]) {
        Ok(reply) => {
            if reply.len == 0 {
                send_status(caller, STATUS_MALFORMED);
            } else {
                let reply_len = reply.len.min(64) as usize;
                ipc::reply(caller, &reply.data[..reply_len]).ok();
            }
        }
        Err(_) => send_status(caller, STATUS_UNAVAILABLE),
    }
}

#[no_mangle]
pub extern "C" fn _start() -> ! {
    process::debug_print(b"[POLICY] Starting PolicyServer\n").ok();

    match services::register(b"policy") {
        Ok(()) => process::debug_print(b"[POLICY] Registered as 'policy'\n").ok(),
        Err(_) => {
            process::debug_print(b"[POLICY] FAIL: register service\n").ok();
            process::exit(1);
        }
    };

    match policy::register_policy_server() {
        Ok(()) => process::debug_print(b"[POLICY] Registered with kernel\n").ok(),
        Err(_) => {
            process::debug_print(b"[POLICY] FAIL: register with kernel\n").ok();
            process::exit(1);
        }
    };

    process::debug_print(b"[POLICY] Ready, entering main loop\n").ok();

    // Session state is owned by this loop rather than a `static mut`:
    // exactly one caller mutates it, so the table stays explicit state.
    let mut sessions = SessionTable::new();

    loop {
        let msg = match ipc::receive() {
            Ok(m) => m,
            Err(_) => continue,
        };

        let caller = libsynthos::ProcessId::new(msg.from);

        match msg.data[0] {
            CMD_SPAWN_NOTIFY => handle_spawn_notify(&msg),
            CMD_CREATE_SESSION => {
                // Session creation is the authenticated-login step, so
                // only the LoginService may mint one.
                if !is_service(b"login", msg.from) {
                    send_status(caller, STATUS_DENIED);
                    continue;
                }
                match sessions.create(msg.from) {
                    Some(session_id) => {
                        let mut reply = [0u8; 9];
                        reply[0] = STATUS_OK;
                        reply[1..9].copy_from_slice(&session_id.to_le_bytes());
                        ipc::reply(caller, &reply).ok();
                    }
                    None => send_status(caller, STATUS_TABLE_FULL),
                }
            }
            CMD_SET_PROCESS_SESSION => {
                if msg.len < 17 {
                    send_status(caller, STATUS_MALFORMED);
                    continue;
                }
                let target_pid = read_u64(&msg.data[1..9]);
                let session_id = read_u64(&msg.data[9..17]);
                let status = if sessions.set_member(msg.from, target_pid, session_id) {
                    STATUS_OK
                } else {
                    STATUS_DENIED
                };
                send_status(caller, status);
            }
            CMD_TERMINATE_SESSION => {
                if msg.len < 9 {
                    send_status(caller, STATUS_MALFORMED);
                    continue;
                }
                let session_id = read_u64(&msg.data[1..9]);
                match sessions.terminate(msg.from, session_id) {
                    Some(removed) => {
                        let mut reply = [0u8; 9];
                        reply[0] = STATUS_OK;
                        reply[1..9].copy_from_slice(&removed.to_le_bytes());
                        ipc::reply(caller, &reply).ok();
                    }
                    None => send_status(caller, STATUS_DENIED),
                }
            }
            CMD_NET_CONFIG => handle_net_config(&sessions, &msg),
            CMD_NET_READY => {
                // Only the real net0 service can trigger the boot policy.
                if is_service(b"net0", msg.from) {
                    install_boot_route();
                }
            }
            _ => {}
        }
    }
}

fn handle_spawn_notify(msg: &Message) {
    if msg.len < 9 {
        return;
    }

    let new_pid = read_u64(&msg.data[1..9]);

    process::debug_print(b"[POLICY] Spawn notify PID ").ok();
    print_u64(new_pid);

    let label = match crate::policy::get_security_label(new_pid) {
        Ok(l) => l,
        Err(_) => 0,
    };

    if label != 0 {
        process::debug_print(b" label=").ok();
        print_u64(label);
    }
    process::debug_print(b"\n").ok();

    match policy::resume_process(new_pid) {
        Ok(()) => {}
        Err(_) => {
            process::debug_print(b"[POLICY] FAIL: resume PID ").ok();
            print_u64(new_pid);
            process::debug_print(b"\n").ok();
        }
    }
}

fn print_u64(val: u64) {
    let mut buf = [b'0'; 3];
    let mut v = val;
    for i in (0..3).rev() {
        buf[i] = b'0' + (v % 10) as u8;
        v /= 10;
    }
    let start = buf.iter().position(|&b| b != b'0').unwrap_or(2);
    process::debug_print(&buf[start..]).ok();
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    process::debug_print(b"[POLICY] PANIC!\n").ok();
    loop {
        core::hint::spin_loop();
    }
}

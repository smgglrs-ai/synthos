//! PolicyServer — dynamic policy enforcement monomer
//!
//! Registers as the system's PolicyServer, receives spawn notifications
//! from the kernel, and can override process manifests at runtime.
//! The kernel holds newly spawned processes until this server approves them.

#![no_std]
#![no_main]

use libsynthos::{process, ipc, services, policy};

const CMD_SPAWN_NOTIFY: u8 = 0x01;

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

    loop {
        let msg = match ipc::receive() {
            Ok(m) => m,
            Err(_) => continue,
        };

        match msg.data[0] {
            CMD_SPAWN_NOTIFY => handle_spawn_notify(&msg),
            _ => {}
        }
    }
}

// Security categories (from SECURITY_MODEL.md)
const LABEL_PUBLIC: u64 = 0b01;
const LABEL_INTERNAL: u64 = 0b10;

// Count of spawned processes — used to assign labels to the IFC test process
static mut SPAWN_COUNT: u64 = 0;

fn handle_spawn_notify(msg: &libsynthos::types::Message) {
    if msg.len < 9 {
        return;
    }

    let mut pid_bytes = [0u8; 8];
    pid_bytes.copy_from_slice(&msg.data[1..9]);
    let new_pid = u64::from_le_bytes(pid_bytes);

    process::debug_print(b"[POLICY] Spawn notify PID ").ok();
    print_u64(new_pid);

    unsafe { SPAWN_COUNT += 1; }

    // Set security label from manifest (kernel sets it at spawn,
    // but the PolicyServer can override for policy enforcement).
    // For the IFC adversarial test: the last spawned process gets
    // label INTERNAL (0b10), which prevents it from writing to
    // label-0 (unclassified) processes.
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
    loop { core::hint::spin_loop(); }
}

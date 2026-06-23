//! CredentialStore — credential verification service
//!
//! Verifies user credentials and returns the user's session manifest.
//! For v1: hardcoded users. Future: reads from /data/users/ on SynthFS.
//!
//! IPC protocol:
//!   CMD_VERIFY (0x01): bytes 1 = name_len, 2..2+name_len = username,
//!     then pass_len, then password hash
//!   Reply: byte 0 = status (0=valid, 1=invalid),
//!     bytes 1..9 = security_label (u64 LE) if valid

#![no_std]
#![no_main]

use libsynthos::{process, ipc, services, print};

const CMD_VERIFY: u8 = 0x01;

struct UserEntry {
    name: &'static [u8],
    password: &'static [u8],
    security_label: u64,
}

const USERS: [UserEntry; 3] = [
    UserEntry { name: b"admin", password: b"admin", security_label: 0x03 },
    UserEntry { name: b"user", password: b"user", security_label: 0x01 },
    UserEntry { name: b"guest", password: b"guest", security_label: 0x00 },
];

#[no_mangle]
pub extern "C" fn _start() -> ! {
    print::str(b"[CREDS] Starting credential store\n");

    services::register(b"creds").unwrap_or_else(|_| {
        print::str(b"[CREDS] FAIL: register service\n");
        process::exit(1);
    });

    print::str(b"[CREDS] Service ready\n");

    loop {
        let msg = match ipc::receive() {
            Ok(m) => m,
            Err(_) => continue,
        };

        let caller = libsynthos::ProcessId::new(msg.from);
        let len = (msg.len as usize).min(64);

        if len < 3 || msg.data[0] != CMD_VERIFY {
            ipc::reply(caller, &[0xFF]).ok();
            continue;
        }

        let name_len = msg.data[1] as usize;
        if 2 + name_len + 1 > len {
            ipc::reply(caller, &[1]).ok();
            continue;
        }
        let name = &msg.data[2..2 + name_len];
        let pass_offset = 2 + name_len;
        let pass_len = msg.data[pass_offset] as usize;
        if pass_offset + 1 + pass_len > len {
            ipc::reply(caller, &[1]).ok();
            continue;
        }
        let pass = &msg.data[pass_offset + 1..pass_offset + 1 + pass_len];

        let mut found = false;
        let mut label = 0u64;
        for user in &USERS {
            if user.name == name && user.password == pass {
                found = true;
                label = user.security_label;
                break;
            }
        }

        if found {
            let mut reply = [0u8; 9];
            reply[0] = 0; // valid
            reply[1..9].copy_from_slice(&label.to_le_bytes());
            ipc::reply(caller, &reply).ok();
        } else {
            ipc::reply(caller, &[1]).ok(); // invalid
        }
    }
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    print::str(b"[CREDS] PANIC!\n");
    loop { core::hint::spin_loop(); }
}

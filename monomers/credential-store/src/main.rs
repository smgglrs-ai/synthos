//! CredentialStore — credential verification service
//!
//! Verifies user credentials by hashing the provided password with
//! SHA-256 and comparing against stored hashes. Never stores or
//! compares plaintext passwords.
//!
//! IPC protocol:
//!   CMD_VERIFY (0x01): bytes 1 = name_len, 2..2+name_len = username,
//!     then pass_len, then password (plaintext over IPC, hashed here)
//!   Reply: byte 0 = status (0=valid, 1=invalid),
//!     bytes 1..9 = security_label (u64 LE) if valid

#![no_std]
#![no_main]

mod sha256;

use libsynthos::{process, ipc, services, print};

const CMD_VERIFY: u8 = 0x01;

struct UserEntry {
    name: &'static [u8],
    password_hash: [u8; 32],
    security_label: u64,
}

const USERS: [UserEntry; 3] = [
    // sha256("admin")
    UserEntry {
        name: b"admin",
        password_hash: [
            0x8c, 0x69, 0x76, 0xe5, 0xb5, 0x41, 0x04, 0x15,
            0xbd, 0xe9, 0x08, 0xbd, 0x4d, 0xee, 0x15, 0xdf,
            0xb1, 0x67, 0xa9, 0xc8, 0x73, 0xfc, 0x4b, 0xb8,
            0xa8, 0x1f, 0x6f, 0x2a, 0xb4, 0x48, 0xa9, 0x18,
        ],
        security_label: 0x03,
    },
    // sha256("user")
    UserEntry {
        name: b"user",
        password_hash: [
            0x04, 0xf8, 0x99, 0x6d, 0xa7, 0x63, 0xb7, 0xa9,
            0x69, 0xb1, 0x02, 0x8e, 0xe3, 0x00, 0x75, 0x69,
            0xea, 0xf3, 0xa6, 0x35, 0x48, 0x6d, 0xda, 0xb2,
            0x11, 0xd5, 0x12, 0xc8, 0x5b, 0x9d, 0xf8, 0xfb,
        ],
        security_label: 0x01,
    },
    // sha256("guest")
    UserEntry {
        name: b"guest",
        password_hash: [
            0x84, 0x98, 0x3c, 0x60, 0xf7, 0xda, 0xad, 0xc1,
            0xcb, 0x86, 0x98, 0x62, 0x1f, 0x80, 0x2c, 0x0d,
            0x9f, 0x9a, 0x3c, 0x3c, 0x29, 0x5c, 0x81, 0x07,
            0x48, 0xfb, 0x04, 0x81, 0x15, 0xc1, 0x86, 0xec,
        ],
        security_label: 0x00,
    },
];

fn hash_eq(a: &[u8; 32], b: &[u8; 32]) -> bool {
    // Constant-time comparison to prevent timing side-channels
    let mut diff = 0u8;
    let mut i = 0;
    while i < 32 {
        diff |= a[i] ^ b[i];
        i += 1;
    }
    diff == 0
}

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

        let input_hash = sha256::sha256(pass);

        let mut found = false;
        let mut label = 0u64;
        for user in &USERS {
            if user.name == name && hash_eq(&user.password_hash, &input_hash) {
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

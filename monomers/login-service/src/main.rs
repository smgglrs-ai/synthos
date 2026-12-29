//! LoginService — session lifecycle manager
//!
//! Displays login prompt on the console, verifies credentials via
//! CredentialStore, creates sessions via PolicyServer, spawns shell.
//! Monitors shell exit and redisplays login prompt.
//!
//! One LoginService per console (framebuffer, serial, future network).

#![no_std]
#![no_main]

use libsynthos::console::{ConsoleClient, Rgb, STYLE_BOLD, STYLE_DIM};
use libsynthos::{fs, ipc, memory, print, process, services};

const CMD_VERIFY: u8 = 0x01;
const CMD_CREATE_SESSION: u8 = 0x10;
const CMD_SET_PROCESS_SESSION: u8 = 0x11;
const CMD_TERMINATE_SESSION: u8 = 0x12;

const MAX_INPUT: usize = 32;

#[no_mangle]
pub extern "C" fn _start() -> ! {
    print::str(b"[LOGIN] Starting login service\n");

    fs::mount(b"/data/", b"fs").ok();

    // Connect to console
    let mut con_opt: Option<ConsoleClient> = None;
    for _ in 0..5000 {
        match ConsoleClient::connect() {
            Ok(c) => {
                con_opt = Some(c);
                break;
            }
            Err(_) => process::yield_now(),
        }
    }
    let con = match con_opt {
        Some(c) => c,
        None => {
            print::str(b"[LOGIN] FAIL: console not available\n");
            process::exit(1);
        }
    };

    print::str(b"[LOGIN] Connected to console\n");
    process::set_console(con.pid()).ok();

    // Register as login service
    services::register(b"login").unwrap_or_else(|_| {
        print::str(b"[LOGIN] FAIL: register service\n");
        process::exit(1);
    });

    // Wait for credential store
    let mut creds_pid = 0u64;
    for _ in 0..5000 {
        match services::lookup(b"creds") {
            Ok(pid) => {
                creds_pid = pid;
                break;
            }
            Err(_) => process::yield_now(),
        }
    }
    if creds_pid == 0 {
        print::str(b"[LOGIN] FAIL: credential store not available\n");
        process::exit(1);
    }

    // Wait for policy server
    let mut policy_pid = 0u64;
    for _ in 0..5000 {
        match services::lookup(b"policy") {
            Ok(pid) => {
                policy_pid = pid;
                break;
            }
            Err(_) => process::yield_now(),
        }
    }
    if policy_pid == 0 {
        print::str(b"[LOGIN] FAIL: policy server not available\n");
        process::exit(1);
    }

    print::str(b"[LOGIN] Service ready\n");

    loop {
        login_loop(&con, creds_pid, policy_pid);
    }
}

fn login_loop(con: &ConsoleClient, creds_pid: u64, policy_pid: u64) {
    con.clear().ok();

    con.style(Rgb::new(0x55, 0xFF, 0x55), Rgb::new(0, 0, 0), STYLE_BOLD)
        .ok();
    con.write(b"SynthOS").ok();
    con.style(Rgb::new(0xAA, 0xAA, 0xAA), Rgb::new(0, 0, 0), 0)
        .ok();
    con.write(b" v0.1\n\n").ok();

    // Read username
    con.write(b"login: ").ok();
    let mut username = [0u8; MAX_INPUT];
    let name_len = read_line(con, &mut username, true);
    if name_len == 0 {
        return;
    }

    // Read password
    con.write(b"password: ").ok();
    let mut password = [0u8; MAX_INPUT];
    let pass_len = read_line(con, &mut password, false);

    // Verify credentials
    let mut verify_msg = [0u8; 64];
    verify_msg[0] = CMD_VERIFY;
    verify_msg[1] = name_len as u8;
    verify_msg[2..2 + name_len].copy_from_slice(&username[..name_len]);
    let pass_offset = 2 + name_len;
    verify_msg[pass_offset] = pass_len as u8;
    verify_msg[pass_offset + 1..pass_offset + 1 + pass_len].copy_from_slice(&password[..pass_len]);

    let creds = libsynthos::ProcessId::new(creds_pid);
    let reply = match ipc::call(creds, &verify_msg[..pass_offset + 1 + pass_len]) {
        Ok(r) => r,
        Err(_) => {
            con.style(Rgb::new(0xFF, 0x55, 0x55), Rgb::new(0, 0, 0), 0)
                .ok();
            con.write(b"Authentication error\n").ok();
            con.style(Rgb::new(0xAA, 0xAA, 0xAA), Rgb::new(0, 0, 0), 0)
                .ok();
            wait_seconds(2);
            return;
        }
    };

    if reply.data[0] != 0 {
        con.style(Rgb::new(0xFF, 0x55, 0x55), Rgb::new(0, 0, 0), 0)
            .ok();
        con.write(b"Authentication failed.\n").ok();
        con.style(Rgb::new(0xAA, 0xAA, 0xAA), Rgb::new(0, 0, 0), 0)
            .ok();
        wait_seconds(2);
        return;
    }

    let security_label = u64::from_le_bytes(reply.data[1..9].try_into().unwrap_or([0; 8]));

    // Create session via PolicyServer
    let policy = libsynthos::ProcessId::new(policy_pid);
    let session_reply = match ipc::call(policy, &[CMD_CREATE_SESSION]) {
        Ok(r) => r,
        Err(_) => {
            con.write(b"Session creation failed\n").ok();
            return;
        }
    };

    if session_reply.data[0] != 0 {
        con.write(b"Session creation denied\n").ok();
        return;
    }

    let session_id = u64::from_le_bytes(session_reply.data[1..9].try_into().unwrap_or([0; 8]));

    // Find and spawn shell — try boot programs first, fall back to disk
    let shell = match spawn_shell() {
        Some(pid) => pid,
        None => {
            con.write(b"Shell not found\n").ok();
            return;
        }
    };

    // Set session on shell via PolicyServer
    let mut set_msg = [0u8; 17];
    set_msg[0] = CMD_SET_PROCESS_SESSION;
    set_msg[1..9].copy_from_slice(&shell.as_u64().to_le_bytes());
    set_msg[9..17].copy_from_slice(&session_id.to_le_bytes());
    ipc::call(policy, &set_msg).ok();

    con.write(b"\n").ok();
    con.style(Rgb::new(0x55, 0xFF, 0x55), Rgb::new(0, 0, 0), 0)
        .ok();
    con.write(b"Welcome, ").ok();
    con.write(&username[..name_len]).ok();
    con.write(b". Session ").ok();
    write_u64(con, session_id);
    con.write(b"\n").ok();
    con.style(Rgb::new(0xAA, 0xAA, 0xAA), Rgb::new(0, 0, 0), 0)
        .ok();

    print::str(b"[LOGIN] Session ");
    print::u64(session_id);
    print::str(b" started for ");
    process::debug_print(&username[..name_len]).ok();
    print::str(b" (shell PID ");
    print::u64(shell.as_u64());
    print::str(b")\n");

    // Wait for shell to exit — poll process state
    // The shell is a child of LoginService so we'll receive
    // notification when it exits. For now, yield and check.
    loop {
        // Check if shell is still alive by trying to send to it
        // (a dead process will fail). Simple approach: yield and
        // wait for IPC from shell or timeout.
        for _ in 0..500 {
            process::yield_now();
        }
        // Check if we got a logout request via IPC
        match ipc::try_receive() {
            Ok(Some(msg)) => {
                if msg.data[0] == 0xFE {
                    // Logout request from shell
                    break;
                }
            }
            _ => {}
        }
    }

    // Terminate session
    let mut term_msg = [0u8; 9];
    term_msg[0] = CMD_TERMINATE_SESSION;
    term_msg[1..9].copy_from_slice(&session_id.to_le_bytes());
    let term_reply = ipc::call(policy, &term_msg);

    let killed = match term_reply {
        Ok(r) if r.data[0] == 0 => u64::from_le_bytes(r.data[1..9].try_into().unwrap_or([0; 8])),
        _ => 0,
    };

    con.clear().ok();
    con.style(Rgb::new(0x88, 0x88, 0x88), Rgb::new(0, 0, 0), STYLE_DIM)
        .ok();
    con.write(b"Session ").ok();
    write_u64(con, session_id);
    con.write(b" ended (").ok();
    write_u64(con, killed);
    con.write(b" processes terminated)\n\n").ok();
    con.style(Rgb::new(0xAA, 0xAA, 0xAA), Rgb::new(0, 0, 0), 0)
        .ok();

    print::str(b"[LOGIN] Session ");
    print::u64(session_id);
    print::str(b" ended\n");

    wait_seconds(1);
}

const SHELL_LOAD_VADDR: u64 = 0x210_0000;
const SHELL_LOAD_PAGES: u64 = 128;
static mut SHELL_LOAD_NEXT: u64 = SHELL_LOAD_VADDR;

fn spawn_shell() -> Option<libsynthos::ProcessId> {
    // Try boot programs first
    let count = libsynthos::programs::count();
    for i in 0..count {
        let mut name = [0u8; 16];
        libsynthos::programs::name(i, &mut name).ok();
        let nlen = name.iter().position(|&b| b == 0).unwrap_or(16);
        if &name[..nlen] == b"shell" {
            return process::spawn(i).ok();
        }
    }

    // Fall back to disk
    let path = b"/data/programs/shell.poly";
    let file_size = match fs::stat(path) {
        Ok((size, _)) => size as usize,
        Err(_) => return None,
    };
    let pages = ((file_size + 4095) / 4096) as u64;
    if pages > SHELL_LOAD_PAGES {
        return None;
    }

    let load_vaddr = unsafe { SHELL_LOAD_NEXT };
    unsafe {
        SHELL_LOAD_NEXT += pages * 4096;
    }

    let (cap_idx, phys) = memory::shm_create(load_vaddr, pages).ok()?;

    let fd = fs::open(path, fs::O_RDONLY).ok()?;
    let bytes_read = match fs::read_into(fd, phys, cap_idx, file_size as u32) {
        Ok(n) => n,
        Err(_) => {
            fs::close(fd).ok();
            return None;
        }
    };
    fs::close(fd).ok();

    let data = unsafe { core::slice::from_raw_parts(load_vaddr as *const u8, bytes_read) };
    process::spawn_data(data).ok()
}

fn read_line(con: &ConsoleClient, buf: &mut [u8], echo: bool) -> usize {
    let mut len = 0;
    loop {
        let key = match con.read_key() {
            Ok(Some(ev)) if ev.pressed => ev,
            _ => {
                process::yield_now();
                continue;
            }
        };

        if key.ascii == 0x0D {
            con.write(b"\n").ok();
            return len;
        }

        if key.ascii == 0x08 {
            if len > 0 {
                len -= 1;
                if echo {
                    con.cursor_rel(libsynthos::console::DIR_LEFT, 1).ok();
                    con.write(b" ").ok();
                    con.cursor_rel(libsynthos::console::DIR_LEFT, 1).ok();
                } else {
                    con.cursor_rel(libsynthos::console::DIR_LEFT, 1).ok();
                    con.write(b" ").ok();
                    con.cursor_rel(libsynthos::console::DIR_LEFT, 1).ok();
                }
            }
            continue;
        }

        if key.ascii == 3 {
            // Ctrl+C: abort
            con.write(b"\n").ok();
            return 0;
        }

        if key.ascii >= 0x20 && key.ascii <= 0x7E && len < buf.len() {
            buf[len] = key.ascii;
            len += 1;
            if echo {
                con.write(&[key.ascii]).ok();
            } else {
                con.write(b"*").ok();
            }
        }
    }
}

fn wait_seconds(n: u32) {
    for _ in 0..n * 1000 {
        process::yield_now();
    }
}

fn write_u64(con: &ConsoleClient, val: u64) {
    let mut buf = [b'0'; 20];
    let mut v = val;
    if v == 0 {
        con.write(b"0").ok();
        return;
    }
    let mut i = 19;
    while v > 0 {
        buf[i] = b'0' + (v % 10) as u8;
        v /= 10;
        if i == 0 {
            break;
        }
        i -= 1;
    }
    con.write(&buf[i + 1..]).ok();
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    print::str(b"[LOGIN] PANIC!\n");
    loop {
        core::hint::spin_loop();
    }
}

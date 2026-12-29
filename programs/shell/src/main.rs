//! SynthOS shell — interactive command interpreter
//!
//! Connects to the console service for I/O. Uses the structured IPC
//! protocol (no escape sequences). Built-in commands for filesystem,
//! process management, and system information.

#![no_std]
#![no_main]

mod commands;
mod line;

use libsynthos::console::{ConsoleClient, Rgb, STYLE_BOLD, STYLE_DIM};
use libsynthos::{fs, print, process};

const MAX_ARGS: usize = 8;
const MAX_ARG_LEN: usize = 64;

static mut CWD: [u8; 64] = [0; 64];
static mut CWD_LEN: usize = 0;
static mut ELEVATED: bool = false;

pub fn is_elevated() -> bool {
    unsafe { ELEVATED }
}

pub fn set_elevated(val: bool) {
    unsafe {
        ELEVATED = val;
    }
}

fn set_cwd(path: &[u8]) {
    unsafe {
        let len = path.len().min(63);
        CWD[..len].copy_from_slice(&path[..len]);
        CWD_LEN = len;
    }
}

fn get_cwd() -> &'static [u8] {
    unsafe { &CWD[..CWD_LEN] }
}

#[no_mangle]
pub extern "C" fn _start() -> ! {
    print::str(b"[SHELL] Starting\n");

    fs::mount(b"/tmp/", b"ramfs").ok();
    fs::mount(b"/data/", b"fs").ok();
    set_cwd(b"/");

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
            print::str(b"[SHELL] FAIL: console not available\n");
            process::exit(1);
        }
    };

    print::str(b"[SHELL] Connected to console\n");

    process::set_console(con.pid()).ok();
    print::str(b"[SHELL] Console routing set\n");

    let session_id = process::get_session().unwrap_or(0);
    print::str(b"[SHELL] Session ");
    print::u64(session_id);
    print::str(b"\n");

    con.clear().ok();
    draw_banner(&con, session_id);

    let mut line_buf = line::LineBuffer::new();
    let mut history = line::History::new();

    draw_prompt(&con);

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
            let cmd = line_buf.as_bytes();
            if cmd.len() > 0 {
                history.push(cmd);
                execute(&con, cmd);
            }
            line_buf.clear();
            commands::check_completed_jobs(&con);
            draw_prompt(&con);
            continue;
        }

        if key.ascii == 0x08 {
            if line_buf.backspace() {
                redraw_line(&con, &line_buf);
            }
            continue;
        }

        if key.ascii == 0x09 {
            continue;
        }

        // Ctrl+C
        if key.ascii == 3 {
            con.write(b"^C\n").ok();
            line_buf.clear();
            draw_prompt(&con);
            continue;
        }

        // Ctrl+L
        if key.ascii == 12 {
            con.clear().ok();
            draw_prompt(&con);
            redraw_line(&con, &line_buf);
            continue;
        }

        // Arrow keys
        match key.special {
            1 => {
                // up
                if let Some(entry) = history.prev() {
                    line_buf.set(entry);
                    redraw_line(&con, &line_buf);
                }
                continue;
            }
            2 => {
                // down
                if let Some(entry) = history.next() {
                    line_buf.set(entry);
                } else {
                    line_buf.clear();
                }
                redraw_line(&con, &line_buf);
                continue;
            }
            4 => {
                // left
                if line_buf.cursor_left() {
                    con.cursor_rel(libsynthos::console::DIR_LEFT, 1).ok();
                }
                continue;
            }
            3 => {
                // right
                if line_buf.cursor_right() {
                    con.cursor_rel(libsynthos::console::DIR_RIGHT, 1).ok();
                }
                continue;
            }
            5 => {
                // home
                let back = line_buf.cursor as u16;
                line_buf.cursor = 0;
                if back > 0 {
                    con.cursor_rel(libsynthos::console::DIR_LEFT, back).ok();
                }
                continue;
            }
            6 => {
                // end
                let fwd = (line_buf.len - line_buf.cursor) as u16;
                line_buf.cursor = line_buf.len;
                if fwd > 0 {
                    con.cursor_rel(libsynthos::console::DIR_RIGHT, fwd).ok();
                }
                continue;
            }
            10 => {
                // delete
                if line_buf.delete() {
                    redraw_line(&con, &line_buf);
                }
                continue;
            }
            _ => {}
        }

        if key.ascii >= 0x20 && key.ascii <= 0x7E {
            if line_buf.insert(key.ascii) {
                redraw_line(&con, &line_buf);
            }
        }
    }
}

fn draw_banner(con: &ConsoleClient, session_id: u64) {
    con.style(Rgb::new(0x55, 0xFF, 0x55), Rgb::new(0, 0, 0), STYLE_BOLD)
        .ok();
    con.write(b"SynthOS").ok();
    con.style(Rgb::new(0xAA, 0xAA, 0xAA), Rgb::new(0, 0, 0), 0)
        .ok();
    con.write(b" v0.1\n").ok();
    if session_id > 0 {
        con.style(Rgb::new(0x55, 0x55, 0x55), Rgb::new(0, 0, 0), STYLE_DIM)
            .ok();
        con.write(b" session ").ok();
        let mut buf = [b'0'; 3];
        let mut v = session_id;
        let mut i = 2;
        while v > 0 {
            buf[i] = b'0' + (v % 10) as u8;
            v /= 10;
            if i == 0 {
                break;
            }
            i -= 1;
        }
        let start = buf.iter().position(|&b| b != b'0').unwrap_or(2);
        con.write(&buf[start..]).ok();
    }
    con.write(b"\n").ok();
    con.style(Rgb::new(0x55, 0x55, 0x55), Rgb::new(0, 0, 0), STYLE_DIM)
        .ok();
    con.write(b"Type 'help' for commands\n\n").ok();
    con.style(Rgb::new(0xAA, 0xAA, 0xAA), Rgb::new(0, 0, 0), 0)
        .ok();
}

fn draw_prompt(con: &ConsoleClient) {
    con.style(Rgb::new(0x55, 0xAA, 0xFF), Rgb::new(0, 0, 0), STYLE_BOLD)
        .ok();
    con.write(get_cwd()).ok();
    if is_elevated() {
        con.style(Rgb::new(0xFF, 0x55, 0x55), Rgb::new(0, 0, 0), STYLE_BOLD)
            .ok();
        con.write(b" # ").ok();
    } else {
        con.style(Rgb::new(0x55, 0xFF, 0x55), Rgb::new(0, 0, 0), STYLE_BOLD)
            .ok();
        con.write(b" > ").ok();
    }
    con.style(Rgb::new(0xAA, 0xAA, 0xAA), Rgb::new(0, 0, 0), 0)
        .ok();
}

fn redraw_line(con: &ConsoleClient, lb: &line::LineBuffer) {
    con.cursor_save().ok();
    con.erase(libsynthos::console::ERASE_LINE_TO_END).ok();

    let after_prompt = lb.as_bytes();
    if after_prompt.len() > 0 {
        // Move back to start of input, erase, rewrite
        let back = lb.cursor as u16;
        if back > 0 {
            con.cursor_rel(libsynthos::console::DIR_LEFT, back).ok();
        }
        con.erase(libsynthos::console::ERASE_LINE_TO_END).ok();
        con.write(after_prompt).ok();
        // Move cursor to correct position
        let fwd_to_end = (lb.len - lb.cursor) as u16;
        if fwd_to_end > 0 {
            con.cursor_rel(libsynthos::console::DIR_LEFT, fwd_to_end)
                .ok();
        }
    }
}

fn execute(con: &ConsoleClient, input: &[u8]) {
    let mut args = [[0u8; MAX_ARG_LEN]; MAX_ARGS];
    let mut arg_lens = [0usize; MAX_ARGS];
    let argc = parse_args(input, &mut args, &mut arg_lens);

    if argc == 0 {
        return;
    }

    let cmd = &args[0][..arg_lens[0]];
    match cmd {
        b"help" => commands::cmd_help(con),
        b"clear" => {
            con.clear().ok();
        }
        b"echo" => commands::cmd_echo(con, &args[1..argc], &arg_lens[1..argc]),
        b"pwd" => commands::cmd_pwd(con),
        b"cd" => {
            if argc > 1 {
                commands::cmd_cd(&args[1][..arg_lens[1]]);
            } else {
                set_cwd(b"/");
            }
        }
        b"ls" => {
            let path = if argc > 1 {
                &args[1][..arg_lens[1]]
            } else {
                b"" as &[u8]
            };
            commands::cmd_ls(con, path);
        }
        b"cat" => {
            if argc > 1 {
                commands::cmd_cat(con, &args[1][..arg_lens[1]]);
            } else {
                con.style(Rgb::new(0xFF, 0x55, 0x55), Rgb::new(0, 0, 0), 0)
                    .ok();
                con.write(b"cat: missing file argument\n").ok();
                con.style(Rgb::new(0xAA, 0xAA, 0xAA), Rgb::new(0, 0, 0), 0)
                    .ok();
            }
        }
        b"stat" => {
            if argc > 1 {
                commands::cmd_stat(con, &args[1][..arg_lens[1]]);
            } else {
                con.style(Rgb::new(0xFF, 0x55, 0x55), Rgb::new(0, 0, 0), 0)
                    .ok();
                con.write(b"stat: missing file argument\n").ok();
                con.style(Rgb::new(0xAA, 0xAA, 0xAA), Rgb::new(0, 0, 0), 0)
                    .ok();
            }
        }
        b"run" => {
            if argc > 1 {
                commands::cmd_run(con, &args[1][..arg_lens[1]]);
            } else {
                con.style(Rgb::new(0xFF, 0x55, 0x55), Rgb::new(0, 0, 0), 0)
                    .ok();
                con.write(b"run: usage: run <program>\n").ok();
                con.style(Rgb::new(0xAA, 0xAA, 0xAA), Rgb::new(0, 0, 0), 0)
                    .ok();
            }
        }
        b"whoami" => commands::cmd_whoami(con),
        b"logout" => commands::cmd_logout(con),
        b"ps" => commands::cmd_ps(con),
        b"info" => commands::cmd_info(con),
        b"jobs" => commands::cmd_jobs(con),
        b"wait" => {
            if argc > 1 {
                commands::cmd_wait(con, &args[1][..arg_lens[1]]);
            } else {
                con.style(Rgb::new(0xFF, 0x55, 0x55), Rgb::new(0, 0, 0), 0)
                    .ok();
                con.write(b"wait: usage: wait <pid>\n").ok();
                con.style(Rgb::new(0xAA, 0xAA, 0xAA), Rgb::new(0, 0, 0), 0)
                    .ok();
            }
        }
        b"kill" => {
            if argc > 1 {
                commands::cmd_kill(con, &args[1][..arg_lens[1]]);
            } else {
                con.style(Rgb::new(0xFF, 0x55, 0x55), Rgb::new(0, 0, 0), 0)
                    .ok();
                con.write(b"kill: usage: kill <pid>\n").ok();
                con.style(Rgb::new(0xAA, 0xAA, 0xAA), Rgb::new(0, 0, 0), 0)
                    .ok();
            }
        }
        b"elevate" => commands::cmd_elevate(con),
        b"drop" => commands::cmd_drop(con),
        b"sandbox" => {
            if argc > 1 {
                commands::cmd_sandbox(con, &args[1][..arg_lens[1]]);
            } else {
                con.style(Rgb::new(0xFF, 0x55, 0x55), Rgb::new(0, 0, 0), 0)
                    .ok();
                con.write(b"sandbox: usage: sandbox <program>\n").ok();
                con.style(Rgb::new(0xAA, 0xAA, 0xAA), Rgb::new(0, 0, 0), 0)
                    .ok();
            }
        }
        b"exit" => process::exit(0),
        _ => {
            con.style(Rgb::new(0xFF, 0x55, 0x55), Rgb::new(0, 0, 0), 0)
                .ok();
            con.write(b"unknown: ").ok();
            con.write(cmd).ok();
            con.write(b"\n").ok();
            con.style(Rgb::new(0xAA, 0xAA, 0xAA), Rgb::new(0, 0, 0), 0)
                .ok();
        }
    }
}

fn parse_args(
    input: &[u8],
    args: &mut [[u8; MAX_ARG_LEN]; MAX_ARGS],
    lens: &mut [usize; MAX_ARGS],
) -> usize {
    let mut argc = 0;
    let mut i = 0;
    while i < input.len() && argc < MAX_ARGS {
        while i < input.len() && input[i] == b' ' {
            i += 1;
        }
        if i >= input.len() {
            break;
        }
        let start = i;
        while i < input.len() && input[i] != b' ' {
            i += 1;
        }
        let len = (i - start).min(MAX_ARG_LEN);
        args[argc][..len].copy_from_slice(&input[start..start + len]);
        lens[argc] = len;
        argc += 1;
    }
    argc
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    print::str(b"[SHELL] PANIC!\n");
    loop {
        core::hint::spin_loop();
    }
}

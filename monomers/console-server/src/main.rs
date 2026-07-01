//! Console server monomer — framebuffer terminal
//!
//! Registers as "console" service. Renders text to the GOP framebuffer
//! using noto-sans-mono-bitmap. Forwards keyboard events from kbd0.
//! Structured IPC protocol — no legacy escape sequences.

#![no_std]
#![no_main]

mod color;
mod font;
mod grid;
mod keymap;
mod protocol;
mod render_target;
mod surface;

use libsynthos::{process, ipc, services, print};
use libsynthos::kbd::KbdClient;
use libsynthos::framebuffer::Framebuffer;
use libsynthos::wait_events::{EventSource, WaitMode};
use color::Rgb;
use protocol::*;

use font::FontRenderer;
use grid::Grid;
use render_target::RenderTarget;
use surface::ConsoleSurface;

const FB_VADDR: u64 = 0x6F00_0000_0000;
const MAX_PID_STYLES: usize = 16;

static mut GRID: Grid = Grid::new();
static mut SHIFT_HELD: bool = false;
static mut CTRL_HELD: bool = false;

static mut PID_STYLES: [(u64, grid::Style); MAX_PID_STYLES] =
    [(0, grid::Style::default()); MAX_PID_STYLES];

unsafe fn load_pid_style(pid: u64) {
    for entry in &PID_STYLES {
        if entry.0 == pid {
            GRID.style = entry.1;
            return;
        }
    }
    GRID.style = grid::Style::default();
}

unsafe fn save_pid_style(pid: u64) {
    for entry in &mut PID_STYLES {
        if entry.0 == pid {
            entry.1 = GRID.style;
            return;
        }
    }
    for entry in &mut PID_STYLES {
        if entry.0 == 0 {
            entry.0 = pid;
            entry.1 = GRID.style;
            return;
        }
    }
}

#[no_mangle]
pub extern "C" fn _start() -> ! {
    print::str(b"[CONSOLE] Starting console server\n");

    // Get display dimensions: GOP if available, compositor otherwise
    let (disp_w, disp_h) = match libsynthos::framebuffer::query_info() {
        Ok(info) => (info.width, info.height),
        Err(_) => {
            // No GOP — wait for compositor, then ask for display dimensions
            let mut client_opt = None;
            for _ in 0..5000u32 {
                if let Ok(c) = libsynthos::display::DisplayClient::connect() {
                    client_opt = Some(c);
                    break;
                }
                process::yield_now();
            }
            match client_opt {
                Some(client) => match client.get_display_info(0) {
                    Ok(info) => (info.width, info.height),
                    Err(_) => {
                        print::str(b"[CONSOLE] FAIL: no display info\n");
                        process::exit(1);
                    }
                },
                None => {
                    print::str(b"[CONSOLE] FAIL: no GOP and no compositor\n");
                    process::exit(1);
                }
            }
        }
    };

    // Try compositor surface first, fall back to direct framebuffer
    let target = match ConsoleSurface::create(disp_w, disp_h) {
        Some(s) => {
            print::str(b"[CONSOLE] Using compositor surface: ");
            print::u64(disp_w as u64);
            print::str(b"x");
            print::u64(disp_h as u64);
            print::str(b"\n");
            RenderTarget::Compositor(s)
        }
        None => {
            match Framebuffer::open(FB_VADDR) {
                Ok(fb) => {
                    print::str(b"[CONSOLE] Direct framebuffer: ");
                    print::u64(fb.width() as u64);
                    print::str(b"x");
                    print::u64(fb.height() as u64);
                    print::str(b"\n");
                    RenderTarget::Direct(fb)
                }
                Err(_) => {
                    print::str(b"[CONSOLE] FAIL: no display\n");
                    process::exit(1);
                }
            }
        }
    };

    let renderer = FontRenderer::new();
    let cols = target.width() as usize / renderer.glyph_width();
    let rows = target.height() as usize / renderer.glyph_height();

    print::str(b"[CONSOLE] Grid: ");
    print::u64(cols as u64);
    print::str(b"x");
    print::u64(rows as u64);
    print::str(b"\n");

    unsafe { GRID.set_size(cols, rows); }

    target.fill_rect(0, 0, target.width(), target.height(), 0, 0, 0);

    let kbd = match KbdClient::connect() {
        Ok(k) => {
            print::str(b"[CONSOLE] Connected to kbd0\n");
            Some(k)
        }
        Err(_) => {
            print::str(b"[CONSOLE] kbd0 not available\n");
            None
        }
    };

    services::register(b"console").unwrap_or_else(|_| {
        print::str(b"[CONSOLE] FAIL: register service\n");
        process::exit(1);
    });

    print::str(b"[CONSOLE] Service ready\n");

    let sources = [EventSource::ipc(0)];

    loop {
        let _event = match libsynthos::wait_events::wait(
            &sources, WaitMode::Deterministic
        ) {
            Ok(e) => e,
            Err(_) => { process::yield_now(); continue; }
        };

        let msg = match ipc::receive() {
            Ok(m) => m,
            Err(_) => continue,
        };

        let caller = libsynthos::ProcessId::new(msg.from);
        let len = (msg.len as usize).min(64);

        if len == 0 {
            ipc::reply(caller, &[0xFF]).ok();
            continue;
        }

        // Ignore FRAME_DONE from compositor (async, no reply needed)
        if msg.data[0] == 0x19 {
            continue;
        }

        let sender_pid = msg.from;

        if msg.data[0] == CMD_KERNEL_WRITE {
            let text = &msg.data[1..len];
            unsafe {
                load_pid_style(sender_pid);
                if GRID.cursor_col > 0 {
                    GRID.write_text(b"\n");
                }
                GRID.write_text(text);
                save_pid_style(sender_pid);
                renderer.render_dirty_rows(&target, &mut GRID);
            }
            target.commit_if_dirty();
            continue;
        }

        unsafe { load_pid_style(sender_pid); }
        let reply_data = unsafe { dispatch(msg.data[0], &msg.data[1..len], &kbd, &target, &renderer) };
        unsafe { save_pid_style(sender_pid); }
        unsafe { renderer.render_dirty_rows(&target, &mut GRID); }
        ipc::reply(caller, &reply_data).ok();
        target.commit_if_dirty();
    }
}

unsafe fn dispatch(cmd: u8, args: &[u8], kbd: &Option<KbdClient>, target: &RenderTarget, renderer: &FontRenderer) -> [u8; 8] {
    match cmd {
        CMD_WRITE => {
            GRID.write_text(args);
            [0, 0, 0, 0, 0, 0, 0, 0]
        }
        CMD_STYLE => {
            if args.len() >= 7 {
                let fg = Rgb::new(args[0], args[1], args[2]);
                let bg = Rgb::new(args[3], args[4], args[5]);
                GRID.set_style(fg, bg, args[6]);
            }
            [0, 0, 0, 0, 0, 0, 0, 0]
        }
        CMD_CURSOR_TO => {
            if args.len() >= 4 {
                let col = u16::from_le_bytes([args[0], args[1]]);
                let row = u16::from_le_bytes([args[2], args[3]]);
                GRID.cursor_to(col, row);
            }
            [0, 0, 0, 0, 0, 0, 0, 0]
        }
        CMD_CURSOR_REL => {
            if args.len() >= 3 {
                let dir = args[0];
                let count = u16::from_le_bytes([args[1], args[2]]);
                GRID.cursor_rel(dir, count);
            }
            [0, 0, 0, 0, 0, 0, 0, 0]
        }
        CMD_ERASE => {
            if args.len() >= 1 {
                GRID.erase(args[0]);
            }
            [0, 0, 0, 0, 0, 0, 0, 0]
        }
        CMD_SCROLL => {
            if args.len() >= 3 {
                let dir = args[0];
                let count = u16::from_le_bytes([args[1], args[2]]);
                GRID.scroll(dir, count);
            }
            [0, 0, 0, 0, 0, 0, 0, 0]
        }
        CMD_READ_KEY => {
            read_key(kbd, target, renderer)
        }
        CMD_GET_SIZE => {
            let c = GRID.cols as u16;
            let r = GRID.rows as u16;
            [0, c as u8, (c >> 8) as u8, r as u8, (r >> 8) as u8, 0, 0, 0]
        }
        CMD_FILL => {
            if args.len() >= 15 {
                let col = u16::from_le_bytes([args[0], args[1]]);
                let row = u16::from_le_bytes([args[2], args[3]]);
                let w = u16::from_le_bytes([args[4], args[5]]);
                let h = u16::from_le_bytes([args[6], args[7]]);
                let ch = args[8];
                let fg = Rgb::new(args[9], args[10], args[11]);
                let bg = Rgb::new(args[12], args[13], args[14]);
                GRID.fill(col, row, w, h, ch, fg, bg);
            }
            [0, 0, 0, 0, 0, 0, 0, 0]
        }
        CMD_WRITE_STYLED => {
            if args.len() >= 11 {
                let col = u16::from_le_bytes([args[0], args[1]]);
                let row = u16::from_le_bytes([args[2], args[3]]);
                let fg = Rgb::new(args[4], args[5], args[6]);
                let bg = Rgb::new(args[7], args[8], args[9]);
                let flags = args[10];
                let text = &args[11..];
                GRID.write_styled_at(col, row, fg, bg, flags, text);
            }
            [0, 0, 0, 0, 0, 0, 0, 0]
        }
        CMD_CURSOR_SAVE => {
            GRID.save_cursor();
            [0, 0, 0, 0, 0, 0, 0, 0]
        }
        CMD_CURSOR_RESTORE => {
            GRID.restore_cursor();
            [0, 0, 0, 0, 0, 0, 0, 0]
        }
        CMD_CLEAR => {
            GRID.erase(ERASE_SCREEN);
            [0, 0, 0, 0, 0, 0, 0, 0]
        }
        _ => {
            [0xFF, 0, 0, 0, 0, 0, 0, 0]
        }
    }
}

unsafe fn read_key(kbd: &Option<KbdClient>, target: &RenderTarget, renderer: &FontRenderer) -> [u8; 8] {
    let kbd = match kbd {
        Some(k) => k,
        None => return [1, 0, 0, 0, 0, 0, 0, 0],
    };

    match kbd.read_event() {
        Ok(Some(ev)) => {
            if ev.keycode == keymap::KEY_LEFT_SHIFT
                || ev.keycode == keymap::KEY_RIGHT_SHIFT
            {
                SHIFT_HELD = ev.pressed;
                return [1, 0, 0, 0, 0, 0, 0, 0];
            }
            if ev.keycode == keymap::KEY_LEFT_CTRL {
                CTRL_HELD = ev.pressed;
                return [1, 0, 0, 0, 0, 0, 0, 0];
            }

            if ev.pressed && SHIFT_HELD {
                if ev.keycode == keymap::KEY_PAGEUP {
                    GRID.scrollback_page_up();
                    renderer.render_dirty_rows(target, &mut GRID);
                    return [1, 0, 0, 0, 0, 0, 0, 0];
                }
                if ev.keycode == keymap::KEY_PAGEDOWN {
                    GRID.scrollback_page_down();
                    renderer.render_dirty_rows(target, &mut GRID);
                    return [1, 0, 0, 0, 0, 0, 0, 0];
                }
            }

            let ascii = if CTRL_HELD {
                let base = keymap::keycode_to_ascii(ev.keycode, false);
                if base >= b'a' && base <= b'z' {
                    base - b'a' + 1
                } else {
                    0
                }
            } else {
                keymap::keycode_to_ascii(ev.keycode, SHIFT_HELD)
            };

            let special = encode_special(ev.keycode);

            [
                0,
                ev.keycode as u8,
                (ev.keycode >> 8) as u8,
                if ev.pressed { 1 } else { 0 },
                ascii,
                special,
                0, 0,
            ]
        }
        _ => [1, 0, 0, 0, 0, 0, 0, 0],
    }
}

fn encode_special(keycode: u16) -> u8 {
    match keycode {
        keymap::KEY_UP => 1,
        keymap::KEY_DOWN => 2,
        keymap::KEY_RIGHT => 3,
        keymap::KEY_LEFT => 4,
        keymap::KEY_HOME => 5,
        keymap::KEY_END => 6,
        keymap::KEY_PAGEUP => 7,
        keymap::KEY_PAGEDOWN => 8,
        keymap::KEY_INSERT => 9,
        keymap::KEY_DELETE => 10,
        keymap::KEY_F1..=keymap::KEY_F12 => {
            11 + (keycode - keymap::KEY_F1) as u8
        }
        keymap::KEY_ESC => 23,
        _ => 0,
    }
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    print::str(b"[CONSOLE] PANIC!\n");
    loop { core::hint::spin_loop(); }
}

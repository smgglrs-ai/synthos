//! Desktop session manager (SYNTHOS-064)
//!
//! Manages window layout (tiling/floating), decorations, taskbar,
//! wallpaper, and global hotkeys. Works as a display protocol client.

#![no_std]
#![no_main]

use libsynthos::{process, print, services, ipc, memory, capabilities, programs};
use libsynthos::display::{DisplayClient, SurfaceId, PIXEL_FORMAT_XRGB8888};
use libsynthos::input;
use libsynthos::wait_events::{EventSource, WaitMode};
use libsynthos::types::ProcessId;
use noto_sans_mono_bitmap::{get_raster, get_raster_width, FontWeight, RasterHeight};

const RASTER_HEIGHT: RasterHeight = RasterHeight::Size16;
const FONT_WEIGHT: FontWeight = FontWeight::Regular;

const WALLPAPER_Z: i32 = 0;
const APP_Z_BASE: i32 = 10;
const DECOR_Z_OFFSET: i32 = 1;
const TASKBAR_Z: i32 = 100;
const TASKBAR_HEIGHT: u32 = 24;
const DECOR_HEIGHT: u32 = 20;
const MAX_WINDOWS: usize = 6;

const BG_COLOR: u32 = 0xFF1A1A2E;     // dark navy wallpaper
const TASKBAR_COLOR: u32 = 0xFF16213E; // darker navy taskbar
const DECOR_FOCUSED: u32 = 0xFF0F3460; // blue title bar (focused)
const DECOR_UNFOCUSED: u32 = 0xFF333333; // gray title bar
const ACCENT: u32 = 0xFFE94560;        // red accent

const CMD_FRAME_DONE: u8 = 0x19;

#[derive(Clone, Copy, PartialEq)]
enum WindowMode { Tiling, Floating }

#[derive(Clone, Copy)]
struct ManagedWindow {
    active: bool,
    app_surface: SurfaceId,
    decor_surface: SurfaceId,
    app_pid: u64,
    title: [u8; 24],
    title_len: usize,
    x: i32,
    y: i32,
    width: u32,
    height: u32,
    focused: bool,
}

impl ManagedWindow {
    const fn empty() -> Self {
        ManagedWindow {
            active: false,
            app_surface: SurfaceId(0),
            decor_surface: SurfaceId(0),
            app_pid: 0,
            title: [0; 24],
            title_len: 0,
            x: 0, y: 0,
            width: 0, height: 0,
            focused: false,
        }
    }
}

static mut WINDOWS: [ManagedWindow; MAX_WINDOWS] = [ManagedWindow::empty(); MAX_WINDOWS];
static mut WINDOW_COUNT: usize = 0;
static mut FOCUS_IDX: usize = 0;
static mut LAYOUT_MODE: WindowMode = WindowMode::Tiling;
static mut SCREEN_W: u32 = 0;
static mut SCREEN_H: u32 = 0;
static mut GLYPH_W: usize = 0;
static mut GLYPH_H: usize = 0;

struct Surface {
    id: SurfaceId,
    vaddr: u64,
    width: u32,
    height: u32,
    stride: u32,
}

fn create_surface(
    display: &DisplayClient, vaddr: u64, w: u32, h: u32, z: i32,
) -> Option<Surface> {
    let stride = w * 4;
    let size = stride as u64 * h as u64;
    let pages = (size + 4095) / 4096;
    let (cap, _) = match memory::shm_create(vaddr, pages) {
        Ok(r) => r,
        Err(_) => { print::str(b"[DESKTOP] shm_create fail\n"); return None; }
    };
    let grant = match capabilities::grant(cap as u64, display.pid()) {
        Ok(g) => g as u32,
        Err(_) => { print::str(b"[DESKTOP] grant fail\n"); return None; }
    };
    let id = match display.surface_create() {
        Ok(s) => s,
        Err(_) => { print::str(b"[DESKTOP] surface_create fail\n"); return None; }
    };
    if display.set_buffer(id, grant, w as u16, h as u16, stride as u16, PIXEL_FORMAT_XRGB8888).is_err() {
        print::str(b"[DESKTOP] set_buffer fail\n");
        return None;
    }
    display.set_transform(id, 0, 0, w, h, z).ok()?;
    Some(Surface { id, vaddr, width: w, height: h, stride })
}

fn fill_surface(s: &Surface, color: u32) {
    let ptr = s.vaddr as *mut u32;
    let count = s.width as usize * s.height as usize;
    for i in 0..count {
        unsafe { core::ptr::write_volatile(ptr.add(i), color); }
    }
}

fn draw_text(s: &Surface, text: &[u8], px: u32, py: u32, fg: u32, bg: u32) {
    let gw = unsafe { GLYPH_W as u32 };
    let fg_r = ((fg >> 16) & 0xFF) as u16;
    let fg_g = ((fg >> 8) & 0xFF) as u16;
    let fg_b = (fg & 0xFF) as u16;
    let bg_r = ((bg >> 16) & 0xFF) as u16;
    let bg_g = ((bg >> 8) & 0xFF) as u16;
    let bg_b = (bg & 0xFF) as u16;

    for (ci, &ch) in text.iter().enumerate() {
        let cx = px + ci as u32 * gw;
        if let Some(rc) = get_raster(ch as char, FONT_WEIGHT, RASTER_HEIGHT) {
            let raster = rc.raster();
            for (gy, row) in raster.iter().enumerate() {
                for (gx, &intensity) in row.iter().enumerate() {
                    let a = intensity as u16;
                    let inv = 255 - a;
                    let r = ((fg_r * a + bg_r * inv) / 255) as u8;
                    let g = ((fg_g * a + bg_g * inv) / 255) as u8;
                    let b = ((fg_b * a + bg_b * inv) / 255) as u8;
                    let x = cx + gx as u32;
                    let y = py + gy as u32;
                    if x < s.width && y < s.height {
                        let off = (y as usize * s.stride as usize / 4) + x as usize;
                        let pixel = (b as u32) | ((g as u32) << 8) | ((r as u32) << 16) | 0xFF000000;
                        unsafe { core::ptr::write_volatile((s.vaddr as *mut u32).add(off), pixel); }
                    }
                }
            }
        }
    }
}

fn relayout(display: &DisplayClient) {
    let (sw, sh) = unsafe { (SCREEN_W, SCREEN_H) };
    let usable_h = sh - TASKBAR_HEIGHT;
    let count = unsafe { WINDOW_COUNT };
    let mode = unsafe { LAYOUT_MODE };

    if mode == WindowMode::Tiling {
        unsafe {
            for i in 0..MAX_WINDOWS {
                if !WINDOWS[i].active { continue; }
                let (x, y, w, h) = match count {
                    1 => (0i32, DECOR_HEIGHT as i32, sw, usable_h - DECOR_HEIGHT),
                    2 => {
                        let idx = active_index(i);
                        if idx == 0 {
                            (0, DECOR_HEIGHT as i32, sw / 2, usable_h - DECOR_HEIGHT)
                        } else {
                            (sw as i32 / 2, DECOR_HEIGHT as i32, sw / 2, usable_h - DECOR_HEIGHT)
                        }
                    }
                    n => {
                        let idx = active_index(i);
                        if idx == 0 {
                            (0, DECOR_HEIGHT as i32, sw * 6 / 10, usable_h - DECOR_HEIGHT)
                        } else {
                            let stack = (n - 1) as u32;
                            let slot_h = (usable_h - DECOR_HEIGHT) / stack;
                            let slot_y = DECOR_HEIGHT as i32 + (idx as u32 - 1) as i32 * slot_h as i32;
                            (sw as i32 * 6 / 10, slot_y, sw * 4 / 10, slot_h)
                        }
                    }
                };
                WINDOWS[i].x = x;
                WINDOWS[i].y = y;
                WINDOWS[i].width = w;
                WINDOWS[i].height = h;

                let z = APP_Z_BASE + active_index(i) as i32 * 2;
                display.set_transform(WINDOWS[i].app_surface, x, y, w, h, z).ok();
                display.set_transform(
                    WINDOWS[i].decor_surface,
                    x, y - DECOR_HEIGHT as i32,
                    w, DECOR_HEIGHT, z + DECOR_Z_OFFSET,
                ).ok();
            }
        }
    }
}

fn active_index(slot: usize) -> usize {
    let mut idx = 0;
    unsafe {
        for i in 0..slot {
            if WINDOWS[i].active { idx += 1; }
        }
    }
    idx
}

fn render_taskbar(display: &DisplayClient, taskbar: &Surface) {
    fill_surface(taskbar, TASKBAR_COLOR);

    let mode_str = if unsafe { LAYOUT_MODE } == WindowMode::Tiling {
        b"[Tiling]"
    } else {
        b"[Float] "
    };
    draw_text(taskbar, mode_str, 4, 4, 0xFFCCCCCC, TASKBAR_COLOR);

    let mut tx = 100u32;
    let gw = unsafe { GLYPH_W as u32 };
    unsafe {
        for i in 0..MAX_WINDOWS {
            if !WINDOWS[i].active { continue; }
            let color = if WINDOWS[i].focused { ACCENT } else { 0xFF888888 };
            let name = &WINDOWS[i].title[..WINDOWS[i].title_len];
            draw_text(taskbar, name, tx, 4, color, TASKBAR_COLOR);
            tx += (WINDOWS[i].title_len as u32 + 2) * gw;
        }
    }

    display.damage_full(taskbar.id, taskbar.width as u16, taskbar.height as u16).ok();
    display.commit(taskbar.id).ok();
}

fn render_decor(display: &DisplayClient, win: &ManagedWindow, decor_vaddr: u64) {
    let color = if win.focused { DECOR_FOCUSED } else { DECOR_UNFOCUSED };
    let ptr = decor_vaddr as *mut u32;
    let count = win.width as usize * DECOR_HEIGHT as usize;
    for i in 0..count {
        unsafe { core::ptr::write_volatile(ptr.add(i), color); }
    }

    let s = Surface {
        id: win.decor_surface,
        vaddr: decor_vaddr,
        width: win.width,
        height: DECOR_HEIGHT,
        stride: win.width * 4,
    };
    draw_text(&s, &win.title[..win.title_len], 4, 2, 0xFFFFFFFF, color);

    let gw = unsafe { GLYPH_W as u32 };
    draw_text(&s, b"X", win.width - gw - 4, 2, ACCENT, color);

    display.damage_full(win.decor_surface, win.width as u16, DECOR_HEIGHT as u16).ok();
    display.commit(win.decor_surface).ok();
}

#[unsafe(no_mangle)]
pub extern "C" fn _start() -> ! {
    print::str(b"[DESKTOP] Starting desktop session\n");

    let gw = get_raster_width(FONT_WEIGHT, RASTER_HEIGHT);
    let gh = RASTER_HEIGHT.val();
    unsafe { GLYPH_W = gw; GLYPH_H = gh; }

    let display = match DisplayClient::connect() {
        Ok(d) => d,
        Err(_) => { print::str(b"[DESKTOP] No display\n"); process::exit(1); }
    };

    let info = match display.get_display_info(0) {
        Ok(i) => i,
        Err(_) => { print::str(b"[DESKTOP] No display info\n"); process::exit(1); }
    };

    let sw = info.width;
    let sh = info.height;
    unsafe { SCREEN_W = sw; SCREEN_H = sh; }
    print::str(b"[DESKTOP] Display: ");
    print::u64(sw as u64);
    print::str(b"x");
    print::u64(sh as u64);
    print::str(b"\n");

    // Create all surfaces before committing (commits block on GPU transfer)
    let wallpaper = create_surface(&display, 0x6D00_0000_0000, sw, sh, WALLPAPER_Z)
        .unwrap_or_else(|| { print::str(b"[DESKTOP] wallpaper fail\n"); process::exit(1); });
    print::str(b"[DESKTOP] Wallpaper created\n");

    let taskbar = create_surface(
        &display, 0x6D01_0000_0000, sw, TASKBAR_HEIGHT, TASKBAR_Z,
    );
    let taskbar = match taskbar {
        Some(t) => {
            display.set_transform(t.id, 0, (sh - TASKBAR_HEIGHT) as i32, sw, TASKBAR_HEIGHT, TASKBAR_Z).ok();
            print::str(b"[DESKTOP] Taskbar created\n");
            Some(t)
        }
        None => {
            print::str(b"[DESKTOP] Taskbar skipped (surfaces full)\n");
            None
        }
    };

    // Now render and commit (safe to block on GPU since all surfaces exist)
    fill_surface(&wallpaper, BG_COLOR);
    draw_text(&wallpaper, b"SynthOS Desktop", sw / 2 - 75, sh / 2 - 8, 0xFF4A4A6A, BG_COLOR);
    display.damage_full(wallpaper.id, sw as u16, sh as u16).ok();
    display.commit(wallpaper.id).ok();

    if let Some(ref t) = taskbar {
        render_taskbar(&display, t);
    }

    // Register as desktop service
    services::register(b"desktop").unwrap_or_else(|_| {
        print::str(b"[DESKTOP] register fail\n");
        process::exit(1);
    });
    print::str(b"[DESKTOP] Registered as desktop\n");

    // Spawn the TUI dashboard as a managed window demo
    let prog_count = programs::count();
    for idx in 0..prog_count {
        let mut name = [0u8; 16];
        if let Ok(len) = programs::name(idx, &mut name) {
            if &name[..len.min(13)] == b"tui_dashboard" {
                if let Ok(pid) = process::spawn(idx) {
                    add_window(&display, pid.as_u64(), b"Dashboard");
                    print::str(b"[DESKTOP] Spawned dashboard as window\n");
                }
                break;
            }
        }
    }

    relayout(&display);
    if let Some(ref t) = taskbar {
        render_taskbar(&display, t);
    }

    let sources = [EventSource::ipc(0)];

    loop {
        match libsynthos::wait_events::wait(&sources, WaitMode::Deterministic) {
            Ok(_) => {}
            Err(_) => { process::yield_now(); continue; }
        }

        if let Ok(Some(msg)) = ipc::try_receive() {
            if msg.data[0] == CMD_FRAME_DONE {
                continue;
            }
            // Future: handle IPC commands from apps requesting window management
        }
    }
}

fn add_window(display: &DisplayClient, pid: u64, title: &[u8]) {
    unsafe {
        if WINDOW_COUNT >= MAX_WINDOWS { return; }

        let slot = (0..MAX_WINDOWS).find(|&i| !WINDOWS[i].active);
        let slot = match slot { Some(s) => s, None => return };

        let app_surface = match display.surface_create() {
            Ok(s) => s, Err(_) => return,
        };

        let decor_vaddr = 0x6D02_0000_0000 + slot as u64 * 0x10_0000;
        let decor_surface = create_surface(
            display, decor_vaddr,
            SCREEN_W, DECOR_HEIGHT,
            APP_Z_BASE + slot as i32 * 2 + DECOR_Z_OFFSET,
        );
        let decor_id = match decor_surface {
            Some(s) => s.id,
            None => return,
        };

        let mut win_title = [0u8; 24];
        let tlen = title.len().min(24);
        win_title[..tlen].copy_from_slice(&title[..tlen]);

        WINDOWS[slot] = ManagedWindow {
            active: true,
            app_surface,
            decor_surface: decor_id,
            app_pid: pid,
            title: win_title,
            title_len: tlen,
            x: 0, y: 0,
            width: SCREEN_W,
            height: SCREEN_H - TASKBAR_HEIGHT - DECOR_HEIGHT,
            focused: WINDOW_COUNT == 0,
        };
        WINDOW_COUNT += 1;

        if WINDOW_COUNT == 1 {
            FOCUS_IDX = slot;
        }

        render_decor(display, &WINDOWS[slot], decor_vaddr);
    }
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    print::str(b"[DESKTOP] PANIC\n");
    process::exit(99);
}

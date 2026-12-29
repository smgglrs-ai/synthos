//! Desktop session manager (SYNTHOS-064)
//!
//! Window management policy monomer: tiling, floating, and fullscreen
//! layouts. Acts as input intermediary — receives all keyboard events,
//! handles WM hotkeys, forwards the rest to the focused application.

#![no_std]
#![no_main]

use libsynthos::display::{DisplayClient, SurfaceId, PIXEL_FORMAT_XRGB8888};
use libsynthos::input;
use libsynthos::types::ProcessId;
use libsynthos::wait_events::{EventSource, WaitMode};
use libsynthos::{capabilities, fs, ipc, memory, print, process, services};
use noto_sans_mono_bitmap::{get_raster, get_raster_width, FontWeight, RasterHeight};

// ── Font ──

const RASTER_HEIGHT: RasterHeight = RasterHeight::Size16;
const FONT_WEIGHT: FontWeight = FontWeight::Regular;

// ── Z-order layers ──

const WALLPAPER_Z: i32 = 0;
const APP_Z_BASE: i32 = 10;
const DECOR_Z_OFFSET: i32 = 1;
const TASKBAR_Z: i32 = 100;

// ── Layout geometry ──

const TASKBAR_HEIGHT: u32 = 28;
const DECOR_HEIGHT: u32 = 24;
// ── Colors ──

const BG_COLOR: u32 = 0xFF1A1A2E;
const TASKBAR_COLOR: u32 = 0xFF16213E;
const DECOR_FOCUSED: u32 = 0xFF2471A3;
const DECOR_UNFOCUSED: u32 = 0xFF1C1C1C;
const ACCENT: u32 = 0xFFE94560;

// ── Linux evdev scancodes ──

const KEY_TAB: u16 = 15;
const KEY_W: u16 = 17;
const KEY_T: u16 = 20;
const KEY_F: u16 = 33;
const KEY_L: u16 = 38;
const KEY_LEFT_ALT: u16 = 56;
const KEY_RIGHT_ALT: u16 = 100;

// ── IPC protocol ──

const CMD_INPUT_READ_EVENT: u8 = 0x24;
const INPUT_TYPE_KEY: u8 = 0x01;
const INPUT_TYPE_MOUSE: u8 = 0x02;
const CMD_FRAME_DONE: u8 = 0x19;
const CMD_CONFIGURE: u8 = 0x1D;

// ── Virtual address layout ──

const WALLPAPER_VADDR: u64 = 0x6D00_0000_0000;
const TASKBAR_VADDR: u64 = 0x6D01_0000_0000;
const WINDOW_TABLE_VADDR: u64 = 0x6D02_0000_0000;
const DECOR_BASE_VADDR: u64 = 0x6D03_0000_0000;
const DECOR_SLOT_SIZE: u64 = 0x10_0000; // 1 MiB per decoration slot
const LOAD_BUF_BASE: u64 = 0x6D10_0000_0000;
const LOAD_BUF_MAX_PAGES: u64 = 128;
const CURSOR_VADDR: u64 = 0x6D04_0000_0000;
const CURSOR_SIZE: u32 = 16;
const CURSOR_Z: i32 = 200;
const PIXEL_FORMAT_ARGB8888: u8 = 0x01;

// ── Window mode ──

#[derive(Clone, Copy, PartialEq)]
enum WindowMode {
    Tiling,
    Floating,
    Fullscreen,
}

// ── Managed window ──

#[derive(Clone, Copy)]
struct ManagedWindow {
    active: bool,
    app_surface: SurfaceId,
    decor_surface: SurfaceId,
    app_pid: u64,
    title: [u8; 64],
    title_len: usize,
    x: i32,
    y: i32,
    width: u32,
    height: u32,
    focused: bool,
    decor_vaddr: u64,
    float_x: i32,
    float_y: i32,
    float_w: u32,
    float_h: u32,
    float_initialized: bool,
}

impl ManagedWindow {
    const fn empty() -> Self {
        ManagedWindow {
            active: false,
            app_surface: SurfaceId(0),
            decor_surface: SurfaceId(0),
            app_pid: 0,
            title: [0; 64],
            title_len: 0,
            x: 0,
            y: 0,
            width: 0,
            height: 0,
            focused: false,
            decor_vaddr: 0,
            float_x: 0,
            float_y: 0,
            float_w: 0,
            float_h: 0,
            float_initialized: false,
        }
    }
}

// ── Dynamic window table (page-backed, no cap) ──

static mut WINDOW_PTR: *mut ManagedWindow = core::ptr::null_mut();
static mut WINDOW_CAP: usize = 0;
static mut WINDOW_COUNT: usize = 0;
static mut FOCUS_IDX: usize = 0;
static mut LAYOUT_MODE: WindowMode = WindowMode::Tiling;
static mut SCREEN_W: u32 = 0;
static mut SCREEN_H: u32 = 0;
static mut GLYPH_W: usize = 0;
static mut MY_PID: u64 = 0;
static mut ALT_HELD: bool = false;
static mut NEXT_DECOR_SLOT: u64 = 0;
static mut NEXT_SPAWN_IDX: u64 = 0;
static mut LOAD_BUF_NEXT: u64 = LOAD_BUF_BASE;
static mut CURSOR_SURFACE: SurfaceId = SurfaceId(0);
static mut CURSOR_X: i32 = 0;
static mut DRAG_ACTIVE: bool = false;
static mut DRAG_SLOT: usize = 0;
static mut DRAG_OFFSET_X: i32 = 0;
static mut DRAG_OFFSET_Y: i32 = 0;
static mut CURSOR_Y: i32 = 0;
static mut PREV_BUTTONS: u8 = 0;

fn grow_window_table() -> bool {
    unsafe {
        let old_cap = WINDOW_CAP;
        let entry_size = core::mem::size_of::<ManagedWindow>();
        let vaddr = WINDOW_TABLE_VADDR + (old_cap * entry_size) as u64;
        let page_aligned = vaddr & !0xFFF;
        let need_alloc = old_cap == 0 || (vaddr & 0xFFF) == 0;
        if need_alloc {
            if memory::shm_create(page_aligned, 1).is_err() {
                print::str(b"[DESKTOP] grow_window_table: shm_create failed\n");
                return false;
            }
        }
        if old_cap == 0 {
            WINDOW_PTR = WINDOW_TABLE_VADDR as *mut ManagedWindow;
        }
        let new_slots = (4096 - (vaddr as usize & 0xFFF)) / entry_size;
        let new_slots = new_slots.max(1);
        for i in old_cap..old_cap + new_slots {
            core::ptr::write_volatile(WINDOW_PTR.add(i), ManagedWindow::empty());
        }
        WINDOW_CAP = old_cap + new_slots;
        true
    }
}

fn win_ref(i: usize) -> &'static ManagedWindow {
    unsafe { &*WINDOW_PTR.add(i) }
}

fn win_mut(i: usize) -> &'static mut ManagedWindow {
    unsafe { &mut *WINDOW_PTR.add(i) }
}

// ── Surface helpers ──

struct Surface {
    id: SurfaceId,
    vaddr: u64,
    width: u32,
    height: u32,
    stride: u32,
}

fn create_surface(display: &DisplayClient, vaddr: u64, w: u32, h: u32, z: i32) -> Option<Surface> {
    let stride = w * 4;
    let size = stride as u64 * h as u64;
    let pages = (size + 4095) / 4096;
    let (cap, _) = match memory::shm_create(vaddr, pages) {
        Ok(r) => r,
        Err(_) => {
            print::str(b"[DESKTOP] shm_create fail\n");
            return None;
        }
    };
    let grant = match capabilities::grant(cap as u64, display.pid()) {
        Ok(g) => g as u32,
        Err(_) => {
            print::str(b"[DESKTOP] grant fail\n");
            return None;
        }
    };
    let id = match display.surface_create() {
        Ok(s) => s,
        Err(_) => {
            print::str(b"[DESKTOP] surface_create fail\n");
            return None;
        }
    };
    if display
        .set_buffer(
            id,
            grant,
            w as u16,
            h as u16,
            stride as u16,
            PIXEL_FORMAT_XRGB8888,
        )
        .is_err()
    {
        print::str(b"[DESKTOP] set_buffer fail\n");
        return None;
    }
    display.set_transform(id, 0, 0, w, h, z).ok()?;
    Some(Surface {
        id,
        vaddr,
        width: w,
        height: h,
        stride,
    })
}

fn fill_rect(vaddr: u64, stride: u32, x: u32, y: u32, w: u32, h: u32, color: u32) {
    let stride_px = stride / 4;
    for row in y..y + h {
        for col in x..x + w {
            let off = row as usize * stride_px as usize + col as usize;
            unsafe {
                core::ptr::write_volatile((vaddr as *mut u32).add(off), color);
            }
        }
    }
}

fn fill_surface(s: &Surface, color: u32) {
    fill_rect(s.vaddr, s.stride, 0, 0, s.width, s.height, color);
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
        if cx + gw > s.width {
            break;
        }
        if let Some(rc) = get_raster(ch as char, FONT_WEIGHT, RASTER_HEIGHT) {
            let raster = rc.raster();
            for (gy, row) in raster.iter().enumerate() {
                let y = py + gy as u32;
                if y >= s.height {
                    break;
                }
                for (gx, &intensity) in row.iter().enumerate() {
                    let x = cx + gx as u32;
                    if x >= s.width {
                        break;
                    }
                    let a = intensity as u16;
                    let inv = 255 - a;
                    let r = ((fg_r * a + bg_r * inv) / 255) as u8;
                    let g = ((fg_g * a + bg_g * inv) / 255) as u8;
                    let b = ((fg_b * a + bg_b * inv) / 255) as u8;
                    let off = (y as usize * s.stride as usize / 4) + x as usize;
                    let pixel = (b as u32) | ((g as u32) << 8) | ((r as u32) << 16) | 0xFF000000;
                    unsafe {
                        core::ptr::write_volatile((s.vaddr as *mut u32).add(off), pixel);
                    }
                }
            }
        }
    }
}

fn draw_text_raw(
    vaddr: u64,
    stride: u32,
    buf_w: u32,
    buf_h: u32,
    text: &[u8],
    px: u32,
    py: u32,
    fg: u32,
    bg: u32,
) {
    let s = Surface {
        id: SurfaceId(0),
        vaddr,
        width: buf_w,
        height: buf_h,
        stride,
    };
    draw_text(&s, text, px, py, fg, bg);
}

// ── Window table queries ──

fn active_window_count() -> usize {
    unsafe { WINDOW_COUNT }
}

fn active_index_of(slot: usize) -> usize {
    let mut idx = 0;
    let cap = unsafe { WINDOW_CAP };
    for i in 0..slot {
        if i < cap && win_ref(i).active {
            idx += 1;
        }
    }
    idx
}

fn focused_slot() -> Option<usize> {
    let cap = unsafe { WINDOW_CAP };
    for i in 0..cap {
        if win_ref(i).active && win_ref(i).focused {
            return Some(i);
        }
    }
    None
}

fn nth_active_slot(n: usize) -> Option<usize> {
    let cap = unsafe { WINDOW_CAP };
    let mut count = 0;
    for i in 0..cap {
        if win_ref(i).active {
            if count == n {
                return Some(i);
            }
            count += 1;
        }
    }
    None
}

// ── Focus management ──

fn set_focus(display: &DisplayClient, slot: usize) {
    let cap = unsafe { WINDOW_CAP };
    for i in 0..cap {
        if win_ref(i).active {
            win_mut(i).focused = i == slot;
        }
    }
    unsafe {
        FOCUS_IDX = slot;
    }

    let win = win_ref(slot);
    input::set_focus(win.app_surface.0, unsafe { MY_PID }).ok();

    relayout(display);
}

fn cycle_focus(display: &DisplayClient) {
    let count = active_window_count();
    if count == 0 {
        return;
    }

    let current = focused_slot();
    let next = match current {
        Some(cur) => {
            let cur_active = active_index_of(cur);
            let next_active = (cur_active + 1) % count;
            nth_active_slot(next_active)
        }
        None => nth_active_slot(0),
    };

    if let Some(slot) = next {
        set_focus(display, slot);
    }
}

// ── Layout engine ──

fn relayout(display: &DisplayClient) {
    let sw = unsafe { SCREEN_W };
    let sh = unsafe { SCREEN_H };
    let usable_h = sh - TASKBAR_HEIGHT;
    let count = active_window_count();
    let mode = unsafe { LAYOUT_MODE };

    let cap = unsafe { WINDOW_CAP };
    for i in 0..cap {
        if !win_ref(i).active {
            continue;
        }
        let aidx = active_index_of(i);

        let (x, y, w, h) = match mode {
            WindowMode::Tiling => tiling_geometry(aidx, count, sw, usable_h),
            WindowMode::Floating => floating_geometry(i, sw, usable_h),
            WindowMode::Fullscreen => {
                if win_ref(i).focused {
                    (0i32, DECOR_HEIGHT as i32, sw, usable_h - DECOR_HEIGHT)
                } else {
                    // Off-screen: not visible but still tracked
                    (-(sw as i32) - 100, 0, sw, usable_h - DECOR_HEIGHT)
                }
            }
        };

        {
            let wm = win_mut(i);
            wm.x = x;
            wm.y = y;
            wm.width = w;
            wm.height = h;
        }

        let z = APP_Z_BASE + aidx as i32 * 2;
        let focused_z = if win_ref(i).focused { z + 50 } else { z };
        if win_ref(i).app_surface != SurfaceId::NONE {
            display
                .set_transform(win_ref(i).app_surface, x, y, w, h, focused_z)
                .ok();
        }
        display
            .set_transform(
                win_ref(i).decor_surface,
                x,
                y - DECOR_HEIGHT as i32,
                w,
                DECOR_HEIGHT,
                focused_z + DECOR_Z_OFFSET,
            )
            .ok();

        render_decor(display, i);

        // Notify the app of its assigned dimensions
        if win_ref(i).app_pid != 0 {
            let wl = (w as u16).to_le_bytes();
            let hl = (h as u16).to_le_bytes();
            ipc::send(
                ProcessId::new(win_ref(i).app_pid),
                &[CMD_CONFIGURE, wl[0], wl[1], hl[0], hl[1]],
            )
            .ok();
        }
    }
}

fn recompose(display: &DisplayClient) {
    display.recompose().ok();
}

fn tiling_geometry(aidx: usize, count: usize, sw: u32, usable_h: u32) -> (i32, i32, u32, u32) {
    let content_h = usable_h - DECOR_HEIGHT;
    match count {
        0 | 1 => (0, DECOR_HEIGHT as i32, sw, content_h),
        2 => {
            let half = sw / 2;
            if aidx == 0 {
                (0, DECOR_HEIGHT as i32, half, content_h)
            } else {
                (half as i32, DECOR_HEIGHT as i32, sw - half, content_h)
            }
        }
        n => {
            if aidx == 0 {
                (0, DECOR_HEIGHT as i32, sw * 6 / 10, content_h)
            } else {
                let stack = (n - 1) as u32;
                let slot_h = content_h / stack;
                let slot_y = DECOR_HEIGHT as i32 + (aidx as i32 - 1) * slot_h as i32;
                (sw as i32 * 6 / 10, slot_y, sw * 4 / 10, slot_h)
            }
        }
    }
}

fn floating_geometry(slot: usize, sw: u32, usable_h: u32) -> (i32, i32, u32, u32) {
    let w = win_ref(slot);
    if w.float_initialized {
        return (w.float_x, w.float_y, w.float_w, w.float_h);
    }
    let aidx = active_index_of(slot) as i32;
    let fw = sw * 55 / 100;
    let fh = (usable_h - DECOR_HEIGHT) * 55 / 100;
    let fx = ((sw - fw) / 2) as i32 + aidx * 60;
    let fy = (DECOR_HEIGHT + (usable_h - DECOR_HEIGHT - fh) / 2) as i32 + aidx * 50;
    let wm = win_mut(slot);
    wm.float_x = fx;
    wm.float_y = fy;
    wm.float_w = fw;
    wm.float_h = fh;
    wm.float_initialized = true;
    (fx, fy, fw, fh)
}

// ── Rendering ──

fn render_taskbar(display: &DisplayClient, taskbar: &Surface) {
    fill_surface(taskbar, TASKBAR_COLOR);

    let mode_str = match unsafe { LAYOUT_MODE } {
        WindowMode::Tiling => b"[Tiling] " as &[u8],
        WindowMode::Floating => b"[Float]  " as &[u8],
        WindowMode::Fullscreen => b"[Full]   " as &[u8],
    };
    draw_text(taskbar, mode_str, 4, 6, 0xFFCCCCCC, TASKBAR_COLOR);

    let mut tx = 120u32;
    let gw = unsafe { GLYPH_W as u32 };
    let cap = unsafe { WINDOW_CAP };
    for i in 0..cap {
        if !win_ref(i).active {
            continue;
        }
        let color = if win_ref(i).focused {
            ACCENT
        } else {
            0xFF888888
        };
        let name = &win_ref(i).title[..win_ref(i).title_len];
        draw_text(taskbar, name, tx, 6, color, TASKBAR_COLOR);
        tx += (win_ref(i).title_len as u32 + 2) * gw;
        if tx + gw * 10 > taskbar.width {
            break;
        }
    }

    display
        .damage_full(taskbar.id, taskbar.width as u16, taskbar.height as u16)
        .ok();
    display.commit(taskbar.id).ok();
}

fn render_decor(display: &DisplayClient, slot: usize) {
    let w = win_ref(slot);
    if !w.active || w.decor_vaddr == 0 {
        return;
    }

    let color = if w.focused {
        DECOR_FOCUSED
    } else {
        DECOR_UNFOCUSED
    };
    let dw = w.width;
    fill_rect(w.decor_vaddr, dw * 4, 0, 0, dw, DECOR_HEIGHT, color);

    draw_text_raw(
        w.decor_vaddr,
        dw * 4,
        dw,
        DECOR_HEIGHT,
        &w.title[..w.title_len],
        6,
        4,
        0xFFFFFFFF,
        color,
    );

    let gw = unsafe { GLYPH_W as u32 };
    if dw > gw + 6 {
        draw_text_raw(
            w.decor_vaddr,
            dw * 4,
            dw,
            DECOR_HEIGHT,
            b"X",
            dw - gw - 6,
            4,
            ACCENT,
            color,
        );
    }

    display
        .damage_full(w.decor_surface, dw as u16, DECOR_HEIGHT as u16)
        .ok();
    display.commit(w.decor_surface).ok();
}

fn render_wallpaper_text(display: &DisplayClient, wallpaper: &Surface) {
    fill_surface(wallpaper, BG_COLOR);
    let sw = wallpaper.width;
    let sh = wallpaper.height;
    let gw = unsafe { GLYPH_W as u32 };
    let text = b"SynthOS Desktop";
    let text_w = text.len() as u32 * gw;
    let tx = if sw > text_w { (sw - text_w) / 2 } else { 4 };
    let ty = sh / 2 - 8;
    draw_text(wallpaper, text, tx, ty, 0xFF4A4A6A, BG_COLOR);

    let help = b"Alt+Tab:focus  Alt+T:mode  Alt+F:fullscreen  Alt+L:launch  Alt+W:close";
    let help_w = help.len() as u32 * gw;
    let hx = if sw > help_w { (sw - help_w) / 2 } else { 4 };
    draw_text(wallpaper, help, hx, ty + 24, 0xFF3A3A5A, BG_COLOR);

    display.damage_full(wallpaper.id, sw as u16, sh as u16).ok();
    display.commit(wallpaper.id).ok();
}

// ── Window lifecycle ──

fn add_window(display: &DisplayClient, pid: u64, title: &[u8]) -> Option<usize> {
    // Find or grow a free slot
    let slot = unsafe {
        let cap = WINDOW_CAP;
        let mut found = None;
        for i in 0..cap {
            if !win_ref(i).active {
                found = Some(i);
                break;
            }
        }
        if found.is_none() {
            if !grow_window_table() {
                return None;
            }
            let new_cap = WINDOW_CAP;
            for i in cap..new_cap {
                if !win_ref(i).active {
                    found = Some(i);
                    break;
                }
            }
        }
        found?
    };

    // The app creates its own surface via the compositor — we don't
    // create one for it. We track SurfaceId::NONE until the app's
    // surface is discovered (future: via IPC registration).
    let app_surface = SurfaceId::NONE;

    let decor_slot = unsafe {
        let s = NEXT_DECOR_SLOT;
        NEXT_DECOR_SLOT += 1;
        s
    };
    let decor_vaddr = DECOR_BASE_VADDR + decor_slot * DECOR_SLOT_SIZE;
    let sw = unsafe { SCREEN_W };
    let decor_surface = create_surface(
        display,
        decor_vaddr,
        sw,
        DECOR_HEIGHT,
        APP_Z_BASE + slot as i32 * 2 + DECOR_Z_OFFSET,
    );
    let decor_id = match decor_surface {
        Some(s) => s.id,
        None => return None,
    };

    let mut win_title = [0u8; 64];
    let tlen = title.len().min(64);
    win_title[..tlen].copy_from_slice(&title[..tlen]);

    let sh = unsafe { SCREEN_H };
    let is_first = unsafe { WINDOW_COUNT == 0 };
    *win_mut(slot) = ManagedWindow {
        active: true,
        app_surface,
        decor_surface: decor_id,
        app_pid: pid,
        title: win_title,
        title_len: tlen,
        x: 0,
        y: DECOR_HEIGHT as i32,
        width: sw,
        height: sh - TASKBAR_HEIGHT - DECOR_HEIGHT,
        focused: is_first,
        decor_vaddr,
        float_x: 0,
        float_y: 0,
        float_w: 0,
        float_h: 0,
        float_initialized: false,
    };

    unsafe {
        WINDOW_COUNT += 1;
        if is_first {
            FOCUS_IDX = slot;
        }
    }

    render_decor(display, slot);
    print::str(b"[DESKTOP] Window added: ");
    print::str(&win_title[..tlen]);
    print::str(b" (PID ");
    print::u64(pid);
    print::str(b")\n");

    Some(slot)
}

fn remove_window(display: &DisplayClient, slot: usize) {
    if !win_ref(slot).active {
        return;
    }

    if win_ref(slot).app_surface != SurfaceId::NONE {
        display.surface_destroy(win_ref(slot).app_surface).ok();
    }
    display.surface_destroy(win_ref(slot).decor_surface).ok();

    let was_focused = win_ref(slot).focused;
    *win_mut(slot) = ManagedWindow::empty();

    unsafe {
        if WINDOW_COUNT > 0 {
            WINDOW_COUNT -= 1;
        }
    }

    if was_focused {
        if let Some(next) = nth_active_slot(0) {
            set_focus(display, next);
        }
    }
}

fn close_focused(display: &DisplayClient) {
    if let Some(slot) = focused_slot() {
        let pid = win_ref(slot).app_pid;
        print::str(b"[DESKTOP] Closing window PID ");
        print::u64(pid);
        print::str(b"\n");
        remove_window(display, slot);
    }
}

// ── Mode switching ──

fn toggle_mode(display: &DisplayClient) {
    let new_mode = unsafe {
        match LAYOUT_MODE {
            WindowMode::Tiling => WindowMode::Floating,
            WindowMode::Floating => WindowMode::Tiling,
            WindowMode::Fullscreen => WindowMode::Tiling,
        }
    };
    if new_mode == WindowMode::Floating {
        let cap = unsafe { WINDOW_CAP };
        for i in 0..cap {
            if win_ref(i).active {
                win_mut(i).float_initialized = false;
            }
        }
    }
    unsafe {
        LAYOUT_MODE = new_mode;
    }
    let mode_name = match new_mode {
        WindowMode::Tiling => b"Tiling" as &[u8],
        WindowMode::Floating => b"Floating" as &[u8],
        WindowMode::Fullscreen => b"Fullscreen" as &[u8],
    };
    print::str(b"[DESKTOP] Mode: ");
    print::str(mode_name);
    print::str(b"\n");
    relayout(display);
}

fn toggle_fullscreen(display: &DisplayClient) {
    unsafe {
        LAYOUT_MODE = if LAYOUT_MODE == WindowMode::Fullscreen {
            WindowMode::Tiling
        } else {
            WindowMode::Fullscreen
        };
    }
    relayout(display);
}

// ── App launcher ──

fn spawn_from_disk(name: &[u8]) -> Option<ProcessId> {
    let mut path = [0u8; 64];
    let prefix = b"/data/programs/";
    let suffix = b".poly";
    let total = prefix.len() + name.len() + suffix.len();
    if total > 64 {
        return None;
    }

    path[..prefix.len()].copy_from_slice(prefix);
    path[prefix.len()..prefix.len() + name.len()].copy_from_slice(name);
    path[prefix.len() + name.len()..total].copy_from_slice(suffix);

    let fd = fs::open(&path[..total], fs::O_RDONLY).ok()?;

    let file_size = match fs::stat(&path[..total]) {
        Ok((size, _)) => size as usize,
        Err(_) => {
            fs::close(fd).ok();
            return None;
        }
    };

    let pages_needed = ((file_size + 4095) / 4096) as u64;
    if file_size == 0 || pages_needed > LOAD_BUF_MAX_PAGES {
        fs::close(fd).ok();
        return None;
    }

    let load_vaddr = unsafe { LOAD_BUF_NEXT };
    unsafe {
        LOAD_BUF_NEXT += pages_needed * 4096;
    }

    let (cap_idx, phys) = match memory::shm_create(load_vaddr, pages_needed) {
        Ok(r) => r,
        Err(_) => {
            fs::close(fd).ok();
            return None;
        }
    };

    let bytes_read = match fs::read_into(fd, phys, cap_idx, file_size as u32) {
        Ok(n) => n,
        Err(_) => {
            fs::close(fd).ok();
            return None;
        }
    };
    fs::close(fd).ok();

    if bytes_read == 0 {
        return None;
    }

    let data = unsafe { core::slice::from_raw_parts(load_vaddr as *const u8, bytes_read) };
    process::spawn_data(data).ok()
}

fn is_system_service(name: &[u8]) -> bool {
    name == b"primer"
        || name == b"policy_server"
        || name == b"blk_driver"
        || name == b"net_driver"
        || name == b"storage_server"
        || name == b"shm_server"
        || name == b"input_router"
        || name == b"compositor"
        || name == b"kbd_driver"
        || name == b"console_server"
        || name == b"credential_store"
        || name == b"login_service"
        || name == b"gpu_driver"
        || name == b"ctp_server"
        || name == b"desktop_session"
        || name == b"mouse_driver"
}

fn wait_for_surface(display: &DisplayClient, owner_pid: u64) -> Option<SurfaceId> {
    for _ in 0..10000u32 {
        if let Ok((ids, count)) = display.list_surfaces(owner_pid) {
            if count > 0 {
                return Some(ids[0]);
            }
        }
        process::yield_now();
    }
    print::str(b"[DESKTOP] surface wait timed out PID ");
    print::u64(owner_pid);
    print::str(b"\n");
    None
}

fn discover_user_programs(display: &DisplayClient) {
    let mut offset: u8 = 0;
    loop {
        let mut disk_names = [[0u8; 64]; 8];
        let mut disk_lens = [0u8; 8];
        let found = match fs::readdir(b"/data/programs/", offset, &mut disk_names, &mut disk_lens) {
            Ok(n) => n as usize,
            Err(_) => break,
        };
        if found == 0 {
            break;
        }

        for i in 0..found {
            let name_len = disk_lens[i] as usize;
            if name_len == 0 {
                continue;
            }
            let name = &disk_names[i][..name_len];

            let stripped = if name.len() > 9 && &name[..9] == b"programs/" {
                &name[9..]
            } else {
                name
            };

            let base_name = if stripped.len() > 5 && &stripped[stripped.len() - 5..] == b".poly" {
                &stripped[..stripped.len() - 5]
            } else {
                continue;
            };

            if is_system_service(base_name) {
                continue;
            }

            print::str(b"[DESKTOP] Launching: ");
            print::str(base_name);
            print::str(b"\n");

            if let Some(pid) = spawn_from_disk(base_name) {
                let pid_val = pid.as_u64();
                // Wait for the app to create its surface before creating the decoration
                let app_sid = wait_for_surface(display, pid_val);
                match add_window(display, pid_val, base_name) {
                    Some(slot) => {
                        if let Some(sid) = app_sid {
                            win_mut(slot).app_surface = sid;
                            print::str(b"[DESKTOP] Adopted surface ");
                            print::u64(sid.0 as u64);
                            print::str(b"\n");
                        }
                    }
                    None => {
                        print::str(b"[DESKTOP] add_window failed for ");
                        print::str(base_name);
                        print::str(b"\n");
                    }
                }
            }
        }

        offset += found as u8;
    }
}

fn launch_next_program(display: &DisplayClient) {
    // Scan SynthFS for user programs not yet spawned
    // For Alt+L, we do a one-shot scan from the current index
    let mut disk_names = [[0u8; 64]; 8];
    let mut disk_lens = [0u8; 8];
    let start = unsafe { NEXT_SPAWN_IDX } as u8;
    let found = match fs::readdir(b"/data/programs/", start, &mut disk_names, &mut disk_lens) {
        Ok(n) => n as usize,
        Err(_) => return,
    };

    for i in 0..found {
        let name_len = disk_lens[i] as usize;
        if name_len == 0 {
            continue;
        }
        let name = &disk_names[i][..name_len];
        let stripped = if name.len() > 9 && &name[..9] == b"programs/" {
            &name[9..]
        } else {
            name
        };
        let base_name = if stripped.len() > 5 && &stripped[stripped.len() - 5..] == b".poly" {
            &stripped[..stripped.len() - 5]
        } else {
            continue;
        };

        if is_system_service(base_name) {
            continue;
        }

        if let Some(pid) = spawn_from_disk(base_name) {
            print::str(b"[DESKTOP] Launched: ");
            print::str(base_name);
            print::str(b"\n");
            add_window(display, pid.as_u64(), base_name);
            unsafe {
                NEXT_SPAWN_IDX = start as u64 + i as u64 + 1;
            }
            return;
        }
    }
    print::str(b"[DESKTOP] No more programs to launch\n");
}

// ── Input processing ──

fn handle_key_event(display: &DisplayClient, taskbar: &Option<Surface>, flags: u8, keycode: u16) {
    let pressed = flags & 0x01 != 0;

    // Track Alt modifier state
    if keycode == KEY_LEFT_ALT || keycode == KEY_RIGHT_ALT {
        unsafe {
            ALT_HELD = pressed;
        }
        return;
    }

    let alt = unsafe { ALT_HELD };

    if alt && pressed {
        match keycode {
            KEY_TAB => {
                cycle_focus(display);
                if let Some(ref t) = taskbar {
                    render_taskbar(display, t);
                }
                recompose(display);
            }
            KEY_T => {
                toggle_mode(display);
                if let Some(ref t) = taskbar {
                    render_taskbar(display, t);
                }
                recompose(display);
            }
            KEY_F => {
                toggle_fullscreen(display);
                if let Some(ref t) = taskbar {
                    render_taskbar(display, t);
                }
                recompose(display);
            }
            KEY_W => {
                close_focused(display);
                relayout(display);
                if let Some(ref t) = taskbar {
                    render_taskbar(display, t);
                }
                recompose(display);
            }
            KEY_L => {
                launch_next_program(display);
                relayout(display);
                if let Some(ref t) = taskbar {
                    render_taskbar(display, t);
                }
                recompose(display);
            }
            _ => {
                forward_key_to_focused(flags, keycode);
            }
        }
    } else {
        forward_key_to_focused(flags, keycode);
    }
}

fn forward_key_to_focused(flags: u8, keycode: u16) {
    if let Some(slot) = focused_slot() {
        let pid = win_ref(slot).app_pid;
        let kc = keycode.to_le_bytes();
        let msg = [
            CMD_INPUT_READ_EVENT,
            INPUT_TYPE_KEY,
            flags,
            kc[0],
            kc[1],
            0, // modifiers
        ];
        ipc::send(ProcessId::new(pid), &msg).ok();
    }
}

fn handle_mouse_event(
    display: &DisplayClient,
    taskbar: &Option<Surface>,
    buttons: u8,
    raw_x: i16,
    raw_y: i16,
) {
    let sw = unsafe { SCREEN_W } as i32;
    let sh = unsafe { SCREEN_H } as i32;

    let cx = (raw_x as i32 * sw / 32768).clamp(0, sw - 1);
    let cy = (raw_y as i32 * sh / 32768).clamp(0, sh - 1);

    let (prev_cx, prev_cy) = unsafe { (CURSOR_X, CURSOR_Y) };
    unsafe {
        CURSOR_X = cx;
        CURSOR_Y = cy;
    }

    let cursor_sid = unsafe { CURSOR_SURFACE };
    if cursor_sid != SurfaceId::NONE {
        display
            .set_transform(cursor_sid, cx, cy, CURSOR_SIZE, CURSOR_SIZE, CURSOR_Z)
            .ok();
        if cx != prev_cx || cy != prev_cy {
            display.recompose().ok();
        }
    }

    let prev = unsafe { PREV_BUTTONS };
    unsafe {
        PREV_BUTTONS = buttons;
    }

    // Drag in progress: move the window (floating mode only)
    if unsafe { DRAG_ACTIVE } && buttons & 1 != 0 {
        if unsafe { LAYOUT_MODE } == WindowMode::Floating {
            let slot = unsafe { DRAG_SLOT };
            if win_ref(slot).active {
                let new_x = cx - unsafe { DRAG_OFFSET_X };
                let new_y = cy - unsafe { DRAG_OFFSET_Y };
                let w = win_ref(slot).width;
                let h = win_ref(slot).height;

                win_mut(slot).x = new_x;
                win_mut(slot).y = new_y;
                win_mut(slot).float_x = new_x;
                win_mut(slot).float_y = new_y;

                let z = APP_Z_BASE + 50;
                if win_ref(slot).app_surface != SurfaceId::NONE {
                    display
                        .set_transform(win_ref(slot).app_surface, new_x, new_y, w, h, z)
                        .ok();
                }
                display
                    .set_transform(
                        win_ref(slot).decor_surface,
                        new_x,
                        new_y - DECOR_HEIGHT as i32,
                        w,
                        DECOR_HEIGHT,
                        z + DECOR_Z_OFFSET,
                    )
                    .ok();
                display.recompose().ok();
            }
        }
        return;
    }

    // Button released → end drag
    if buttons & 1 == 0 && prev & 1 != 0 {
        unsafe {
            DRAG_ACTIVE = false;
        }
        return;
    }

    // Left button down transition → click-to-focus + start drag
    if buttons & 1 != 0 && prev & 1 == 0 {
        let cursor_sid = unsafe { CURSOR_SURFACE };
        if cursor_sid != SurfaceId::NONE {
            display
                .set_transform(cursor_sid, -100, -100, CURSOR_SIZE, CURSOR_SIZE, CURSOR_Z)
                .ok();
        }
        if let Ok((hit_sid, _hit_pid)) = display.hit_test(cx as u32, cy as u32) {
            if hit_sid != SurfaceId::NONE && hit_sid != cursor_sid {
                let cap = unsafe { WINDOW_CAP };
                for i in 0..cap {
                    if !win_ref(i).active {
                        continue;
                    }
                    if win_ref(i).app_surface == hit_sid || win_ref(i).decor_surface == hit_sid {
                        if !win_ref(i).focused {
                            set_focus(display, i);
                            if let Some(ref t) = taskbar {
                                render_taskbar(display, t);
                            }
                            recompose(display);
                        }
                        // Decoration click: close button or start drag
                        if win_ref(i).decor_surface == hit_sid {
                            let gw = unsafe { GLYPH_W as i32 };
                            let decor_local_x = cx - win_ref(i).x;
                            let close_x = win_ref(i).width as i32 - gw - 6;
                            if decor_local_x >= close_x {
                                close_focused(display);
                                relayout(display);
                                if let Some(ref t) = taskbar {
                                    render_taskbar(display, t);
                                }
                                recompose(display);
                            } else if unsafe { LAYOUT_MODE } == WindowMode::Floating {
                                unsafe {
                                    DRAG_ACTIVE = true;
                                    DRAG_SLOT = i;
                                    DRAG_OFFSET_X = cx - win_ref(i).x;
                                    DRAG_OFFSET_Y = cy - (win_ref(i).y - DECOR_HEIGHT as i32);
                                }
                            }
                        }
                        break;
                    }
                }
            }
        }
        if cursor_sid != SurfaceId::NONE {
            display
                .set_transform(cursor_sid, cx, cy, CURSOR_SIZE, CURSOR_SIZE, CURSOR_Z)
                .ok();
        }
    }
}

fn create_cursor(display: &DisplayClient) {
    let stride = CURSOR_SIZE * 4;
    let pages = 1u64;
    let (cap, _) = match memory::shm_create(CURSOR_VADDR, pages) {
        Ok(r) => r,
        Err(_) => return,
    };
    let grant = match capabilities::grant(cap as u64, display.pid()) {
        Ok(g) => g as u32,
        Err(_) => return,
    };
    let sid = match display.surface_create() {
        Ok(s) => s,
        Err(_) => return,
    };
    if display
        .set_buffer(
            sid,
            grant,
            CURSOR_SIZE as u16,
            CURSOR_SIZE as u16,
            stride as u16,
            PIXEL_FORMAT_ARGB8888,
        )
        .is_err()
    {
        return;
    }
    display
        .set_transform(sid, 0, 0, CURSOR_SIZE, CURSOR_SIZE, CURSOR_Z)
        .ok();

    // Render arrow cursor (white outline, black fill)
    #[rustfmt::skip]
    const ARROW: [u8; 16 * 16] = [
        1,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,
        1,1,0,0,0,0,0,0,0,0,0,0,0,0,0,0,
        1,2,1,0,0,0,0,0,0,0,0,0,0,0,0,0,
        1,2,2,1,0,0,0,0,0,0,0,0,0,0,0,0,
        1,2,2,2,1,0,0,0,0,0,0,0,0,0,0,0,
        1,2,2,2,2,1,0,0,0,0,0,0,0,0,0,0,
        1,2,2,2,2,2,1,0,0,0,0,0,0,0,0,0,
        1,2,2,2,2,2,2,1,0,0,0,0,0,0,0,0,
        1,2,2,2,2,2,2,2,1,0,0,0,0,0,0,0,
        1,2,2,2,2,2,2,2,2,1,0,0,0,0,0,0,
        1,2,2,2,2,2,1,1,1,1,1,0,0,0,0,0,
        1,2,2,1,2,2,1,0,0,0,0,0,0,0,0,0,
        1,2,1,0,1,2,2,1,0,0,0,0,0,0,0,0,
        1,1,0,0,1,2,2,1,0,0,0,0,0,0,0,0,
        1,0,0,0,0,1,2,2,1,0,0,0,0,0,0,0,
        0,0,0,0,0,1,1,1,0,0,0,0,0,0,0,0,
    ];

    let ptr = CURSOR_VADDR as *mut u32;
    for y in 0..16 {
        for x in 0..16 {
            let pixel = match ARROW[y * 16 + x] {
                1 => 0xFFFFFFFF, // white outline
                2 => 0xFF000000, // black fill
                _ => 0x00000000, // transparent
            };
            unsafe {
                core::ptr::write_volatile(ptr.add(y * CURSOR_SIZE as usize + x), pixel);
            }
        }
    }

    display
        .damage_full(sid, CURSOR_SIZE as u16, CURSOR_SIZE as u16)
        .ok();
    display.commit(sid).ok();

    unsafe {
        CURSOR_SURFACE = sid;
    }
    print::str(b"[DESKTOP] Cursor created\n");
}

fn process_pushed_event(
    display: &DisplayClient,
    taskbar: &Option<Surface>,
    data: &[u8],
    len: usize,
) {
    if len < 2 {
        return;
    }

    let event_type = data[1];

    if event_type == INPUT_TYPE_KEY && len >= 6 {
        let flags = data[3];
        let keycode = u16::from_le_bytes([data[4], data[5]]);
        handle_key_event(display, taskbar, flags, keycode);
    } else if event_type == INPUT_TYPE_MOUSE && len >= 8 {
        let buttons = data[3];
        let raw_x = i16::from_le_bytes([data[4], data[5]]);
        let raw_y = i16::from_le_bytes([data[6], data[7]]);
        handle_mouse_event(display, taskbar, buttons, raw_x, raw_y);
    }
}

// ── Entry point ──

#[unsafe(no_mangle)]
pub extern "C" fn _start() -> ! {
    print::str(b"[DESKTOP] Starting desktop session\n");

    let gw = get_raster_width(FONT_WEIGHT, RASTER_HEIGHT);
    unsafe {
        GLYPH_W = gw;
        MY_PID = process::getpid().as_u64();
    }

    // Initialize dynamic window table
    grow_window_table();

    let display = match DisplayClient::connect() {
        Ok(d) => d,
        Err(_) => {
            print::str(b"[DESKTOP] No display\n");
            process::exit(1);
        }
    };

    let info = match display.get_display_info(0) {
        Ok(i) => i,
        Err(_) => {
            print::str(b"[DESKTOP] No display info\n");
            process::exit(1);
        }
    };

    let sw = info.width;
    let sh = info.height;
    unsafe {
        SCREEN_W = sw;
        SCREEN_H = sh;
    }
    print::str(b"[DESKTOP] Display: ");
    print::u64(sw as u64);
    print::str(b"x");
    print::u64(sh as u64);
    print::str(b"\n");

    // Create wallpaper and taskbar before committing (commits block on GPU)
    let wallpaper =
        create_surface(&display, WALLPAPER_VADDR, sw, sh, WALLPAPER_Z).unwrap_or_else(|| {
            print::str(b"[DESKTOP] wallpaper fail\n");
            process::exit(1);
        });
    print::str(b"[DESKTOP] Wallpaper created\n");

    let taskbar = create_surface(&display, TASKBAR_VADDR, sw, TASKBAR_HEIGHT, TASKBAR_Z);
    let taskbar = match taskbar {
        Some(t) => {
            display
                .set_transform(
                    t.id,
                    0,
                    (sh - TASKBAR_HEIGHT) as i32,
                    sw,
                    TASKBAR_HEIGHT,
                    TASKBAR_Z,
                )
                .ok();
            print::str(b"[DESKTOP] Taskbar created\n");
            Some(t)
        }
        None => {
            print::str(b"[DESKTOP] Taskbar skipped\n");
            None
        }
    };

    // Create mouse cursor surface
    create_cursor(&display);

    // Render initial content
    render_wallpaper_text(&display, &wallpaper);
    if let Some(ref t) = taskbar {
        render_taskbar(&display, t);
    }

    // Register as desktop service
    services::register(b"desktop").unwrap_or_else(|_| {
        print::str(b"[DESKTOP] register fail\n");
        process::exit(1);
    });
    print::str(b"[DESKTOP] Registered as desktop\n");

    // Set focus to ourselves so we receive all input events
    input::set_focus(wallpaper.id.0, unsafe { MY_PID }).ok();
    print::str(b"[DESKTOP] Input focus acquired\n");

    // Hide console-server surface — wait for it to register AND create
    // its surface, then move it off-screen
    if let Ok(console_pid) = services::lookup(b"console") {
        for _ in 0..5000u32 {
            if let Ok((ids, count)) = display.list_surfaces(console_pid) {
                if count > 0 {
                    for j in 0..count {
                        display.set_transform(ids[j], -10000, 0, 1, 1, -100).ok();
                    }
                    print::str(b"[DESKTOP] Console surface hidden\n");
                    break;
                }
            }
            process::yield_now();
        }
    }

    // Mount the SynthFS data partition to access user programs
    fs::mount(b"/data/", b"fs").ok();

    // Discover and spawn user programs from SynthFS as managed windows
    discover_user_programs(&display);

    relayout(&display);
    if let Some(ref t) = taskbar {
        render_taskbar(&display, t);
    }
    recompose(&display);

    // Main event loop
    let sources = [EventSource::ipc(0)];

    loop {
        match libsynthos::wait_events::wait(&sources, WaitMode::Deterministic) {
            Ok(_) => {}
            Err(_) => {
                process::yield_now();
                continue;
            }
        }

        if let Ok(Some(msg)) = ipc::try_receive() {
            if msg.data[0] == CMD_FRAME_DONE {
                continue;
            }
            if msg.data[0] == CMD_INPUT_READ_EVENT {
                process_pushed_event(&display, &taskbar, &msg.data, msg.len as usize);
                continue;
            }
            // Future: handle desktop management IPC from other monomers
        }
    }
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    print::str(b"[DESKTOP] PANIC\n");
    process::exit(99);
}

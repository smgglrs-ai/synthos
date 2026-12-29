//! TUI server dashboard — first display protocol client (SYNTHOS-062)
//!
//! Fullscreen surface via compositor, bitmap font text rendering,
//! live process/service status, keyboard navigation via input-router.

#![no_std]
#![no_main]

use libsynthos::display::{DisplayClient, SurfaceId, PIXEL_FORMAT_XRGB8888};
use libsynthos::types::ProcessId;
use libsynthos::wait_events::{EventSource, WaitMode};
use libsynthos::{capabilities, ipc, memory, print, process, programs, services};
use noto_sans_mono_bitmap::{get_raster, get_raster_width, FontWeight, RasterHeight};

const RASTER_HEIGHT: RasterHeight = RasterHeight::Size16;
const FONT_WEIGHT: FontWeight = FontWeight::Regular;
const SHM_VADDR: u64 = 0x6D00_0000_0000;
const CMD_FRAME_DONE: u8 = 0x19;
const CMD_CONFIGURE: u8 = 0x1D;

const PANEL_PROCESS: usize = 0;
const PANEL_SERVICES: usize = 1;
const PANEL_ABOUT: usize = 2;
const PANEL_COUNT: usize = 3;

const BG: (u8, u8, u8) = (0x1A, 0x1A, 0x1A);
const FG: (u8, u8, u8) = (0xCC, 0xCC, 0xCC);
const TITLE_BG: (u8, u8, u8) = (0x00, 0x47, 0x8A);
const ACCENT: (u8, u8, u8) = (0xEE, 0x00, 0x00);
const DIM: (u8, u8, u8) = (0x66, 0x66, 0x66);
const STATUS_BG: (u8, u8, u8) = (0x30, 0x30, 0x30);

static mut ACTIVE_PANEL: usize = 0;
static mut WIDTH: u32 = 0;
static mut HEIGHT: u32 = 0;
static mut BUF_PTR: *mut u8 = core::ptr::null_mut();
static mut STRIDE: u32 = 0;
static mut GLYPH_W: usize = 0;
static mut GLYPH_H: usize = 0;

fn put_pixel(x: u32, y: u32, r: u8, g: u8, b: u8) {
    let (w, h, stride, ptr) = unsafe { (WIDTH, HEIGHT, STRIDE, BUF_PTR) };
    if x >= w || y >= h {
        return;
    }
    let off = (y as usize) * (stride as usize) + (x as usize) * 4;
    unsafe {
        core::ptr::write_volatile(ptr.add(off), b);
        core::ptr::write_volatile(ptr.add(off + 1), g);
        core::ptr::write_volatile(ptr.add(off + 2), r);
        core::ptr::write_volatile(ptr.add(off + 3), 0xFF);
    }
}

fn fill_rect(x: u32, y: u32, w: u32, h: u32, r: u8, g: u8, b: u8) {
    for row in y..y + h {
        for col in x..x + w {
            put_pixel(col, row, r, g, b);
        }
    }
}

fn draw_char(ch: u8, px: u32, py: u32, fg: (u8, u8, u8), bg: (u8, u8, u8)) {
    match get_raster(ch as char, FONT_WEIGHT, RASTER_HEIGHT) {
        Some(rc) => {
            let raster = rc.raster();
            for (gy, glyph_row) in raster.iter().enumerate() {
                for (gx, &intensity) in glyph_row.iter().enumerate() {
                    let a = intensity as u16;
                    let inv = 255 - a;
                    let r = ((fg.0 as u16 * a + bg.0 as u16 * inv) / 255) as u8;
                    let g = ((fg.1 as u16 * a + bg.1 as u16 * inv) / 255) as u8;
                    let b = ((fg.2 as u16 * a + bg.2 as u16 * inv) / 255) as u8;
                    put_pixel(px + gx as u32, py + gy as u32, r, g, b);
                }
            }
        }
        None => {
            let (gw, gh) = unsafe { (GLYPH_W as u32, GLYPH_H as u32) };
            fill_rect(px, py, gw, gh, bg.0, bg.1, bg.2);
        }
    }
}

fn draw_str(s: &[u8], x: u32, y: u32, fg: (u8, u8, u8), bg: (u8, u8, u8)) {
    let gw = unsafe { GLYPH_W as u32 };
    for (i, &ch) in s.iter().enumerate() {
        draw_char(ch, x + i as u32 * gw, y, fg, bg);
    }
}

fn draw_u64(val: u64, x: u32, y: u32, fg: (u8, u8, u8), bg: (u8, u8, u8)) -> u32 {
    let gw = unsafe { GLYPH_W as u32 };
    if val == 0 {
        draw_char(b'0', x, y, fg, bg);
        return gw;
    }
    let mut buf = [0u8; 20];
    let mut n = val;
    let mut len = 0usize;
    while n > 0 {
        buf[len] = b'0' + (n % 10) as u8;
        n /= 10;
        len += 1;
    }
    for i in 0..len {
        draw_char(buf[len - 1 - i], x + i as u32 * gw, y, fg, bg);
    }
    len as u32 * gw
}

#[unsafe(no_mangle)]
pub extern "C" fn _start() -> ! {
    print::str(b"[DASH] Starting TUI dashboard\n");

    let gw = get_raster_width(FONT_WEIGHT, RASTER_HEIGHT);
    let gh = RASTER_HEIGHT.val();
    unsafe {
        GLYPH_W = gw;
        GLYPH_H = gh;
    }

    let display = match DisplayClient::connect() {
        Ok(d) => d,
        Err(_) => {
            print::str(b"[DASH] No display service\n");
            process::exit(1);
        }
    };

    let info = match display.get_display_info(0) {
        Ok(i) => i,
        Err(_) => {
            print::str(b"[DASH] Cannot get display info\n");
            process::exit(1);
        }
    };

    let mut w = info.width;
    let mut h = info.height;
    let stride = w * 4;
    unsafe {
        WIDTH = w;
        HEIGHT = h;
        STRIDE = stride;
    }

    print::str(b"[DASH] Display: ");
    print::u64(w as u64);
    print::str(b"x");
    print::u64(h as u64);
    print::str(b"\n");

    let buf_size = stride as u64 * h as u64;
    let pages = (buf_size + 4095) / 4096;
    let (cap_idx, _phys) = memory::shm_create(SHM_VADDR, pages).unwrap_or_else(|_| {
        print::str(b"[DASH] shm_create failed\n");
        process::exit(1);
    });
    unsafe {
        BUF_PTR = SHM_VADDR as *mut u8;
    }

    let granted_idx = capabilities::grant(cap_idx as u64, display.pid()).unwrap_or_else(|_| {
        print::str(b"[DASH] cap grant failed\n");
        process::exit(1);
    }) as u32;

    let surface = display.surface_create().unwrap_or_else(|_| {
        print::str(b"[DASH] surface_create failed\n");
        process::exit(1);
    });

    display
        .set_buffer(
            surface,
            granted_idx,
            w as u16,
            h as u16,
            stride as u16,
            PIXEL_FORMAT_XRGB8888,
        )
        .ok();
    display.set_transform(surface, 0, 0, w, h, 10).ok();

    render_dashboard(w, h);

    display.damage_full(surface, w as u16, h as u16).ok();
    display.commit(surface).ok();

    print::str(b"[DASH] Dashboard rendered\n");

    let sources = [EventSource::ipc(0)];

    loop {
        match libsynthos::wait_events::wait(&sources, WaitMode::Deterministic) {
            Ok(_event) => {}
            Err(_) => {
                process::yield_now();
                continue;
            }
        }

        if let Ok(msg) = ipc::try_receive() {
            if let Some(msg) = msg {
                if msg.data[0] == CMD_FRAME_DONE {
                    continue;
                }
                if msg.data[0] == CMD_CONFIGURE && msg.len >= 5 {
                    w = u16::from_le_bytes([msg.data[1], msg.data[2]]) as u32;
                    h = u16::from_le_bytes([msg.data[3], msg.data[4]]) as u32;
                    unsafe {
                        WIDTH = w;
                        HEIGHT = h;
                    }
                    render_dashboard(w, h);
                    display.damage_full(surface, w as u16, h as u16).ok();
                    display.commit(surface).ok();
                    continue;
                }
                match msg.data[1] {
                    b'\t' => {
                        unsafe {
                            ACTIVE_PANEL = (ACTIVE_PANEL + 1) % PANEL_COUNT;
                        }
                        render_dashboard(w, h);
                        display.damage_full(surface, w as u16, h as u16).ok();
                        display.commit(surface).ok();
                    }
                    b'r' | b'R' => {
                        render_dashboard(w, h);
                        display.damage_full(surface, w as u16, h as u16).ok();
                        display.commit(surface).ok();
                    }
                    b'q' | b'Q' => {
                        print::str(b"[DASH] Quit\n");
                        process::exit(0);
                    }
                    _ => {}
                }
            }
        }
    }
}

fn render_dashboard(w: u32, h: u32) {
    let gw = unsafe { GLYPH_W as u32 };
    let gh = unsafe { GLYPH_H as u32 };
    let title_h = gh + 4;
    let tab_h = gh + 2;
    let status_h = gh + 4;
    let panel = unsafe { ACTIVE_PANEL };

    // Clear
    fill_rect(0, 0, w, h, BG.0, BG.1, BG.2);

    // Title bar
    fill_rect(0, 0, w, title_h, TITLE_BG.0, TITLE_BG.1, TITLE_BG.2);
    draw_str(
        b"SynthOS Dashboard",
        2 * gw,
        2,
        (0xFF, 0xFF, 0xFF),
        TITLE_BG,
    );

    // Panel tabs
    let tab_y = title_h;
    let tab_names: [&[u8]; PANEL_COUNT] = [b" Processes ", b" Services ", b" About "];
    let mut tx = 0u32;
    for i in 0..PANEL_COUNT {
        let bg = if i == panel {
            (0x33, 0x33, 0x33)
        } else {
            (0x22, 0x22, 0x22)
        };
        let fg = if i == panel { (0xFF, 0xFF, 0xFF) } else { DIM };
        let tab_w = tab_names[i].len() as u32 * gw;
        fill_rect(tx, tab_y, tab_w, tab_h, bg.0, bg.1, bg.2);
        draw_str(tab_names[i], tx, tab_y + 1, fg, bg);
        if i == panel {
            fill_rect(
                tx,
                tab_y + tab_h - 2,
                tab_w,
                2,
                ACCENT.0,
                ACCENT.1,
                ACCENT.2,
            );
        }
        tx += tab_w;
    }
    fill_rect(tx, tab_y, w - tx, tab_h, 0x22, 0x22, 0x22);

    // Content area
    let content_y = tab_y + tab_h + 4;
    match panel {
        PANEL_PROCESS => render_process_panel(w, h, content_y, gw, gh),
        PANEL_SERVICES => render_services_panel(w, content_y, gw, gh),
        PANEL_ABOUT => render_about_panel(w, content_y, gw, gh),
        _ => {}
    }

    // Status bar
    let status_y = h - status_h;
    fill_rect(
        0,
        status_y,
        w,
        status_h,
        STATUS_BG.0,
        STATUS_BG.1,
        STATUS_BG.2,
    );
    draw_str(
        b"Tab: switch  R: refresh  Q: quit",
        gw,
        status_y + 2,
        DIM,
        STATUS_BG,
    );
}

fn render_process_panel(w: u32, _h: u32, y: u32, gw: u32, gh: u32) {
    draw_str(b"PID  STATE    NAME", 2 * gw, y, (0xFF, 0xCC, 0x00), BG);
    let sep_y = y + gh;
    fill_rect(2 * gw, sep_y, w - 4 * gw, 1, DIM.0, DIM.1, DIM.2);

    let mut row_y = sep_y + 4;
    for pid in 1..32u64 {
        if !process::is_alive(pid) {
            continue;
        }
        let x = 2 * gw;
        let used = draw_u64(pid, x, row_y, FG, BG);

        draw_str(b"alive", x + 5 * gw, row_y, (0x55, 0xFF, 0x55), BG);

        // Try to find program name by matching
        let mut name_buf = [0u8; 16];
        let prog_count = programs::count();
        let mut found = false;
        for idx in 0..prog_count {
            if let Ok(len) = programs::name(idx, &mut name_buf) {
                // We can't map PID→name without a kernel subcommand, just show index
                let _ = len;
            }
        }
        if !found {
            draw_str(b"---", x + 14 * gw, row_y, DIM, BG);
        }

        row_y += gh;
        if row_y + gh >= unsafe { HEIGHT } - 20 {
            break;
        }
    }
}

fn render_services_panel(w: u32, y: u32, gw: u32, gh: u32) {
    draw_str(b"SERVICE         STATUS", 2 * gw, y, (0xFF, 0xCC, 0x00), BG);
    let sep_y = y + gh;
    fill_rect(2 * gw, sep_y, w - 4 * gw, 1, DIM.0, DIM.1, DIM.2);

    let svc_names: [&[u8]; 10] = [
        b"gpu0", b"display", b"input", b"console", b"blk0", b"net0", b"fs", b"policy", b"ctp",
        b"login",
    ];
    let mut row_y = sep_y + 4;
    for name in &svc_names {
        let x = 2 * gw;
        draw_str(name, x, row_y, FG, BG);

        let status_x = x + 16 * gw;
        match services::lookup(name) {
            Ok(pid) => {
                draw_str(b"UP (pid ", status_x, row_y, (0x55, 0xFF, 0x55), BG);
                let offset = draw_u64(pid, status_x + 8 * gw, row_y, (0x55, 0xFF, 0x55), BG);
                draw_char(
                    b')',
                    status_x + 8 * gw + offset,
                    row_y,
                    (0x55, 0xFF, 0x55),
                    BG,
                );
            }
            Err(_) => {
                draw_str(b"---", status_x, row_y, DIM, BG);
            }
        }
        row_y += gh;
    }
}

fn render_about_panel(_w: u32, y: u32, gw: u32, gh: u32) {
    let x = 2 * gw;
    let mut row_y = y;

    draw_str(b"SynthOS", x, row_y, (0xFF, 0xFF, 0xFF), BG);
    row_y += gh;
    draw_str(b"Research OS with formal verification", x, row_y, DIM, BG);
    row_y += gh * 2;

    draw_str(b"Programs loaded: ", x, row_y, FG, BG);
    draw_u64(programs::count(), x + 17 * gw, row_y, FG, BG);
    row_y += gh;

    draw_str(b"My PID: ", x, row_y, FG, BG);
    draw_u64(process::getpid().as_u64(), x + 8 * gw, row_y, FG, BG);
    row_y += gh * 2;

    draw_str(b"Display pipeline:", x, row_y, (0xFF, 0xCC, 0x00), BG);
    row_y += gh;
    draw_str(
        b"  compositor -> gpu-driver -> virtio-gpu-gl",
        x,
        row_y,
        DIM,
        BG,
    );
    row_y += gh;
    draw_str(b"  Format: XRGB8888 (BGRX byte order)", x, row_y, DIM, BG);
    row_y += gh;
    draw_str(b"  Font: Noto Sans Mono 10x16", x, row_y, DIM, BG);
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    print::str(b"[DASH] PANIC\n");
    process::exit(99);
}

//! SysInfo — system information display
//!
//! Renders kernel and hardware info on a green-tinted background.
//! Second windowed app for testing desktop tiling layout.

#![no_std]
#![no_main]

use libsynthos::display::{DisplayClient, SurfaceId, PIXEL_FORMAT_XRGB8888};
use libsynthos::wait_events::{EventSource, WaitMode};
use libsynthos::{capabilities, ipc, memory, print, process, services};
use noto_sans_mono_bitmap::{get_raster, get_raster_width, FontWeight, RasterHeight};

const RASTER_HEIGHT: RasterHeight = RasterHeight::Size16;
const FONT_WEIGHT: FontWeight = FontWeight::Regular;
const CMD_FRAME_DONE: u8 = 0x19;
const CMD_CONFIGURE: u8 = 0x1D;

const BG_COLOR: u32 = 0xFF0D1B0D;
const HEADER_BG: u32 = 0xFF1A3A1A;
const TEXT_FG: u32 = 0xFF88CC88;
const ACCENT: u32 = 0xFF44FF44;
const DIM_FG: u32 = 0xFF446644;

const SHM_VADDR: u64 = 0x5000_0000_0000;

static mut GLYPH_W: usize = 0;
static mut BUF_PTR: u64 = 0;
static mut BUF_W: u32 = 0;
static mut BUF_H: u32 = 0;
static mut BUF_STRIDE: u32 = 0;

fn put_pixel(x: u32, y: u32, color: u32) {
    let (w, stride, ptr) = unsafe { (BUF_W, BUF_STRIDE, BUF_PTR) };
    if x < w && y < unsafe { BUF_H } {
        let off = (y as usize * stride as usize / 4) + x as usize;
        unsafe {
            core::ptr::write_volatile((ptr as *mut u32).add(off), color);
        }
    }
}

fn fill_rect(x: u32, y: u32, w: u32, h: u32, color: u32) {
    for row in y..y + h {
        for col in x..x + w {
            put_pixel(col, row, color);
        }
    }
}

fn draw_text(text: &[u8], px: u32, py: u32, fg: u32, bg: u32) {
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
                    let pixel = (b as u32) | ((g as u32) << 8) | ((r as u32) << 16) | 0xFF000000;
                    put_pixel(cx + gx as u32, py + gy as u32, pixel);
                }
            }
        }
    }
}

fn render(w: u32, h: u32) {
    let gw = unsafe { GLYPH_W as u32 };
    let gh = RASTER_HEIGHT.val() as u32;

    fill_rect(0, 0, w, h, BG_COLOR);
    fill_rect(0, 0, w, gh + 8, HEADER_BG);
    draw_text(b" SysInfo", 4, 4, ACCENT, HEADER_BG);

    let mut y = gh + 16;
    let x = 8u32;

    draw_text(b"Kernel", x, y, ACCENT, BG_COLOR);
    y += gh + 2;
    draw_text(b"  Name:    SynthOS Catalyst", x, y, TEXT_FG, BG_COLOR);
    y += gh + 2;
    draw_text(b"  Arch:    x86_64", x, y, TEXT_FG, BG_COLOR);
    y += gh + 2;
    draw_text(b"  PQ Sig:  ML-DSA-44 (FIPS 204)", x, y, TEXT_FG, BG_COLOR);

    y += gh + 8;
    draw_text(b"Hardware", x, y, ACCENT, BG_COLOR);
    y += gh + 2;
    draw_text(b"  CPU:     2 cores (SMP)", x, y, TEXT_FG, BG_COLOR);
    y += gh + 2;
    draw_text(b"  RAM:     1024 MB", x, y, TEXT_FG, BG_COLOR);
    y += gh + 2;
    draw_text(b"  GPU:     virtio-gpu (2D)", x, y, TEXT_FG, BG_COLOR);
    y += gh + 2;
    draw_text(b"  Disk:    NVMe (SynthFS)", x, y, TEXT_FG, BG_COLOR);
    y += gh + 2;
    draw_text(b"  Net:     Intel igb (82576)", x, y, TEXT_FG, BG_COLOR);
    y += gh + 2;
    draw_text(b"  Input:   virtio-keyboard", x, y, TEXT_FG, BG_COLOR);

    y += gh + 8;
    draw_text(b"Display", x, y, ACCENT, BG_COLOR);
    y += gh + 2;
    let mut res = [0u8; 32];
    let mut ri = 0;
    let wstr = u32_to_str(w, &mut res[ri..]);
    ri += wstr;
    res[ri] = b'x';
    ri += 1;
    let hstr = u32_to_str(h, &mut res[ri..]);
    ri += hstr;
    let prefix = b"  Size:    ";
    let mut line = [0u8; 48];
    line[..prefix.len()].copy_from_slice(prefix);
    let rlen = ri.min(48 - prefix.len());
    line[prefix.len()..prefix.len() + rlen].copy_from_slice(&res[..rlen]);
    draw_text(&line[..prefix.len() + rlen], x, y, TEXT_FG, BG_COLOR);

    y += gh + 8;
    draw_text(b"Services", x, y, ACCENT, BG_COLOR);
    y += gh + 2;
    let svc_names: &[&[u8]] = &[
        b"policy", b"fs", b"input", b"display", b"kbd0", b"gpu0", b"console", b"desktop", b"ctp",
    ];
    for &svc in svc_names {
        if y + gh > h {
            break;
        }
        let status = if services::lookup(svc).is_ok() {
            b"UP" as &[u8]
        } else {
            b"--"
        };
        let color = if status == b"UP" { ACCENT } else { DIM_FG };
        let mut line2 = [b' '; 40];
        line2[0] = b' ';
        line2[1] = b' ';
        let slen = svc.len().min(12);
        line2[2..2 + slen].copy_from_slice(&svc[..slen]);
        let pad = 16;
        line2[pad] = status[0];
        if status.len() > 1 {
            line2[pad + 1] = status[1];
        }
        draw_text(&line2[..pad + status.len()], x, y, color, BG_COLOR);
        y += gh + 2;
    }
}

fn u32_to_str(val: u32, buf: &mut [u8]) -> usize {
    if val == 0 {
        if !buf.is_empty() {
            buf[0] = b'0';
        }
        return 1;
    }
    let mut tmp = [0u8; 10];
    let mut v = val;
    let mut i = 0;
    while v > 0 && i < 10 {
        tmp[i] = b'0' + (v % 10) as u8;
        v /= 10;
        i += 1;
    }
    let len = i.min(buf.len());
    for j in 0..len {
        buf[j] = tmp[i - 1 - j];
    }
    len
}

#[unsafe(no_mangle)]
pub extern "C" fn _start() -> ! {
    print::str(b"[SYSINFO] Starting\n");

    let gw = get_raster_width(FONT_WEIGHT, RASTER_HEIGHT);
    unsafe {
        GLYPH_W = gw;
    }

    let display = match DisplayClient::connect() {
        Ok(d) => d,
        Err(_) => {
            print::str(b"[SYSINFO] No display\n");
            process::exit(1);
        }
    };
    print::str(b"[SYSINFO] Display connected\n");

    let info = match display.get_display_info(0) {
        Ok(i) => i,
        Err(_) => {
            print::str(b"[SYSINFO] No display info\n");
            process::exit(1);
        }
    };

    let w = info.width;
    let h = info.height;
    print::str(b"[SYSINFO] Display: ");
    print::u64(w as u64);
    print::str(b"x");
    print::u64(h as u64);
    print::str(b"\n");

    let stride = w * 4;
    let size = stride as u64 * h as u64;
    let pages = (size + 4095) / 4096;

    let (cap_idx, _phys) = match memory::shm_create(SHM_VADDR, pages) {
        Ok(r) => r,
        Err(_) => {
            print::str(b"[SYSINFO] shm_create fail\n");
            process::exit(1);
        }
    };
    print::str(b"[SYSINFO] SHM created\n");

    let grant = match capabilities::grant(cap_idx as u64, display.pid()) {
        Ok(g) => g as u32,
        Err(_) => {
            print::str(b"[SYSINFO] grant fail\n");
            process::exit(1);
        }
    };

    let surface = match display.surface_create() {
        Ok(s) => s,
        Err(_) => {
            print::str(b"[SYSINFO] surface_create fail\n");
            process::exit(1);
        }
    };

    if display
        .set_buffer(
            surface,
            grant,
            w as u16,
            h as u16,
            stride as u16,
            PIXEL_FORMAT_XRGB8888,
        )
        .is_err()
    {
        print::str(b"[SYSINFO] set_buffer fail\n");
        process::exit(1);
    }
    display.set_transform(surface, 0, 0, w, h, 0).ok();
    print::str(b"[SYSINFO] Surface ready\n");

    unsafe {
        BUF_PTR = SHM_VADDR;
        BUF_W = w;
        BUF_H = h;
        BUF_STRIDE = stride;
    }

    render(w, h);
    print::str(b"[SYSINFO] Rendered\n");

    display.damage_full(surface, w as u16, h as u16).ok();
    display.commit(surface).ok();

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
            if msg.data[0] == CMD_CONFIGURE && msg.len >= 5 {
                let new_w = u16::from_le_bytes([msg.data[1], msg.data[2]]) as u32;
                let new_h = u16::from_le_bytes([msg.data[3], msg.data[4]]) as u32;
                unsafe {
                    BUF_W = new_w;
                    BUF_H = new_h;
                }
                render(new_w, new_h);
                display
                    .damage_full(surface, new_w as u16, new_h as u16)
                    .ok();
                display.commit(surface).ok();
                continue;
            }
        }
    }
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    print::str(b"[SYSINFO] PANIC\n");
    process::exit(99);
}

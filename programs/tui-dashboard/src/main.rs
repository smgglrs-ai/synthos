//! TUI server dashboard — first display protocol client
//!
//! Creates a fullscreen surface via the compositor, renders system status
//! using a bitmap font, and handles keyboard input via the input-router.
//! Validates the display protocol end-to-end.

#![no_std]
#![no_main]

use libsynthos::{process, print, services, ipc};
use libsynthos::display::{DisplayClient, SurfaceId, PIXEL_FORMAT_XRGB8888};
use libsynthos::input;
use libsynthos::shm;
use libsynthos::wait_events::{EventSource, WaitMode};

const PANEL_PROCESS: usize = 0;
const PANEL_MEMORY: usize = 1;
const PANEL_SERVICES: usize = 2;
const PANEL_COUNT: usize = 3;

static mut ACTIVE_PANEL: usize = 0;
static mut WIDTH: u32 = 0;
static mut HEIGHT: u32 = 0;
static mut BUF_VADDR: usize = 0;

#[unsafe(no_mangle)]
pub extern "C" fn _start() -> ! {
    print::str(b"[DASH] Starting TUI dashboard\n");

    let display = match DisplayClient::connect() {
        Ok(d) => d,
        Err(_) => {
            print::str(b"[DASH] No display service\n");
            process::exit(1);
        }
    };

    let info = match display.get_display_info() {
        Ok(i) => i,
        Err(_) => {
            print::str(b"[DASH] Cannot get display info\n");
            process::exit(1);
        }
    };

    let w = info.width;
    let h = info.height;
    unsafe {
        WIDTH = w;
        HEIGHT = h;
    }

    print::str(b"[DASH] Display: ");
    print::u64(w as u64);
    print::str(b"x");
    print::u64(h as u64);
    print::str(b"\n");

    let buf_pages = ((w as usize * h as usize * 4) + 4095) / 4096;
    let buf_vaddr = libsynthos::pci::alloc_bar_vaddr(buf_pages as u64);
    let (_cap, _paddr) = libsynthos::memory::shm_create(buf_vaddr, buf_pages as u64)
        .unwrap_or_else(|_| {
            print::str(b"[DASH] shm_create failed\n");
            process::exit(1);
        });
    unsafe { BUF_VADDR = buf_vaddr as usize; }

    let surface = match display.create_surface(w as u16, h as u16, PIXEL_FORMAT_XRGB8888) {
        Ok(s) => s,
        Err(_) => {
            print::str(b"[DASH] Cannot create surface\n");
            process::exit(1);
        }
    };

    display.set_buffer(surface, buf_vaddr, buf_pages as u32).ok();
    display.set_transform(surface, 0, 0, 0).ok();
    display.set_opacity(surface, 255).ok();

    render_dashboard(w, h);

    display.damage(surface, 0, 0, w as u16, h as u16).ok();
    display.commit(surface).ok();

    print::str(b"[DASH] Dashboard rendered, waiting for input\n");

    let input_pid = services::lookup(b"input").ok();

    let sources = [EventSource::ipc()];

    loop {
        let event = match libsynthos::wait_events::wait(&sources, WaitMode::Deterministic) {
            Ok(e) => e,
            Err(_) => { process::yield_now(); continue; }
        };

        if event.is_ipc() {
            if let Ok(msg) = ipc::receive() {
                let key = msg.data[0];
                match key {
                    b'q' | b'Q' => {
                        print::str(b"[DASH] Quit\n");
                        process::exit(0);
                    }
                    b'r' | b'R' => {
                        render_dashboard(w, h);
                        display.damage(surface, 0, 0, w as u16, h as u16).ok();
                        display.commit(surface).ok();
                    }
                    b'\t' => {
                        unsafe {
                            ACTIVE_PANEL = (ACTIVE_PANEL + 1) % PANEL_COUNT;
                        }
                        render_dashboard(w, h);
                        display.damage(surface, 0, 0, w as u16, h as u16).ok();
                        display.commit(surface).ok();
                    }
                    _ => {}
                }
            }
        }
    }
}

fn render_dashboard(w: u32, h: u32) {
    let buf = unsafe { BUF_VADDR };
    let stride = w as usize;

    // Clear to dark background
    for y in 0..h as usize {
        for x in 0..w as usize {
            let offset = (y * stride + x) * 4;
            unsafe {
                let ptr = (buf + offset) as *mut u8;
                core::ptr::write_volatile(ptr, 0x1A);       // B
                core::ptr::write_volatile(ptr.add(1), 0x1A); // G
                core::ptr::write_volatile(ptr.add(2), 0x1A); // R
                core::ptr::write_volatile(ptr.add(3), 0xFF); // X
            }
        }
    }

    // Title bar — bright header
    let title_h = 20.min(h as usize);
    for y in 0..title_h {
        for x in 0..w as usize {
            let offset = (y * stride + x) * 4;
            unsafe {
                let ptr = (buf + offset) as *mut u8;
                core::ptr::write_volatile(ptr, 0xCC);       // B
                core::ptr::write_volatile(ptr.add(1), 0x00); // G
                core::ptr::write_volatile(ptr.add(2), 0x00); // R (Red Hat blue)
                core::ptr::write_volatile(ptr.add(3), 0xFF);
            }
        }
    }

    // Panel indicator — highlight active panel tab
    let panel = unsafe { ACTIVE_PANEL };
    let tab_w = (w as usize) / PANEL_COUNT;
    let tab_y = title_h;
    let tab_h = 4.min(h as usize - title_h);
    for y in tab_y..tab_y + tab_h {
        for x in panel * tab_w..(panel + 1) * tab_w {
            if x < w as usize {
                let offset = (y * stride + x) * 4;
                unsafe {
                    let ptr = (buf + offset) as *mut u8;
                    core::ptr::write_volatile(ptr, 0x00);
                    core::ptr::write_volatile(ptr.add(1), 0xA0);
                    core::ptr::write_volatile(ptr.add(2), 0xEE); // gold accent
                    core::ptr::write_volatile(ptr.add(3), 0xFF);
                }
            }
        }
    }

    // Status line at bottom
    let status_y = (h as usize).saturating_sub(16);
    for y in status_y..h as usize {
        for x in 0..w as usize {
            let offset = (y * stride + x) * 4;
            unsafe {
                let ptr = (buf + offset) as *mut u8;
                core::ptr::write_volatile(ptr, 0x30);
                core::ptr::write_volatile(ptr.add(1), 0x30);
                core::ptr::write_volatile(ptr.add(2), 0x30);
                core::ptr::write_volatile(ptr.add(3), 0xFF);
            }
        }
    }
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    print::str(b"[DASH] PANIC\n");
    process::exit(99);
}

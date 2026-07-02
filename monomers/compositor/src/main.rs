//! Software Compositor — scene-graph framebuffer composition
//!
//! Registers as "display" service. Maintains a surface table, accepts
//! display protocol commands, and composes surfaces using CPU-only
//! alpha blending. Output goes through the virtio-GPU scanout when
//! gpu0 is available, falling back to direct GOP framebuffer writes.
//!
//! Protocol: interfaces::display_protocol
//! Verified algorithms: catalyst-verified::compositor

#![no_std]
#![no_main]

mod boot_logo;

use libsynthos::{process, ipc, services, print, memory, capabilities};
use libsynthos::types::ProcessId;
use libsynthos::framebuffer::Framebuffer;

const GPU_CMD_GET_DISPLAY_INFO: u8 = 1;
const GPU_CMD_FLUSH: u8 = 3;
const GPU_CMD_TRANSFER: u8 = 4;
const GPU_CMD_MAP_FRAMEBUFFER: u8 = 5;

const GPU_FB_VADDR: u64 = 0x6F01_0000_0000;

// Display protocol commands
const CMD_SURFACE_CREATE: u8 = 0x10;
const CMD_SURFACE_DESTROY: u8 = 0x11;
const CMD_SURFACE_SET_BUFFER: u8 = 0x12;
const CMD_SURFACE_SET_TRANSFORM: u8 = 0x13;
const CMD_SURFACE_SET_OPACITY: u8 = 0x14;
const CMD_SURFACE_DAMAGE: u8 = 0x15;
const CMD_SURFACE_COMMIT: u8 = 0x16;
const CMD_SURFACE_SET_INPUT_REGION: u8 = 0x17;
const CMD_GET_DISPLAY_INFO: u8 = 0x18;
const CMD_FRAME_DONE: u8 = 0x19;
const CMD_HIT_TEST: u8 = 0x1B;

const RSP_OK: u8 = 0x00;
const RSP_INVALID_SURFACE: u8 = 0x01;
const RSP_OUT_OF_SURFACES: u8 = 0x03;
const RSP_UNKNOWN: u8 = 0xFF;

// Input-router focus notification
const CMD_INPUT_SET_FOCUS: u8 = 0x22;

const MAX_SURFACES: usize = 16;
const FB_VADDR: u64 = 0x6F00_0000_0000;
const SHM_MAP_BASE: u64 = 0x6F00_0100_0000;

struct ComposeTarget {
    base: *mut u8,
    width: u32,
    height: u32,
    stride: u32,
    is_bgr: bool,
}

static mut GPU_MODE: bool = false;
static mut GPU_PID: u64 = 0;
static mut GPU_RESOURCE_ID: u32 = 0;
static mut GPU_WIDTH: u32 = 0;
static mut GPU_HEIGHT: u32 = 0;

#[derive(Clone, Copy, PartialEq, Eq)]
enum SurfaceState {
    Free,
    Created,
    Configured,
    Active,
}

#[derive(Clone, Copy)]
struct Surface {
    state: SurfaceState,
    id: u32,
    owner_pid: u64,
    shm_handle: u32,
    shm_vaddr: u64,
    buf_width: u16,
    buf_height: u16,
    buf_stride: u16,
    pixel_format: u8,
    x: i32,
    y: i32,
    z_order: i32,
    opacity: u8,
    committed: bool,
    damage_x: u16,
    damage_y: u16,
    damage_w: u16,
    damage_h: u16,
    input_x: u16,
    input_y: u16,
    input_w: u16,
    input_h: u16,
}

impl Surface {
    const fn free() -> Self {
        Surface {
            state: SurfaceState::Free,
            id: 0, owner_pid: 0,
            shm_handle: 0, shm_vaddr: 0,
            buf_width: 0, buf_height: 0, buf_stride: 0,
            pixel_format: 0,
            x: 0, y: 0, z_order: 0, opacity: 255,
            committed: false,
            damage_x: 0, damage_y: 0, damage_w: 0, damage_h: 0,
            input_x: 0, input_y: 0, input_w: 0, input_h: 0,
        }
    }
}

static mut SURFACES: [Surface; MAX_SURFACES] = [Surface::free(); MAX_SURFACES];
static mut NEXT_ID: u32 = 1;
static mut NEXT_SHM_VADDR: u64 = SHM_MAP_BASE;
static mut FOCUSED_SURFACE: u32 = 0;
static mut INPUT_ROUTER_PID: u64 = 0;

fn find_surface(id: u32) -> Option<usize> {
    unsafe {
        for i in 0..MAX_SURFACES {
            if SURFACES[i].state != SurfaceState::Free && SURFACES[i].id == id {
                return Some(i);
            }
        }
    }
    None
}

fn alloc_surface(owner_pid: u64) -> Option<(usize, u32)> {
    unsafe {
        for i in 0..MAX_SURFACES {
            if SURFACES[i].state == SurfaceState::Free {
                let id = NEXT_ID;
                NEXT_ID += 1;
                SURFACES[i] = Surface::free();
                SURFACES[i].state = SurfaceState::Created;
                SURFACES[i].id = id;
                SURFACES[i].owner_pid = owner_pid;
                return Some((i, id));
            }
        }
    }
    None
}

fn notify_focus(surface_id: u32, owner_pid: u64) {
    let router = unsafe { INPUT_ROUTER_PID };
    if router == 0 { return; }
    let sid = surface_id.to_le_bytes();
    let pid_bytes = owner_pid.to_le_bytes();
    let msg = [
        CMD_INPUT_SET_FOCUS,
        sid[0], sid[1], sid[2], sid[3],
        pid_bytes[0], pid_bytes[1], pid_bytes[2], pid_bytes[3],
        pid_bytes[4], pid_bytes[5], pid_bytes[6], pid_bytes[7],
    ];
    ipc::send(ProcessId::new(router), &msg).ok();
}

fn alpha_blend_channel(src: u8, dst: u8, src_alpha: u8) -> u8 {
    if src_alpha == 255 { return src; }
    if src_alpha == 0 { return dst; }
    let s = src as u16;
    let d = dst as u16;
    let inv_a = 255 - src_alpha as u16;
    let result = s + ((d * inv_a + 128) >> 8);
    if result > 255 { 255 } else { result as u8 }
}

/// Decode a pixel from any supported format into (r, g, b, a) as u8.
/// For formats wider than 8-bit, values are quantized down.
fn decode_pixel(base: *const u8, off: usize, fmt: u8) -> (u8, u8, u8, u8) {
    unsafe {
        match fmt {
            0x02 => {
                // XBGR8888: [R, G, B, X]
                let r = core::ptr::read_volatile(base.add(off));
                let g = core::ptr::read_volatile(base.add(off + 1));
                let b = core::ptr::read_volatile(base.add(off + 2));
                (r, g, b, 255)
            }
            0x01 => {
                // ARGB8888: [B, G, R, A]
                let b = core::ptr::read_volatile(base.add(off));
                let g = core::ptr::read_volatile(base.add(off + 1));
                let r = core::ptr::read_volatile(base.add(off + 2));
                let a = core::ptr::read_volatile(base.add(off + 3));
                (r, g, b, a)
            }
            0x03 => {
                // R10G10B10A2: packed LE u32 — [r:10][g:10][b:10][a:2]
                let b0 = core::ptr::read_volatile(base.add(off)) as u32;
                let b1 = core::ptr::read_volatile(base.add(off + 1)) as u32;
                let b2 = core::ptr::read_volatile(base.add(off + 2)) as u32;
                let b3 = core::ptr::read_volatile(base.add(off + 3)) as u32;
                let packed = b0 | (b1 << 8) | (b2 << 16) | (b3 << 24);
                let r10 = (packed & 0x3FF) as u16;
                let g10 = ((packed >> 10) & 0x3FF) as u16;
                let b10 = ((packed >> 20) & 0x3FF) as u16;
                let a2 = ((packed >> 30) & 0x3) as u8;
                // Quantize 10-bit to 8-bit: >> 2
                let r = (r10 >> 2) as u8;
                let g = (g10 >> 2) as u8;
                let b = (b10 >> 2) as u8;
                let a = a2 * 85; // 0->0, 1->85, 2->170, 3->255
                (r, g, b, a)
            }
            0x04 => {
                // R16G16B16A16F: 4 × IEEE 754 half-float (f16), 8 bytes per pixel
                // Read 4 u16 values, convert f16→u8 via simple clamp
                let rh = read_u16_le(base, off);
                let gh = read_u16_le(base, off + 2);
                let bh = read_u16_le(base, off + 4);
                let ah = read_u16_le(base, off + 6);
                (f16_to_u8(rh), f16_to_u8(gh), f16_to_u8(bh), f16_to_u8(ah))
            }
            _ => {
                // XRGB8888 (0x00) and fallback: [B, G, R, X]
                let b = core::ptr::read_volatile(base.add(off));
                let g = core::ptr::read_volatile(base.add(off + 1));
                let r = core::ptr::read_volatile(base.add(off + 2));
                (r, g, b, 255)
            }
        }
    }
}

fn read_u16_le(base: *const u8, off: usize) -> u16 {
    unsafe {
        let lo = core::ptr::read_volatile(base.add(off)) as u16;
        let hi = core::ptr::read_volatile(base.add(off + 1)) as u16;
        lo | (hi << 8)
    }
}

/// Convert IEEE 754 half-float to u8 [0,255], clamped to [0.0, 1.0].
fn f16_to_u8(bits: u16) -> u8 {
    let sign = (bits >> 15) & 1;
    let exp = (bits >> 10) & 0x1F;
    let frac = bits & 0x3FF;
    if sign != 0 { return 0; } // negative → 0
    if exp == 0 {
        // Subnormal or zero — close enough to 0
        return 0;
    }
    if exp == 0x1F {
        // Inf/NaN → 255
        return 255;
    }
    // f16 value = 2^(exp-15) * (1 + frac/1024)
    // We want val * 255, clamped to [0, 255]
    let biased = exp as i16 - 15;
    if biased >= 1 { return 255; } // >= 2.0 → clamp
    if biased < -8 { return 0; }   // very small
    // For exp giving [0.0, 1.0]: biased in [-15, 0]
    // mantissa = 1024 + frac (in 1.10 fixed point, range [1024, 2047])
    let mantissa = 1024u32 + frac as u32;
    // val = mantissa * 2^(biased-10) (since mantissa is 1.10 fixed)
    // u8 = val * 255
    let shift = 10 - biased; // shift is in [10, 25]
    let result = (mantissa * 255) >> shift as u32;
    if result > 255 { 255 } else { result as u8 }
}

fn bytes_per_pixel(fmt: u8) -> usize {
    match fmt {
        0x04 => 8, // R16G16B16A16F
        _    => 4, // all 32-bit formats
    }
}

fn compose_surface(surface: &Surface, target: &ComposeTarget) {
    if surface.shm_vaddr == 0 || surface.buf_width == 0 || surface.buf_height == 0 {
        return;
    }

    let fb_w = target.width;
    let fb_h = target.height;
    let fb_stride = target.stride;
    let fb_base = target.base;
    let src_base = surface.shm_vaddr as *const u8;

    // Clip surface to framebuffer bounds
    let sx_start = if surface.x < 0 { (-surface.x) as u32 } else { 0 };
    let sy_start = if surface.y < 0 { (-surface.y) as u32 } else { 0 };
    let dx_start = if surface.x < 0 { 0u32 } else { surface.x as u32 };
    let dy_start = if surface.y < 0 { 0u32 } else { surface.y as u32 };

    if dx_start >= fb_w || dy_start >= fb_h { return; }
    if sx_start >= surface.buf_width as u32 || sy_start >= surface.buf_height as u32 { return; }

    let copy_w = (surface.buf_width as u32 - sx_start).min(fb_w - dx_start);
    let copy_h = (surface.buf_height as u32 - sy_start).min(fb_h - dy_start);

    if copy_w == 0 || copy_h == 0 { return; }

    let is_bgr = target.is_bgr;
    let fmt = surface.pixel_format;
    let bpp = bytes_per_pixel(fmt);

    for row in 0..copy_h {
        let src_y = sy_start + row;
        let dst_y = dy_start + row;
        let src_row_off = (src_y as usize) * (surface.buf_stride as usize);
        let dst_row_off = (dst_y as usize) * (fb_stride as usize);

        for col in 0..copy_w {
            let src_x = sx_start + col;
            let dst_x = dx_start + col;
            let src_off = src_row_off + (src_x as usize) * bpp;
            let dst_off = dst_row_off + (dst_x as usize) * 4; // output always 4 BPP

            let (sr, sg, sb, sa) = decode_pixel(src_base, src_off, fmt);
            let alpha = ((sa as u16 * surface.opacity as u16 + 128) >> 8) as u8;

            unsafe {
                if alpha == 255 {
                    if is_bgr {
                        core::ptr::write_volatile(fb_base.add(dst_off), sb);
                        core::ptr::write_volatile(fb_base.add(dst_off + 1), sg);
                        core::ptr::write_volatile(fb_base.add(dst_off + 2), sr);
                    } else {
                        core::ptr::write_volatile(fb_base.add(dst_off), sr);
                        core::ptr::write_volatile(fb_base.add(dst_off + 1), sg);
                        core::ptr::write_volatile(fb_base.add(dst_off + 2), sb);
                    }
                } else {
                    let db = core::ptr::read_volatile(fb_base.add(dst_off));
                    let dg = core::ptr::read_volatile(fb_base.add(dst_off + 1));
                    let dr = core::ptr::read_volatile(fb_base.add(dst_off + 2));
                    if is_bgr {
                        core::ptr::write_volatile(fb_base.add(dst_off), alpha_blend_channel(sb, db, alpha));
                        core::ptr::write_volatile(fb_base.add(dst_off + 1), alpha_blend_channel(sg, dg, alpha));
                        core::ptr::write_volatile(fb_base.add(dst_off + 2), alpha_blend_channel(sr, dr, alpha));
                    } else {
                        core::ptr::write_volatile(fb_base.add(dst_off), alpha_blend_channel(sr, dr, alpha));
                        core::ptr::write_volatile(fb_base.add(dst_off + 1), alpha_blend_channel(sg, dg, alpha));
                        core::ptr::write_volatile(fb_base.add(dst_off + 2), alpha_blend_channel(sb, db, alpha));
                    }
                }
            }
        }
    }
}

fn compose_all(target: &ComposeTarget) {
    // Build z-order sorted list
    let mut z_sorted: [(i32, usize); MAX_SURFACES] = [(0, 0); MAX_SURFACES];
    let mut z_count = 0usize;

    unsafe {
        for i in 0..MAX_SURFACES {
            if SURFACES[i].committed && SURFACES[i].state == SurfaceState::Active {
                // Insertion sort by z_order
                let z = SURFACES[i].z_order;
                let mut pos = z_count;
                while pos > 0 && z_sorted[pos - 1].0 > z {
                    z_sorted[pos] = z_sorted[pos - 1];
                    pos -= 1;
                }
                z_sorted[pos] = (z, i);
                z_count += 1;
            }
        }
    }

    // Compose back-to-front
    for i in 0..z_count {
        let idx = z_sorted[i].1;
        let surface = unsafe { &SURFACES[idx] };
        compose_surface(surface, target);
    }

    // Tell GPU to transfer + flush the composed frame
    unsafe {
        if GPU_MODE {
            let gpu = ProcessId::new(GPU_PID);
            let rid = GPU_RESOURCE_ID;
            let w = target.width;
            let h = target.height;
            let mut cmd = [0u8; 13];
            cmd[0] = GPU_CMD_TRANSFER;
            cmd[1..5].copy_from_slice(&rid.to_le_bytes());
            cmd[5..9].copy_from_slice(&w.to_le_bytes());
            cmd[9..13].copy_from_slice(&h.to_le_bytes());
            ipc::call(gpu, &cmd).ok();
            cmd[0] = GPU_CMD_FLUSH;
            ipc::call(gpu, &cmd).ok();
        }
    }

    // Send FRAME_DONE to committed clients
    unsafe {
        for i in 0..MAX_SURFACES {
            if SURFACES[i].committed && SURFACES[i].state == SurfaceState::Active {
                let owner = ProcessId::new(SURFACES[i].owner_pid);
                let sid = SURFACES[i].id.to_le_bytes();
                let done = [CMD_FRAME_DONE, sid[0], sid[1], sid[2], sid[3]];
                ipc::send(owner, &done).ok();
                SURFACES[i].committed = false;
                SURFACES[i].damage_w = 0;
                SURFACES[i].damage_h = 0;
            }
        }
    }
}

fn draw_boot_splash(target: &ComposeTarget) {
    let base = target.base as *mut u32;
    let fb_w = target.width as usize;
    let fb_h = target.height as usize;
    let stride_px = target.stride as usize / 4;

    // Fill dark background: #0d1117 → BGRA u32 = 0xFF0D1117
    let bg: u32 = 0xFF0D1117;
    for y in 0..fb_h {
        for x in 0..fb_w {
            unsafe { core::ptr::write_volatile(base.add(y * stride_px + x), bg); }
        }
    }

    // Center the logo
    let lw = boot_logo::LOGO_WIDTH as usize;
    let lh = boot_logo::LOGO_HEIGHT as usize;
    let logo = boot_logo::LOGO_DATA;
    if logo.len() >= lw * lh * 4 {
        let ox = if fb_w > lw { (fb_w - lw) / 2 } else { 0 };
        let oy = if fb_h > lh { (fb_h - lh) / 2 } else { 0 };

        for row in 0..lh {
            if oy + row >= fb_h { break; }
            for col in 0..lw {
                if ox + col >= fb_w { break; }
                let src_off = (row * lw + col) * 4;
                let sa = logo[src_off + 3];
                if sa == 0 { continue; }

                let dst_idx = (oy + row) * stride_px + (ox + col);
                if sa == 255 {
                    let pixel = u32::from_le_bytes([logo[src_off], logo[src_off+1], logo[src_off+2], 0xFF]);
                    unsafe { core::ptr::write_volatile(base.add(dst_idx), pixel); }
                } else {
                    let dst = unsafe { core::ptr::read_volatile(base.add(dst_idx)) };
                    let db = dst as u8;
                    let dg = (dst >> 8) as u8;
                    let dr = (dst >> 16) as u8;
                    let a = sa as u16;
                    let inv = 255 - a;
                    let ob = ((logo[src_off] as u16 * a + db as u16 * inv + 128) >> 8) as u8;
                    let og = ((logo[src_off+1] as u16 * a + dg as u16 * inv + 128) >> 8) as u8;
                    let or_ = ((logo[src_off+2] as u16 * a + dr as u16 * inv + 128) >> 8) as u8;
                    let pixel = (ob as u32) | ((og as u32) << 8) | ((or_ as u32) << 16) | 0xFF000000;
                    unsafe { core::ptr::write_volatile(base.add(dst_idx), pixel); }
                }
            }
        }
    }

    // Flush to GPU if in GPU mode
    unsafe {
        if GPU_MODE {
            let gpu = ProcessId::new(GPU_PID);
            let rid = GPU_RESOURCE_ID;
            let w = fb_w as u32;
            let h = fb_h as u32;
            let mut cmd = [0u8; 13];
            cmd[0] = GPU_CMD_TRANSFER;
            cmd[1..5].copy_from_slice(&rid.to_le_bytes());
            cmd[5..9].copy_from_slice(&w.to_le_bytes());
            cmd[9..13].copy_from_slice(&h.to_le_bytes());
            ipc::call(gpu, &cmd).ok();
            cmd[0] = GPU_CMD_FLUSH;
            ipc::call(gpu, &cmd).ok();
        }
    }
}

#[no_mangle]
pub extern "C" fn _start() -> ! {
    print::str(b"[COMPOSITOR] Starting software compositor\n");

    // Try GOP framebuffer (may not exist without VGA)
    let fb = Framebuffer::open(FB_VADDR).ok();
    if let Some(ref f) = fb {
        print::str(b"[COMPOSITOR] GOP framebuffer: ");
        print::u64(f.width() as u64);
        print::str(b"x");
        print::u64(f.height() as u64);
        print::str(b"\n");
    }

    // Try GPU output path (retry — gpu0 needs PCI + virtio init)
    let mut gpu_found = None;
    for _ in 0..5000u32 {
        if let Ok(pid) = services::lookup(b"gpu0") {
            gpu_found = Some(pid);
            break;
        }
        process::yield_now();
    }
    if let Some(gpu_pid) = gpu_found {
        let msg = [GPU_CMD_MAP_FRAMEBUFFER];
        if let Ok(reply) = ipc::call(ProcessId::new(gpu_pid), &msg) {
            if reply.data[0] == 0 {
                let cap_idx = reply.data[1] as u64;
                let paddr = u64::from_le_bytes([
                    reply.data[2], reply.data[3], reply.data[4], reply.data[5],
                    reply.data[6], reply.data[7], reply.data[8], reply.data[9],
                ]);
                let gpu_w = u32::from_le_bytes([reply.data[10], reply.data[11], reply.data[12], reply.data[13]]);
                let gpu_h = u32::from_le_bytes([reply.data[14], reply.data[15], reply.data[16], reply.data[17]]);
                let gpu_rid = u32::from_le_bytes([reply.data[22], reply.data[23], reply.data[24], reply.data[25]]);
                let gpu_pages = u32::from_le_bytes([reply.data[26], reply.data[27], reply.data[28], reply.data[29]]);

                let mut mapped = true;
                for p in 0..gpu_pages as u64 {
                    if memory::map_page(
                        GPU_FB_VADDR + p * 4096,
                        paddr / 4096 + p,
                        0x8000000000000007,
                        cap_idx,
                    ).is_err() {
                        mapped = false;
                        break;
                    }
                }

                if mapped {
                    unsafe {
                        GPU_MODE = true;
                        GPU_PID = gpu_pid;
                        GPU_RESOURCE_ID = gpu_rid;
                        GPU_WIDTH = gpu_w;
                        GPU_HEIGHT = gpu_h;
                    }
                    print::str(b"[COMPOSITOR] GPU mode: ");
                    print::u64(gpu_w as u64);
                    print::str(b"x");
                    print::u64(gpu_h as u64);
                    print::str(b"\n");
                } else {
                    print::str(b"[COMPOSITOR] GPU map failed\n");
                }
            } else {
                print::str(b"[COMPOSITOR] GPU MAP_FRAMEBUFFER failed\n");
            }
        } else {
            print::str(b"[COMPOSITOR] GPU IPC failed\n");
        }
    }

    // Build compose target: GPU preferred, GOP fallback
    let target = unsafe {
        if GPU_MODE {
            ComposeTarget {
                base: GPU_FB_VADDR as *mut u8,
                width: GPU_WIDTH,
                height: GPU_HEIGHT,
                stride: GPU_WIDTH * 4,
                is_bgr: true, // B8G8R8X8_UNORM
            }
        } else if let Some(ref f) = fb {
            ComposeTarget {
                base: FB_VADDR as *mut u8,
                width: f.width(),
                height: f.height(),
                stride: f.info.stride,
                is_bgr: f.info.pixel_format == libsynthos::framebuffer::PIXEL_FORMAT_BGR,
            }
        } else {
            print::str(b"[COMPOSITOR] FATAL: no GPU and no GOP\n");
            process::exit(1);
        }
    };

    // Boot splash: dark background + centered logo
    draw_boot_splash(&target);

    // Look up input-router (optional)
    match services::lookup(b"input") {
        Ok(pid) => {
            unsafe { INPUT_ROUTER_PID = pid; }
            print::str(b"[COMPOSITOR] Input router connected\n");
        }
        Err(_) => {
            print::str(b"[COMPOSITOR] No input router (focus notifications disabled)\n");
        }
    }

    // Register as "display" — clients (console-server) can now connect.
    // The splash stays visible until a client creates a covering surface.
    services::register(b"display").unwrap_or_else(|_| {
        print::str(b"[COMPOSITOR] FAIL: register service\n");
        process::exit(1);
    });
    print::str(b"[COMPOSITOR] Registered as 'display', entering service loop\n");

    loop {
        let msg = match ipc::receive() {
            Ok(m) => m,
            Err(_) => { process::yield_now(); continue; }
        };

        let caller = ProcessId::new(msg.from);
        let mut reply = [0u8; 16];

        match msg.data[0] {
            CMD_SURFACE_CREATE => {
                match alloc_surface(msg.from) {
                    Some((_idx, id)) => {
                        reply[0] = RSP_OK;
                        reply[1..5].copy_from_slice(&id.to_le_bytes());
                        ipc::reply(caller, &reply[..5]).ok();
                    }
                    None => {
                        ipc::reply(caller, &[RSP_OUT_OF_SURFACES]).ok();
                    }
                }
            }

            CMD_SURFACE_DESTROY => {
                let id = u32::from_le_bytes([msg.data[1], msg.data[2], msg.data[3], msg.data[4]]);
                match find_surface(id) {
                    Some(idx) => {
                        unsafe {
                            SURFACES[idx].state = SurfaceState::Free;
                            if FOCUSED_SURFACE == id {
                                FOCUSED_SURFACE = 0;
                                notify_focus(0, 0);
                            }
                        }
                        ipc::reply(caller, &[RSP_OK]).ok();
                    }
                    None => { ipc::reply(caller, &[RSP_INVALID_SURFACE]).ok(); }
                }
            }

            CMD_SURFACE_SET_BUFFER => {
                let id = u32::from_le_bytes([msg.data[1], msg.data[2], msg.data[3], msg.data[4]]);
                match find_surface(id) {
                    Some(idx) => {
                        let shm_handle = u32::from_le_bytes([msg.data[5], msg.data[6], msg.data[7], msg.data[8]]);
                        let width = u16::from_le_bytes([msg.data[9], msg.data[10]]);
                        let height = u16::from_le_bytes([msg.data[11], msg.data[12]]);
                        let stride = u16::from_le_bytes([msg.data[13], msg.data[14]]);
                        let format = msg.data[15];

                        // Get physical address of the granted SHM capability
                        let mut cap_info = capabilities::CapabilityInfo {
                            base_addr: 0, size: 0, permissions: 0, owner: 0, capability_id: 0,
                        };
                        let cap_ok = capabilities::identify(shm_handle as u64, &mut cap_info).is_ok();
                        let phys = cap_info.base_addr;

                        let pages = ((stride as u64 * height as u64) + 4095) / 4096;
                        let vaddr = unsafe { NEXT_SHM_VADDR };
                        unsafe { NEXT_SHM_VADDR += pages * 4096; }

                        let mut mapped = cap_ok;
                        if mapped {
                            for p in 0..pages {
                                if memory::map_page(
                                    vaddr + p * 4096,
                                    phys / 4096 + p,
                                    0x8000000000000007,
                                    shm_handle as u64,
                                ).is_err() {
                                    mapped = false;
                                    break;
                                }
                            }
                        }

                        if mapped {
                            unsafe {
                                SURFACES[idx].shm_handle = shm_handle;
                                SURFACES[idx].shm_vaddr = vaddr;
                                SURFACES[idx].buf_width = width;
                                SURFACES[idx].buf_height = height;
                                SURFACES[idx].buf_stride = stride;
                                SURFACES[idx].pixel_format = format;
                                if SURFACES[idx].state == SurfaceState::Created {
                                    SURFACES[idx].state = SurfaceState::Configured;
                                }
                            }
                            ipc::reply(caller, &[RSP_OK]).ok();
                        } else {
                            ipc::reply(caller, &[RSP_INVALID_SURFACE]).ok();
                        }
                    }
                    None => { ipc::reply(caller, &[RSP_INVALID_SURFACE]).ok(); }
                }
            }

            CMD_SURFACE_SET_TRANSFORM => {
                let id = u32::from_le_bytes([msg.data[1], msg.data[2], msg.data[3], msg.data[4]]);
                match find_surface(id) {
                    Some(idx) => {
                        unsafe {
                            SURFACES[idx].x = i32::from_le_bytes([msg.data[5], msg.data[6], msg.data[7], msg.data[8]]);
                            SURFACES[idx].y = i32::from_le_bytes([msg.data[9], msg.data[10], msg.data[11], msg.data[12]]);
                            SURFACES[idx].z_order = i32::from_le_bytes([msg.data[21], msg.data[22], msg.data[23], msg.data[24]]);
                        }
                        ipc::reply(caller, &[RSP_OK]).ok();
                    }
                    None => { ipc::reply(caller, &[RSP_INVALID_SURFACE]).ok(); }
                }
            }

            CMD_SURFACE_SET_OPACITY => {
                let id = u32::from_le_bytes([msg.data[1], msg.data[2], msg.data[3], msg.data[4]]);
                match find_surface(id) {
                    Some(idx) => {
                        unsafe { SURFACES[idx].opacity = msg.data[5]; }
                        ipc::reply(caller, &[RSP_OK]).ok();
                    }
                    None => { ipc::reply(caller, &[RSP_INVALID_SURFACE]).ok(); }
                }
            }

            CMD_SURFACE_DAMAGE => {
                let id = u32::from_le_bytes([msg.data[1], msg.data[2], msg.data[3], msg.data[4]]);
                match find_surface(id) {
                    Some(idx) => {
                        unsafe {
                            SURFACES[idx].damage_x = u16::from_le_bytes([msg.data[5], msg.data[6]]);
                            SURFACES[idx].damage_y = u16::from_le_bytes([msg.data[7], msg.data[8]]);
                            SURFACES[idx].damage_w = u16::from_le_bytes([msg.data[9], msg.data[10]]);
                            SURFACES[idx].damage_h = u16::from_le_bytes([msg.data[11], msg.data[12]]);
                        }
                        ipc::reply(caller, &[RSP_OK]).ok();
                    }
                    None => { ipc::reply(caller, &[RSP_INVALID_SURFACE]).ok(); }
                }
            }

            CMD_SURFACE_COMMIT => {
                let id = u32::from_le_bytes([msg.data[1], msg.data[2], msg.data[3], msg.data[4]]);
                match find_surface(id) {
                    Some(idx) => {
                        unsafe {
                            SURFACES[idx].committed = true;
                            if SURFACES[idx].state == SurfaceState::Configured {
                                SURFACES[idx].state = SurfaceState::Active;
                            }
                        }
                        ipc::reply(caller, &[RSP_OK]).ok();

                        // Trigger composition
                        compose_all(&target);

                        // First committed surface gets focus
                        unsafe {
                            if FOCUSED_SURFACE == 0 {
                                FOCUSED_SURFACE = id;
                                notify_focus(id, SURFACES[idx].owner_pid);
                            }
                        }
                    }
                    None => { ipc::reply(caller, &[RSP_INVALID_SURFACE]).ok(); }
                }
            }

            CMD_SURFACE_SET_INPUT_REGION => {
                let id = u32::from_le_bytes([msg.data[1], msg.data[2], msg.data[3], msg.data[4]]);
                match find_surface(id) {
                    Some(idx) => {
                        unsafe {
                            SURFACES[idx].input_x = u16::from_le_bytes([msg.data[5], msg.data[6]]);
                            SURFACES[idx].input_y = u16::from_le_bytes([msg.data[7], msg.data[8]]);
                            SURFACES[idx].input_w = u16::from_le_bytes([msg.data[9], msg.data[10]]);
                            SURFACES[idx].input_h = u16::from_le_bytes([msg.data[11], msg.data[12]]);
                        }
                        ipc::reply(caller, &[RSP_OK]).ok();
                    }
                    None => { ipc::reply(caller, &[RSP_INVALID_SURFACE]).ok(); }
                }
            }

            CMD_GET_DISPLAY_INFO => {
                reply[0] = RSP_OK;
                reply[1..5].copy_from_slice(&target.width.to_le_bytes());
                reply[5..9].copy_from_slice(&target.height.to_le_bytes());
                reply[9..13].copy_from_slice(&target.stride.to_le_bytes());
                reply[13..15].copy_from_slice(&60u16.to_le_bytes()); // refresh_hz
                reply[15] = if target.is_bgr { 1 } else { 0 };
                ipc::reply(caller, &reply).ok();
            }

            CMD_HIT_TEST => {
                let hx = u32::from_le_bytes([msg.data[1], msg.data[2], msg.data[3], msg.data[4]]);
                let hy = u32::from_le_bytes([msg.data[5], msg.data[6], msg.data[7], msg.data[8]]);

                // Walk surfaces back-to-front (highest z_order first)
                let mut hit_sid: u32 = 0;
                let mut hit_pid: u64 = 0;
                unsafe {
                    for i in 0..MAX_SURFACES {
                        if SURFACES[i].state == SurfaceState::Active {
                            let sx = SURFACES[i].x;
                            let sy = SURFACES[i].y;
                            let sw = SURFACES[i].buf_width as i32;
                            let sh = SURFACES[i].buf_height as i32;
                            if (hx as i32) >= sx && (hx as i32) < sx + sw
                                && (hy as i32) >= sy && (hy as i32) < sy + sh
                            {
                                if hit_sid == 0 || SURFACES[i].z_order > {
                                    let prev = find_surface(hit_sid);
                                    match prev {
                                        Some(p) => SURFACES[p].z_order,
                                        None => i32::MIN,
                                    }
                                } {
                                    hit_sid = SURFACES[i].id;
                                    hit_pid = SURFACES[i].owner_pid;
                                }
                            }
                        }
                    }
                }

                reply[0] = RSP_OK;
                reply[1..5].copy_from_slice(&hit_sid.to_le_bytes());
                reply[5..13].copy_from_slice(&hit_pid.to_le_bytes());
                ipc::reply(caller, &reply[..13]).ok();
            }

            _ => {
                ipc::reply(caller, &[RSP_UNKNOWN]).ok();
            }
        }
    }
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    print::str(b"[COMPOSITOR] PANIC!\n");
    loop { core::hint::spin_loop(); }
}

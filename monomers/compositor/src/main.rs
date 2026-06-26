//! Software Compositor — scene-graph framebuffer composition
//!
//! Registers as "display" service. Maintains a surface table, accepts
//! display protocol commands, and composes surfaces to the GOP
//! framebuffer using CPU-only alpha blending.
//!
//! Protocol: interfaces::display_protocol
//! Verified algorithms: catalyst-verified::compositor

#![no_std]
#![no_main]

use libsynthos::{process, ipc, services, print, memory, capabilities};
use libsynthos::types::ProcessId;
use libsynthos::framebuffer::Framebuffer;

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
    let s = src as u16;
    let d = dst as u16;
    let inv_a = 255 - src_alpha as u16;
    let result = s + ((d * inv_a + 128) >> 8);
    if result > 255 { 255 } else { result as u8 }
}

fn compose_surface(surface: &Surface, fb: &Framebuffer) {
    if surface.shm_vaddr == 0 || surface.buf_width == 0 || surface.buf_height == 0 {
        return;
    }

    let fb_w = fb.width();
    let fb_h = fb.height();
    let fb_stride = fb.info.stride;
    let fb_base = FB_VADDR as *mut u8;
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

    let is_bgr = fb.info.pixel_format == libsynthos::framebuffer::PIXEL_FORMAT_BGR;
    let opaque = surface.opacity == 255 && surface.pixel_format == 0x00; // XRGB8888

    for row in 0..copy_h {
        let src_y = sy_start + row;
        let dst_y = dy_start + row;
        let src_row_off = (src_y as usize) * (surface.buf_stride as usize);
        let dst_row_off = (dst_y as usize) * (fb_stride as usize);

        for col in 0..copy_w {
            let src_x = sx_start + col;
            let dst_x = dx_start + col;
            let src_off = src_row_off + (src_x as usize) * 4;
            let dst_off = dst_row_off + (dst_x as usize) * 4;

            unsafe {
                let sb = core::ptr::read_volatile(src_base.add(src_off));
                let sg = core::ptr::read_volatile(src_base.add(src_off + 1));
                let sr = core::ptr::read_volatile(src_base.add(src_off + 2));

                if opaque {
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
                    let sa = core::ptr::read_volatile(src_base.add(src_off + 3));
                    let alpha = ((sa as u16 * surface.opacity as u16 + 128) >> 8) as u8;
                    let db = core::ptr::read_volatile(fb_base.add(dst_off));
                    let dg = core::ptr::read_volatile(fb_base.add(dst_off + 1));
                    let dr = core::ptr::read_volatile(fb_base.add(dst_off + 2));
                    let ob = alpha_blend_channel(sb, db, alpha);
                    let og = alpha_blend_channel(sg, dg, alpha);
                    let or = alpha_blend_channel(sr, dr, alpha);
                    core::ptr::write_volatile(fb_base.add(dst_off), ob);
                    core::ptr::write_volatile(fb_base.add(dst_off + 1), og);
                    core::ptr::write_volatile(fb_base.add(dst_off + 2), or);
                }
            }
        }
    }
}

fn compose_all(fb: &Framebuffer) {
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
        compose_surface(surface, fb);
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

#[no_mangle]
pub extern "C" fn _start() -> ! {
    print::str(b"[COMPOSITOR] Starting software compositor\n");

    let fb = match Framebuffer::open(FB_VADDR) {
        Ok(f) => {
            print::str(b"[COMPOSITOR] Framebuffer: ");
            print::u64(f.width() as u64);
            print::str(b"x");
            print::u64(f.height() as u64);
            print::str(b"\n");
            f
        }
        Err(_) => {
            print::str(b"[COMPOSITOR] FATAL: framebuffer unavailable\n");
            process::exit(1);
        }
    };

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
                        compose_all(&fb);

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
                reply[1..5].copy_from_slice(&fb.width().to_le_bytes());
                reply[5..9].copy_from_slice(&fb.height().to_le_bytes());
                reply[9..13].copy_from_slice(&fb.info.stride.to_le_bytes());
                reply[13..15].copy_from_slice(&60u16.to_le_bytes()); // refresh_hz
                reply[15] = fb.info.pixel_format;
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

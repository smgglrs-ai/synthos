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

use libsynthos::framebuffer::Framebuffer;
use libsynthos::types::ProcessId;
use libsynthos::untyped::UntypedRegion;
use libsynthos::{capabilities, ipc, memory, print, process, services};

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
const CMD_LIST_SURFACES: u8 = 0x1C;
const CMD_RECOMPOSE: u8 = 0x1E;

const RSP_OK: u8 = 0x00;
const RSP_INVALID_SURFACE: u8 = 0x01;
const RSP_OUT_OF_SURFACES: u8 = 0x03;
const RSP_UNKNOWN: u8 = 0xFF;

// Input-router focus notification
const CMD_INPUT_SET_FOCUS: u8 = 0x22;

const INITIAL_SURFACES: usize = 16;
const SURFACE_PAGE_SLOTS: usize = 4096 / core::mem::size_of::<Surface>(); // ~25 per page
const FB_VADDR: u64 = 0x6F00_0000_0000;
const SHM_MAP_BASE: u64 = 0x6F00_0100_0000;

struct ComposeTarget {
    region: UntypedRegion,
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
    display_w: u32,
    display_h: u32,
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
            id: 0,
            owner_pid: 0,
            shm_handle: 0,
            shm_vaddr: 0,
            buf_width: 0,
            buf_height: 0,
            buf_stride: 0,
            pixel_format: 0,
            x: 0,
            y: 0,
            display_w: 0,
            display_h: 0,
            z_order: 0,
            opacity: 255,
            committed: false,
            damage_x: 0,
            damage_y: 0,
            damage_w: 0,
            damage_h: 0,
            input_x: 0,
            input_y: 0,
            input_w: 0,
            input_h: 0,
        }
    }
}

const SURFACE_TABLE_VADDR: u64 = 0x210_0000;
const Z_SORT_VADDR: u64 = 0x220_0000;

static mut SURFACE_PTR: *mut Surface = core::ptr::null_mut();
static mut SURFACE_CAP: usize = 0;
static mut NEXT_ID: u32 = 1;
static mut NEXT_SHM_VADDR: u64 = SHM_MAP_BASE;
static mut FOCUSED_SURFACE: u32 = 0;
static mut INPUT_ROUTER_PID: u64 = 0;

static mut Z_SORT_PTR: *mut (i32, usize) = core::ptr::null_mut();
static mut Z_SORT_CAP: usize = 0;

fn surface_count() -> usize {
    unsafe { SURFACE_CAP }
}

fn surface_ref(i: usize) -> &'static Surface {
    unsafe { &*SURFACE_PTR.add(i) }
}

fn surface_mut(i: usize) -> &'static mut Surface {
    unsafe { &mut *SURFACE_PTR.add(i) }
}

fn grow_surface_table() -> bool {
    unsafe {
        let old_cap = SURFACE_CAP;
        let new_pages: u64 = 1;
        let vaddr = SURFACE_TABLE_VADDR + (old_cap * core::mem::size_of::<Surface>()) as u64;
        let page_aligned = vaddr & !0xFFF;
        // Only allocate if we haven't already mapped this page
        let need_alloc = old_cap == 0 || (vaddr & 0xFFF) == 0;
        if need_alloc {
            match memory::shm_create(page_aligned, new_pages) {
                Ok(_) => {}
                Err(_) => {
                    print::str(b"[COMPOSITOR] grow_surface_table: shm_create failed\n");
                    return false;
                }
            }
        }
        if old_cap == 0 {
            SURFACE_PTR = SURFACE_TABLE_VADDR as *mut Surface;
        }
        let slot_size = core::mem::size_of::<Surface>();
        let new_slots = (4096 - (vaddr as usize & 0xFFF)) / slot_size;
        let new_slots = new_slots.max(1);
        for i in old_cap..old_cap + new_slots {
            core::ptr::write_volatile(SURFACE_PTR.add(i), Surface::free());
        }
        SURFACE_CAP = old_cap + new_slots;
        print::str(b"[COMPOSITOR] Surface table: ");
        print::u64(SURFACE_CAP as u64);
        print::str(b" slots\n");
        true
    }
}

fn grow_z_sort_buffer() {
    unsafe {
        let entry_size = core::mem::size_of::<(i32, usize)>();
        let old_cap = Z_SORT_CAP;
        let vaddr = Z_SORT_VADDR + (old_cap * entry_size) as u64;
        let page_aligned = vaddr & !0xFFF;
        let need_alloc = old_cap == 0 || (vaddr & 0xFFF) == 0;
        if need_alloc {
            if memory::shm_create(page_aligned, 1).is_err() {
                print::str(b"[COMPOSITOR] grow_z_sort_buffer: shm_create failed\n");
                return;
            }
        }
        if old_cap == 0 {
            Z_SORT_PTR = Z_SORT_VADDR as *mut (i32, usize);
        }
        let new_slots = (4096 - (vaddr as usize & 0xFFF)) / entry_size;
        let new_slots = new_slots.max(1);
        Z_SORT_CAP = old_cap + new_slots;
    }
}

fn ensure_z_sort_capacity(needed: usize) {
    while unsafe { Z_SORT_CAP } < needed {
        grow_z_sort_buffer();
    }
}

fn init_surface_table() {
    grow_surface_table();
    grow_z_sort_buffer();
}

fn find_surface(id: u32) -> Option<usize> {
    let cap = surface_count();
    for i in 0..cap {
        let s = surface_ref(i);
        if s.state != SurfaceState::Free && s.id == id {
            return Some(i);
        }
    }
    None
}

fn alloc_surface(owner_pid: u64) -> Option<(usize, u32)> {
    unsafe {
        // Try to find a free slot
        for i in 0..SURFACE_CAP {
            if (*SURFACE_PTR.add(i)).state == SurfaceState::Free {
                let id = NEXT_ID;
                NEXT_ID += 1;
                let s = &mut *SURFACE_PTR.add(i);
                *s = Surface::free();
                s.state = SurfaceState::Created;
                s.id = id;
                s.owner_pid = owner_pid;
                return Some((i, id));
            }
        }
        // Table full — grow and retry
        if grow_surface_table() {
            let i = SURFACE_CAP - 1; // at least one new slot
                                     // Find the first new free slot
            for j in 0..SURFACE_CAP {
                if (*SURFACE_PTR.add(j)).state == SurfaceState::Free {
                    let id = NEXT_ID;
                    NEXT_ID += 1;
                    let s = &mut *SURFACE_PTR.add(j);
                    *s = Surface::free();
                    s.state = SurfaceState::Created;
                    s.id = id;
                    s.owner_pid = owner_pid;
                    return Some((j, id));
                }
            }
        }
    }
    None
}

fn notify_focus(surface_id: u32, owner_pid: u64) {
    let router = unsafe { INPUT_ROUTER_PID };
    if router == 0 {
        return;
    }
    let sid = surface_id.to_le_bytes();
    let pid_bytes = owner_pid.to_le_bytes();
    let msg = [
        CMD_INPUT_SET_FOCUS,
        sid[0],
        sid[1],
        sid[2],
        sid[3],
        pid_bytes[0],
        pid_bytes[1],
        pid_bytes[2],
        pid_bytes[3],
        pid_bytes[4],
        pid_bytes[5],
        pid_bytes[6],
        pid_bytes[7],
    ];
    ipc::send(ProcessId::new(router), &msg).ok();
}

fn alpha_blend_channel(src: u8, dst: u8, src_alpha: u8) -> u8 {
    if src_alpha == 255 {
        return src;
    }
    if src_alpha == 0 {
        return dst;
    }
    let s = src as u16;
    let d = dst as u16;
    let inv_a = 255 - src_alpha as u16;
    let result = s + ((d * inv_a + 128) >> 8);
    if result > 255 {
        255
    } else {
        result as u8
    }
}

/// Decode a pixel from any supported format into (r, g, b, a) as u8.
fn decode_pixel(region: &UntypedRegion, off: usize, fmt: u8) -> (u8, u8, u8, u8) {
    match fmt {
        0x02 => {
            // XBGR8888: [R, G, B, X]
            let r: u8 = region.read_val(off);
            let g: u8 = region.read_val(off + 1);
            let b: u8 = region.read_val(off + 2);
            (r, g, b, 255)
        }
        0x01 => {
            // ARGB8888: [B, G, R, A]
            let b: u8 = region.read_val(off);
            let g: u8 = region.read_val(off + 1);
            let r: u8 = region.read_val(off + 2);
            let a: u8 = region.read_val(off + 3);
            (r, g, b, a)
        }
        0x03 => {
            // R10G10B10A2: packed LE u32
            let packed: u32 = region.read_val(off);
            let r10 = (packed & 0x3FF) as u16;
            let g10 = ((packed >> 10) & 0x3FF) as u16;
            let b10 = ((packed >> 20) & 0x3FF) as u16;
            let a2 = ((packed >> 30) & 0x3) as u8;
            (
                (r10 >> 2) as u8,
                (g10 >> 2) as u8,
                (b10 >> 2) as u8,
                a2 * 85,
            )
        }
        0x04 => {
            // R16G16B16A16F: 4 × f16
            let rh: u16 = region.read_val(off);
            let gh: u16 = region.read_val(off + 2);
            let bh: u16 = region.read_val(off + 4);
            let ah: u16 = region.read_val(off + 6);
            (f16_to_u8(rh), f16_to_u8(gh), f16_to_u8(bh), f16_to_u8(ah))
        }
        _ => {
            // XRGB8888 (0x00) and fallback: [B, G, R, X]
            let b: u8 = region.read_val(off);
            let g: u8 = region.read_val(off + 1);
            let r: u8 = region.read_val(off + 2);
            (r, g, b, 255)
        }
    }
}

/// Convert IEEE 754 half-float to u8 [0,255], clamped to [0.0, 1.0].
fn f16_to_u8(bits: u16) -> u8 {
    let sign = (bits >> 15) & 1;
    let exp = (bits >> 10) & 0x1F;
    let frac = bits & 0x3FF;
    if sign != 0 {
        return 0;
    } // negative → 0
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
    if biased >= 1 {
        return 255;
    } // >= 2.0 → clamp
    if biased < -8 {
        return 0;
    } // very small
      // For exp giving [0.0, 1.0]: biased in [-15, 0]
      // mantissa = 1024 + frac (in 1.10 fixed point, range [1024, 2047])
    let mantissa = 1024u32 + frac as u32;
    // val = mantissa * 2^(biased-10) (since mantissa is 1.10 fixed)
    // u8 = val * 255
    let shift = 10 - biased; // shift is in [10, 25]
    let result = (mantissa * 255) >> shift as u32;
    if result > 255 {
        255
    } else {
        result as u8
    }
}

fn bytes_per_pixel(fmt: u8) -> usize {
    match fmt {
        0x04 => 8, // R16G16B16A16F
        _ => 4,    // all 32-bit formats
    }
}

fn compose_surface(surface: &Surface, target: &ComposeTarget) {
    if surface.shm_vaddr == 0 || surface.buf_width == 0 || surface.buf_height == 0 {
        return;
    }

    let fb_w = target.width;
    let fb_h = target.height;
    let fb_stride = target.stride;
    let src_size = surface.buf_stride as usize * surface.buf_height as usize;
    let src = unsafe { UntypedRegion::new(surface.shm_vaddr as usize, src_size) };

    // Clip surface to framebuffer bounds
    let sx_start = if surface.x < 0 {
        (-surface.x) as u32
    } else {
        0
    };
    let sy_start = if surface.y < 0 {
        (-surface.y) as u32
    } else {
        0
    };
    let dx_start = if surface.x < 0 {
        0u32
    } else {
        surface.x as u32
    };
    let dy_start = if surface.y < 0 {
        0u32
    } else {
        surface.y as u32
    };

    if dx_start >= fb_w || dy_start >= fb_h {
        return;
    }
    if sx_start >= surface.buf_width as u32 || sy_start >= surface.buf_height as u32 {
        return;
    }

    // Effective render size: display dimensions (from set_transform) if set,
    // otherwise the full buffer dimensions
    let render_w = if surface.display_w > 0 {
        surface.display_w
    } else {
        surface.buf_width as u32
    };
    let render_h = if surface.display_h > 0 {
        surface.display_h
    } else {
        surface.buf_height as u32
    };

    let copy_w = (surface.buf_width as u32 - sx_start)
        .min(render_w - sx_start)
        .min(fb_w - dx_start);
    let copy_h = (surface.buf_height as u32 - sy_start)
        .min(render_h - sy_start)
        .min(fb_h - dy_start);

    if copy_w == 0 || copy_h == 0 {
        return;
    }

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

            let (sr, sg, sb, sa) = decode_pixel(&src, src_off, fmt);
            let alpha = ((sa as u16 * surface.opacity as u16 + 128) >> 8) as u8;

            if alpha == 255 {
                if is_bgr {
                    target.region.write_val(dst_off, sb);
                    target.region.write_val(dst_off + 1, sg);
                    target.region.write_val(dst_off + 2, sr);
                } else {
                    target.region.write_val(dst_off, sr);
                    target.region.write_val(dst_off + 1, sg);
                    target.region.write_val(dst_off + 2, sb);
                }
            } else {
                let db: u8 = target.region.read_val(dst_off);
                let dg: u8 = target.region.read_val(dst_off + 1);
                let dr: u8 = target.region.read_val(dst_off + 2);
                if is_bgr {
                    target
                        .region
                        .write_val(dst_off, alpha_blend_channel(sb, db, alpha));
                    target
                        .region
                        .write_val(dst_off + 1, alpha_blend_channel(sg, dg, alpha));
                    target
                        .region
                        .write_val(dst_off + 2, alpha_blend_channel(sr, dr, alpha));
                } else {
                    target
                        .region
                        .write_val(dst_off, alpha_blend_channel(sr, dr, alpha));
                    target
                        .region
                        .write_val(dst_off + 1, alpha_blend_channel(sg, dg, alpha));
                    target
                        .region
                        .write_val(dst_off + 2, alpha_blend_channel(sb, db, alpha));
                }
            }
        }
    }
}

fn compose_all(target: &ComposeTarget) {
    // Build z-order sorted list (page-backed, grows with surface table)
    let mut z_count = 0usize;

    unsafe {
        ensure_z_sort_capacity(SURFACE_CAP);

        for i in 0..SURFACE_CAP {
            if (*SURFACE_PTR.add(i)).state == SurfaceState::Active
                && (*SURFACE_PTR.add(i)).shm_vaddr != 0
            {
                let z = (*SURFACE_PTR.add(i)).z_order;
                let mut pos = z_count;
                while pos > 0 && (*Z_SORT_PTR.add(pos - 1)).0 > z {
                    core::ptr::write_volatile(Z_SORT_PTR.add(pos), *Z_SORT_PTR.add(pos - 1));
                    pos -= 1;
                }
                core::ptr::write_volatile(Z_SORT_PTR.add(pos), (z, i));
                z_count += 1;
            }
        }
    }

    // Compose back-to-front
    for i in 0..z_count {
        let (_, idx) = unsafe { *Z_SORT_PTR.add(i) };
        let surface = unsafe { &(*SURFACE_PTR.add(idx)) };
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
        for i in 0..SURFACE_CAP {
            if (*SURFACE_PTR.add(i)).committed
                && (*SURFACE_PTR.add(i)).state == SurfaceState::Active
            {
                let owner = ProcessId::new((*SURFACE_PTR.add(i)).owner_pid);
                let sid = (*SURFACE_PTR.add(i)).id.to_le_bytes();
                let done = [CMD_FRAME_DONE, sid[0], sid[1], sid[2], sid[3]];
                ipc::send(owner, &done).ok();
                (*SURFACE_PTR.add(i)).committed = false;
                (*SURFACE_PTR.add(i)).damage_w = 0;
                (*SURFACE_PTR.add(i)).damage_h = 0;
            }
        }
    }
}

fn draw_boot_splash(target: &ComposeTarget) {
    let fb_w = target.width as usize;
    let fb_h = target.height as usize;
    let stride_px = target.stride as usize / 4;

    let bg: u32 = 0xFF0D1117;
    for y in 0..fb_h {
        for x in 0..fb_w {
            target.region.write_val((y * stride_px + x) * 4, bg);
        }
    }

    let lw = boot_logo::LOGO_WIDTH as usize;
    let lh = boot_logo::LOGO_HEIGHT as usize;
    let logo = boot_logo::LOGO_DATA;
    if logo.len() >= lw * lh * 4 {
        let ox = if fb_w > lw { (fb_w - lw) / 2 } else { 0 };
        let oy = if fb_h > lh { (fb_h - lh) / 2 } else { 0 };

        for row in 0..lh {
            if oy + row >= fb_h {
                break;
            }
            for col in 0..lw {
                if ox + col >= fb_w {
                    break;
                }
                let src_off = (row * lw + col) * 4;
                let sa = logo[src_off + 3];
                if sa == 0 {
                    continue;
                }

                let dst_byte = ((oy + row) * stride_px + (ox + col)) * 4;
                if sa == 255 {
                    let pixel = u32::from_le_bytes([
                        logo[src_off],
                        logo[src_off + 1],
                        logo[src_off + 2],
                        0xFF,
                    ]);
                    target.region.write_val(dst_byte, pixel);
                } else {
                    let dst: u32 = target.region.read_val(dst_byte);
                    let db = dst as u8;
                    let dg = (dst >> 8) as u8;
                    let dr = (dst >> 16) as u8;
                    let a = sa as u16;
                    let inv = 255 - a;
                    let ob = ((logo[src_off] as u16 * a + db as u16 * inv + 128) >> 8) as u8;
                    let og = ((logo[src_off + 1] as u16 * a + dg as u16 * inv + 128) >> 8) as u8;
                    let or_ = ((logo[src_off + 2] as u16 * a + dr as u16 * inv + 128) >> 8) as u8;
                    let pixel =
                        (ob as u32) | ((og as u32) << 8) | ((or_ as u32) << 16) | 0xFF000000;
                    target.region.write_val(dst_byte, pixel);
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
    init_surface_table();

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
                    reply.data[2],
                    reply.data[3],
                    reply.data[4],
                    reply.data[5],
                    reply.data[6],
                    reply.data[7],
                    reply.data[8],
                    reply.data[9],
                ]);
                let gpu_w = u32::from_le_bytes([
                    reply.data[10],
                    reply.data[11],
                    reply.data[12],
                    reply.data[13],
                ]);
                let gpu_h = u32::from_le_bytes([
                    reply.data[14],
                    reply.data[15],
                    reply.data[16],
                    reply.data[17],
                ]);
                let gpu_rid = u32::from_le_bytes([
                    reply.data[22],
                    reply.data[23],
                    reply.data[24],
                    reply.data[25],
                ]);
                let gpu_pages = u32::from_le_bytes([
                    reply.data[26],
                    reply.data[27],
                    reply.data[28],
                    reply.data[29],
                ]);

                let mut mapped = true;
                for p in 0..gpu_pages as u64 {
                    if memory::map_page(
                        GPU_FB_VADDR + p * 4096,
                        paddr / 4096 + p,
                        0x8000000000000007,
                        cap_idx,
                    )
                    .is_err()
                    {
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
            let fb_size = GPU_WIDTH as usize * GPU_HEIGHT as usize * 4;
            ComposeTarget {
                region: UntypedRegion::new(GPU_FB_VADDR as usize, fb_size),
                width: GPU_WIDTH,
                height: GPU_HEIGHT,
                stride: GPU_WIDTH * 4,
                is_bgr: true,
            }
        } else if let Some(ref f) = fb {
            let fb_size = f.info.stride as usize * f.height() as usize;
            ComposeTarget {
                region: UntypedRegion::new(FB_VADDR as usize, fb_size),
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
            unsafe {
                INPUT_ROUTER_PID = pid;
            }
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
            Err(_) => {
                process::yield_now();
                continue;
            }
        };

        let caller = ProcessId::new(msg.from);
        let mut reply = [0u8; 16];

        match msg.data[0] {
            CMD_SURFACE_CREATE => match alloc_surface(msg.from) {
                Some((_idx, id)) => {
                    reply[0] = RSP_OK;
                    reply[1..5].copy_from_slice(&id.to_le_bytes());
                    ipc::reply(caller, &reply[..5]).ok();
                }
                None => {
                    ipc::reply(caller, &[RSP_OUT_OF_SURFACES]).ok();
                }
            },

            CMD_SURFACE_DESTROY => {
                let id = u32::from_le_bytes([msg.data[1], msg.data[2], msg.data[3], msg.data[4]]);
                match find_surface(id) {
                    Some(idx) => {
                        unsafe {
                            (*SURFACE_PTR.add(idx)).state = SurfaceState::Free;
                            if FOCUSED_SURFACE == id {
                                FOCUSED_SURFACE = 0;
                                notify_focus(0, 0);
                            }
                        }
                        ipc::reply(caller, &[RSP_OK]).ok();
                    }
                    None => {
                        ipc::reply(caller, &[RSP_INVALID_SURFACE]).ok();
                    }
                }
            }

            CMD_SURFACE_SET_BUFFER => {
                let id = u32::from_le_bytes([msg.data[1], msg.data[2], msg.data[3], msg.data[4]]);
                match find_surface(id) {
                    Some(idx) => {
                        let shm_handle = u32::from_le_bytes([
                            msg.data[5],
                            msg.data[6],
                            msg.data[7],
                            msg.data[8],
                        ]);
                        let width = u16::from_le_bytes([msg.data[9], msg.data[10]]);
                        let height = u16::from_le_bytes([msg.data[11], msg.data[12]]);
                        let stride = u16::from_le_bytes([msg.data[13], msg.data[14]]);
                        let format = msg.data[15];

                        // Get physical address of the granted SHM capability
                        let mut cap_info = capabilities::CapabilityInfo {
                            base_addr: 0,
                            size: 0,
                            permissions: 0,
                            owner: 0,
                            capability_id: 0,
                        };
                        let cap_ok =
                            capabilities::identify(shm_handle as u64, &mut cap_info).is_ok();
                        let phys = cap_info.base_addr;

                        let pages = ((stride as u64 * height as u64) + 4095) / 4096;
                        let vaddr = unsafe { NEXT_SHM_VADDR };
                        unsafe {
                            NEXT_SHM_VADDR += pages * 4096;
                        }

                        let mut mapped = cap_ok;
                        if mapped {
                            for p in 0..pages {
                                if memory::map_page(
                                    vaddr + p * 4096,
                                    phys / 4096 + p,
                                    0x8000000000000007,
                                    shm_handle as u64,
                                )
                                .is_err()
                                {
                                    mapped = false;
                                    break;
                                }
                            }
                        }

                        if mapped {
                            unsafe {
                                (*SURFACE_PTR.add(idx)).shm_handle = shm_handle;
                                (*SURFACE_PTR.add(idx)).shm_vaddr = vaddr;
                                (*SURFACE_PTR.add(idx)).buf_width = width;
                                (*SURFACE_PTR.add(idx)).buf_height = height;
                                (*SURFACE_PTR.add(idx)).buf_stride = stride;
                                (*SURFACE_PTR.add(idx)).pixel_format = format;
                                if (*SURFACE_PTR.add(idx)).state == SurfaceState::Created {
                                    (*SURFACE_PTR.add(idx)).state = SurfaceState::Configured;
                                }
                            }
                            ipc::reply(caller, &[RSP_OK]).ok();
                        } else {
                            ipc::reply(caller, &[RSP_INVALID_SURFACE]).ok();
                        }
                    }
                    None => {
                        ipc::reply(caller, &[RSP_INVALID_SURFACE]).ok();
                    }
                }
            }

            CMD_SURFACE_SET_TRANSFORM => {
                let id = u32::from_le_bytes([msg.data[1], msg.data[2], msg.data[3], msg.data[4]]);
                match find_surface(id) {
                    Some(idx) => {
                        unsafe {
                            (*SURFACE_PTR.add(idx)).x = i32::from_le_bytes([
                                msg.data[5],
                                msg.data[6],
                                msg.data[7],
                                msg.data[8],
                            ]);
                            (*SURFACE_PTR.add(idx)).y = i32::from_le_bytes([
                                msg.data[9],
                                msg.data[10],
                                msg.data[11],
                                msg.data[12],
                            ]);
                            (*SURFACE_PTR.add(idx)).display_w = u32::from_le_bytes([
                                msg.data[13],
                                msg.data[14],
                                msg.data[15],
                                msg.data[16],
                            ]);
                            (*SURFACE_PTR.add(idx)).display_h = u32::from_le_bytes([
                                msg.data[17],
                                msg.data[18],
                                msg.data[19],
                                msg.data[20],
                            ]);
                            (*SURFACE_PTR.add(idx)).z_order = i32::from_le_bytes([
                                msg.data[21],
                                msg.data[22],
                                msg.data[23],
                                msg.data[24],
                            ]);
                        }
                        ipc::reply(caller, &[RSP_OK]).ok();
                    }
                    None => {
                        ipc::reply(caller, &[RSP_INVALID_SURFACE]).ok();
                    }
                }
            }

            CMD_SURFACE_SET_OPACITY => {
                let id = u32::from_le_bytes([msg.data[1], msg.data[2], msg.data[3], msg.data[4]]);
                match find_surface(id) {
                    Some(idx) => {
                        unsafe {
                            (*SURFACE_PTR.add(idx)).opacity = msg.data[5];
                        }
                        ipc::reply(caller, &[RSP_OK]).ok();
                    }
                    None => {
                        ipc::reply(caller, &[RSP_INVALID_SURFACE]).ok();
                    }
                }
            }

            CMD_SURFACE_DAMAGE => {
                let id = u32::from_le_bytes([msg.data[1], msg.data[2], msg.data[3], msg.data[4]]);
                match find_surface(id) {
                    Some(idx) => {
                        unsafe {
                            (*SURFACE_PTR.add(idx)).damage_x =
                                u16::from_le_bytes([msg.data[5], msg.data[6]]);
                            (*SURFACE_PTR.add(idx)).damage_y =
                                u16::from_le_bytes([msg.data[7], msg.data[8]]);
                            (*SURFACE_PTR.add(idx)).damage_w =
                                u16::from_le_bytes([msg.data[9], msg.data[10]]);
                            (*SURFACE_PTR.add(idx)).damage_h =
                                u16::from_le_bytes([msg.data[11], msg.data[12]]);
                        }
                        ipc::reply(caller, &[RSP_OK]).ok();
                    }
                    None => {
                        ipc::reply(caller, &[RSP_INVALID_SURFACE]).ok();
                    }
                }
            }

            CMD_SURFACE_COMMIT => {
                let id = u32::from_le_bytes([msg.data[1], msg.data[2], msg.data[3], msg.data[4]]);
                match find_surface(id) {
                    Some(idx) => {
                        unsafe {
                            (*SURFACE_PTR.add(idx)).committed = true;
                            if (*SURFACE_PTR.add(idx)).state == SurfaceState::Configured {
                                (*SURFACE_PTR.add(idx)).state = SurfaceState::Active;
                            }
                        }
                        ipc::reply(caller, &[RSP_OK]).ok();

                        // Trigger composition
                        compose_all(&target);

                        // First committed surface gets focus
                        unsafe {
                            if FOCUSED_SURFACE == 0 {
                                FOCUSED_SURFACE = id;
                                notify_focus(id, (*SURFACE_PTR.add(idx)).owner_pid);
                            }
                        }
                    }
                    None => {
                        ipc::reply(caller, &[RSP_INVALID_SURFACE]).ok();
                    }
                }
            }

            CMD_SURFACE_SET_INPUT_REGION => {
                let id = u32::from_le_bytes([msg.data[1], msg.data[2], msg.data[3], msg.data[4]]);
                match find_surface(id) {
                    Some(idx) => {
                        unsafe {
                            (*SURFACE_PTR.add(idx)).input_x =
                                u16::from_le_bytes([msg.data[5], msg.data[6]]);
                            (*SURFACE_PTR.add(idx)).input_y =
                                u16::from_le_bytes([msg.data[7], msg.data[8]]);
                            (*SURFACE_PTR.add(idx)).input_w =
                                u16::from_le_bytes([msg.data[9], msg.data[10]]);
                            (*SURFACE_PTR.add(idx)).input_h =
                                u16::from_le_bytes([msg.data[11], msg.data[12]]);
                        }
                        ipc::reply(caller, &[RSP_OK]).ok();
                    }
                    None => {
                        ipc::reply(caller, &[RSP_INVALID_SURFACE]).ok();
                    }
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
                    for i in 0..SURFACE_CAP {
                        if (*SURFACE_PTR.add(i)).state == SurfaceState::Active {
                            let sx = (*SURFACE_PTR.add(i)).x;
                            let sy = (*SURFACE_PTR.add(i)).y;
                            let dw = (*SURFACE_PTR.add(i)).display_w;
                            let dh = (*SURFACE_PTR.add(i)).display_h;
                            let sw = if dw > 0 {
                                dw as i32
                            } else {
                                (*SURFACE_PTR.add(i)).buf_width as i32
                            };
                            let sh = if dh > 0 {
                                dh as i32
                            } else {
                                (*SURFACE_PTR.add(i)).buf_height as i32
                            };
                            if (hx as i32) >= sx
                                && (hx as i32) < sx + sw
                                && (hy as i32) >= sy
                                && (hy as i32) < sy + sh
                            {
                                if hit_sid == 0
                                    || (*SURFACE_PTR.add(i)).z_order > {
                                        let prev = find_surface(hit_sid);
                                        match prev {
                                            Some(p) => (*SURFACE_PTR.add(p)).z_order,
                                            None => i32::MIN,
                                        }
                                    }
                                {
                                    hit_sid = (*SURFACE_PTR.add(i)).id;
                                    hit_pid = (*SURFACE_PTR.add(i)).owner_pid;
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

            CMD_RECOMPOSE => {
                ipc::reply(caller, &[RSP_OK]).ok();
                compose_all(&target);
            }

            CMD_LIST_SURFACES => {
                // [CMD, owner_pid:u64 LE] → [RSP_OK, count, sid1:u32, sid2:u32, ...]
                let owner = u64::from_le_bytes([
                    msg.data[1],
                    msg.data[2],
                    msg.data[3],
                    msg.data[4],
                    msg.data[5],
                    msg.data[6],
                    msg.data[7],
                    msg.data[8],
                ]);
                let mut reply_buf = [0u8; 62];
                reply_buf[0] = RSP_OK;
                let mut count: u8 = 0;
                let mut off = 2usize;
                unsafe {
                    for i in 0..SURFACE_CAP {
                        if (*SURFACE_PTR.add(i)).state != SurfaceState::Free
                            && (*SURFACE_PTR.add(i)).owner_pid == owner
                        {
                            if off + 4 > reply_buf.len() {
                                break;
                            }
                            let sid = (*SURFACE_PTR.add(i)).id;
                            reply_buf[off..off + 4].copy_from_slice(&sid.to_le_bytes());
                            off += 4;
                            count += 1;
                        }
                    }
                }
                reply_buf[1] = count;
                ipc::reply(caller, &reply_buf[..off]).ok();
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
    loop {
        core::hint::spin_loop();
    }
}

//! Shared memory server — manages CREATE/ATTACH/DETACH/DESTROY for shared regions
//!
//! Registers as "shm" service. Clients communicate via synchronous IPC (call/reply).
//! Each region is backed by contiguous physical frames with a MemoryCapability
//! that gets derived for attaching clients.

#![no_std]
#![no_main]

use libsynthos::{capabilities, ipc, memory, process, services, ProcessId};

const MAX_REGIONS: usize = 8;
const SHM_SERVER_VADDR_START: usize = 0xA0_0000;
const PAGE_SIZE: usize = 4096;

const CMD_CREATE: u8 = 1;
const CMD_ATTACH: u8 = 2;
const CMD_DETACH: u8 = 3;
const CMD_DESTROY: u8 = 4;

const STATUS_OK: u8 = 0;
const STATUS_ERR: u8 = 1;

struct ShmRegion {
    phys_base: u64,
    num_pages: u8,
    owner: u64,
    refcount: u8,
    cap_idx: u8,
    active: bool,
}

impl ShmRegion {
    const fn empty() -> Self {
        ShmRegion {
            phys_base: 0,
            num_pages: 0,
            owner: 0,
            refcount: 0,
            cap_idx: 0,
            active: false,
        }
    }
}

static mut REGIONS: [ShmRegion; MAX_REGIONS] = [const { ShmRegion::empty() }; MAX_REGIONS];
static mut NEXT_HANDLE: u32 = 1;
static mut NEXT_VADDR: usize = SHM_SERVER_VADDR_START;

fn handle_create(sender_pid: u64, num_pages: u8) -> [u8; 8] {
    if num_pages == 0 || num_pages > 16 {
        return reply_error();
    }

    // Find free region slot
    let slot_idx = unsafe { REGIONS.iter().position(|r| !r.active) };
    let slot_idx = match slot_idx {
        Some(i) => i,
        None => return reply_error(),
    };

    // Allocate contiguous frames + capability via SYS_SHM_CREATE
    let vaddr = unsafe { NEXT_VADDR };
    let (cap_idx, phys_base) = match memory::shm_create(vaddr as u64, num_pages as u64) {
        Ok(r) => r,
        Err(_) => return reply_error(),
    };

    unsafe {
        NEXT_VADDR += num_pages as usize * PAGE_SIZE;
    }

    let handle = unsafe {
        let h = NEXT_HANDLE;
        NEXT_HANDLE += 1;
        h
    };

    unsafe {
        REGIONS[slot_idx] = ShmRegion {
            phys_base,
            num_pages,
            owner: sender_pid,
            refcount: 0,
            cap_idx: cap_idx as u8,
            active: true,
        };
    }

    process::debug_print(b"[SHM-SRV] Created region\n").ok();

    let mut reply = [0u8; 8];
    reply[0] = STATUS_OK;
    let hb = handle.to_le_bytes();
    reply[4] = hb[0];
    reply[5] = hb[1];
    reply[6] = hb[2];
    reply[7] = hb[3];
    reply
}

fn handle_attach(sender_pid: u64, perms: u8, handle: u32) -> [u8; 8] {
    // Find region by handle (handle = NEXT_HANDLE at creation time, so handle-1 is offset from first)
    let region_idx = unsafe {
        REGIONS
            .iter()
            .position(|r| r.active && find_handle(r, handle))
    };

    // Since handles are monotonic and we store them implicitly, look up by handle value
    let slot = match find_region_by_handle(handle) {
        Some(idx) => idx,
        None => return reply_error(),
    };

    let (cap_idx_server, phys_base, num_pages) = unsafe {
        let r = &REGIONS[slot];
        (r.cap_idx as u64, r.phys_base, r.num_pages)
    };

    // Derive capability for the client
    // perms: 1=READ, 2=WRITE, 3=READ_WRITE
    let client_cap_idx = match capabilities::derive(cap_idx_server, perms as u64, sender_pid) {
        Ok(idx) => idx as u8,
        Err(_) => {
            process::debug_print(b"[SHM-SRV] FAIL: derive cap\n").ok();
            return reply_error();
        }
    };

    unsafe {
        REGIONS[slot].refcount += 1;
    }

    process::debug_print(b"[SHM-SRV] Attached client\n").ok();

    // Reply: [status, num_pages, cap_idx, 0, phys_page:u32]
    let phys_page = (phys_base / PAGE_SIZE as u64) as u32;
    let ppb = phys_page.to_le_bytes();

    let mut reply = [0u8; 8];
    reply[0] = STATUS_OK;
    reply[1] = num_pages;
    reply[2] = client_cap_idx;
    reply[4] = ppb[0];
    reply[5] = ppb[1];
    reply[6] = ppb[2];
    reply[7] = ppb[3];
    reply
}

fn handle_detach(handle: u32) -> [u8; 8] {
    let slot = match find_region_by_handle(handle) {
        Some(idx) => idx,
        None => return reply_error(),
    };

    unsafe {
        if REGIONS[slot].refcount > 0 {
            REGIONS[slot].refcount -= 1;
        }
    }

    process::debug_print(b"[SHM-SRV] Detached client\n").ok();

    let mut reply = [0u8; 8];
    reply[0] = STATUS_OK;
    reply
}

fn handle_destroy(sender_pid: u64, handle: u32) -> [u8; 8] {
    let slot = match find_region_by_handle(handle) {
        Some(idx) => idx,
        None => return reply_error(),
    };

    unsafe {
        let r = &REGIONS[slot];
        if r.owner != sender_pid {
            return reply_error();
        }
        if r.refcount != 0 {
            return reply_error();
        }

        // Unmap server's own pages
        // Note: we don't free the physical frames here since the kernel
        // tracks them via the frame allocator. Process exit will clean up.
        REGIONS[slot].active = false;
    }

    process::debug_print(b"[SHM-SRV] Destroyed region\n").ok();

    let mut reply = [0u8; 8];
    reply[0] = STATUS_OK;
    reply
}

fn find_region_by_handle(handle: u32) -> Option<usize> {
    // Handle 1 = first region created, handle 2 = second, etc.
    // We track implicitly: the nth active region gets handle n.
    // For simplicity, store handle in a field... but we don't have one.
    // Instead, use a simple mapping: handle maps to array index directly.
    // Handle 1 → slot 0, handle 2 → slot 1, etc.
    if handle == 0 {
        return None;
    }
    let idx = (handle - 1) as usize;
    if idx >= MAX_REGIONS {
        return None;
    }
    unsafe {
        if REGIONS[idx].active {
            Some(idx)
        } else {
            None
        }
    }
}

fn find_handle(_r: &ShmRegion, _handle: u32) -> bool {
    // Unused - we use index-based lookup
    false
}

fn reply_error() -> [u8; 8] {
    let mut reply = [0u8; 8];
    reply[0] = STATUS_ERR;
    reply
}

#[no_mangle]
pub extern "C" fn _start() -> ! {
    process::debug_print(b"[SHM-SRV] Starting shared memory server\n").ok();

    match services::register(b"shm") {
        Ok(()) => process::debug_print(b"[SHM-SRV] Registered as 'shm'\n").ok(),
        Err(_) => {
            process::debug_print(b"[SHM-SRV] FAIL: register\n").ok();
            process::exit(1);
        }
    };

    // Service loop: receive requests, dispatch, reply
    loop {
        let msg = match ipc::receive() {
            Ok(m) => m,
            Err(_) => continue,
        };

        let sender = ProcessId::new(msg.from);
        let cmd = msg.data[0];
        let handle = u32::from_le_bytes([msg.data[4], msg.data[5], msg.data[6], msg.data[7]]);

        let reply_data = match cmd {
            CMD_CREATE => handle_create(msg.from, msg.data[1]),
            CMD_ATTACH => handle_attach(msg.from, msg.data[1], handle),
            CMD_DETACH => handle_detach(handle),
            CMD_DESTROY => handle_destroy(msg.from, handle),
            _ => reply_error(),
        };

        ipc::send(sender, &reply_data).ok();
    }
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    process::debug_print(b"[SHM-SRV] PANIC!\n").ok();
    loop {
        core::hint::spin_loop();
    }
}

//! Shared memory client API
//!
//! Uses async IPC (send/receive) with the shm_server, matching the
//! proven echo_server/echo_client pattern.

use crate::types::SyscallError;
use crate::{ipc, memory, process, services, ProcessId};

const SHM_REGION_START: usize = 0x240_0000;
const PAGE_SIZE: usize = 4096;
const MAX_SHM_ATTACHMENTS: usize = 8;

const CMD_CREATE: u8 = 1;
const CMD_ATTACH: u8 = 2;
const CMD_DETACH: u8 = 3;
const CMD_DESTROY: u8 = 4;

pub const PERM_READ: u8 = 0x01;
pub const PERM_WRITE: u8 = 0x02;
pub const PERM_READ_WRITE: u8 = 0x03;

struct ShmAttachment {
    handle: u32,
    vaddr: usize,
    num_pages: usize,
    cap_idx: usize,
    active: bool,
}

impl ShmAttachment {
    const fn empty() -> Self {
        ShmAttachment {
            handle: 0,
            vaddr: 0,
            num_pages: 0,
            cap_idx: 0,
            active: false,
        }
    }
}

static mut ATTACHMENTS: [ShmAttachment; MAX_SHM_ATTACHMENTS] =
    [const { ShmAttachment::empty() }; MAX_SHM_ATTACHMENTS];
static mut NEXT_SHM_VADDR: usize = SHM_REGION_START;
static mut SHM_SERVER_PID: u64 = 0;

fn get_server_pid() -> Result<ProcessId, SyscallError> {
    unsafe {
        if SHM_SERVER_PID == 0 {
            SHM_SERVER_PID = services::lookup(b"shm")?;
        }
        Ok(ProcessId::new(SHM_SERVER_PID))
    }
}

fn rpc(server: ProcessId, req: &[u8]) -> Result<crate::types::Message, SyscallError> {
    ipc::send(server, req)?;
    process::yield_now();
    ipc::receive()
}

pub fn shm_create(num_pages: u8) -> Result<u32, SyscallError> {
    let server = get_server_pid()?;
    let mut req = [0u8; 8];
    req[0] = CMD_CREATE;
    req[1] = num_pages;

    let reply = rpc(server, &req)?;
    if reply.data[0] != 0 {
        return Err(SyscallError::OutOfResources);
    }
    let handle = u32::from_le_bytes([reply.data[4], reply.data[5], reply.data[6], reply.data[7]]);
    Ok(handle)
}

pub fn shm_attach(handle: u32, perms: u8) -> Result<*mut u8, SyscallError> {
    let server = get_server_pid()?;
    let mut req = [0u8; 8];
    req[0] = CMD_ATTACH;
    req[1] = perms;
    let hb = handle.to_le_bytes();
    req[4] = hb[0];
    req[5] = hb[1];
    req[6] = hb[2];
    req[7] = hb[3];

    let reply = rpc(server, &req)?;
    if reply.data[0] != 0 {
        return Err(SyscallError::OutOfResources);
    }

    let num_pages = reply.data[1] as usize;
    let cap_idx = reply.data[2] as usize;
    let phys_page =
        u32::from_le_bytes([reply.data[4], reply.data[5], reply.data[6], reply.data[7]]);

    let vaddr = unsafe { NEXT_SHM_VADDR };
    let flags: u64 = 0x8000_0000_0000_0007;

    for i in 0..num_pages {
        let page_vaddr = vaddr + i * PAGE_SIZE;
        let page_phys_idx = phys_page as u64 + i as u64;
        memory::map_page(page_vaddr as u64, page_phys_idx, flags, cap_idx as u64)?;
    }

    unsafe {
        NEXT_SHM_VADDR += num_pages * PAGE_SIZE;
        for slot in ATTACHMENTS.iter_mut() {
            if !slot.active {
                *slot = ShmAttachment {
                    handle,
                    vaddr,
                    num_pages,
                    cap_idx,
                    active: true,
                };
                break;
            }
        }
    }

    Ok(vaddr as *mut u8)
}

pub fn shm_detach(handle: u32) -> Result<(), SyscallError> {
    let (vaddr, num_pages, cap_idx) = unsafe {
        let mut found = None;
        for slot in ATTACHMENTS.iter_mut() {
            if slot.active && slot.handle == handle {
                found = Some((slot.vaddr, slot.num_pages, slot.cap_idx));
                slot.active = false;
                break;
            }
        }
        found.ok_or(SyscallError::InvalidArgument)?
    };

    for i in 0..num_pages {
        memory::unmap_page((vaddr + i * PAGE_SIZE) as u64, cap_idx as u64)?;
    }

    let server = get_server_pid()?;
    let mut req = [0u8; 8];
    req[0] = CMD_DETACH;
    let hb = handle.to_le_bytes();
    req[4] = hb[0];
    req[5] = hb[1];
    req[6] = hb[2];
    req[7] = hb[3];
    let reply = rpc(server, &req)?;
    if reply.data[0] != 0 {
        return Err(SyscallError::OutOfResources);
    }
    Ok(())
}

pub fn shm_destroy(handle: u32) -> Result<(), SyscallError> {
    let server = get_server_pid()?;
    let mut req = [0u8; 8];
    req[0] = CMD_DESTROY;
    let hb = handle.to_le_bytes();
    req[4] = hb[0];
    req[5] = hb[1];
    req[6] = hb[2];
    req[7] = hb[3];
    let reply = rpc(server, &req)?;
    if reply.data[0] != 0 {
        return Err(SyscallError::OutOfResources);
    }
    Ok(())
}

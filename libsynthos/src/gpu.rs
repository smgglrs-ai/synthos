//! GPU client API (via gpu0 service)

use crate::types::{ProcessId, SyscallError};
use crate::{ipc, services};

const GPU_CMD_GET_DISPLAY_INFO: u8 = 1;
const GPU_CMD_CREATE_RESOURCE: u8 = 2;
const GPU_CMD_FLUSH: u8 = 3;
const GPU_CMD_TRANSFER: u8 = 4;
#[allow(dead_code)]
const GPU_CMD_MAP_FRAMEBUFFER: u8 = 5;
const GPU_CMD_QUERY_3D: u8 = 6;

const GPU_CMD_GET_CAPSET_INFO: u8 = 10;
const GPU_CMD_GET_CAPSET: u8 = 11;

const GPU_CMD_CTX_CREATE: u8 = 20;
const GPU_CMD_CTX_DESTROY: u8 = 21;
const GPU_CMD_CTX_ATTACH_RESOURCE: u8 = 22;
const GPU_CMD_CTX_DETACH_RESOURCE: u8 = 23;

const GPU_CMD_CREATE_RESOURCE_3D: u8 = 30;
const GPU_CMD_SUBMIT_3D: u8 = 31;
const GPU_CMD_TRANSFER_TO_HOST_3D: u8 = 32;
const GPU_CMD_TRANSFER_FROM_HOST_3D: u8 = 33;

static mut GPU_SERVER_PID: u64 = 0;

fn get_server() -> Result<ProcessId, SyscallError> {
    unsafe {
        if GPU_SERVER_PID == 0 {
            GPU_SERVER_PID = services::lookup(b"gpu0")?;
        }
        Ok(ProcessId::new(GPU_SERVER_PID))
    }
}

pub fn display_info() -> Result<(u32, u32), SyscallError> {
    let server = get_server()?;
    let req = [GPU_CMD_GET_DISPLAY_INFO];
    let reply = ipc::call(server, &req)?;
    if reply.data[0] != 0 {
        return Err(SyscallError::InvalidArgument);
    }
    let w = u32::from_le_bytes([reply.data[1], reply.data[2], reply.data[3], reply.data[4]]);
    let h = u32::from_le_bytes([reply.data[5], reply.data[6], reply.data[7], reply.data[8]]);
    Ok((w, h))
}

pub fn create_resource(width: u32, height: u32) -> Result<u32, SyscallError> {
    let server = get_server()?;
    let mut buf = [0u8; 9];
    buf[0] = GPU_CMD_CREATE_RESOURCE;
    buf[1..5].copy_from_slice(&width.to_le_bytes());
    buf[5..9].copy_from_slice(&height.to_le_bytes());
    let reply = ipc::call(server, &buf)?;
    if reply.data[0] != 0 {
        return Err(SyscallError::InvalidArgument);
    }
    let rid = u32::from_le_bytes([reply.data[1], reply.data[2], reply.data[3], reply.data[4]]);
    Ok(rid)
}

pub fn transfer(resource_id: u32, width: u32, height: u32) -> Result<(), SyscallError> {
    let server = get_server()?;
    let mut buf = [0u8; 13];
    buf[0] = GPU_CMD_TRANSFER;
    buf[1..5].copy_from_slice(&resource_id.to_le_bytes());
    buf[5..9].copy_from_slice(&width.to_le_bytes());
    buf[9..13].copy_from_slice(&height.to_le_bytes());
    ipc::call(server, &buf)?;
    Ok(())
}

pub fn flush(resource_id: u32, width: u32, height: u32) -> Result<(), SyscallError> {
    let server = get_server()?;
    let mut buf = [0u8; 13];
    buf[0] = GPU_CMD_FLUSH;
    buf[1..5].copy_from_slice(&resource_id.to_le_bytes());
    buf[5..9].copy_from_slice(&width.to_le_bytes());
    buf[9..13].copy_from_slice(&height.to_le_bytes());
    ipc::call(server, &buf)?;
    Ok(())
}

pub fn query_3d() -> Result<bool, SyscallError> {
    let server = get_server()?;
    let reply = ipc::call(server, &[GPU_CMD_QUERY_3D])?;
    if reply.data[0] != 0 {
        return Err(SyscallError::InvalidArgument);
    }
    Ok(reply.data[1] != 0)
}

pub fn get_capset_info(index: u8) -> Result<(u32, u32, u32), SyscallError> {
    let server = get_server()?;
    let reply = ipc::call(server, &[GPU_CMD_GET_CAPSET_INFO, index])?;
    if reply.data[0] != 0 {
        return Err(SyscallError::InvalidArgument);
    }
    let id = u32::from_le_bytes([reply.data[1], reply.data[2], reply.data[3], reply.data[4]]);
    let ver = u32::from_le_bytes([reply.data[5], reply.data[6], reply.data[7], reply.data[8]]);
    let size = u32::from_le_bytes([
        reply.data[9],
        reply.data[10],
        reply.data[11],
        reply.data[12],
    ]);
    Ok((id, ver, size))
}

/// Fetch a chunk of capset data starting at `offset`.
/// Returns (total_size, chunk_data_length, chunk_data).
/// Call repeatedly with increasing offset until chunk_data_length is 0.
pub fn get_capset_chunk(
    capset_id: u32,
    version: u32,
    offset: u32,
    out: &mut [u8],
) -> Result<(u16, u16), SyscallError> {
    let server = get_server()?;
    let mut buf = [0u8; 13];
    buf[0] = GPU_CMD_GET_CAPSET;
    buf[1..5].copy_from_slice(&capset_id.to_le_bytes());
    buf[5..9].copy_from_slice(&version.to_le_bytes());
    buf[9..13].copy_from_slice(&offset.to_le_bytes());
    let reply = ipc::call(server, &buf)?;
    if reply.data[0] != 0 {
        return Err(SyscallError::InvalidArgument);
    }
    let total = u16::from_le_bytes([reply.data[1], reply.data[2]]);
    let chunk_len = u16::from_le_bytes([reply.data[3], reply.data[4]]);
    let copy_len = (chunk_len as usize).min(out.len());
    out[..copy_len].copy_from_slice(&reply.data[5..5 + copy_len]);
    Ok((total, chunk_len))
}

pub fn ctx_create(capset_id: u32) -> Result<u32, SyscallError> {
    let server = get_server()?;
    let mut buf = [0u8; 5];
    buf[0] = GPU_CMD_CTX_CREATE;
    buf[1..5].copy_from_slice(&capset_id.to_le_bytes());
    let reply = ipc::call(server, &buf)?;
    if reply.data[0] != 0 {
        return Err(SyscallError::InvalidArgument);
    }
    let ctx_id = u32::from_le_bytes([reply.data[1], reply.data[2], reply.data[3], reply.data[4]]);
    Ok(ctx_id)
}

pub fn ctx_destroy(ctx_id: u32) -> Result<(), SyscallError> {
    let server = get_server()?;
    let mut buf = [0u8; 5];
    buf[0] = GPU_CMD_CTX_DESTROY;
    buf[1..5].copy_from_slice(&ctx_id.to_le_bytes());
    let reply = ipc::call(server, &buf)?;
    if reply.data[0] != 0 {
        return Err(SyscallError::InvalidArgument);
    }
    Ok(())
}

pub fn ctx_attach_resource(ctx_id: u32, resource_id: u32) -> Result<(), SyscallError> {
    let server = get_server()?;
    let mut buf = [0u8; 9];
    buf[0] = GPU_CMD_CTX_ATTACH_RESOURCE;
    buf[1..5].copy_from_slice(&ctx_id.to_le_bytes());
    buf[5..9].copy_from_slice(&resource_id.to_le_bytes());
    let reply = ipc::call(server, &buf)?;
    if reply.data[0] != 0 {
        return Err(SyscallError::InvalidArgument);
    }
    Ok(())
}

pub fn ctx_detach_resource(ctx_id: u32, resource_id: u32) -> Result<(), SyscallError> {
    let server = get_server()?;
    let mut buf = [0u8; 9];
    buf[0] = GPU_CMD_CTX_DETACH_RESOURCE;
    buf[1..5].copy_from_slice(&ctx_id.to_le_bytes());
    buf[5..9].copy_from_slice(&resource_id.to_le_bytes());
    let reply = ipc::call(server, &buf)?;
    if reply.data[0] != 0 {
        return Err(SyscallError::InvalidArgument);
    }
    Ok(())
}

pub struct Resource3dParams {
    pub target: u32,
    pub format: u32,
    pub bind: u32,
    pub width: u32,
    pub height: u32,
    pub depth: u32,
    pub array_size: u32,
    pub last_level: u32,
    pub nr_samples: u32,
    pub flags: u32,
}

pub fn create_resource_3d(params: &Resource3dParams) -> Result<u32, SyscallError> {
    let server = get_server()?;
    let mut buf = [0u8; 41];
    buf[0] = GPU_CMD_CREATE_RESOURCE_3D;
    buf[1..5].copy_from_slice(&params.target.to_le_bytes());
    buf[5..9].copy_from_slice(&params.format.to_le_bytes());
    buf[9..13].copy_from_slice(&params.bind.to_le_bytes());
    buf[13..17].copy_from_slice(&params.width.to_le_bytes());
    buf[17..21].copy_from_slice(&params.height.to_le_bytes());
    buf[21..25].copy_from_slice(&params.depth.to_le_bytes());
    buf[25..29].copy_from_slice(&params.array_size.to_le_bytes());
    buf[29..33].copy_from_slice(&params.last_level.to_le_bytes());
    buf[33..37].copy_from_slice(&params.nr_samples.to_le_bytes());
    buf[37..41].copy_from_slice(&params.flags.to_le_bytes());
    let reply = ipc::call(server, &buf)?;
    if reply.data[0] != 0 {
        return Err(SyscallError::InvalidArgument);
    }
    let rid = u32::from_le_bytes([reply.data[1], reply.data[2], reply.data[3], reply.data[4]]);
    Ok(rid)
}

pub fn submit_3d(ctx_id: u32, cmd_cap: u32, cmd_size: u32) -> Result<(), SyscallError> {
    let server = get_server()?;
    let mut buf = [0u8; 13];
    buf[0] = GPU_CMD_SUBMIT_3D;
    buf[1..5].copy_from_slice(&ctx_id.to_le_bytes());
    buf[5..9].copy_from_slice(&cmd_cap.to_le_bytes());
    buf[9..13].copy_from_slice(&cmd_size.to_le_bytes());
    let reply = ipc::call(server, &buf)?;
    if reply.data[0] != 0 {
        return Err(SyscallError::InvalidArgument);
    }
    Ok(())
}

pub struct Transfer3dParams {
    pub ctx_id: u32,
    pub resource_id: u32,
    pub level: u32,
    pub x: u32,
    pub y: u32,
    pub z: u32,
    pub w: u32,
    pub h: u32,
    pub d: u32,
    pub stride: u32,
    pub layer_stride: u32,
    pub offset_lo: u32,
    pub offset_hi: u32,
}

pub fn transfer_to_host_3d(params: &Transfer3dParams) -> Result<(), SyscallError> {
    let server = get_server()?;
    let mut buf = [0u8; 53];
    buf[0] = GPU_CMD_TRANSFER_TO_HOST_3D;
    buf[1..5].copy_from_slice(&params.ctx_id.to_le_bytes());
    buf[5..9].copy_from_slice(&params.resource_id.to_le_bytes());
    buf[9..13].copy_from_slice(&params.level.to_le_bytes());
    buf[13..17].copy_from_slice(&params.x.to_le_bytes());
    buf[17..21].copy_from_slice(&params.y.to_le_bytes());
    buf[21..25].copy_from_slice(&params.z.to_le_bytes());
    buf[25..29].copy_from_slice(&params.w.to_le_bytes());
    buf[29..33].copy_from_slice(&params.h.to_le_bytes());
    buf[33..37].copy_from_slice(&params.d.to_le_bytes());
    buf[37..41].copy_from_slice(&params.stride.to_le_bytes());
    buf[41..45].copy_from_slice(&params.layer_stride.to_le_bytes());
    buf[45..49].copy_from_slice(&params.offset_lo.to_le_bytes());
    buf[49..53].copy_from_slice(&params.offset_hi.to_le_bytes());
    let reply = ipc::call(server, &buf)?;
    if reply.data[0] != 0 {
        return Err(SyscallError::InvalidArgument);
    }
    Ok(())
}

pub fn transfer_from_host_3d(params: &Transfer3dParams) -> Result<(), SyscallError> {
    let server = get_server()?;
    let mut buf = [0u8; 53];
    buf[0] = GPU_CMD_TRANSFER_FROM_HOST_3D;
    buf[1..5].copy_from_slice(&params.ctx_id.to_le_bytes());
    buf[5..9].copy_from_slice(&params.resource_id.to_le_bytes());
    buf[9..13].copy_from_slice(&params.level.to_le_bytes());
    buf[13..17].copy_from_slice(&params.x.to_le_bytes());
    buf[17..21].copy_from_slice(&params.y.to_le_bytes());
    buf[21..25].copy_from_slice(&params.z.to_le_bytes());
    buf[25..29].copy_from_slice(&params.w.to_le_bytes());
    buf[29..33].copy_from_slice(&params.h.to_le_bytes());
    buf[33..37].copy_from_slice(&params.d.to_le_bytes());
    buf[37..41].copy_from_slice(&params.stride.to_le_bytes());
    buf[41..45].copy_from_slice(&params.layer_stride.to_le_bytes());
    buf[45..49].copy_from_slice(&params.offset_lo.to_le_bytes());
    buf[49..53].copy_from_slice(&params.offset_hi.to_le_bytes());
    let reply = ipc::call(server, &buf)?;
    if reply.data[0] != 0 {
        return Err(SyscallError::InvalidArgument);
    }
    Ok(())
}

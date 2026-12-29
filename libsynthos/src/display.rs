//! Display protocol client API — typed scene-graph composition
//!
//! Wraps the display protocol IPC commands for creating and managing
//! compositor surfaces. Pixel content goes through shared memory
//! buffers; this API handles the control plane.

use crate::ipc;
use crate::services;
use crate::types::{ProcessId, SyscallError};

const CMD_SURFACE_CREATE: u8 = 0x10;
const CMD_SURFACE_DESTROY: u8 = 0x11;
const CMD_SURFACE_SET_BUFFER: u8 = 0x12;
const CMD_SURFACE_SET_TRANSFORM: u8 = 0x13;
const CMD_SURFACE_SET_OPACITY: u8 = 0x14;
const CMD_SURFACE_DAMAGE: u8 = 0x15;
const CMD_SURFACE_COMMIT: u8 = 0x16;
const CMD_SURFACE_SET_INPUT_REGION: u8 = 0x17;
const CMD_GET_DISPLAY_INFO: u8 = 0x18;
const CMD_HIT_TEST: u8 = 0x1B;
const CMD_LIST_SURFACES: u8 = 0x1C;
const CMD_RECOMPOSE: u8 = 0x1E;

const RSP_OK: u8 = 0x00;
const RSP_INVALID_SURFACE: u8 = 0x01;
const RSP_INVALID_BUFFER: u8 = 0x02;
const RSP_OUT_OF_SURFACES: u8 = 0x03;
const RSP_PERMISSION_DENIED: u8 = 0x04;

pub const PIXEL_FORMAT_XRGB8888: u8 = 0x00;
pub const PIXEL_FORMAT_ARGB8888: u8 = 0x01;
pub const PIXEL_FORMAT_XBGR8888: u8 = 0x02;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(transparent)]
pub struct SurfaceId(pub u32);

impl SurfaceId {
    pub const NONE: SurfaceId = SurfaceId(0);

    pub const fn new(id: u32) -> Self {
        SurfaceId(id)
    }

    pub const fn as_u32(self) -> u32 {
        self.0
    }
}

#[derive(Debug, Clone, Copy)]
#[repr(C)]
pub struct DamageRect {
    pub x: u16,
    pub y: u16,
    pub w: u16,
    pub h: u16,
}

impl DamageRect {
    pub const fn new(x: u16, y: u16, w: u16, h: u16) -> Self {
        DamageRect { x, y, w, h }
    }
}

#[derive(Debug, Clone, Copy)]
#[repr(C)]
pub struct DisplayInfo {
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub refresh_hz: u16,
    pub pixel_format: u8,
    pub enabled: bool,
}

pub struct DisplayClient {
    compositor_pid: ProcessId,
}

impl DisplayClient {
    pub fn connect() -> Result<Self, SyscallError> {
        let pid = services::lookup(b"display")?;
        Ok(DisplayClient {
            compositor_pid: ProcessId::new(pid),
        })
    }

    pub fn pid(&self) -> u64 {
        self.compositor_pid.as_u64()
    }

    pub fn surface_create(&self) -> Result<SurfaceId, SyscallError> {
        let msg = [CMD_SURFACE_CREATE];
        let reply = ipc::call(self.compositor_pid, &msg)?;
        check_reply(&reply)?;
        let id = u32::from_le_bytes([reply.data[1], reply.data[2], reply.data[3], reply.data[4]]);
        Ok(SurfaceId::new(id))
    }

    pub fn surface_destroy(&self, surface: SurfaceId) -> Result<(), SyscallError> {
        let mut msg = [0u8; 5];
        msg[0] = CMD_SURFACE_DESTROY;
        msg[1..5].copy_from_slice(&surface.as_u32().to_le_bytes());
        let reply = ipc::call(self.compositor_pid, &msg)?;
        check_reply(&reply)
    }

    pub fn set_buffer(
        &self,
        surface: SurfaceId,
        shm_handle: u32,
        width: u16,
        height: u16,
        stride: u16,
        format: u8,
    ) -> Result<(), SyscallError> {
        let mut msg = [0u8; 16];
        msg[0] = CMD_SURFACE_SET_BUFFER;
        msg[1..5].copy_from_slice(&surface.as_u32().to_le_bytes());
        msg[5..9].copy_from_slice(&shm_handle.to_le_bytes());
        msg[9..11].copy_from_slice(&width.to_le_bytes());
        msg[11..13].copy_from_slice(&height.to_le_bytes());
        msg[13..15].copy_from_slice(&stride.to_le_bytes());
        msg[15] = format;
        let reply = ipc::call(self.compositor_pid, &msg)?;
        check_reply(&reply)
    }

    pub fn set_transform(
        &self,
        surface: SurfaceId,
        x: i32,
        y: i32,
        width: u32,
        height: u32,
        z_order: i32,
    ) -> Result<(), SyscallError> {
        let mut msg = [0u8; 25];
        msg[0] = CMD_SURFACE_SET_TRANSFORM;
        msg[1..5].copy_from_slice(&surface.as_u32().to_le_bytes());
        msg[5..9].copy_from_slice(&x.to_le_bytes());
        msg[9..13].copy_from_slice(&y.to_le_bytes());
        msg[13..17].copy_from_slice(&width.to_le_bytes());
        msg[17..21].copy_from_slice(&height.to_le_bytes());
        msg[21..25].copy_from_slice(&z_order.to_le_bytes());
        let reply = ipc::call(self.compositor_pid, &msg)?;
        check_reply(&reply)
    }

    pub fn set_opacity(&self, surface: SurfaceId, opacity: u8) -> Result<(), SyscallError> {
        let mut msg = [0u8; 6];
        msg[0] = CMD_SURFACE_SET_OPACITY;
        msg[1..5].copy_from_slice(&surface.as_u32().to_le_bytes());
        msg[5] = opacity;
        let reply = ipc::call(self.compositor_pid, &msg)?;
        check_reply(&reply)
    }

    pub fn damage(&self, surface: SurfaceId, rect: DamageRect) -> Result<(), SyscallError> {
        let mut msg = [0u8; 13];
        msg[0] = CMD_SURFACE_DAMAGE;
        msg[1..5].copy_from_slice(&surface.as_u32().to_le_bytes());
        msg[5..7].copy_from_slice(&rect.x.to_le_bytes());
        msg[7..9].copy_from_slice(&rect.y.to_le_bytes());
        msg[9..11].copy_from_slice(&rect.w.to_le_bytes());
        msg[11..13].copy_from_slice(&rect.h.to_le_bytes());
        let reply = ipc::call(self.compositor_pid, &msg)?;
        check_reply(&reply)
    }

    pub fn commit(&self, surface: SurfaceId) -> Result<(), SyscallError> {
        let mut msg = [0u8; 5];
        msg[0] = CMD_SURFACE_COMMIT;
        msg[1..5].copy_from_slice(&surface.as_u32().to_le_bytes());
        let reply = ipc::call(self.compositor_pid, &msg)?;
        check_reply(&reply)
    }

    pub fn set_input_region(
        &self,
        surface: SurfaceId,
        rect: DamageRect,
    ) -> Result<(), SyscallError> {
        let mut msg = [0u8; 13];
        msg[0] = CMD_SURFACE_SET_INPUT_REGION;
        msg[1..5].copy_from_slice(&surface.as_u32().to_le_bytes());
        msg[5..7].copy_from_slice(&rect.x.to_le_bytes());
        msg[7..9].copy_from_slice(&rect.y.to_le_bytes());
        msg[9..11].copy_from_slice(&rect.w.to_le_bytes());
        msg[11..13].copy_from_slice(&rect.h.to_le_bytes());
        let reply = ipc::call(self.compositor_pid, &msg)?;
        check_reply(&reply)
    }

    pub fn get_display_info(&self, output_index: u8) -> Result<DisplayInfo, SyscallError> {
        let msg = [CMD_GET_DISPLAY_INFO, output_index];
        let reply = ipc::call(self.compositor_pid, &msg)?;
        check_reply(&reply)?;
        let width =
            u32::from_le_bytes([reply.data[1], reply.data[2], reply.data[3], reply.data[4]]);
        let height =
            u32::from_le_bytes([reply.data[5], reply.data[6], reply.data[7], reply.data[8]]);
        let stride = u32::from_le_bytes([
            reply.data[9],
            reply.data[10],
            reply.data[11],
            reply.data[12],
        ]);
        let refresh_hz = u16::from_le_bytes([reply.data[13], reply.data[14]]);
        let pixel_format = reply.data[15];
        let enabled = reply.data[16] != 0;
        Ok(DisplayInfo {
            width,
            height,
            stride,
            refresh_hz,
            pixel_format,
            enabled,
        })
    }

    pub fn hit_test(&self, x: u32, y: u32) -> Result<(SurfaceId, u64), SyscallError> {
        let mut msg = [0u8; 9];
        msg[0] = CMD_HIT_TEST;
        msg[1..5].copy_from_slice(&x.to_le_bytes());
        msg[5..9].copy_from_slice(&y.to_le_bytes());
        let reply = ipc::call(self.compositor_pid, &msg)?;
        check_reply(&reply)?;
        let sid = u32::from_le_bytes([reply.data[1], reply.data[2], reply.data[3], reply.data[4]]);
        let pid = u64::from_le_bytes([
            reply.data[5],
            reply.data[6],
            reply.data[7],
            reply.data[8],
            reply.data[9],
            reply.data[10],
            reply.data[11],
            reply.data[12],
        ]);
        Ok((SurfaceId::new(sid), pid))
    }

    pub fn damage_full(
        &self,
        surface: SurfaceId,
        width: u16,
        height: u16,
    ) -> Result<(), SyscallError> {
        self.damage(surface, DamageRect::new(0, 0, width, height))
    }

    pub fn recompose(&self) -> Result<(), SyscallError> {
        let reply = ipc::call(self.compositor_pid, &[CMD_RECOMPOSE])?;
        check_reply(&reply)
    }

    pub fn list_surfaces(&self, owner_pid: u64) -> Result<([SurfaceId; 15], usize), SyscallError> {
        let mut msg = [0u8; 9];
        msg[0] = CMD_LIST_SURFACES;
        msg[1..9].copy_from_slice(&owner_pid.to_le_bytes());
        let reply = ipc::call(self.compositor_pid, &msg)?;
        check_reply(&reply)?;
        let count = reply.data[1] as usize;
        let mut ids = [SurfaceId::NONE; 15];
        for i in 0..count.min(15) {
            let off = 2 + i * 4;
            if off + 4 <= 64 {
                ids[i] = SurfaceId::new(u32::from_le_bytes([
                    reply.data[off],
                    reply.data[off + 1],
                    reply.data[off + 2],
                    reply.data[off + 3],
                ]));
            }
        }
        Ok((ids, count.min(15)))
    }
}

fn check_reply(reply: &crate::types::Message) -> Result<(), SyscallError> {
    match reply.data[0] {
        RSP_OK => Ok(()),
        RSP_INVALID_SURFACE => Err(SyscallError::InvalidArgument),
        RSP_INVALID_BUFFER => Err(SyscallError::InvalidArgument),
        RSP_OUT_OF_SURFACES => Err(SyscallError::OutOfResources),
        RSP_PERMISSION_DENIED => Err(SyscallError::PermissionDenied),
        _ => Err(SyscallError::InvalidArgument),
    }
}

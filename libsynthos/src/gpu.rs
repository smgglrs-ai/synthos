//! GPU client API (via gpu0 service)

use crate::types::{ProcessId, SyscallError};
use crate::{ipc, services};

const GPU_CMD_GET_DISPLAY_INFO: u8 = 1;
const GPU_CMD_CREATE_RESOURCE: u8 = 2;
const GPU_CMD_FLUSH: u8 = 3;
const GPU_CMD_TRANSFER: u8 = 4;

pub struct GpuClient {
    server: ProcessId,
}

impl GpuClient {
    pub fn connect() -> Result<Self, SyscallError> {
        let pid = services::lookup(b"gpu0")?;
        Ok(GpuClient { server: pid })
    }

    pub fn display_info(&self) -> Result<(u32, u32), SyscallError> {
        let mut req = crate::types::Message::new(
            crate::process::get_pid(), self.server,
        );
        req.data[0] = GPU_CMD_GET_DISPLAY_INFO;
        req.len = 1;

        let reply = ipc::call(self.server, &req.data[..req.len])
            .map_err(|_| SyscallError::IpcError)?;
        if reply.data[0] != 0 {
            return Err(SyscallError::InvalidArgument);
        }
        let w = u32::from_le_bytes([reply.data[1], reply.data[2], reply.data[3], reply.data[4]]);
        let h = u32::from_le_bytes([reply.data[5], reply.data[6], reply.data[7], reply.data[8]]);
        Ok((w, h))
    }

    pub fn create_resource(&self, width: u32, height: u32) -> Result<u32, SyscallError> {
        let mut buf = [0u8; 9];
        buf[0] = GPU_CMD_CREATE_RESOURCE;
        buf[1..5].copy_from_slice(&width.to_le_bytes());
        buf[5..9].copy_from_slice(&height.to_le_bytes());

        let reply = ipc::call(self.server, &buf)
            .map_err(|_| SyscallError::IpcError)?;
        if reply.data[0] != 0 {
            return Err(SyscallError::InvalidArgument);
        }
        let rid = u32::from_le_bytes([reply.data[1], reply.data[2], reply.data[3], reply.data[4]]);
        Ok(rid)
    }

    pub fn transfer(&self, resource_id: u32, width: u32, height: u32) -> Result<(), SyscallError> {
        let mut buf = [0u8; 13];
        buf[0] = GPU_CMD_TRANSFER;
        buf[1..5].copy_from_slice(&resource_id.to_le_bytes());
        buf[5..9].copy_from_slice(&width.to_le_bytes());
        buf[9..13].copy_from_slice(&height.to_le_bytes());

        ipc::call(self.server, &buf).map_err(|_| SyscallError::IpcError)?;
        Ok(())
    }

    pub fn flush(&self, resource_id: u32, width: u32, height: u32) -> Result<(), SyscallError> {
        let mut buf = [0u8; 13];
        buf[0] = GPU_CMD_FLUSH;
        buf[1..5].copy_from_slice(&resource_id.to_le_bytes());
        buf[5..9].copy_from_slice(&width.to_le_bytes());
        buf[9..13].copy_from_slice(&height.to_le_bytes());

        ipc::call(self.server, &buf).map_err(|_| SyscallError::IpcError)?;
        Ok(())
    }
}

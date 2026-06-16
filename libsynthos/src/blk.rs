//! Block device client API
//!
//! Communicates with the blk0 service (virtio-blk driver monomer)
//! via IPC to perform single-sector block I/O.

use crate::types::SyscallError;
use crate::{ipc, services, ProcessId};

const BLK_CMD_READ: u8 = 1;
const BLK_CMD_WRITE: u8 = 2;
const BLK_CMD_CAPACITY: u8 = 3;

static mut BLK_SERVER_PID: u64 = 0;

fn get_server() -> Result<ProcessId, SyscallError> {
    unsafe {
        if BLK_SERVER_PID == 0 {
            BLK_SERVER_PID = services::lookup(b"blk0")?;
        }
        Ok(ProcessId::new(BLK_SERVER_PID))
    }
}

/// Read one sector at the given LBA.
/// Returns the first 4 bytes of the sector and the device status.
pub fn read_sector(sector: u32) -> Result<([u8; 4], u8), SyscallError> {
    let server = get_server()?;
    let mut req = [0u8; 8];
    req[0] = BLK_CMD_READ;
    req[1..5].copy_from_slice(&sector.to_le_bytes());

    let reply = ipc::call(server, &req)?;
    let data = [reply.data[0], reply.data[1], reply.data[2], reply.data[3]];
    let status = reply.data[4];
    Ok((data, status))
}

/// Write one sector at the given LBA, filled with `fill_byte`.
pub fn write_sector(sector: u32, fill_byte: u8) -> Result<u8, SyscallError> {
    let server = get_server()?;
    let mut req = [0u8; 8];
    req[0] = BLK_CMD_WRITE;
    req[1..5].copy_from_slice(&sector.to_le_bytes());
    req[5] = fill_byte;

    let reply = ipc::call(server, &req)?;
    Ok(reply.data[0])
}

/// Query disk capacity in sectors.
pub fn capacity() -> Result<u64, SyscallError> {
    let server = get_server()?;
    let req = [BLK_CMD_CAPACITY];
    let reply = ipc::call(server, &req)?;
    let cap_lo = u32::from_le_bytes([
        reply.data[0], reply.data[1], reply.data[2], reply.data[3],
    ]);
    let cap_hi = u32::from_le_bytes([
        reply.data[4], reply.data[5], reply.data[6], reply.data[7],
    ]);
    Ok((cap_hi as u64) << 32 | cap_lo as u64)
}

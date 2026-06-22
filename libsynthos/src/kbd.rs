//! Keyboard input API — read key events from the kbd0 service

use crate::ipc;
use crate::services;
use crate::types::{ProcessId, SyscallError};

const KBD_CMD_READ_EVENT: u8 = 1;

#[derive(Debug, Clone, Copy)]
pub struct KeyEvent {
    pub keycode: u16,
    pub pressed: bool,
}

pub struct KbdClient {
    server_pid: ProcessId,
}

impl KbdClient {
    pub fn connect() -> Result<Self, SyscallError> {
        let server_raw = services::lookup(b"kbd0")?;
        Ok(KbdClient {
            server_pid: ProcessId::new(server_raw),
        })
    }

    pub fn read_event(&self) -> Result<Option<KeyEvent>, SyscallError> {
        let reply = ipc::call(self.server_pid, &[KBD_CMD_READ_EVENT])?;
        if reply.data[0] != 0 {
            return Ok(None);
        }
        let keycode = u16::from_le_bytes([reply.data[1], reply.data[2]]);
        let pressed = reply.data[3] != 0;
        Ok(Some(KeyEvent { keycode, pressed }))
    }
}

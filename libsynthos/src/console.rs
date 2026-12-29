//! Console client API — structured IPC protocol for the console service
//!
//! No escape sequences. Each operation is a typed IPC command with
//! explicit parameters for position, color, and style.

use crate::ipc;
use crate::services;
use crate::types::{ProcessId, SyscallError};

const CMD_WRITE: u8 = 1;
const CMD_STYLE: u8 = 2;
const CMD_CURSOR_TO: u8 = 3;
const CMD_CURSOR_REL: u8 = 4;
const CMD_ERASE: u8 = 5;
const CMD_SCROLL: u8 = 6;
const CMD_READ_KEY: u8 = 7;
const CMD_GET_SIZE: u8 = 8;
const CMD_FILL: u8 = 9;
const CMD_WRITE_STYLED: u8 = 10;
const CMD_CURSOR_SAVE: u8 = 11;
const CMD_CURSOR_RESTORE: u8 = 12;
const CMD_CLEAR: u8 = 13;

pub const STYLE_BOLD: u8 = 1 << 0;
pub const STYLE_DIM: u8 = 1 << 1;
pub const STYLE_UNDERLINE: u8 = 1 << 2;

pub const DIR_UP: u8 = 0;
pub const DIR_DOWN: u8 = 1;
pub const DIR_RIGHT: u8 = 2;
pub const DIR_LEFT: u8 = 3;

pub const ERASE_SCREEN: u8 = 0;
pub const ERASE_LINE_TO_END: u8 = 1;
pub const ERASE_LINE_TO_START: u8 = 2;
pub const ERASE_LINE_ALL: u8 = 3;

#[derive(Debug, Clone, Copy)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Rgb {
    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct ConsoleKeyEvent {
    pub keycode: u16,
    pub pressed: bool,
    pub ascii: u8,
    pub special: u8,
}

pub struct ConsoleClient {
    server_pid: ProcessId,
}

impl ConsoleClient {
    pub fn connect() -> Result<Self, SyscallError> {
        let server_raw = services::lookup(b"console")?;
        Ok(ConsoleClient {
            server_pid: ProcessId::new(server_raw),
        })
    }

    pub fn pid(&self) -> u64 {
        self.server_pid.as_u64()
    }

    pub fn write(&self, text: &[u8]) -> Result<(), SyscallError> {
        let mut offset = 0;
        while offset < text.len() {
            let chunk_len = (text.len() - offset).min(63);
            let mut msg = [0u8; 64];
            msg[0] = CMD_WRITE;
            msg[1..1 + chunk_len].copy_from_slice(&text[offset..offset + chunk_len]);
            let reply = ipc::call(self.server_pid, &msg[..1 + chunk_len])?;
            if reply.data[0] != 0 {
                return Err(SyscallError::InvalidArgument);
            }
            offset += chunk_len;
        }
        Ok(())
    }

    pub fn style(&self, fg: Rgb, bg: Rgb, flags: u8) -> Result<(), SyscallError> {
        let msg = [CMD_STYLE, fg.r, fg.g, fg.b, bg.r, bg.g, bg.b, flags];
        let reply = ipc::call(self.server_pid, &msg)?;
        check_reply(&reply)
    }

    pub fn cursor_to(&self, col: u16, row: u16) -> Result<(), SyscallError> {
        let msg = [
            CMD_CURSOR_TO,
            col as u8,
            (col >> 8) as u8,
            row as u8,
            (row >> 8) as u8,
        ];
        let reply = ipc::call(self.server_pid, &msg)?;
        check_reply(&reply)
    }

    pub fn cursor_rel(&self, direction: u8, count: u16) -> Result<(), SyscallError> {
        let msg = [CMD_CURSOR_REL, direction, count as u8, (count >> 8) as u8];
        let reply = ipc::call(self.server_pid, &msg)?;
        check_reply(&reply)
    }

    pub fn cursor_save(&self) -> Result<(), SyscallError> {
        let reply = ipc::call(self.server_pid, &[CMD_CURSOR_SAVE])?;
        check_reply(&reply)
    }

    pub fn cursor_restore(&self) -> Result<(), SyscallError> {
        let reply = ipc::call(self.server_pid, &[CMD_CURSOR_RESTORE])?;
        check_reply(&reply)
    }

    pub fn erase(&self, mode: u8) -> Result<(), SyscallError> {
        let msg = [CMD_ERASE, mode];
        let reply = ipc::call(self.server_pid, &msg)?;
        check_reply(&reply)
    }

    pub fn scroll(&self, direction: u8, count: u16) -> Result<(), SyscallError> {
        let msg = [CMD_SCROLL, direction, count as u8, (count >> 8) as u8];
        let reply = ipc::call(self.server_pid, &msg)?;
        check_reply(&reply)
    }

    pub fn clear(&self) -> Result<(), SyscallError> {
        let reply = ipc::call(self.server_pid, &[CMD_CLEAR])?;
        check_reply(&reply)
    }

    pub fn fill(
        &self,
        col: u16,
        row: u16,
        w: u16,
        h: u16,
        ch: u8,
        fg: Rgb,
        bg: Rgb,
    ) -> Result<(), SyscallError> {
        let msg = [
            CMD_FILL,
            col as u8,
            (col >> 8) as u8,
            row as u8,
            (row >> 8) as u8,
            w as u8,
            (w >> 8) as u8,
            h as u8,
            (h >> 8) as u8,
            ch,
            fg.r,
            fg.g,
            fg.b,
            bg.r,
            bg.g,
            bg.b,
        ];
        let reply = ipc::call(self.server_pid, &msg)?;
        check_reply(&reply)
    }

    pub fn write_styled(
        &self,
        col: u16,
        row: u16,
        fg: Rgb,
        bg: Rgb,
        flags: u8,
        text: &[u8],
    ) -> Result<(), SyscallError> {
        let max_text = 52; // 64 - 1(cmd) - 11(header)
        let text_len = text.len().min(max_text);
        let msg_len = 12 + text_len;
        let mut msg = [0u8; 64];
        msg[0] = CMD_WRITE_STYLED;
        msg[1] = col as u8;
        msg[2] = (col >> 8) as u8;
        msg[3] = row as u8;
        msg[4] = (row >> 8) as u8;
        msg[5] = fg.r;
        msg[6] = fg.g;
        msg[7] = fg.b;
        msg[8] = bg.r;
        msg[9] = bg.g;
        msg[10] = bg.b;
        msg[11] = flags;
        msg[12..12 + text_len].copy_from_slice(&text[..text_len]);
        let reply = ipc::call(self.server_pid, &msg[..msg_len])?;
        check_reply(&reply)
    }

    pub fn read_key(&self) -> Result<Option<ConsoleKeyEvent>, SyscallError> {
        let reply = ipc::call(self.server_pid, &[CMD_READ_KEY])?;
        if reply.data[0] != 0 {
            return Ok(None);
        }
        let keycode = u16::from_le_bytes([reply.data[1], reply.data[2]]);
        let pressed = reply.data[3] != 0;
        let ascii = reply.data[4];
        let special = reply.data[5];
        Ok(Some(ConsoleKeyEvent {
            keycode,
            pressed,
            ascii,
            special,
        }))
    }

    pub fn get_size(&self) -> Result<(u16, u16), SyscallError> {
        let reply = ipc::call(self.server_pid, &[CMD_GET_SIZE])?;
        if reply.data[0] != 0 {
            return Err(SyscallError::InvalidArgument);
        }
        let cols = u16::from_le_bytes([reply.data[1], reply.data[2]]);
        let rows = u16::from_le_bytes([reply.data[3], reply.data[4]]);
        Ok((cols, rows))
    }
}

fn check_reply(reply: &crate::types::Message) -> Result<(), SyscallError> {
    if reply.data[0] == 0xFF {
        Err(SyscallError::InvalidArgument)
    } else {
        Ok(())
    }
}

//! Unified input API — read events from the input-router service
//!
//! Device drivers use InputDevice to register and submit events.
//! Clients use InputClient to read dispatched events.

use crate::ipc;
use crate::services;
use crate::types::{ProcessId, SyscallError};

const CMD_INPUT_REGISTER_DEVICE: u8 = 0x20;
const CMD_INPUT_SUBMIT_EVENT: u8 = 0x21;
const CMD_INPUT_SET_FOCUS: u8 = 0x22;
const CMD_INPUT_REGISTER_HOTKEY: u8 = 0x23;
const CMD_INPUT_READ_EVENT: u8 = 0x24;

pub const INPUT_TYPE_KEY: u8 = 0x01;
pub const INPUT_TYPE_MOUSE: u8 = 0x02;
pub const INPUT_TYPE_TOUCH: u8 = 0x03;

pub const RSP_OK: u8 = 0x00;
pub const RSP_NO_EVENT: u8 = 0x01;

#[derive(Debug, Clone, Copy)]
pub struct KeyEvent {
    pub flags: u8,
    pub keycode: u16,
    pub modifiers: u8,
    pub timestamp_lo: u16,
    pub timestamp_hi: u8,
}

impl KeyEvent {
    pub fn is_pressed(&self) -> bool {
        self.flags & 0x01 != 0
    }
}

#[derive(Debug, Clone, Copy)]
pub struct MouseEvent {
    pub buttons: u8,
    pub dx: i16,
    pub dy: i16,
    pub scroll_v: i16,
    pub scroll_h: i16,
    pub timestamp: u16,
}

#[derive(Debug, Clone, Copy)]
pub enum InputEvent {
    Key(KeyEvent),
    Mouse(MouseEvent),
}

pub struct InputClient {
    server_pid: ProcessId,
}

impl InputClient {
    pub fn connect() -> Result<Self, SyscallError> {
        let pid = services::lookup(b"input")?;
        Ok(InputClient {
            server_pid: ProcessId::new(pid),
        })
    }

    pub fn read_event(&self) -> Result<Option<InputEvent>, SyscallError> {
        let reply = ipc::call(self.server_pid, &[CMD_INPUT_READ_EVENT])?;
        if reply.data[0] == RSP_NO_EVENT {
            return Ok(None);
        }
        if reply.data[0] != RSP_OK {
            return Ok(None);
        }
        let event_type = reply.data[1];
        match event_type {
            INPUT_TYPE_KEY => {
                let ev = KeyEvent {
                    flags: reply.data[2],
                    keycode: u16::from_le_bytes([reply.data[3], reply.data[4]]),
                    modifiers: reply.data[5],
                    timestamp_lo: u16::from_le_bytes([reply.data[6], reply.data[7]]),
                    timestamp_hi: reply.data[8],
                };
                Ok(Some(InputEvent::Key(ev)))
            }
            INPUT_TYPE_MOUSE => {
                let ev = MouseEvent {
                    buttons: reply.data[2],
                    dx: i16::from_le_bytes([reply.data[3], reply.data[4]]),
                    dy: i16::from_le_bytes([reply.data[5], reply.data[6]]),
                    scroll_v: i16::from_le_bytes([reply.data[7], reply.data[8]]),
                    scroll_h: i16::from_le_bytes([reply.data[9], reply.data[10]]),
                    timestamp: u16::from_le_bytes([reply.data[11], reply.data[12]]),
                };
                Ok(Some(InputEvent::Mouse(ev)))
            }
            _ => Ok(None),
        }
    }
}

pub struct InputDevice {
    router_pid: ProcessId,
    device_id: u8,
}

impl InputDevice {
    pub fn register(device_type: u8) -> Result<Self, SyscallError> {
        let pid = services::lookup(b"input")?;
        let router = ProcessId::new(pid);
        let reply = ipc::call(router, &[CMD_INPUT_REGISTER_DEVICE, device_type])?;
        if reply.data[0] != RSP_OK {
            return Err(SyscallError::from_code(0xFFFF_FFFF_FFFF_FFFC));
        }
        Ok(InputDevice {
            router_pid: router,
            device_id: reply.data[1],
        })
    }

    pub fn submit_key(&self, flags: u8, keycode: u16, modifiers: u8) {
        let kc = keycode.to_le_bytes();
        let msg = [
            CMD_INPUT_SUBMIT_EVENT,
            self.device_id,
            INPUT_TYPE_KEY,
            flags,
            kc[0],
            kc[1],
            modifiers,
            0,
            0,
            0, // timestamp placeholder
        ];
        ipc::send(self.router_pid, &msg).ok();
    }

    pub fn submit_mouse(&self, buttons: u8, dx: i16, dy: i16, scroll_v: i16, scroll_h: i16) {
        let dx_b = dx.to_le_bytes();
        let dy_b = dy.to_le_bytes();
        let sv = scroll_v.to_le_bytes();
        let sh = scroll_h.to_le_bytes();
        let msg = [
            CMD_INPUT_SUBMIT_EVENT,
            self.device_id,
            INPUT_TYPE_MOUSE,
            buttons,
            dx_b[0],
            dx_b[1],
            dy_b[0],
            dy_b[1],
            sv[0],
            sv[1],
            sh[0],
            sh[1],
            0,
            0, // timestamp placeholder
        ];
        ipc::send(self.router_pid, &msg).ok();
    }
}

pub fn set_focus(surface_id: u32, owner_pid: u64) -> Result<(), SyscallError> {
    let pid = services::lookup(b"input")?;
    let router = ProcessId::new(pid);
    let sid = surface_id.to_le_bytes();
    let opid = owner_pid.to_le_bytes();
    let msg = [
        CMD_INPUT_SET_FOCUS,
        sid[0],
        sid[1],
        sid[2],
        sid[3],
        opid[0],
        opid[1],
        opid[2],
        opid[3],
        opid[4],
        opid[5],
        opid[6],
        opid[7],
    ];
    ipc::send(router, &msg).ok();
    Ok(())
}

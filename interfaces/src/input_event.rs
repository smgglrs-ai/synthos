//! Input Event Types — Shared between input-router, compositor, and clients
//!
//! All event types fit within 64-byte IPC messages. Event encoding is
//! fixed-size binary (no variable-length fields) for zero-parse overhead.
//!
//! Event flow:
//!   kbd-driver ──→ input-router ──→ focused client
//!   mouse-driver ─┘       ↑
//!                    focus change
//!   compositor ──────────┘
//!
//! Corresponds to: monomers/input-router/src/main.rs
//! TLA+ spec:      formal/tla/InputRouting.tla

// ---------------------------------------------------------------------------
// Input event types (byte 0 of event message)
// ---------------------------------------------------------------------------

pub const INPUT_TYPE_KEY: u8 = 0x01;
pub const INPUT_TYPE_MOUSE: u8 = 0x02;
pub const INPUT_TYPE_TOUCH: u8 = 0x03;

// ---------------------------------------------------------------------------
// Input-router IPC commands
// ---------------------------------------------------------------------------

/// Register an input device (sent by kbd-driver, mouse-driver).
/// Request: [CMD, device_type:u8, ...]
/// Reply:   [RSP_OK, device_id:u8, ...]
pub const CMD_INPUT_REGISTER_DEVICE: u8 = 0x20;

/// Submit a raw input event (sent by device drivers).
/// Request: [CMD, device_id:u8, event_data...]
/// No reply (fire-and-forget via SYS_SEND for low latency).
pub const CMD_INPUT_SUBMIT_EVENT: u8 = 0x21;

/// Set the focused surface (sent by compositor via SYS_SEND).
/// Message: [CMD, surface_id:u32 LE, owner_pid:u64 LE, ...]
pub const CMD_INPUT_SET_FOCUS: u8 = 0x22;

/// Register a global hotkey (intercepted before dispatch).
/// Request: [CMD, keycode:u16, modifiers:u8, handler_pid:u64, ...]
/// Reply:   [RSP_OK, hotkey_id:u8, ...]
pub const CMD_INPUT_REGISTER_HOTKEY: u8 = 0x23;

/// Read next input event (polled by clients).
/// Request: [CMD, ...]
/// Reply:   [RSP_OK, event_type:u8, event_data...] or [RSP_NO_EVENT]
pub const CMD_INPUT_READ_EVENT: u8 = 0x24;

pub const RSP_INPUT_OK: u8 = 0x00;
pub const RSP_INPUT_NO_EVENT: u8 = 0x01;
pub const RSP_INPUT_INVALID_DEVICE: u8 = 0x02;

// ---------------------------------------------------------------------------
// Key event (8 bytes in IPC payload after command byte)
// ---------------------------------------------------------------------------

/// Keyboard event, fits in 8 bytes.
///
/// Wire layout (bytes 1-8 of IPC message after CMD_INPUT_SUBMIT_EVENT):
///   [1]      flags: u8    (bit 0 = pressed, bit 1 = repeat)
///   [2..4]   keycode: u16 LE (Linux keycode space, 0-767)
///   [4]      modifiers: u8 (bit 0=shift, 1=ctrl, 2=alt, 3=meta)
///   [5..8]   timestamp: u24 LE (milliseconds, wraps ~4.6 hours)
#[derive(Debug, Clone, Copy)]
#[repr(C)]
pub struct KeyEvent {
    pub flags: u8,
    pub keycode: u16,
    pub modifiers: u8,
    pub timestamp_lo: u16,
    pub timestamp_hi: u8,
}

impl KeyEvent {
    pub const FLAG_PRESSED: u8 = 1 << 0;
    pub const FLAG_REPEAT: u8 = 1 << 1;

    pub const MOD_SHIFT: u8 = 1 << 0;
    pub const MOD_CTRL: u8 = 1 << 1;
    pub const MOD_ALT: u8 = 1 << 2;
    pub const MOD_META: u8 = 1 << 3;

    pub fn is_pressed(&self) -> bool {
        self.flags & Self::FLAG_PRESSED != 0
    }

    pub fn timestamp_ms(&self) -> u32 {
        self.timestamp_lo as u32 | ((self.timestamp_hi as u32) << 16)
    }
}

// ---------------------------------------------------------------------------
// Mouse event (12 bytes in IPC payload after command byte)
// ---------------------------------------------------------------------------

/// Mouse motion/button event, fits in 12 bytes.
///
/// Wire layout (bytes 1-12 of IPC message):
///   [1]      buttons: u8   (bitmask, bit 0=left, 1=right, 2=middle)
///   [2..4]   dx: i16 LE    (relative motion X)
///   [4..6]   dy: i16 LE    (relative motion Y)
///   [6..8]   scroll_v: i16 LE (vertical scroll, positive = up)
///   [8..10]  scroll_h: i16 LE (horizontal scroll, positive = right)
///   [10..12] timestamp: u16 LE (milliseconds, wraps ~65s)
#[derive(Debug, Clone, Copy)]
#[repr(C)]
pub struct MouseEvent {
    pub buttons: u8,
    pub dx: i16,
    pub dy: i16,
    pub scroll_v: i16,
    pub scroll_h: i16,
    pub timestamp: u16,
}

impl MouseEvent {
    pub const BUTTON_LEFT: u8 = 1 << 0;
    pub const BUTTON_RIGHT: u8 = 1 << 1;
    pub const BUTTON_MIDDLE: u8 = 1 << 2;
}

// ---------------------------------------------------------------------------
// Touch event (16 bytes per contact, max 3 contacts in one message)
// ---------------------------------------------------------------------------

/// Single touch contact, 14 bytes.
///
/// Wire layout:
///   [0]      slot: u8       (contact ID, 0-9)
///   [1]      event: u8      (0=down, 1=move, 2=up)
///   [2..4]   x: u16 LE     (absolute X position)
///   [4..6]   y: u16 LE     (absolute Y position)
///   [6..8]   pressure: u16 LE (0-1023)
///   [8..12]  pad: [u8; 4]   (reserved)
///   [12..14] timestamp: u16 LE
#[derive(Debug, Clone, Copy)]
#[repr(C)]
pub struct TouchContact {
    pub slot: u8,
    pub event: u8,
    pub x: u16,
    pub y: u16,
    pub pressure: u16,
    pub _pad: [u8; 4],
    pub timestamp: u16,
}

impl TouchContact {
    pub const EVENT_DOWN: u8 = 0;
    pub const EVENT_MOVE: u8 = 1;
    pub const EVENT_UP: u8 = 2;
}

// ---------------------------------------------------------------------------
// Accessibility input filters
// ---------------------------------------------------------------------------

/// Filter pipeline ordering (XKB convention):
/// bounce keys → slow keys → sticky keys → keymap → repeat
///
/// Each filter is a pure function: (KeyEvent, &mut State) → Option<KeyEvent>
/// None = event consumed (filtered out).

pub const FILTER_BOUNCE_KEYS: u8 = 0;
pub const FILTER_SLOW_KEYS: u8 = 1;
pub const FILTER_STICKY_KEYS: u8 = 2;
pub const FILTER_KEYMAP: u8 = 3;
pub const FILTER_REPEAT: u8 = 4;

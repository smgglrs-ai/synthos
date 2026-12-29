//! Display Protocol — Typed Scene-Graph Composition
//!
//! Defines the IPC protocol between display clients and the compositor
//! monomer. All commands fit in 64-byte IPC messages. Pixel content is
//! transferred via shared memory buffers, not IPC payload.
//!
//! Protocol flow:
//!   Client → SURFACE_CREATE → Compositor
//!   Client → SET_BUFFER(shm_id, w, h, format) → Compositor
//!   Client → SET_TRANSFORM(x, y, w, h, z) → Compositor
//!   Client (writes pixels to shm buffer)
//!   Client → DAMAGE(rect) → Compositor  (repeatable)
//!   Client → COMMIT → Compositor
//!   Compositor → FRAME_DONE → Client  (async, via SYS_SEND)
//!
//! Buffer ownership:
//!   ClientOwned ──COMMIT──→ CompositorOwned ──FRAME_DONE──→ ClientOwned
//!
//! Corresponds to: monomers/compositor/src/main.rs
//! TLA+ spec:      formal/tla/DisplayProtocol.tla
//! Design doc:     docs/design/display-architecture.md

// ---------------------------------------------------------------------------
// Command opcodes (byte 0 of IPC message)
// ---------------------------------------------------------------------------

/// Create a new surface. Compositor assigns surface_id.
/// Request:  [CMD, 0, 0, 0, ...]
/// Reply:    [RSP_OK, surface_id:u32 LE, 0, ...]
pub const CMD_SURFACE_CREATE: u8 = 0x10;

/// Destroy a surface and release its resources.
/// Request:  [CMD, surface_id:u32 LE, ...]
/// Reply:    [RSP_OK, ...]
pub const CMD_SURFACE_DESTROY: u8 = 0x11;

/// Attach a shared-memory pixel buffer to a surface.
/// Request:  [CMD, surface_id:u32, shm_handle:u32, width:u16, height:u16,
///            stride:u16, format:u8, ...]
/// Reply:    [RSP_OK, ...]
/// Total: 1 + 4 + 4 + 2 + 2 + 2 + 1 = 16 bytes
pub const CMD_SURFACE_SET_BUFFER: u8 = 0x12;

/// Set surface position, size, and z-order in composition space.
/// Request:  [CMD, surface_id:u32, x:i32, y:i32, width:u32, height:u32,
///            z_order:i32, ...]
/// Reply:    [RSP_OK, ...]
/// Total: 1 + 4 + 4 + 4 + 4 + 4 + 4 = 25 bytes
pub const CMD_SURFACE_SET_TRANSFORM: u8 = 0x13;

/// Set surface opacity (0 = transparent, 255 = opaque).
/// Request:  [CMD, surface_id:u32, opacity:u8, ...]
/// Reply:    [RSP_OK, ...]
pub const CMD_SURFACE_SET_OPACITY: u8 = 0x14;

/// Mark a rectangular region as dirty. Accumulates until COMMIT.
/// Request:  [CMD, surface_id:u32, x:u16, y:u16, w:u16, h:u16, ...]
/// Reply:    [RSP_OK, ...]
/// Total: 1 + 4 + 2 + 2 + 2 + 2 = 13 bytes
pub const CMD_SURFACE_DAMAGE: u8 = 0x15;

/// Atomically apply all pending state (buffer, transform, damage).
/// Transfers buffer ownership from client to compositor.
/// Request:  [CMD, surface_id:u32, ...]
/// Reply:    [RSP_OK, ...]
pub const CMD_SURFACE_COMMIT: u8 = 0x16;

/// Set the input region for hit-testing (where clicks count).
/// Request:  [CMD, surface_id:u32, x:u16, y:u16, w:u16, h:u16, ...]
/// Reply:    [RSP_OK, ...]
pub const CMD_SURFACE_SET_INPUT_REGION: u8 = 0x17;

/// Query display output information (resolution, refresh rate).
/// Request:  [CMD, output_index:u8, ...]
/// Reply:    [RSP_OK, width:u32, height:u32, refresh_hz:u16, ...]
pub const CMD_GET_DISPLAY_INFO: u8 = 0x18;

/// Notify client that composition is done and buffer is released.
/// Sent asynchronously from compositor to client via SYS_SEND.
/// Message: [CMD, surface_id:u32, frame_number:u32, timestamp:u64, ...]
pub const CMD_FRAME_DONE: u8 = 0x19;

/// Notify input-router of focus change. Async via SYS_SEND.
/// Message: [CMD, surface_id:u32, owner_pid:u64, ...]
pub const CMD_FOCUS_CHANGED: u8 = 0x1A;

/// Request a hit-test at a point (used by input-router).
/// Request:  [CMD, x:u32, y:u32, ...]
/// Reply:    [RSP_OK, surface_id:u32, owner_pid:u64, ...]
pub const CMD_HIT_TEST: u8 = 0x1B;

/// Notify an app of its assigned window dimensions (fire-and-forget).
/// Sent by desktop-session to app PID after relayout.
/// Message: [CMD, width:u16 LE, height:u16 LE]
pub const CMD_CONFIGURE: u8 = 0x1D;

/// Request immediate recomposition without requiring a surface commit.
/// Sent by desktop-session after relayout to refresh the display.
/// Request:  [CMD]
/// Reply:    [RSP_OK]
pub const CMD_RECOMPOSE: u8 = 0x1E;

// ---------------------------------------------------------------------------
// Response codes (byte 0 of reply)
// ---------------------------------------------------------------------------

pub const RSP_OK: u8 = 0x00;
pub const RSP_INVALID_SURFACE: u8 = 0x01;
pub const RSP_INVALID_BUFFER: u8 = 0x02;
pub const RSP_OUT_OF_SURFACES: u8 = 0x03;
pub const RSP_PERMISSION_DENIED: u8 = 0x04;
pub const RSP_INVALID_ARGUMENT: u8 = 0x05;
pub const RSP_UNKNOWN_COMMAND: u8 = 0xFF;

// ---------------------------------------------------------------------------
// Pixel formats
// ---------------------------------------------------------------------------

pub const PIXEL_FORMAT_XRGB8888: u8 = 0x00; // 32-bit, no alpha (opaque)
pub const PIXEL_FORMAT_ARGB8888: u8 = 0x01; // 32-bit, premultiplied alpha
pub const PIXEL_FORMAT_XBGR8888: u8 = 0x02; // 32-bit, BGR, no alpha
pub const PIXEL_FORMAT_R10G10B10A2: u8 = 0x03; // 10-bit color, 2-bit alpha
pub const PIXEL_FORMAT_R16G16B16A16F: u8 = 0x04; // 64-bit float16 HDR

// ---------------------------------------------------------------------------
// Types
// ---------------------------------------------------------------------------

/// Surface identifier, assigned by compositor on creation.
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

/// Damage rectangle (pixel coordinates within a surface buffer).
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

    pub const fn area(&self) -> u32 {
        self.w as u32 * self.h as u32
    }

    pub fn intersects(&self, other: &DamageRect) -> bool {
        self.x < other.x + other.w
            && self.x + self.w > other.x
            && self.y < other.y + other.h
            && self.y + self.h > other.y
    }

    pub fn union(&self, other: &DamageRect) -> DamageRect {
        let x = if self.x < other.x { self.x } else { other.x };
        let y = if self.y < other.y { self.y } else { other.y };
        let x2 = if self.x + self.w > other.x + other.w {
            self.x + self.w
        } else {
            other.x + other.w
        };
        let y2 = if self.y + self.h > other.y + other.h {
            self.y + self.h
        } else {
            other.y + other.h
        };
        DamageRect {
            x,
            y,
            w: x2 - x,
            h: y2 - y,
        }
    }
}

/// Display output information returned by CMD_GET_DISPLAY_INFO.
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

// ---------------------------------------------------------------------------
// Compositor-internal types (used by monomers/compositor/)
// ---------------------------------------------------------------------------

/// Maximum number of surfaces the compositor tracks.
#[cfg(not(kani))]
pub const MAX_SURFACES: usize = 64;
#[cfg(kani)]
pub const MAX_SURFACES: usize = 4;

/// Maximum number of damage rects accumulated before merging.
#[cfg(not(kani))]
pub const MAX_DAMAGE_RECTS: usize = 32;
#[cfg(kani)]
pub const MAX_DAMAGE_RECTS: usize = 4;

/// Surface state in the compositor's surface table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SurfaceState {
    Free,
    Created,
    Configured,
    Active,
}

/// Surface entry in the compositor's surface table.
#[derive(Debug, Clone, Copy)]
pub struct SurfaceEntry {
    pub id: SurfaceId,
    pub state: SurfaceState,
    pub owner_pid: u64,
    pub owner_session_id: u64,
    pub shm_handle: u32,
    pub buffer_width: u16,
    pub buffer_height: u16,
    pub buffer_stride: u16,
    pub pixel_format: u8,
    pub x: i32,
    pub y: i32,
    pub display_width: u32,
    pub display_height: u32,
    pub z_order: i32,
    pub opacity: u8,
    pub input_region: DamageRect,
    pub committed: bool,
}

impl SurfaceEntry {
    pub const fn free() -> Self {
        SurfaceEntry {
            id: SurfaceId::NONE,
            state: SurfaceState::Free,
            owner_pid: 0,
            owner_session_id: 0,
            shm_handle: 0,
            buffer_width: 0,
            buffer_height: 0,
            buffer_stride: 0,
            pixel_format: 0,
            x: 0,
            y: 0,
            display_width: 0,
            display_height: 0,
            z_order: 0,
            opacity: 255,
            input_region: DamageRect {
                x: 0,
                y: 0,
                w: 0,
                h: 0,
            },
            committed: false,
        }
    }
}

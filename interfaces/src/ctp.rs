//! Capability Tunnel Protocol (CTP) — Wire Format and Types
//!
//! CTP carries capability-scoped IPC over a secure channel. The protocol
//! uses a custom verified secure channel instead of TLS:
//!   - ML-KEM-768 ephemeral key exchange (FIPS 203)
//!   - ML-DSA-44 capability token authentication (FIPS 204)
//!   - AES-256-GCM record encryption (Phase 3)
//!   - Fixed algorithms — no cipher negotiation
//!
//! Frame layout:
//!   [length:u32 LE][channel:u8][payload:N bytes]
//!
//! Channels:
//!   0 — Control (handshake, heartbeat, capability negotiation)
//!   1 — IPC (typed 64-byte messages, same as local)
//!   2 — Display (surface protocol, future)
//!   3 — Input (keyboard/mouse events, future)
//!   4 — Bulk (file transfer, future)
//!
//! Handshake (unencrypted phase, before record encryption):
//!   Client → HELLO(version, client_random)
//!   Server → HELLO_REPLY(version, server_random)
//!   Client → TOKEN(capability_token)
//!   Server → TOKEN_ACCEPT(session_id) | TOKEN_REJECT(reason)
//!   — channel ready for IPC —
//!
//! Corresponds to: monomers/ctp-server/src/main.rs
//! TLA+ spec:      formal/tla/CTPHandshake.tla

// ---------------------------------------------------------------------------
// Frame constants
// ---------------------------------------------------------------------------

pub const CTP_VERSION: u16 = 1;
pub const CTP_FRAME_HEADER_SIZE: usize = 5; // length(4) + channel(1)
pub const CTP_MAX_PAYLOAD: usize = 4096;

// ---------------------------------------------------------------------------
// Channel IDs
// ---------------------------------------------------------------------------

pub const CHANNEL_CONTROL: u8 = 0;
pub const CHANNEL_IPC: u8 = 1;
pub const CHANNEL_DISPLAY: u8 = 2;
pub const CHANNEL_INPUT: u8 = 3;
pub const CHANNEL_BULK: u8 = 4;

// ---------------------------------------------------------------------------
// Control channel message types (byte 0 of control payload)
// ---------------------------------------------------------------------------

pub const CTRL_HELLO: u8 = 0x01;
pub const CTRL_HELLO_REPLY: u8 = 0x02;
pub const CTRL_TOKEN: u8 = 0x03;
pub const CTRL_TOKEN_ACCEPT: u8 = 0x04;
pub const CTRL_TOKEN_REJECT: u8 = 0x05;
pub const CTRL_HEARTBEAT: u8 = 0x06;
pub const CTRL_HEARTBEAT_ACK: u8 = 0x07;
pub const CTRL_DISCONNECT: u8 = 0x08;

// ---------------------------------------------------------------------------
// Token rejection reasons
// ---------------------------------------------------------------------------

pub const REJECT_INVALID_SIGNATURE: u8 = 0x01;
pub const REJECT_EXPIRED: u8 = 0x02;
pub const REJECT_UNKNOWN_SUBJECT: u8 = 0x03;
pub const REJECT_SCOPE_DENIED: u8 = 0x04;

// ---------------------------------------------------------------------------
// IPC channel message types
// ---------------------------------------------------------------------------

/// IPC request: client wants to send an IPC message to a service.
/// Payload: [type(1), target_service(16), ipc_data(64)]
pub const IPC_REQUEST: u8 = 0x10;

/// IPC response: server returns the IPC reply.
/// Payload: [type(1), status(1), ipc_data(64)]
pub const IPC_RESPONSE: u8 = 0x11;

/// IPC async: server forwards an async message to client.
/// Payload: [type(1), from_service(16), ipc_data(64)]
pub const IPC_ASYNC: u8 = 0x12;

// ---------------------------------------------------------------------------
// CTP Frame
// ---------------------------------------------------------------------------

/// Parsed CTP frame header.
#[derive(Debug, Clone, Copy)]
pub struct FrameHeader {
    pub length: u32,
    pub channel: u8,
}

impl FrameHeader {
    pub fn parse(data: &[u8]) -> Option<Self> {
        if data.len() < CTP_FRAME_HEADER_SIZE {
            return None;
        }
        let length = u32::from_le_bytes([data[0], data[1], data[2], data[3]]);
        let channel = data[4];
        if length as usize > CTP_MAX_PAYLOAD || channel > CHANNEL_BULK {
            return None;
        }
        Some(FrameHeader { length, channel })
    }

    pub fn encode(&self, buf: &mut [u8]) {
        if buf.len() < CTP_FRAME_HEADER_SIZE {
            return;
        }
        buf[0..4].copy_from_slice(&self.length.to_le_bytes());
        buf[4] = self.channel;
    }
}

// ---------------------------------------------------------------------------
// Capability Token
// ---------------------------------------------------------------------------

pub const MAX_TOKEN_SERVICES: usize = 8;
pub const MAX_TOKEN_SUBJECT: usize = 32;

/// Capability token — presented by client during handshake.
/// In Phase 3, this will be signed with ML-DSA-44.
#[derive(Clone, Copy)]
pub struct CapabilityToken {
    /// Subject identifier (e.g., "alice", zero-padded)
    pub subject: [u8; MAX_TOKEN_SUBJECT],
    /// Services this token grants access to
    pub services: [[u8; 16]; MAX_TOKEN_SERVICES],
    pub service_count: u8,
    /// Issued-at timestamp (unix seconds)
    pub issued_at: u64,
    /// Expiry timestamp (unix seconds, 0 = no expiry)
    pub expires_at: u64,
}

impl CapabilityToken {
    pub const fn empty() -> Self {
        CapabilityToken {
            subject: [0; MAX_TOKEN_SUBJECT],
            services: [[0; 16]; MAX_TOKEN_SERVICES],
            service_count: 0,
            issued_at: 0,
            expires_at: 0,
        }
    }

    pub const WIRE_SIZE: usize = MAX_TOKEN_SUBJECT + MAX_TOKEN_SERVICES * 16 + 1 + 8 + 8;

    pub fn parse(data: &[u8]) -> Option<Self> {
        if data.len() < Self::WIRE_SIZE {
            return None;
        }
        let mut token = Self::empty();
        token.subject.copy_from_slice(&data[0..MAX_TOKEN_SUBJECT]);
        let svc_count = data[MAX_TOKEN_SUBJECT];
        if svc_count as usize > MAX_TOKEN_SERVICES {
            return None;
        }
        token.service_count = svc_count;
        let svc_start = MAX_TOKEN_SUBJECT + 1;
        for i in 0..svc_count as usize {
            let off = svc_start + i * 16;
            token.services[i].copy_from_slice(&data[off..off + 16]);
        }
        let ts_start = svc_start + MAX_TOKEN_SERVICES * 16;
        token.issued_at = u64::from_le_bytes([
            data[ts_start],
            data[ts_start + 1],
            data[ts_start + 2],
            data[ts_start + 3],
            data[ts_start + 4],
            data[ts_start + 5],
            data[ts_start + 6],
            data[ts_start + 7],
        ]);
        token.expires_at = u64::from_le_bytes([
            data[ts_start + 8],
            data[ts_start + 9],
            data[ts_start + 10],
            data[ts_start + 11],
            data[ts_start + 12],
            data[ts_start + 13],
            data[ts_start + 14],
            data[ts_start + 15],
        ]);
        Some(token)
    }

    pub fn encode(&self, buf: &mut [u8]) {
        if buf.len() < Self::WIRE_SIZE {
            return;
        }
        buf[0..MAX_TOKEN_SUBJECT].copy_from_slice(&self.subject);
        buf[MAX_TOKEN_SUBJECT] = self.service_count;
        let svc_start = MAX_TOKEN_SUBJECT + 1;
        for i in 0..MAX_TOKEN_SERVICES {
            let off = svc_start + i * 16;
            buf[off..off + 16].copy_from_slice(&self.services[i]);
        }
        let ts_start = svc_start + MAX_TOKEN_SERVICES * 16;
        buf[ts_start..ts_start + 8].copy_from_slice(&self.issued_at.to_le_bytes());
        buf[ts_start + 8..ts_start + 16].copy_from_slice(&self.expires_at.to_le_bytes());
    }

    pub fn has_service(&self, name: &[u8]) -> bool {
        let name_len = name.len().min(16);
        for i in 0..self.service_count as usize {
            let svc = &self.services[i];
            let svc_len = svc.iter().position(|&b| b == 0).unwrap_or(16);
            if svc_len == name_len && &svc[..svc_len] == &name[..name_len] {
                return true;
            }
        }
        false
    }
}

// ---------------------------------------------------------------------------
// Handshake messages
// ---------------------------------------------------------------------------

/// HELLO: client → server
#[derive(Clone, Copy)]
pub struct Hello {
    pub version: u16,
    pub client_random: [u8; 32],
}

impl Hello {
    pub const WIRE_SIZE: usize = 1 + 2 + 32; // type + version + random

    pub fn parse(data: &[u8]) -> Option<Self> {
        if data.len() < Self::WIRE_SIZE || data[0] != CTRL_HELLO {
            return None;
        }
        let version = u16::from_le_bytes([data[1], data[2]]);
        let mut client_random = [0u8; 32];
        client_random.copy_from_slice(&data[3..35]);
        Some(Hello {
            version,
            client_random,
        })
    }

    pub fn encode(&self, buf: &mut [u8]) {
        if buf.len() < Self::WIRE_SIZE {
            return;
        }
        buf[0] = CTRL_HELLO;
        buf[1..3].copy_from_slice(&self.version.to_le_bytes());
        buf[3..35].copy_from_slice(&self.client_random);
    }
}

/// HELLO_REPLY: server → client
#[derive(Clone, Copy)]
pub struct HelloReply {
    pub version: u16,
    pub server_random: [u8; 32],
}

impl HelloReply {
    pub const WIRE_SIZE: usize = 1 + 2 + 32;

    pub fn parse(data: &[u8]) -> Option<Self> {
        if data.len() < Self::WIRE_SIZE || data[0] != CTRL_HELLO_REPLY {
            return None;
        }
        let version = u16::from_le_bytes([data[1], data[2]]);
        let mut server_random = [0u8; 32];
        server_random.copy_from_slice(&data[3..35]);
        Some(HelloReply {
            version,
            server_random,
        })
    }

    pub fn encode(&self, buf: &mut [u8]) {
        if buf.len() < Self::WIRE_SIZE {
            return;
        }
        buf[0] = CTRL_HELLO_REPLY;
        buf[1..3].copy_from_slice(&self.version.to_le_bytes());
        buf[3..35].copy_from_slice(&self.server_random);
    }
}

// ---------------------------------------------------------------------------
// Handshake state machine
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HandshakeState {
    AwaitHello,
    AwaitToken,
    Established,
    Rejected,
    Disconnected,
}

impl HandshakeState {
    pub fn is_established(&self) -> bool {
        *self == HandshakeState::Established
    }
}

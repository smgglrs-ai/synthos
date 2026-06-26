//! CTP Protocol Verified Algorithms
//!
//! Frame parsing bounds, token validation, handshake state transitions.
//! Corresponds to: interfaces/src/ctp.rs
//! TLA+ spec:      formal/tla/CTPHandshake.tla

pub const CTP_FRAME_HEADER_SIZE: usize = 5;
pub const CTP_MAX_PAYLOAD: usize = 4096;
pub const MAX_TOKEN_SUBJECT: usize = 32;
pub const MAX_TOKEN_SERVICES: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HandshakeState {
    AwaitHello,
    AwaitToken,
    Established,
    Rejected,
    Disconnected,
}

pub fn handshake_transition(state: HandshakeState, msg_type: u8) -> HandshakeState {
    match (state, msg_type) {
        (HandshakeState::AwaitHello, 0x01) => HandshakeState::AwaitToken,  // HELLO
        (HandshakeState::AwaitToken, 0x03) => HandshakeState::Established, // TOKEN (accepted)
        (HandshakeState::Established, 0x08) => HandshakeState::Disconnected, // DISCONNECT
        (_, 0x08) => HandshakeState::Disconnected,
        _ => HandshakeState::Rejected,
    }
}

pub fn frame_header_valid(length: u32, channel: u8) -> bool {
    (length as usize) <= CTP_MAX_PAYLOAD && channel <= 4
}

pub fn token_service_check(
    token_services: &[[u8; 16]; MAX_TOKEN_SERVICES],
    service_count: u8,
    target: &[u8; 16],
) -> bool {
    let target_len = target.iter().position(|&b| b == 0).unwrap_or(16);
    if target_len == 0 { return false; }

    let mut i = 0;
    while i < service_count as usize && i < MAX_TOKEN_SERVICES {
        let svc = &token_services[i];
        let svc_len = svc.iter().position(|&b| b == 0).unwrap_or(16);
        if svc_len == target_len {
            let mut eq = true;
            let mut j = 0;
            while j < svc_len {
                if svc[j] != target[j] { eq = false; break; }
                j += 1;
            }
            if eq { return true; }
        }
        i += 1;
    }
    false
}

#[cfg(kani)]
mod proofs {
    use super::*;

    #[kani::proof]
    fn handshake_starts_at_await_hello() {
        let state = HandshakeState::AwaitHello;
        // Only HELLO (0x01) advances to AwaitToken
        assert_eq!(handshake_transition(state, 0x01), HandshakeState::AwaitToken);
        // Anything else → Rejected
        let other: u8 = kani::any();
        kani::assume(other != 0x01 && other != 0x08);
        assert_eq!(handshake_transition(state, other), HandshakeState::Rejected);
    }

    #[kani::proof]
    fn handshake_token_advances_to_established() {
        let state = HandshakeState::AwaitToken;
        assert_eq!(handshake_transition(state, 0x03), HandshakeState::Established);
    }

    #[kani::proof]
    fn handshake_disconnect_from_any_state() {
        let state: u8 = kani::any();
        kani::assume(state < 5);
        let s = match state {
            0 => HandshakeState::AwaitHello,
            1 => HandshakeState::AwaitToken,
            2 => HandshakeState::Established,
            3 => HandshakeState::Rejected,
            _ => HandshakeState::Disconnected,
        };
        assert_eq!(handshake_transition(s, 0x08), HandshakeState::Disconnected);
    }

    #[kani::proof]
    fn frame_header_rejects_oversized() {
        let length: u32 = kani::any();
        let channel: u8 = kani::any();
        kani::assume(length as usize > CTP_MAX_PAYLOAD);
        assert!(!frame_header_valid(length, channel));
    }

    #[kani::proof]
    fn frame_header_rejects_bad_channel() {
        let length: u32 = kani::any();
        kani::assume((length as usize) <= CTP_MAX_PAYLOAD);
        let channel: u8 = kani::any();
        kani::assume(channel > 4);
        assert!(!frame_header_valid(length, channel));
    }

    #[kani::proof]
    fn frame_header_accepts_valid() {
        let length: u32 = kani::any();
        let channel: u8 = kani::any();
        kani::assume((length as usize) <= CTP_MAX_PAYLOAD);
        kani::assume(channel <= 4);
        assert!(frame_header_valid(length, channel));
    }

    #[kani::proof]
    fn token_service_empty_target_denied() {
        let services = [[0u8; 16]; MAX_TOKEN_SERVICES];
        let target = [0u8; 16]; // empty name
        assert!(!token_service_check(&services, 1, &target));
    }

    #[kani::proof]
    fn token_service_match_found() {
        let mut services = [[0u8; 16]; MAX_TOKEN_SERVICES];
        services[0] = *b"fs\0\0\0\0\0\0\0\0\0\0\0\0\0\0";
        let target = *b"fs\0\0\0\0\0\0\0\0\0\0\0\0\0\0";
        assert!(token_service_check(&services, 1, &target));
    }

    #[kani::proof]
    fn token_service_no_match() {
        let mut services = [[0u8; 16]; MAX_TOKEN_SERVICES];
        services[0] = *b"fs\0\0\0\0\0\0\0\0\0\0\0\0\0\0";
        let target = *b"net0\0\0\0\0\0\0\0\0\0\0\0\0";
        assert!(!token_service_check(&services, 1, &target));
    }
}

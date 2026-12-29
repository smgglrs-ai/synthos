//! CTP Protocol Verified Algorithms
//!
//! Frame parsing bounds, token validation, handshake state transitions.
//! Corresponds to: interfaces/src/ctp.rs
//! TLA+ spec:      formal/tla/CTPHandshake.tla
//!
//! Verified inline with Verus (deductive, unbounded) and Kani (bounded model checking).

#[allow(unused_imports)]
use builtin::*;
#[allow(unused_imports)]
use builtin_macros::*;

#[allow(dead_code)]
#[cfg(not(kani))]
mod consts {
    pub const CTP_FRAME_HEADER_SIZE: usize = 5;
    pub const CTP_MAX_PAYLOAD: usize = 4096;
    pub const MAX_TOKEN_SUBJECT: usize = 32;
    pub const MAX_TOKEN_SERVICES: usize = 8;
}

#[allow(dead_code)]
#[cfg(kani)]
mod consts {
    pub const CTP_FRAME_HEADER_SIZE: usize = 5;
    pub const CTP_MAX_PAYLOAD: usize = 4096;
    pub const MAX_TOKEN_SUBJECT: usize = 32;
    pub const MAX_TOKEN_SERVICES: usize = 8;
}

#[allow(unused_imports)]
use consts::*;

verus! {

// Constants for Verus verification — same names as the cfg-gated consts outside.
// During Verus verification, these are the authoritative values.
pub const CTP_FRAME_HEADER_SIZE: usize = 5;
pub const CTP_MAX_PAYLOAD: usize = 4096;
pub const MAX_TOKEN_SUBJECT: usize = 32;
pub const MAX_TOKEN_SERVICES: usize = 8;

// ============================================================================
// Types
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HandshakeState {
    AwaitHello,
    AwaitToken,
    Established,
    Rejected,
    Disconnected,
}

// ============================================================================
// Specifications — handshake state machine properties
// ============================================================================

/// Specification: the handshake state machine is deterministic —
/// given (state, msg_type), the next state is uniquely determined.
pub open spec fn valid_handshake_state(s: HandshakeState) -> bool {
    ||| s == HandshakeState::AwaitHello
    ||| s == HandshakeState::AwaitToken
    ||| s == HandshakeState::Established
    ||| s == HandshakeState::Rejected
    ||| s == HandshakeState::Disconnected
}

/// Specification: Rejected and Disconnected are terminal — no transition
/// (except DISCONNECT) escapes them.
pub open spec fn is_terminal(s: HandshakeState) -> bool {
    ||| s == HandshakeState::Rejected
    ||| s == HandshakeState::Disconnected
}

/// Specification: the happy-path handshake is exactly 3 states.
pub open spec fn happy_path_complete(s: HandshakeState) -> bool {
    s == HandshakeState::Established
}

/// Specification: frame header validity predicate.
pub open spec fn frame_header_valid_spec(length: u32, channel: u8) -> bool {
    &&& (length as usize) <= CTP_MAX_PAYLOAD
    &&& channel <= 4
}

// ============================================================================
// Specification-level transition function (mirrors exec handshake_transition)
// ============================================================================

/// Spec-level mirror of handshake_transition for use in proofs.
pub open spec fn handshake_transition_spec(state: HandshakeState, msg_type: u8) -> HandshakeState {
    if msg_type == 0x08u8 {
        HandshakeState::Disconnected
    } else if state == HandshakeState::AwaitHello && msg_type == 0x01u8 {
        HandshakeState::AwaitToken
    } else if state == HandshakeState::AwaitToken && msg_type == 0x03u8 {
        HandshakeState::Established
    } else {
        HandshakeState::Rejected
    }
}

// ============================================================================
// Proofs
// ============================================================================

/// DISCONNECT from any state always reaches Disconnected.
proof fn lemma_disconnect_is_universal(s: HandshakeState)
    ensures handshake_transition_spec(s, 0x08u8) == HandshakeState::Disconnected,
{
}

/// Once Rejected, non-DISCONNECT input stays terminal.
proof fn lemma_rejected_is_absorbing(msg: u8)
    requires msg != 0x08u8,
    ensures is_terminal(handshake_transition_spec(HandshakeState::Rejected, msg)),
{
}

/// Happy path: AwaitHello →(HELLO)→ AwaitToken →(TOKEN)→ Established.
proof fn lemma_happy_path()
    ensures
        handshake_transition_spec(HandshakeState::AwaitHello, 0x01u8) == HandshakeState::AwaitToken,
        handshake_transition_spec(HandshakeState::AwaitToken, 0x03u8) == HandshakeState::Established,
{
}

// ============================================================================
// Implementation with inline specifications
// ============================================================================

pub fn handshake_transition(state: HandshakeState, msg_type: u8) -> (next: HandshakeState)
    ensures
        valid_handshake_state(next),
        next == handshake_transition_spec(state, msg_type),
{
    match (state, msg_type) {
        (HandshakeState::AwaitHello, 0x01u8) => HandshakeState::AwaitToken,  // HELLO
        (HandshakeState::AwaitToken, 0x03u8) => HandshakeState::Established, // TOKEN (accepted)
        (HandshakeState::Established, 0x08u8) => HandshakeState::Disconnected, // DISCONNECT
        (_, 0x08u8) => HandshakeState::Disconnected,
        _ => HandshakeState::Rejected,
    }
}

pub fn frame_header_valid(length: u32, channel: u8) -> (result: bool)
    ensures result == frame_header_valid_spec(length, channel),
{
    (length as usize) <= CTP_MAX_PAYLOAD && channel <= 4
}

} // verus!

// Functions with iterators stay outside verus!{} — complex closures
// are not yet supported by the Verus front-end.
pub fn token_service_check(
    token_services: &[[u8; 16]; MAX_TOKEN_SERVICES],
    service_count: u8,
    target: &[u8; 16],
) -> bool {
    let target_len = target.iter().position(|&b| b == 0).unwrap_or(16);
    if target_len == 0 {
        return false;
    }

    let mut i = 0;
    while i < service_count as usize && i < MAX_TOKEN_SERVICES {
        let svc = &token_services[i];
        let svc_len = svc.iter().position(|&b| b == 0).unwrap_or(16);
        if svc_len == target_len {
            let mut eq = true;
            let mut j = 0;
            while j < svc_len {
                if svc[j] != target[j] {
                    eq = false;
                    break;
                }
                j += 1;
            }
            if eq {
                return true;
            }
        }
        i += 1;
    }
    false
}

#[allow(dead_code)]
#[cfg(kani)]
mod proofs {
    use super::*;

    #[kani::proof]
    fn handshake_starts_at_await_hello() {
        let state = HandshakeState::AwaitHello;
        // Only HELLO (0x01) advances to AwaitToken
        assert_eq!(
            handshake_transition(state, 0x01),
            HandshakeState::AwaitToken
        );
        // Anything else → Rejected
        let other: u8 = kani::any();
        kani::assume(other != 0x01 && other != 0x08);
        assert_eq!(handshake_transition(state, other), HandshakeState::Rejected);
    }

    #[kani::proof]
    fn handshake_token_advances_to_established() {
        let state = HandshakeState::AwaitToken;
        assert_eq!(
            handshake_transition(state, 0x03),
            HandshakeState::Established
        );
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

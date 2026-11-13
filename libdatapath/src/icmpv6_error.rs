//! ICMPv6 error construction (RFC 4443) — the IPv6 counterpart of
//! [`crate::icmp_error`].
//!
//! Pure builder: given the offending frame, writes a complete
//! destination-unreachable or time-exceeded error into a caller buffer.
//! Like the ICMPv4 builder it quotes the beginning of the original
//! packet — the full 40-byte IPv6 header plus 8 bytes of payload —
//! rather than up to the 1280-byte IPv6 minimum MTU (a documented
//! limitation: the fixed quote keeps generated errors within the
//! router's 128-byte out buffer).
//!
//! Suppression rules (RFC 4443 §2.4): no error is generated when the
//! router has no configured IPv6 address, or when the offending packet
//! was destined to a multicast address. (The further exceptions —
//! errors about errors, extension-header truncation — are future
//! work; this slice generates no errors about ICMPv6 messages at all.)

use crate::ipv4::ETH_HDR_LEN;
use crate::ipv6::{
    icmpv6_checksum, NEXT_HEADER_ICMP6, OFF_DST, OFF_HOP_LIMIT, OFF_NEXT_HEADER, OFF_SRC,
    IPV6_FRAME_MIN,
};

/// Ethernet + fixed IPv6 header + ICMPv6 error header.
const ERROR_HDR: usize = ETH_HDR_LEN + 40 + 8;
/// Bytes of the offending packet quoted in the error: its full IPv6
/// header plus 8 bytes of payload (the ICMPv4 quoting convention).
const QUOTE_MAX: usize = 40 + 8;
/// Largest generated error frame.
pub const ERROR_FRAME_MAX: usize = ERROR_HDR + QUOTE_MAX;

/// Hop limit for generated errors (RFC 4443 §3.1 does not mandate one;
/// 64 matches the ICMPv4 builder).
const ERROR_HOP_LIMIT: u8 = 64;

/// ICMPv6 message types generated here.
pub const ICMPV6_DEST_UNREACHABLE: u8 = 1;
pub const ICMPV6_TIME_EXCEEDED: u8 = 3;

/// The errors this router reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icmpv6Error {
    /// No route to destination (RFC 4443 §3.1, code 0).
    NoRoute,
    /// Hop limit exceeded in transit (RFC 4443 §3.3, code 0).
    HopLimitExceeded,
}

impl Icmpv6Error {
    /// (type, code) pair on the wire.
    pub const fn type_code(self) -> (u8, u8) {
        match self {
            Icmpv6Error::NoRoute => (ICMPV6_DEST_UNREACHABLE, 0),
            Icmpv6Error::HopLimitExceeded => (ICMPV6_TIME_EXCEEDED, 0),
        }
    }
}

/// Build an ICMPv6 error response to `original` into `out_buf`.
///
/// Returns the total frame length, or None when the error must not be
/// generated: `original` is not a valid IPv6 frame, the router has no
/// configured IPv6 address, the offending destination was multicast
/// (RFC 4443 §2.4 (e)), or `out_buf` is too small.
pub fn build_icmpv6_error(
    original: &[u8],
    error: Icmpv6Error,
    our_mac: &[u8; 6],
    our_ip6: &[u8; 16],
    out_buf: &mut [u8],
) -> Option<usize> {
    if original.len() < IPV6_FRAME_MIN {
        return None;
    }
    let info = crate::ipv6::parse(original)?;
    if *our_ip6 == crate::ndp::UNSPECIFIED {
        return None;
    }
    if info.dst_ip[0] == 0xFF {
        // Multicast destination: never answered.
        return None;
    }

    // Quote as much of the original packet as the convention allows.
    let quote = (original.len() - ETH_HDR_LEN).min(QUOTE_MAX);
    let total = ERROR_HDR + quote;
    if out_buf.len() < total {
        return None;
    }

    // Ethernet: back to the original sender, from us.
    let mut i = 0;
    while i < 6 {
        out_buf[i] = original[6 + i];
        out_buf[6 + i] = our_mac[i];
        i += 1;
    }
    out_buf[12] = 0x86;
    out_buf[13] = 0xDD;

    // Fixed IPv6 header.
    out_buf[14] = 0x60;
    let payload_len = (8 + quote) as u16;
    out_buf[18] = (payload_len >> 8) as u8;
    out_buf[19] = payload_len as u8;
    out_buf[OFF_NEXT_HEADER] = NEXT_HEADER_ICMP6;
    out_buf[OFF_HOP_LIMIT] = ERROR_HOP_LIMIT;
    i = 0;
    while i < 16 {
        out_buf[OFF_SRC + i] = our_ip6[i];
        out_buf[OFF_DST + i] = info.src_ip[i];
        i += 1;
    }

    // ICMPv6 header: type, code, checksum (below), 4 unused bytes.
    let (icmp_type, icmp_code) = error.type_code();
    let body = ETH_HDR_LEN + 40;
    out_buf[body] = icmp_type;
    out_buf[body + 1] = icmp_code;
    out_buf[body + 2] = 0;
    out_buf[body + 3] = 0;
    out_buf[body + 4] = 0;
    out_buf[body + 5] = 0;
    out_buf[body + 6] = 0;
    out_buf[body + 7] = 0;

    // Quoted original packet.
    i = 0;
    while i < quote {
        out_buf[body + 8 + i] = original[ETH_HDR_LEN + i];
        i += 1;
    }

    // Checksum over the whole ICMPv6 message with its pseudo-header.
    let checksum = icmpv6_checksum(
        our_ip6,
        &info.src_ip,
        payload_len as u32,
        NEXT_HEADER_ICMP6,
        &out_buf[body..total],
    );
    out_buf[body + 2] = (checksum >> 8) as u8;
    out_buf[body + 3] = checksum as u8;

    Some(total)
}

#[cfg(kani)]
mod verification {
    use super::*;

    const OUR_MAC: [u8; 6] = [0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF];
    const OUR_IP6: [u8; 16] = [
        0x20, 0x01, 0x0D, 0xB8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1,
    ];
    const SRC_MAC: [u8; 6] = [0x11, 0x22, 0x33, 0x44, 0x55, 0x66];
    const SRC_IP6: [u8; 16] = [
        0x20, 0x01, 0x0D, 0xB8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2,
    ];
    const DST_IP6: [u8; 16] = [
        0x20, 0x01, 0x48, 0x60, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x88,
    ];

    /// A 62-byte transit frame: fixed header plus 8 payload bytes, so a
    /// generated error quotes the full convention (header + 8).
    fn make_offending() -> [u8; 62] {
        let mut frame = [0u8; 62];
        frame[0..6].copy_from_slice(&[0x00, 0x11, 0x22, 0x33, 0x44, 0x55]);
        frame[6..12].copy_from_slice(&SRC_MAC);
        frame[12] = 0x86;
        frame[13] = 0xDD;
        frame[14] = 0x60;
        frame[18] = 0; // payload length hi
        frame[19] = 8; // payload length lo
        frame[20] = 59; // no next header
        frame[21] = 1; // hop limit 1
        frame[OFF_SRC..OFF_SRC + 16].copy_from_slice(&SRC_IP6);
        frame[OFF_DST..OFF_DST + 16].copy_from_slice(&DST_IP6);
        // 8 bytes of payload.
        frame[54] = 0xC0;
        frame[55] = 0x01;
        frame[56] = 0x00;
        frame[57] = 0x50;
        frame[58] = 0x00;
        frame[59] = 0x00;
        frame[60] = 0x00;
        frame[61] = 0x01;
        frame
    }

    /// The ICMPv6 checksum of a generated error sums to zero over its
    /// pseudo-header (the classic verification identity).
    fn error_checksum_valid(out: &[u8], total: usize) -> bool {
        let info = match crate::ipv6::parse(&out[..total]) {
            Some(i) => i,
            None => return false,
        };
        let body = ETH_HDR_LEN + 40;
        icmpv6_checksum(
            &info.src_ip,
            &info.dst_ip,
            (total - body) as u32,
            NEXT_HEADER_ICMP6,
            &out[body..total],
        ) == 0
    }

    #[kani::proof]
    #[kani::unwind(56)]
    fn verify_no_route_error_well_formed() {
        let frame = make_offending();
        let mut out = [0u8; ERROR_FRAME_MAX];
        let total =
            build_icmpv6_error(&frame, Icmpv6Error::NoRoute, &OUR_MAC, &OUR_IP6, &mut out)
                .unwrap();
        // Fixed header + the full convention quote (48 bytes).
        assert!(total == ERROR_FRAME_MAX);
        assert!(out[54] == ICMPV6_DEST_UNREACHABLE && out[55] == 0);
        assert!(error_checksum_valid(&out, total));
        // Back to the sender (the original's source MAC), from us.
        assert!(out[0..6] == SRC_MAC);
        assert!(out[6..12] == OUR_MAC);
        assert!(out[OFF_SRC..OFF_SRC + 16] == OUR_IP6);
        assert!(out[OFF_DST..OFF_DST + 16] == SRC_IP6);
        assert!(out[OFF_HOP_LIMIT] == ERROR_HOP_LIMIT);
        assert!(out[OFF_NEXT_HEADER] == NEXT_HEADER_ICMP6);
        // Payload length covers the ICMPv6 message (8 + 48).
        assert!(out[18] == 0 && out[19] == 56);
    }

    #[kani::proof]
    #[kani::unwind(56)]
    fn verify_hop_limit_error_well_formed() {
        let frame = make_offending();
        let mut out = [0u8; ERROR_FRAME_MAX];
        let total = build_icmpv6_error(
            &frame,
            Icmpv6Error::HopLimitExceeded,
            &OUR_MAC,
            &OUR_IP6,
            &mut out,
        )
        .unwrap();
        assert!(total == ERROR_FRAME_MAX);
        assert!(out[54] == ICMPV6_TIME_EXCEEDED && out[55] == 0);
        assert!(error_checksum_valid(&out, total));
    }

    /// The quote is the original packet verbatim, from its IPv6 header.
    #[kani::proof]
    #[kani::unwind(56)]
    fn verify_error_quotes_original() {
        let frame = make_offending();
        let mut out = [0u8; ERROR_FRAME_MAX];
        let total =
            build_icmpv6_error(&frame, Icmpv6Error::NoRoute, &OUR_MAC, &OUR_IP6, &mut out)
                .unwrap();
        let mut i = 0;
        while i < QUOTE_MAX {
            assert!(out[62 + i] == frame[14 + i]);
            i += 1;
        }
        assert!(total == 62 + QUOTE_MAX);
    }

    /// A header-only original quotes only its 40-byte header.
    #[kani::proof]
    #[kani::unwind(56)]
    fn verify_short_original_quotes_what_fits() {
        let frame = make_offending();
        let mut out = [0u8; ERROR_FRAME_MAX];
        let total = build_icmpv6_error(
            &frame[..54],
            Icmpv6Error::NoRoute,
            &OUR_MAC,
            &OUR_IP6,
            &mut out,
        )
        .unwrap();
        assert!(total == ERROR_HDR + 40);
        let mut i = 0;
        while i < 40 {
            assert!(out[62 + i] == frame[14 + i]);
            i += 1;
        }
    }

    /// No configured address: no error.
    #[kani::proof]
    #[kani::unwind(56)]
    fn verify_error_suppressed_without_address() {
        let frame = make_offending();
        let mut out = [0u8; ERROR_FRAME_MAX];
        assert!(
            build_icmpv6_error(
                &frame,
                Icmpv6Error::NoRoute,
                &OUR_MAC,
                &crate::ndp::UNSPECIFIED,
                &mut out
            )
            .is_none()
        );
    }

    /// Multicast destination: no error (RFC 4443 §2.4 (e)).
    #[kani::proof]
    #[kani::unwind(56)]
    fn verify_error_suppressed_for_multicast() {
        let mut frame = make_offending();
        frame[OFF_DST] = 0xFF;
        frame[OFF_DST + 1] = 0x02;
        let mut out = [0u8; ERROR_FRAME_MAX];
        assert!(
            build_icmpv6_error(&frame, Icmpv6Error::NoRoute, &OUR_MAC, &OUR_IP6, &mut out)
                .is_none()
        );
    }

    /// Buffer too small: no error rather than a truncated frame.
    #[kani::proof]
    #[kani::unwind(56)]
    fn verify_error_buffer_too_small() {
        let frame = make_offending();
        let mut out = [0u8; ERROR_FRAME_MAX - 1];
        assert!(
            build_icmpv6_error(&frame, Icmpv6Error::NoRoute, &OUR_MAC, &OUR_IP6, &mut out)
                .is_none()
        );
    }

    /// A non-IPv6 original is rejected.
    #[kani::proof]
    #[kani::unwind(56)]
    fn verify_error_rejects_non_ipv6() {
        let mut frame = make_offending();
        frame[13] = 0x00; // IPv4 ethertype
        let mut out = [0u8; ERROR_FRAME_MAX];
        assert!(
            build_icmpv6_error(&frame, Icmpv6Error::NoRoute, &OUR_MAC, &OUR_IP6, &mut out)
                .is_none()
        );
    }
}

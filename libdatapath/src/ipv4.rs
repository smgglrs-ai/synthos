//! IPv4 header primitives — parse, checksum, forwarding rewrite.
//!
//! Pure functions over `&[u8]` frames (Ethernet header included). These
//! are the verified building blocks the router nodes call; they perform
//! no I/O and mutate only the frame they are given.

/// Ethernet header length.
pub const ETH_HDR_LEN: usize = 14;
/// Minimum IPv4 header length (IHL=5, no options).
pub const IP_HDR_MIN: usize = 20;
/// Ethernet + minimum IPv4 header.
pub const IPV4_FRAME_MIN: usize = ETH_HDR_LEN + IP_HDR_MIN;

pub const ETHERTYPE_IPV4: u16 = 0x0800;
pub const ETHERTYPE_ARP: u16 = 0x0806;

/// RFC 1071 internet checksum. Handles odd-length inputs.
///
/// The carry fold runs a fixed 8 iterations instead of `while sum >> 16
/// != 0`: for any u32 the sum is fully folded within 8 iterations
/// (bit length roughly halves each fold), and folding an already-folded
/// sum is the identity. A constant trip count keeps the loop bounded
/// for symbolic execution — a conditional fold loop cannot be unwound
/// by CBMC.
pub fn checksum(data: &[u8]) -> u16 {
    let mut sum: u32 = 0;
    let mut i = 0;
    while i + 1 < data.len() {
        sum += ((data[i] as u32) << 8) | data[i + 1] as u32;
        i += 2;
    }
    if i < data.len() {
        sum += (data[i] as u32) << 8;
    }
    let mut folds = 0;
    while folds < 8 {
        sum = (sum & 0xFFFF) + (sum >> 16);
        folds += 1;
    }
    !(sum as u16)
}

/// Ethernet ethertype of a frame, or None if it is too short.
pub fn ethertype(frame: &[u8]) -> Option<u16> {
    if frame.len() < ETH_HDR_LEN {
        return None;
    }
    Some(((frame[12] as u16) << 8) | frame[13] as u16)
}

pub fn is_ipv4(frame: &[u8]) -> bool {
    ethertype(frame) == Some(ETHERTYPE_IPV4)
}

/// Fields of an IPv4 header relevant to forwarding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ipv4Info {
    pub src_ip: [u8; 4],
    pub dst_ip: [u8; 4],
    pub protocol: u8,
    pub ttl: u8,
    pub header_len: usize,
}

/// Parse the IPv4 header of an Ethernet frame.
///
/// Returns None if the frame is too short, is not IPv4, or has a
/// malformed IHL (< 20 bytes).
pub fn parse(frame: &[u8]) -> Option<Ipv4Info> {
    if frame.len() < IPV4_FRAME_MIN {
        return None;
    }
    if ethertype(frame) != Some(ETHERTYPE_IPV4) {
        return None;
    }
    let ihl = (frame[14] & 0x0F) as usize;
    let header_len = ihl * 4;
    if header_len < IP_HDR_MIN {
        return None;
    }
    Some(Ipv4Info {
        src_ip: [frame[26], frame[27], frame[28], frame[29]],
        dst_ip: [frame[30], frame[31], frame[32], frame[33]],
        protocol: frame[23],
        ttl: frame[22],
        header_len,
    })
}

/// Verify the IPv4 header checksum of a frame.
///
/// Returns false if the frame is too short to hold a header.
pub fn verify_checksum(frame: &[u8]) -> bool {
    let info = match parse(frame) {
        Some(i) => i,
        None => return false,
    };
    let end = ETH_HDR_LEN + info.header_len;
    if frame.len() < end {
        return false;
    }
    checksum(&frame[ETH_HDR_LEN..end]) == 0
}

/// True if the frame is a non-initial or more-fragments IPv4 packet.
///
/// Fragments carry no usable L4 header (for non-initial fragments the
/// bytes at the L4 offset are payload), so stages that inspect or
/// rewrite ports must skip or drop them.
pub fn is_fragment(frame: &[u8]) -> bool {
    if frame.len() < IPV4_FRAME_MIN || ethertype(frame) != Some(ETHERTYPE_IPV4) {
        return false;
    }
    let flags_fragment = ((frame[20] as u16) << 8) | frame[21] as u16;
    flags_fragment & 0x3FFF != 0
}

/// Recompute the IPv4 header checksum in place.
///
/// Returns false if the frame is not a well-formed IPv4 frame. Used by
/// stages that rewrite address fields (NAT/NAPT) and by the forwarding
/// rewrite.
pub fn refresh_header_checksum(frame: &mut [u8]) -> bool {
    let info = match parse(frame) {
        Some(i) => i,
        None => return false,
    };
    let end = ETH_HDR_LEN + info.header_len;
    if frame.len() < end {
        return false;
    }
    refresh_checksum(frame, info.header_len);
    true
}

/// Write a freshly computed checksum into the IPv4 header of `frame`.
fn refresh_checksum(frame: &mut [u8], header_len: usize) {
    let end = ETH_HDR_LEN + header_len;
    frame[24] = 0;
    frame[25] = 0;
    let c = checksum(&frame[ETH_HDR_LEN..end]);
    frame[24] = (c >> 8) as u8;
    frame[25] = c as u8;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ForwardError {
    /// TTL reached zero (or was already zero) — emit ICMP time exceeded.
    TimeExceeded,
    /// Frame is not a forwardable IPv4 packet.
    Malformed,
}

/// Forwarding rewrite: decrement TTL and refresh the header checksum.
///
/// This is the classic router output action (RFC 1812 §5.3.1). The
/// checksum is recomputed over the full header (including options)
/// rather than incrementally updated — correctness first, the RFC 1141
/// incremental update is a documented future optimization.
pub fn forward_rewrite(frame: &mut [u8]) -> Result<(), ForwardError> {
    let info = match parse(frame) {
        Some(i) => i,
        None => return Err(ForwardError::Malformed),
    };
    if frame.len() < ETH_HDR_LEN + info.header_len {
        return Err(ForwardError::Malformed);
    }
    if info.ttl <= 1 {
        return Err(ForwardError::TimeExceeded);
    }
    frame[22] = info.ttl - 1;
    refresh_checksum(frame, info.header_len);
    Ok(())
}

#[cfg(kani)]
mod verification {
    use super::*;

    /// Build a minimal IPv4 frame with a valid header checksum.
    fn make_ipv4_frame(ttl: u8, src: [u8; 4], dst: [u8; 4]) -> [u8; 38] {
        let mut frame = [0u8; 38];
        frame[12] = 0x08;
        frame[13] = 0x00;
        frame[14] = 0x45;
        frame[16] = 0x00;
        frame[17] = 24; // total length
        frame[22] = ttl;
        frame[23] = 6; // TCP
        frame[26] = src[0];
        frame[27] = src[1];
        frame[28] = src[2];
        frame[29] = src[3];
        frame[30] = dst[0];
        frame[31] = dst[1];
        frame[32] = dst[2];
        frame[33] = dst[3];
        let c = checksum(&frame[14..34]);
        frame[24] = (c >> 8) as u8;
        frame[25] = c as u8;
        frame
    }

    #[kani::proof]
    fn verify_checksum_zero_on_valid_header() {
        let frame = make_ipv4_frame(64, [10, 0, 0, 1], [10, 0, 0, 2]);
        assert!(checksum(&frame[14..34]) == 0);
        assert!(verify_checksum(&frame));
    }

    #[kani::proof]
    fn verify_checksum_detects_corruption() {
        let mut frame = make_ipv4_frame(64, [10, 0, 0, 1], [10, 0, 0, 2]);
        // Flip a bit in the source address without fixing the checksum
        frame[26] ^= 0x01;
        assert!(!verify_checksum(&frame));
    }

    #[kani::proof]
    fn verify_parse_roundtrip() {
        let ttl: u8 = kani::any();
        let src: [u8; 4] = [kani::any(), kani::any(), kani::any(), kani::any()];
        let dst: [u8; 4] = [kani::any(), kani::any(), kani::any(), kani::any()];
        let frame = make_ipv4_frame(ttl, src, dst);
        let info = parse(&frame).unwrap();
        assert!(info.src_ip == src);
        assert!(info.dst_ip == dst);
        assert!(info.ttl == ttl);
        assert!(info.protocol == 6);
        assert!(info.header_len == 20);
    }

    #[kani::proof]
    fn verify_parse_rejects_short() {
        let len: usize = kani::any();
        kani::assume(len < IPV4_FRAME_MIN);
        let buf = [0u8; IPV4_FRAME_MIN];
        assert!(parse(&buf[..len]).is_none());
        assert!(!verify_checksum(&buf[..len]));
    }

    #[kani::proof]
    fn verify_parse_rejects_wrong_ethertype() {
        let mut frame = make_ipv4_frame(64, [10, 0, 0, 1], [10, 0, 0, 2]);
        frame[13] = 0x06; // ARP
        assert!(parse(&frame).is_none());
    }

    #[kani::proof]
    // Runaway-audit annotation (2026-12-23): the only-TTL-and-
    // checksum-changed loop below iterates data[14..34] — 20
    // trips, above the sweep's --default-unwind 10. Under 0.67 it
    // silently truncated at 10, so only bytes 14..23 were ever
    // compared — vacuous. 20 iterations + 1 = 21.
    #[kani::unwind(21)]
    fn verify_forward_decrements_ttl_and_fixes_checksum() {
        let ttl: u8 = kani::any();
        kani::assume(ttl >= 2);
        let mut frame = make_ipv4_frame(ttl, [10, 0, 0, 1], [10, 0, 0, 2]);
        let original = frame;
        assert!(forward_rewrite(&mut frame).is_ok());
        assert!(frame[22] == ttl - 1);
        assert!(verify_checksum(&frame));
        // Only TTL and checksum bytes changed
        let mut i = 14;
        while i < 34 {
            if i != 22 && i != 24 && i != 25 {
                assert!(frame[i] == original[i]);
            }
            i += 1;
        }
    }

    #[kani::proof]
    fn verify_forward_ttl_one_exceeded() {
        let mut frame = make_ipv4_frame(1, [10, 0, 0, 1], [10, 0, 0, 2]);
        let saved = frame;
        assert!(forward_rewrite(&mut frame) == Err(ForwardError::TimeExceeded));
        assert!(frame == saved); // untouched on error
    }

    #[kani::proof]
    fn verify_forward_ttl_zero_exceeded() {
        let mut frame = make_ipv4_frame(0, [10, 0, 0, 1], [10, 0, 0, 2]);
        assert!(forward_rewrite(&mut frame) == Err(ForwardError::TimeExceeded));
    }

    #[kani::proof]
    fn verify_forward_rejects_non_ipv4() {
        let mut frame = make_ipv4_frame(64, [10, 0, 0, 1], [10, 0, 0, 2]);
        frame[13] = 0x06;
        assert!(forward_rewrite(&mut frame) == Err(ForwardError::Malformed));
    }

    #[kani::proof]
    fn verify_is_fragment() {
        let mut frame = make_ipv4_frame(64, [10, 0, 0, 1], [10, 0, 0, 2]);
        assert!(!is_fragment(&frame));
        frame[20] = 0x20; // MF
        assert!(is_fragment(&frame));
        frame[20] = 0x00;
        frame[21] = 0x01; // offset 1
        assert!(is_fragment(&frame));
        frame[13] = 0x06; // not IPv4
        assert!(!is_fragment(&frame));
    }

    #[kani::proof]
    fn verify_refresh_header_checksum_repairs() {
        let mut frame = make_ipv4_frame(64, [10, 0, 0, 1], [10, 0, 0, 2]);
        frame[24] ^= 0xFF;
        assert!(!verify_checksum(&frame));
        assert!(refresh_header_checksum(&mut frame));
        assert!(verify_checksum(&frame));
    }

    #[kani::proof]
    fn verify_refresh_header_checksum_rejects_short() {
        let mut frame = [0u8; 18];
        frame[12] = 0x08;
        frame[13] = 0x00;
        frame[14] = 0x45;
        assert!(!refresh_header_checksum(&mut frame));
    }
}

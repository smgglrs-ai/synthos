#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IcmpError {
    DestUnreachable(u8),
    TimeExceeded,
    BadChecksum,
}

pub struct DropCounters {
    pub bad_checksum: u64,
    pub ttl_exceeded: u64,
    pub unreachable: u64,
    pub too_short: u64,
    pub fragmented: u64,
    pub napt_exhausted: u64,
    pub vlan_dropped: u64,
    pub hook_dropped: u64,
    /// Dropped at the tunnel boundary: no room for the outer header, or
    /// an undecapsulatable received tunnel packet.
    pub tunnel_dropped: u64,
    /// IPv6 FIB6 miss. Counted and dropped instead of answered with an
    /// ICMPv6 destination unreachable (error generation is a later
    /// phase-3 slice).
    pub v6_unreachable: u64,
    /// IPv6 hop limit reached zero. Counted and dropped instead of
    /// answered with an ICMPv6 time exceeded.
    pub v6_hop_limit: u64,
    /// Frames cross-connected by a redirect rule (SYNTHOS-079). Not a
    /// drop — the packet was steered, not discarded — but this is the
    /// per-condition stats home.
    pub redirected: u64,
}

impl DropCounters {
    pub const fn new() -> Self {
        Self {
            bad_checksum: 0,
            ttl_exceeded: 0,
            unreachable: 0,
            too_short: 0,
            fragmented: 0,
            napt_exhausted: 0,
            tunnel_dropped: 0,
            vlan_dropped: 0,
            hook_dropped: 0,
            v6_unreachable: 0,
            v6_hop_limit: 0,
            redirected: 0,
        }
    }

    pub fn increment(&mut self, error: IcmpError) {
        match error {
            IcmpError::BadChecksum => self.bad_checksum += 1,
            IcmpError::TimeExceeded => self.ttl_exceeded += 1,
            IcmpError::DestUnreachable(_) => self.unreachable += 1,
        }
    }

    pub fn increment_too_short(&mut self) {
        self.too_short += 1;
    }

    /// Dropped because a router with NAPT rules cannot port-translate
    /// a fragment.
    pub fn increment_fragmented(&mut self) {
        self.fragmented += 1;
    }

    /// Dropped because a NAPT rule matched but no ephemeral
    /// port/identifier or conntrack entry was available. Forwarding
    /// untranslated would leak the internal address, so the packet is
    /// dropped instead.
    pub fn increment_napt_exhausted(&mut self) {
        self.napt_exhausted += 1;
    }

    /// Dropped at the L2 boundary: the frame carried a VLAN the ingress
    /// port does not carry, or the output port does not carry the frame's
    /// VLAN. Dropping (rather than stripping) keeps a misconfigured port
    /// from leaking traffic into the untagged domain.
    pub fn increment_vlan_dropped(&mut self) {
        self.vlan_dropped += 1;
    }

    /// Dropped at the tunnel boundary: a tunnel rule matched but the
    /// buffer had no room for the outer header, or a received tunnel
    /// packet could not be decapsulated (fragmented outer, outer
    /// options). Never forward the packet untranslated.
    pub fn increment_tunnel_dropped(&mut self) {
        self.tunnel_dropped += 1;
    }

    pub fn increment_hook_dropped(&mut self) {
        self.hook_dropped += 1;
    }

    /// Dropped because no IPv6 route covered the destination. Counted
    /// whether or not an ICMPv6 destination-unreachable error was
    /// generated in response.
    pub fn increment_v6_unreachable(&mut self) {
        self.v6_unreachable += 1;
    }

    /// Dropped because the IPv6 hop limit reached zero. Counted whether
    /// or not an ICMPv6 time-exceeded error was generated in response.
    pub fn increment_v6_hop_limit(&mut self) {
        self.v6_hop_limit += 1;
    }
}

impl Default for DropCounters {
    fn default() -> Self {
        Self::new()
    }
}

fn ip_checksum(data: &[u8]) -> u16 {
    crate::ipv4::checksum(data)
}

/// Build an ICMP error response from the offending packet.
///
/// Per RFC 792: ICMP error includes the IP header + first 8 bytes of
/// the original datagram's payload. Total ICMP error packet:
///   Ethernet(14) + IPv4(20) + ICMP(8) + OrigIP(20) + OrigPayload(8) = 70 bytes
///
/// Returns the total frame length, or None if:
/// - original is not a valid IPv4 frame (< 42 bytes or wrong ethertype)
/// - out_buf is too small (< 70 bytes)
/// - error is BadChecksum (no ICMP generated, just counted)
pub fn build_icmp_error(
    original: &[u8],
    error: IcmpError,
    our_ip: &[u8; 4],
    out_buf: &mut [u8],
) -> Option<usize> {
    if matches!(error, IcmpError::BadChecksum) {
        return None;
    }

    if original.len() < 42 || out_buf.len() < 70 {
        return None;
    }

    if original[12] != 0x08 || original[13] != 0x00 {
        return None;
    }

    // Ethernet header: swap src/dst MAC (byte-by-byte for CBMC tractability)
    let mut i = 0;
    while i < 6 {
        out_buf[i] = original[6 + i];
        out_buf[6 + i] = original[i];
        i += 1;
    }
    out_buf[12] = 0x08;
    out_buf[13] = 0x00;

    // IPv4 header
    out_buf[14] = 0x45;
    out_buf[15] = 0x00;
    out_buf[16] = 0x00;
    out_buf[17] = 56;
    out_buf[18] = 0x00;
    out_buf[19] = 0x00;
    out_buf[20] = 0x00;
    out_buf[21] = 0x00;
    out_buf[22] = 64;
    out_buf[23] = 1;
    out_buf[24] = 0x00;
    out_buf[25] = 0x00;
    out_buf[26] = our_ip[0];
    out_buf[27] = our_ip[1];
    out_buf[28] = our_ip[2];
    out_buf[29] = our_ip[3];
    out_buf[30] = original[26];
    out_buf[31] = original[27];
    out_buf[32] = original[28];
    out_buf[33] = original[29];

    let ip_csum = ip_checksum(&out_buf[14..34]);
    out_buf[24] = (ip_csum >> 8) as u8;
    out_buf[25] = ip_csum as u8;

    // ICMP header
    let (icmp_type, icmp_code) = match error {
        IcmpError::DestUnreachable(code) => (3u8, code),
        IcmpError::TimeExceeded => (11u8, 0u8),
        IcmpError::BadChecksum => unreachable!(),
    };

    out_buf[34] = icmp_type;
    out_buf[35] = icmp_code;
    out_buf[36] = 0x00;
    out_buf[37] = 0x00;
    out_buf[38] = 0x00;
    out_buf[39] = 0x00;
    out_buf[40] = 0x00;
    out_buf[41] = 0x00;

    // Original IP header (20 bytes) + first 8 bytes of original payload
    i = 0;
    while i < 20 {
        out_buf[42 + i] = original[14 + i];
        i += 1;
    }
    i = 0;
    while i < 8 {
        out_buf[62 + i] = original[34 + i];
        i += 1;
    }

    let icmp_csum = ip_checksum(&out_buf[34..70]);
    out_buf[36] = (icmp_csum >> 8) as u8;
    out_buf[37] = icmp_csum as u8;

    Some(70)
}

#[cfg(kani)]
mod verification {
    use super::*;

    fn make_test_frame() -> [u8; 64] {
        let mut frame = [0u8; 64];
        // Dst MAC
        frame[0] = 0xAA;
        frame[1] = 0xBB;
        frame[2] = 0xCC;
        frame[3] = 0xDD;
        frame[4] = 0xEE;
        frame[5] = 0xFF;
        // Src MAC
        frame[6] = 0x11;
        frame[7] = 0x22;
        frame[8] = 0x33;
        frame[9] = 0x44;
        frame[10] = 0x55;
        frame[11] = 0x66;
        // Ethertype IPv4
        frame[12] = 0x08;
        frame[13] = 0x00;
        // IPv4: version=4, IHL=5
        frame[14] = 0x45;
        frame[15] = 0x00;
        // Total length = 50
        frame[16] = 0x00;
        frame[17] = 50;
        // ID
        frame[18] = 0x00;
        frame[19] = 0x01;
        // Flags + fragment offset
        frame[20] = 0x00;
        frame[21] = 0x00;
        // TTL=1, protocol=6 (TCP)
        frame[22] = 0x01;
        frame[23] = 0x06;
        // Checksum placeholder
        frame[24] = 0x00;
        frame[25] = 0x00;
        // Src IP: 10.0.0.1
        frame[26] = 10;
        frame[27] = 0;
        frame[28] = 0;
        frame[29] = 1;
        // Dst IP: 10.0.0.2
        frame[30] = 10;
        frame[31] = 0;
        frame[32] = 0;
        frame[33] = 2;
        // TCP src port, dst port, seq
        frame[34] = 0xC0;
        frame[35] = 0x01;
        frame[36] = 0x00;
        frame[37] = 0x50;
        frame[38] = 0x00;
        frame[39] = 0x00;
        frame[40] = 0x00;
        frame[41] = 0x01;
        frame
    }

    #[kani::proof]
    #[kani::unwind(22)]
    fn verify_icmp_error_well_formed() {
        let frame = make_test_frame();
        let our_ip: [u8; 4] = [10, 0, 0, 2];
        let mut out = [0u8; 70];

        let result = build_icmp_error(&frame, IcmpError::DestUnreachable(0), &our_ip, &mut out);
        assert!(result == Some(70));
        assert!(out[34] == 3); // ICMP type
        assert!(out[35] == 0); // ICMP code

        // Verify ICMP checksum: sum of entire ICMP section should fold to 0
        let check = ip_checksum(&out[34..70]);
        assert!(check == 0);
    }

    #[kani::proof]
    #[kani::unwind(22)]
    fn verify_icmp_includes_original() {
        let frame = make_test_frame();
        let our_ip: [u8; 4] = [10, 0, 0, 2];
        let mut out = [0u8; 70];

        let result = build_icmp_error(&frame, IcmpError::DestUnreachable(0), &our_ip, &mut out);
        assert!(result == Some(70));

        // Original IP header at out[42..62] should match frame[14..34]
        let mut i = 0;
        while i < 20 {
            assert!(out[42 + i] == frame[14 + i]);
            i += 1;
        }

        // First 8 bytes of original payload at out[62..70] should match frame[34..42]
        i = 0;
        while i < 8 {
            assert!(out[62 + i] == frame[34 + i]);
            i += 1;
        }
    }

    #[kani::proof]
    #[kani::unwind(22)]
    fn verify_icmp_error_bounds_ok() {
        let frame = make_test_frame();
        let our_ip: [u8; 4] = [10, 0, 0, 2];
        let mut out = [0u8; 70];
        let result = build_icmp_error(&frame, IcmpError::DestUnreachable(0), &our_ip, &mut out);
        assert!(result == Some(70));
    }

    #[kani::proof]
    fn verify_icmp_error_bounds_too_small() {
        let frame = make_test_frame();
        let our_ip: [u8; 4] = [10, 0, 0, 2];
        let mut out = [0u8; 69];
        let result = build_icmp_error(&frame, IcmpError::DestUnreachable(0), &our_ip, &mut out);
        assert!(result.is_none());
    }

    #[kani::proof]
    fn verify_bad_checksum_returns_none() {
        let frame = make_test_frame();
        let our_ip: [u8; 4] = [10, 0, 0, 2];
        let mut out = [0u8; 70];

        let result = build_icmp_error(&frame, IcmpError::BadChecksum, &our_ip, &mut out);
        assert!(result.is_none());
    }
}

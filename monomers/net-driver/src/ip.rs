//! Minimal IPv4 + ICMP — header construction, parsing, checksum, echo reply

/// Compute IP/ICMP checksum (RFC 1071)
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
    while sum >> 16 != 0 {
        sum = (sum & 0xFFFF) + (sum >> 16);
    }
    !(sum as u16)
}

/// Parse an IPv4 header from an Ethernet frame (starting at offset 14).
/// Returns (src_ip, dst_ip, protocol, payload_offset, payload_len) or None.
pub fn parse_ipv4(frame: &[u8]) -> Option<([u8; 4], [u8; 4], u8, usize, usize)> {
    if frame.len() < 34 {
        return None;
    } // 14 eth + 20 ip minimum
    if frame[12] != 0x08 || frame[13] != 0x00 {
        return None;
    } // Not IPv4

    let ihl = (frame[14] & 0x0F) as usize;
    let header_len = ihl * 4;
    if header_len < 20 {
        return None;
    }

    let total_len = ((frame[16] as usize) << 8) | frame[17] as usize;
    let protocol = frame[23];

    let mut src_ip = [0u8; 4];
    let mut dst_ip = [0u8; 4];
    src_ip.copy_from_slice(&frame[26..30]);
    dst_ip.copy_from_slice(&frame[30..34]);

    let payload_offset = 14 + header_len;
    let payload_len = if total_len > header_len {
        total_len - header_len
    } else {
        0
    };

    Some((src_ip, dst_ip, protocol, payload_offset, payload_len))
}

/// Build an IPv4 header at frame[14..34].
/// Caller must set frame[0..14] (Ethernet header) separately.
pub fn build_ipv4_header(
    frame: &mut [u8],
    src_ip: &[u8; 4],
    dst_ip: &[u8; 4],
    protocol: u8,
    payload_len: usize,
) {
    let total_len = 20 + payload_len;

    frame[14] = 0x45; // Version=4, IHL=5 (20 bytes)
    frame[15] = 0; // DSCP/ECN
    frame[16] = (total_len >> 8) as u8;
    frame[17] = total_len as u8;
    frame[18] = 0;
    frame[19] = 0; // Identification
    frame[20] = 0x40;
    frame[21] = 0; // Flags: Don't Fragment
    frame[22] = 64; // TTL
    frame[23] = protocol;
    frame[24] = 0;
    frame[25] = 0; // Checksum (computed below)
    frame[26..30].copy_from_slice(src_ip);
    frame[30..34].copy_from_slice(dst_ip);

    let cksum = checksum(&frame[14..34]);
    frame[24] = (cksum >> 8) as u8;
    frame[25] = cksum as u8;
}

/// Check if an IP payload is an ICMP echo request (type=8, code=0).
pub fn is_icmp_echo_request(frame: &[u8], payload_offset: usize) -> bool {
    if frame.len() < payload_offset + 8 {
        return false;
    }
    frame[payload_offset] == 8 && frame[payload_offset + 1] == 0
}

/// Build an ICMP echo reply from an echo request frame, in-place.
/// Swaps src/dst MAC and IP, changes ICMP type to 0 (reply), recalculates checksums.
/// Returns the frame length.
pub fn build_icmp_echo_reply(frame: &mut [u8], frame_len: usize) -> usize {
    if frame_len < 42 {
        return 0;
    }

    // Swap Ethernet src/dst
    let mut eth_tmp = [0u8; 6];
    eth_tmp.copy_from_slice(&frame[0..6]);
    let mut eth_src = [0u8; 6];
    eth_src.copy_from_slice(&frame[6..12]);
    frame[0..6].copy_from_slice(&eth_src);
    frame[6..12].copy_from_slice(&eth_tmp);

    // Swap IP src/dst
    let mut ip_dst = [0u8; 4];
    ip_dst.copy_from_slice(&frame[26..30]);
    let mut ip_src = [0u8; 4];
    ip_src.copy_from_slice(&frame[30..34]);
    frame[26..30].copy_from_slice(&ip_src);
    frame[30..34].copy_from_slice(&ip_dst);

    // Recalculate IP checksum
    frame[24] = 0;
    frame[25] = 0;
    let ip_cksum = checksum(&frame[14..34]);
    frame[24] = (ip_cksum >> 8) as u8;
    frame[25] = ip_cksum as u8;

    // Change ICMP type from 8 (request) to 0 (reply)
    frame[34] = 0;

    // Recalculate ICMP checksum
    frame[36] = 0;
    frame[37] = 0;
    let icmp_len = frame_len - 34;
    let icmp_cksum = checksum(&frame[34..34 + icmp_len]);
    frame[36] = (icmp_cksum >> 8) as u8;
    frame[37] = icmp_cksum as u8;

    frame_len
}

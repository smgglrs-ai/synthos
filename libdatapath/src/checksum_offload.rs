//! Checksum offload plans — the verified contract between the
//! software checksums and hardware offload (SYNTHOS-042 phase 3).
//!
//! The pure-principles answer to offload: the *verified software
//! path* defines correctness, hardware offload is an optimization
//! that must reproduce it — the same bit-exactness discipline as the
//! silicon accelerator's dual-pipeline equivalence proofs.
//!
//! A [`ChecksumPlan`] describes, for one checksum the dataplane owns,
//! exactly what a hardware implementation must do: accumulate the
//! one's-complement sum of `region` bytes (with the two bytes at
//! `insert_at` treated as zero) starting from `seed`, complement, and
//! write the result at `insert_at`. [`hardware_model`] is that
//! discipline as a pure function; the Kani harnesses prove it equals
//! the software checksum of the same frame for every checksum class
//! the dataplane computes. A driver passes the plan's fields to the
//! NIC (the 82576 legacy TX descriptor carries `css`/`cso` and an
//! insert-checksum command bit; transport checksums whose pseudo-
//! header is not representable in a legacy descriptor need context
//! descriptors — the plans are computed and verified regardless).
//!
//! All offsets are byte offsets within the Ethernet frame.

/// One checksum's hardware contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChecksumPlan {
    /// Byte offset where the hardware starts summing.
    pub css: usize,
    /// Number of bytes to sum.
    pub region_len: usize,
    /// Byte offset where the result is inserted (its two bytes count
    /// as zero in the sum).
    pub cso: usize,
    /// One's-complement seed (the pseudo-header sum for transport
    /// checksums; 0 for self-contained checksums).
    pub seed: u32,
}

/// The hardware discipline as a pure function: accumulate `seed` plus
/// the region bytes (the two at `insert_at` as zero), fold, and
/// complement.
pub fn hardware_model(frame: &[u8], plan: &ChecksumPlan) -> Option<u16> {
    let end = plan.css + plan.region_len;
    if end > frame.len() || plan.cso + 2 > end {
        return None;
    }

    let mut sum: u32 = plan.seed;
    // The inserted field spans cso..cso+2; both bytes count as zero
    // wherever they fall in the pairing.
    let zeroed = |idx: usize| idx == plan.cso || idx == plan.cso + 1;
    let mut i = plan.css;
    while i + 1 < end {
        let b0 = if zeroed(i) { 0 } else { frame[i] };
        let b1 = if zeroed(i + 1) { 0 } else { frame[i + 1] };
        sum += ((b0 as u32) << 8) | b1 as u32;
        i += 2;
    }
    if i < end {
        // Odd trailing byte, shifted into the high byte (RFC 1071).
        let b0 = if zeroed(i) { 0 } else { frame[i] };
        sum += (b0 as u32) << 8;
    }

    let mut folds = 0;
    while folds < 8 {
        sum = (sum & 0xFFFF) + (sum >> 16);
        folds += 1;
    }
    Some(!(sum as u16))
}

/// Plan for the IPv4 header checksum of an Ethernet frame: the header
/// is summed from its start with the checksum field zeroed and the
/// result inserted there.
pub fn plan_ipv4_header(frame: &[u8]) -> Option<ChecksumPlan> {
    let info = crate::ipv4::parse(frame)?;
    let hdr = crate::ipv4::ETH_HDR_LEN + info.header_len;
    if frame.len() < hdr {
        return None;
    }
    Some(ChecksumPlan {
        css: crate::ipv4::ETH_HDR_LEN,
        region_len: info.header_len,
        cso: crate::ipv4::ETH_HDR_LEN + 10, // the checksum field
        seed: 0,
    })
}

/// Plan for an ICMP message (RFC 792): the whole message is summed
/// with its checksum field zeroed. `msg_off` is the offset of the
/// ICMP message within the frame and `msg_len` its length.
pub fn plan_icmp(msg_off: usize, msg_len: usize) -> Option<ChecksumPlan> {
    if msg_len < 4 {
        return None;
    }
    Some(ChecksumPlan {
        css: msg_off,
        region_len: msg_len,
        cso: msg_off + 2,
        seed: 0,
    })
}

/// The IPv4 pseudo-header seed: src + dst + 0 + protocol + length,
/// as a one's-complement sum (RFC 768/793).
pub fn pseudo_header_v4(src: &[u8; 4], dst: &[u8; 4], protocol: u8, len: u16) -> u32 {
    let mut sum: u32 = 0;
    let mut i = 0;
    while i < 4 {
        sum += ((src[i] as u32) << 8) | src[i + 1] as u32;
        sum += ((dst[i] as u32) << 8) | dst[i + 1] as u32;
        i += 2;
    }
    sum += protocol as u32;
    sum += len as u32;
    sum
}

/// The IPv6 pseudo-header seed: src + dst + length + next header
/// (RFC 8200 §8.1).
pub fn pseudo_header_v6(src: &[u8; 16], dst: &[u8; 16], len: u32, next_header: u8) -> u32 {
    let mut sum: u32 = 0;
    let mut i = 0;
    while i < 16 {
        sum += ((src[i] as u32) << 8) | src[i + 1] as u32;
        sum += ((dst[i] as u32) << 8) | dst[i + 1] as u32;
        i += 2;
    }
    sum += (len >> 16) & 0xFFFF;
    sum += len & 0xFFFF;
    sum += next_header as u32;
    sum
}

/// Plan for a transport checksum (TCP/UDP over IPv4 or IPv6, or
/// ICMPv6): the segment is summed with its checksum field zeroed,
/// seeded with the pseudo-header sum, and the result inserted at the
/// field's offset. The pseudo-header seed is what context descriptors
/// make the hardware derive from the IP header in place.
pub fn plan_transport(
    seg_off: usize,
    seg_len: usize,
    checksum_off: usize,
    seed: u32,
) -> Option<ChecksumPlan> {
    if seg_len < 4 || checksum_off + 2 > seg_off + seg_len {
        return None;
    }
    Some(ChecksumPlan {
        css: seg_off,
        region_len: seg_len,
        cso: checksum_off,
        seed,
    })
}

#[cfg(kani)]
mod verification {
    use super::*;

    /// The equivalence class: hardware_model over a plan reproduces
    /// the software checksum of the same bytes.
    ///
    /// IPv4 header, symbolic: any 20-byte header (checksum field
    /// zeroed, as all software callers compute it).
    #[kani::proof]
    #[kani::unwind(24)]
    fn verify_ipv4_header_offload_equivalence() {
        let mut frame = [0u8; 34];
        frame[12] = 0x08;
        frame[13] = 0x00;
        // Symbolic header bytes with the version/IHL byte fixed
        // (0x45) and the checksum field zeroed, as all software
        // callers compute it.
        frame[14] = 0x45;
        let mut i = 1;
        while i < 20 {
            let b: u8 = if i >= 10 && i < 12 { 0 } else { kani::any() };
            frame[14 + i] = b;
            i += 1;
        }

        let plan = plan_ipv4_header(&frame).unwrap();
        assert!(plan.css == 14 && plan.region_len == 20 && plan.cso == 24 && plan.seed == 0);

        let hw = hardware_model(&frame, &plan).unwrap();
        let sw = crate::ipv4::checksum(&frame[14..34]);
        assert!(hw == sw);
    }

    /// ICMP message, symbolic: the plan sums the whole message with
    /// the checksum field zeroed, matching the software checksum.
    #[kani::proof]
    #[kani::unwind(16)]
    fn verify_icmp_offload_equivalence() {
        // An 8-byte ICMP message with a symbolic body.
        let mut frame = [0u8; 42];
        frame[34] = 8; // echo request
        frame[35] = 0;
        frame[36] = 0; // checksum field, zeroed
        frame[37] = 0;
        let mut i = 0;
        while i < 4 {
            frame[38 + i] = kani::any();
            i += 1;
        }

        let plan = plan_icmp(34, 8).unwrap();
        assert!(plan.css == 34 && plan.region_len == 8 && plan.cso == 36 && plan.seed == 0);

        let hw = hardware_model(&frame, &plan).unwrap();
        let sw = crate::ipv4::checksum(&frame[34..42]);
        assert!(hw == sw);
    }

    /// TCP over IPv4, symbolic: the pseudo-header seed plus the
    /// segment sum reproduces the software checksum over the flat
    /// pseudo-header + segment buffer.
    #[kani::proof]
    #[kani::unwind(24)]
    fn verify_tcp_v4_offload_equivalence() {
        let src: [u8; 4] = [kani::any(), kani::any(), kani::any(), kani::any()];
        let dst: [u8; 4] = [kani::any(), kani::any(), kani::any(), kani::any()];
        // A 20-byte segment with a symbolic body and zeroed checksum.
        let mut seg = [0u8; 20];
        let mut i = 0;
        while i < 20 {
            seg[i] = if i >= 16 && i < 18 { 0 } else { kani::any() };
            i += 1;
        }

        let seed = pseudo_header_v4(&src, &dst, 6, 20);
        let plan = plan_transport(0, 20, 16, seed).unwrap();
        let hw = hardware_model(&seg, &plan).unwrap();

        // Software: checksum over the flat pseudo-header + segment.
        let mut flat = [0u8; 12 + 20];
        flat[0..4].copy_from_slice(&src);
        flat[4..8].copy_from_slice(&dst);
        flat[9] = 6;
        flat[10] = 0;
        flat[11] = 20;
        flat[12..32].copy_from_slice(&seg);
        let sw = crate::ipv4::checksum(&flat);
        assert!(hw == sw);
    }

    /// ICMPv6 / transport over IPv6, symbolic: the v6 pseudo-header
    /// seed reproduces `ipv6::icmpv6_checksum`'s pseudo-header
    /// accumulation exactly.
    #[kani::proof]
    #[kani::unwind(16)]
    fn verify_v6_pseudo_header_seed_equivalence() {
        let src: [u8; 16] = [
            kani::any(),
            kani::any(),
            kani::any(),
            kani::any(),
            kani::any(),
            kani::any(),
            kani::any(),
            kani::any(),
            kani::any(),
            kani::any(),
            kani::any(),
            kani::any(),
            kani::any(),
            kani::any(),
            kani::any(),
            kani::any(),
        ];
        let dst: [u8; 16] = [
            kani::any(),
            kani::any(),
            kani::any(),
            kani::any(),
            kani::any(),
            kani::any(),
            kani::any(),
            kani::any(),
            kani::any(),
            kani::any(),
            kani::any(),
            kani::any(),
            kani::any(),
            kani::any(),
            kani::any(),
            kani::any(),
        ];
        let len: u32 = kani::any();
        let nh: u8 = kani::any();

        // The seed equals the pseudo-header part of
        // icmpv6_checksum: their folded sums agree, hence the full
        // checksums agree for any body.
        let seed = pseudo_header_v6(&src, &dst, len, nh);
        // Reference: the pseudo-header words accumulated by
        // icmpv6_checksum's first loop, folded.
        let mut ref_sum: u32 = 0;
        let mut i = 0;
        while i < 16 {
            ref_sum += ((src[i] as u32) << 8) | src[i + 1] as u32;
            ref_sum += ((dst[i] as u32) << 8) | dst[i + 1] as u32;
            i += 2;
        }
        ref_sum += (len >> 16) & 0xFFFF;
        ref_sum += len & 0xFFFF;
        ref_sum += nh as u32;

        assert!(seed == ref_sum);

        // And the full-checksum equivalence for a concrete body: the
        // plan-seeded hardware model equals icmpv6_checksum.
        let body = [128u8, 0, 0, 0, 0x12, 0x34, 0, 1];
        let plan = plan_transport(0, 8, 2, seed).unwrap();
        let hw = hardware_model(&body, &plan).unwrap();
        assert!(hw == crate::ipv6::icmpv6_checksum(&src, &dst, len, nh, &body));
    }

    /// A malformed plan (region past the frame, or the insert field
    /// outside the region) is rejected rather than mis-summed.
    #[kani::proof]
    fn verify_malformed_plans_rejected() {
        let frame = [0u8; 20];
        // Region past the end.
        let bad = ChecksumPlan {
            css: 18,
            region_len: 10,
            cso: 20,
            seed: 0,
        };
        assert!(hardware_model(&frame, &bad).is_none());
        // Insert field outside the region.
        let bad = ChecksumPlan {
            css: 10,
            region_len: 4,
            cso: 20,
            seed: 0,
        };
        assert!(hardware_model(&frame, &bad).is_none());
        // A valid one still works.
        let ok = ChecksumPlan {
            css: 10,
            region_len: 8,
            cso: 12,
            seed: 0,
        };
        assert!(hardware_model(&frame, &ok).is_some());
    }

    /// The odd trailing byte is handled like the RFC 1071 software
    /// checksum: shifted into the high byte.
    #[kani::proof]
    #[kani::unwind(12)]
    fn verify_odd_length_region() {
        // A 7-byte region with the insert field at bytes 0..2 (the
        // zeroed field contributes nothing, so the model must equal
        // the software checksum over the remaining five bytes).
        let mut frame = [0u8; 7];
        frame[2] = kani::any();
        frame[3] = kani::any();
        frame[4] = kani::any();
        frame[5] = kani::any();
        frame[6] = kani::any();
        let plan = ChecksumPlan {
            css: 0,
            region_len: 7,
            cso: 0,
            seed: 0,
        };
        let hw = hardware_model(&frame, &plan).unwrap();
        let sw = crate::ipv4::checksum(&frame[2..7]);
        assert!(hw == sw);
    }
}

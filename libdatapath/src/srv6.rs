//! SRv6 End behavior (RFC 8754) — the plain segment endpoint.
//!
//! An SRv6-capable router receives packets whose destination address
//! is one of its local SIDs and whose routing header (SRH, type 4)
//! still has segments left. The End behavior is: decrement
//! `segments_left`, set the destination address to the next segment
//! in the list, and forward. The hop limit is left to the ordinary
//! forwarding rewrite, and the L4 checksums are deliberately NOT
//! updated — they are computed by the source over the final
//! destination and only become valid there; intermediate segment
//! rewrites are invisible to them (RFC 8754 §4.1).
//!
//! Scope of this slice: the SRH must sit directly after the fixed
//! IPv6 header (no preceding extension headers — documented
//! limitation), and TLVs after the segment list are ignored. The
//! segment list is ordered last-to-first: index 0 is the final
//! destination, and the segment to process on arrival with
//! `segments_left == n` is `seglist[n-1]` after decrementing.

use crate::ipv6::OFF_DST;

/// Next-header value for the routing header.
pub const NEXT_HEADER_ROUTING: u8 = 43;
/// Routing type of the segment routing header.
pub const SRH_TYPE: u8 = 4;

/// Parsed SRH fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SrhInfo {
    pub segments_left: u8,
    pub last_entry: u8,
}

/// Parse the SRH of a frame, walking the extension-header chain to
/// locate the routing header (it need not sit directly after the
/// fixed header). Returns None when there is no routing header, the
/// routing type is not 4, the header length is inconsistent, or the
/// segment list would run past the frame.
pub fn parse_srh(frame: &[u8]) -> Option<SrhInfo> {
    let srh_off = crate::ipv6::routing_header_offset(frame)?;
    parse_srh_at(frame, srh_off)
}

/// Parse the SRH at a known offset.
fn parse_srh_at(frame: &[u8], srh_off: usize) -> Option<SrhInfo> {
    // SRH fixed part: 8 bytes (next_header, hdr_ext_len, type,
    // segments_left, last_entry, flags, tag[2]) then the list.
    if frame.len() < srh_off + 8 {
        return None;
    }
    if frame[srh_off + 2] != SRH_TYPE {
        return None;
    }

    let segments_left = frame[srh_off + 3];
    let last_entry = frame[srh_off + 4];
    // The header length (in 8-byte units, not counting the first 8)
    // must cover the fixed part plus the segment list.
    let hdr_ext_len = frame[srh_off + 1] as usize;
    let list_len = (last_entry as usize + 1) * 16;
    if hdr_ext_len * 8 + 8 < 8 + list_len {
        return None;
    }
    if segments_left > last_entry {
        return None;
    }
    if frame.len() < srh_off + 8 + list_len {
        return None;
    }

    Some(SrhInfo {
        segments_left,
        last_entry,
    })
}

/// Apply the End behavior in place: decrement `segments_left` and set
/// the destination to the next segment. Returns true when the packet
/// was processed (an SRH with segments left was present); a final
/// segment (`segments_left == 0`) or no SRH returns false and the
/// frame is untouched.
///
/// The L4 checksums are not updated: they are computed over the final
/// destination and intermediate rewrites must be invisible to them.
pub fn process_end(frame: &mut [u8]) -> bool {
    let srh_off = match crate::ipv6::routing_header_offset(frame) {
        Some(o) => o,
        None => return false,
    };
    let srh = match parse_srh_at(frame, srh_off) {
        Some(s) => s,
        None => return false,
    };
    if srh.segments_left == 0 {
        return false;
    }

    let new_sl = srh.segments_left - 1;
    frame[srh_off + 3] = new_sl;

    // The next segment: seglist[new_sl] at srh_off + 8 + new_sl * 16.
    let seg_at = srh_off + 8 + (new_sl as usize) * 16;
    let mut i = 0;
    while i < 16 {
        frame[OFF_DST + i] = frame[seg_at + i];
        i += 1;
    }

    true
}

#[cfg(not(kani))]
pub(crate) const MAX_SIDS: usize = 16;
#[cfg(kani)]
pub(crate) const MAX_SIDS: usize = 4;

/// The flavor of a local SID (RFC 8986).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Srv6Flavor {
    /// The plain endpoint (RFC 8754 §4.1): advance the segment and
    /// route the rewritten destination by the FIB.
    End,
    /// Endpoint with L3 cross-connect (RFC 8986 §4.2): advance the
    /// segment and forward out the given port toward the new
    /// destination, bypassing the FIB.
    EndX { port: u8 },
}

impl Srv6Flavor {
    pub const fn as_u8(self) -> u8 {
        match self {
            Srv6Flavor::End => 0,
            Srv6Flavor::EndX { .. } => 1,
        }
    }

    pub const fn from_u8(flavor: u8, port: u8) -> Option<Self> {
        match flavor {
            0 => Some(Srv6Flavor::End),
            1 => Some(Srv6Flavor::EndX { port }),
            _ => None,
        }
    }
}

/// One configured local SID.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Srv6Sid {
    pub sid: [u8; 16],
    pub flavor: Srv6Flavor,
}

/// Local SIDs: the destination addresses this router is willing to
/// End-process. A packet is only processed when its destination
/// matches a local SID (RFC 8754 §4.1: the End behavior triggers on
/// a local SID, not on any SRH-carrying packet).
pub struct Srv6Table {
    sids: [Option<Srv6Sid>; MAX_SIDS],
}

impl Srv6Table {
    pub const fn new() -> Self {
        Srv6Table {
            sids: [None; MAX_SIDS],
        }
    }

    /// Add a SID. Re-adding the same SID and flavor is idempotent.
    pub fn add_sid(&mut self, sid: Srv6Sid) -> bool {
        let mut i = 0;
        while i < MAX_SIDS {
            if self.sids[i] == Some(sid) {
                return true; // idempotent
            }
            if self.sids[i].is_none() {
                self.sids[i] = Some(sid);
                return true;
            }
            i += 1;
        }
        false
    }

    pub fn remove_sid(&mut self, sid: &[u8; 16]) -> bool {
        let mut i = 0;
        while i < MAX_SIDS {
            if let Some(entry) = self.sids[i] {
                if entry.sid == *sid {
                    self.sids[i] = None;
                    return true;
                }
            }
            i += 1;
        }
        false
    }

    /// The configured flavor for a destination address, if any.
    pub fn lookup(&self, sid: &[u8; 16]) -> Option<Srv6Flavor> {
        let mut i = 0;
        while i < MAX_SIDS {
            if let Some(entry) = self.sids[i] {
                if entry.sid == *sid {
                    return Some(entry.flavor);
                }
            }
            i += 1;
        }
        None
    }

    pub fn contains(&self, sid: &[u8; 16]) -> bool {
        self.lookup(sid).is_some()
    }

    pub fn sid_count(&self) -> usize {
        let mut n = 0;
        let mut i = 0;
        while i < MAX_SIDS {
            if self.sids[i].is_some() {
                n += 1;
            }
            i += 1;
        }
        n
    }
}

impl Default for Srv6Table {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(kani)]
mod verification {
    use super::*;

    const SEG_A: [u8; 16] = [0x20, 0x01, 0x0D, 0xB8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xA];
    const SEG_B: [u8; 16] = [0x20, 0x01, 0x0D, 0xB8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xB];
    const FINAL: [u8; 16] = [0x20, 0x01, 0x0D, 0xB8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xC];

    /// An SRv6 packet: fixed header (next header 43) + SRH with the
    /// given segment list. `dst` is the currently active segment.
    fn make_srv6_frame(dst: [u8; 16], seglist: &[[u8; 16]], segments_left: u8) -> [u8; 118] {
        let mut frame = [0u8; 118];
        frame[12] = 0x86;
        frame[13] = 0xDD;
        frame[14] = 0x60;
        let list_len = (seglist.len() * 16) as u16;
        let total_ext = (8 + list_len) as u16;
        frame[18] = (total_ext >> 8) as u8;
        frame[19] = total_ext as u8;
        frame[20] = NEXT_HEADER_ROUTING;
        frame[21] = 64;
        frame[OFF_DST..OFF_DST + 16].copy_from_slice(&dst);
        // SRH: next header after it is "no next header" (59).
        frame[54] = 59;
        frame[55] = (((8 + list_len) - 8) / 8) as u8; // hdr_ext_len
        frame[56] = SRH_TYPE;
        frame[57] = segments_left;
        frame[58] = (seglist.len() - 1) as u8; // last_entry
                                               // Segment list, index 0 = final destination.
        let mut s = 0;
        while s < seglist.len() {
            let mut i = 0;
            while i < 16 {
                frame[62 + s * 16 + i] = seglist[s][i];
                i += 1;
            }
            s += 1;
        }
        frame
    }

    #[kani::proof]
    #[kani::unwind(40)]
    fn verify_end_decrements_and_updates_dst() {
        // Two segments: seglist = [FINAL, SEG_B]; the active segment
        // is SEG_A (the first processed), segments_left = 2... with
        // last_entry = 1 and SL = 2 > last_entry is invalid. A
        // two-segment list has SL at most 1 on arrival at the first
        // End. Use SL = 1: dst = SEG_B, next = seglist[0] = FINAL.
        let mut frame = make_srv6_frame(SEG_B, &[FINAL, SEG_B], 1);
        assert!(parse_srh(&frame).is_some());

        assert!(process_end(&mut frame));
        // segments_left decremented.
        assert!(frame[57] == 0);
        // dst is the next segment: seglist[0] = FINAL.
        assert!(frame[OFF_DST..OFF_DST + 16] == FINAL);
        // The hop limit and the segment list are untouched.
        assert!(frame[21] == 64);
        assert!(frame[62..78] == FINAL);
        assert!(frame[78..94] == SEG_B);
    }

    /// A final segment (SL = 0) is not processed. End can only write
    /// segments_left and the destination; both stay untouched.
    #[kani::proof]
    #[kani::unwind(30)]
    fn verify_final_segment_not_processed() {
        let frame = make_srv6_frame(FINAL, &[FINAL, SEG_B], 0);
        let mut copy = frame;
        assert!(!process_end(&mut copy));
        let mut i = 0;
        while i < 16 {
            assert!(copy[OFF_DST + i] == frame[OFF_DST + i]);
            i += 1;
        }
        assert!(copy[57] == frame[57]);
        assert!(copy[58] == frame[58]);
    }

    /// The L4 checksum discipline: an SRv6 packet carrying a UDP
    /// payload keeps its checksum bytes untouched by End processing
    /// (they are computed over the final destination).
    #[kani::proof]
    #[kani::unwind(40)]
    fn verify_end_leaves_l4_checksum_alone() {
        let mut frame = make_srv6_frame(SEG_B, &[FINAL, SEG_B], 1);
        // Place a pseudo UDP header after the SRH (offset 94).
        frame[94] = 0xC0;
        frame[95] = 0x01;
        frame[96] = 0x00;
        frame[97] = 0x50;
        frame[100] = 0xAB;
        frame[101] = 0xCD;
        let checksum_before = (frame[100], frame[101]);

        assert!(process_end(&mut frame));
        assert!((frame[100], frame[101]) == checksum_before);
    }

    #[kani::proof]
    #[kani::unwind(30)]
    fn verify_no_srh_is_untouched() {
        // next header 59 (no next header): not an SRv6 packet.
        let mut frame = make_srv6_frame(SEG_B, &[FINAL, SEG_B], 1);
        frame[20] = 59;
        frame[54] = 59;
        let copy = frame;
        assert!(!process_end(&mut frame));
        // Nothing was written: the bytes End could touch are intact.
        let mut i = 0;
        while i < 16 {
            assert!(frame[OFF_DST + i] == copy[OFF_DST + i]);
            i += 1;
        }
        assert!(frame[57] == copy[57]);
        assert!(frame[58] == copy[58]);
    }

    /// Inconsistent headers are rejected: SL above last_entry, wrong
    /// routing type, a header length that does not cover the list.
    #[kani::proof]
    #[kani::unwind(40)]
    fn verify_malformed_srh_rejected() {
        // SL above last_entry.
        let mut frame = make_srv6_frame(SEG_B, &[FINAL, SEG_B], 2);
        assert!(parse_srh(&frame).is_none());
        // Wrong routing type.
        let mut frame = make_srv6_frame(SEG_B, &[FINAL, SEG_B], 1);
        frame[56] = 3;
        assert!(parse_srh(&frame).is_none());
        // Header length too small for the list.
        let mut frame = make_srv6_frame(SEG_B, &[FINAL, SEG_B], 1);
        frame[55] = 1; // covers only 16 bytes of list
        assert!(parse_srh(&frame).is_none());
        // Too short a frame.
        let frame = make_srv6_frame(SEG_B, &[FINAL, SEG_B], 1);
        assert!(parse_srh(&frame[..80]).is_none());
    }

    #[kani::proof]
    #[kani::unwind(24)]
    fn verify_sid_table_semantics() {
        let mut table = Srv6Table::new();
        assert!(table.add_sid(Srv6Sid {
            sid: SEG_A,
            flavor: Srv6Flavor::End
        }));
        // Idempotent re-add.
        assert!(table.add_sid(Srv6Sid {
            sid: SEG_A,
            flavor: Srv6Flavor::End
        }));
        assert!(table.sid_count() == 1);
        assert!(table.lookup(&SEG_A) == Some(Srv6Flavor::End));
        assert!(table.lookup(&SEG_B).is_none());
        // A second flavor for another SID.
        assert!(table.add_sid(Srv6Sid {
            sid: SEG_B,
            flavor: Srv6Flavor::EndX { port: 3 }
        }));
        assert!(table.lookup(&SEG_B) == Some(Srv6Flavor::EndX { port: 3 }));
        // Delete by address removes either flavor.
        assert!(table.remove_sid(&SEG_A));
        assert!(table.lookup(&SEG_A).is_none());
        assert!(table.lookup(&SEG_B).is_some());
        assert!(!table.remove_sid(&SEG_A));
        assert!(table.sid_count() == 1);
    }

    /// The SRH is found behind preceding extension headers: a
    /// hop-by-hop header (8 bytes) between the fixed header and the
    /// SRH shifts the routing header, and End still processes it.
    #[kani::proof]
    #[kani::unwind(40)]
    fn verify_srh_behind_ext_headers() {
        let mut frame = [0u8; 102];
        frame[12] = 0x86;
        frame[13] = 0xDD;
        frame[14] = 0x60;
        frame[18] = 0;
        frame[19] = 48; // payload: hop-by-hop (8) + SRH (8 + 32)
        frame[20] = crate::ipv6::EXT_HDR_HOP_BY_HOP;
        frame[21] = 64;
        frame[OFF_DST..OFF_DST + 16].copy_from_slice(&SEG_B);
        // Hop-by-hop header at 54: next header routing, length 0
        // (8 bytes total).
        frame[54] = crate::ipv6::EXT_HDR_ROUTING;
        frame[55] = 0;
        // SRH at 62.
        frame[62] = 59;
        frame[63] = 4;
        frame[64] = SRH_TYPE;
        frame[65] = 1; // segments_left
        frame[66] = 1; // last_entry
        frame[70..86].copy_from_slice(&FINAL);
        frame[86..102].copy_from_slice(&SEG_B);

        assert!(crate::ipv6::routing_header_offset(&frame) == Some(62));
        assert!(parse_srh(&frame).is_some());
        assert!(process_end(&mut frame));
        assert!(frame[65] == 0);
        assert!(frame[OFF_DST..OFF_DST + 16] == FINAL);
    }

    #[kani::proof]
    fn verify_flavor_encoding() {
        assert!(Srv6Flavor::from_u8(0, 0) == Some(Srv6Flavor::End));
        assert!(Srv6Flavor::from_u8(1, 7) == Some(Srv6Flavor::EndX { port: 7 }));
        let bad: u8 = kani::any();
        kani::assume(bad > 1);
        assert!(Srv6Flavor::from_u8(bad, 0).is_none());
        assert!(Srv6Flavor::End.as_u8() == 0);
        assert!(Srv6Flavor::EndX { port: 9 }.as_u8() == 1);
    }
}

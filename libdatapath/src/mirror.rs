//! Packet mirroring — capture copies of packets for observability.
//!
//! Purified from the original design (which stashed the last packet in
//! a global buffer): the capture buffer is explicit state owned by
//! whoever needs mirroring. The observed packet is never modified.

use crate::Verdict;

#[cfg(not(kani))]
const CAPACITY: usize = 2048;
#[cfg(kani)]
const CAPACITY: usize = 64;

pub struct Mirror {
    buf: [u8; CAPACITY],
    len: usize,
    count: u64,
}

impl Mirror {
    pub const fn new() -> Self {
        Mirror {
            buf: [0; CAPACITY],
            len: 0,
            count: 0,
        }
    }

    /// Capture a copy of the packet (truncated to the buffer capacity).
    /// The packet itself is untouched; mirroring never fails.
    pub fn capture(&mut self, pkt: &[u8]) -> Verdict {
        let copy_len = pkt.len().min(CAPACITY);
        let mut i = 0;
        while i < copy_len {
            self.buf[i] = pkt[i];
            i += 1;
        }
        self.len = copy_len;
        self.count = self.count.saturating_add(1);
        Verdict::Pass
    }

    /// The most recently captured packet, if any.
    pub fn last(&self) -> Option<&[u8]> {
        if self.count == 0 {
            None
        } else {
            Some(&self.buf[..self.len])
        }
    }

    pub fn count(&self) -> u64 {
        self.count
    }
}

impl Default for Mirror {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(kani)]
mod verification {
    use super::*;

    #[kani::proof]
    fn verify_mirror_returns_pass_and_preserves_packet() {
        let mut pkt: [u8; 4] = [kani::any(), kani::any(), kani::any(), kani::any()];
        let original = pkt;
        let mut mirror = Mirror::new();
        assert!(mirror.capture(&pkt) == Verdict::Pass);
        assert!(pkt == original);
    }

    #[kani::proof]
    fn verify_mirror_captures_content() {
        let mut mirror = Mirror::new();
        let pkt = [9u8; 8];
        mirror.capture(&pkt);
        let last = mirror.last().unwrap();
        assert!(last.len() == 8);
        let mut i = 0;
        while i < 8 {
            assert!(last[i] == 9);
            i += 1;
        }
        assert!(mirror.count() == 1);
    }

    #[kani::proof]
    fn verify_mirror_truncates_to_capacity() {
        let mut mirror = Mirror::new();
        let pkt = [0u8; CAPACITY + 16];
        mirror.capture(&pkt);
        assert!(mirror.last().unwrap().len() == CAPACITY);
    }

    #[kani::proof]
    fn verify_mirror_last_before_capture_is_none() {
        let mirror = Mirror::new();
        assert!(mirror.last().is_none());
        assert!(mirror.count() == 0);
    }

    #[kani::proof]
    fn verify_mirror_count_saturates() {
        let mut mirror = Mirror::new();
        mirror.count = u64::MAX;
        mirror.capture(&[0u8; 4]);
        assert!(mirror.count() == u64::MAX);
    }
}

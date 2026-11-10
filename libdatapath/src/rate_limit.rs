//! Token-bucket rate limiting.
//!
//! Purified from the original slot-registry design: each limiter is an
//! explicit `TokenBucket` owned by its user. Refill is per-call (the
//! datapath's notion of time is "packets processed"), which keeps the
//! model finite and Kani-checkable; wall-clock refill is a driver-side
//! concern (call `refill` from the driver's timer if needed).

use crate::Verdict;

#[derive(Clone, Copy)]
pub struct TokenBucket {
    tokens: u32,
    capacity: u32,
    refill: u32,
}

impl TokenBucket {
    /// A bucket that starts full and adds `refill_per_call` tokens on
    /// every check, capped at `capacity`.
    pub const fn new(capacity: u32, refill_per_call: u32) -> Self {
        TokenBucket {
            tokens: capacity,
            capacity,
            refill: refill_per_call,
        }
    }

    /// Refill up to capacity without consuming.
    pub fn refill(&mut self) {
        self.tokens = self.tokens.saturating_add(self.refill).min(self.capacity);
    }

    /// Consume one token if available.
    pub fn allow(&mut self) -> bool {
        self.refill();
        if self.tokens > 0 {
            self.tokens -= 1;
            true
        } else {
            false
        }
    }

    /// Rate-limit gate for the datapath: the packet is never modified
    /// (the parameter exists for signature compatibility with other
    /// datapath stages).
    pub fn check(&mut self, _pkt: &mut [u8]) -> Verdict {
        if self.allow() {
            Verdict::Pass
        } else {
            Verdict::Drop
        }
    }

    pub fn tokens(&self) -> u32 {
        self.tokens
    }
}

#[cfg(kani)]
mod verification {
    use super::*;

    #[kani::proof]
    fn verify_initial_pass() {
        let cap: u32 = kani::any();
        kani::assume(cap > 0 && cap <= 10);
        let mut bucket = TokenBucket::new(cap, 0);
        let mut pkt = [0u8; 4];
        assert!(bucket.check(&mut pkt) == Verdict::Pass);
    }

    #[kani::proof]
    #[kani::unwind(12)]
    fn verify_exhaustion() {
        let cap: u32 = kani::any();
        kani::assume(cap > 0 && cap <= 10);
        let mut bucket = TokenBucket::new(cap, 0);
        let mut pkt = [0u8; 4];
        let mut i: u32 = 0;
        while i < cap {
            assert!(bucket.check(&mut pkt) == Verdict::Pass);
            i += 1;
        }
        assert!(bucket.check(&mut pkt) == Verdict::Drop);
    }

    #[kani::proof]
    #[kani::unwind(12)]
    fn verify_refill_caps_at_capacity() {
        let cap: u32 = kani::any();
        let refill: u32 = kani::any();
        kani::assume(cap > 0 && cap <= 10);
        kani::assume(refill <= 10);
        let mut bucket = TokenBucket::new(cap, refill);
        let mut pkt = [0u8; 4];
        let mut i = 0;
        while i < 10 {
            bucket.check(&mut pkt);
            assert!(bucket.tokens() <= cap);
            i += 1;
        }
    }

    #[kani::proof]
    fn verify_no_overflow() {
        let refill: u32 = kani::any();
        let cap: u32 = kani::any();
        kani::assume(cap >= 1 && cap <= 10);
        kani::assume(refill <= 100);
        let mut bucket = TokenBucket::new(cap, refill);
        bucket.tokens = u32::MAX;
        bucket.refill();
        assert!(bucket.tokens() == cap);
    }

    #[kani::proof]
    fn verify_packet_untouched() {
        let cap: u32 = kani::any();
        kani::assume(cap <= 10);
        let mut bucket = TokenBucket::new(cap, 0);
        let mut pkt = [0xAA, 0xBB, 0xCC, 0xDD];
        let orig = pkt;
        let _ = bucket.check(&mut pkt);
        assert!(pkt == orig);
    }
}

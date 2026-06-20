use crate::Verdict;

const MAX_RATE_SLOTS: usize = 4;

struct RateLimitSlot {
    tokens: u32,
    capacity: u32,
    refill: u32,
}

impl RateLimitSlot {
    const fn empty() -> Self {
        RateLimitSlot {
            tokens: 0,
            capacity: 0,
            refill: 0,
        }
    }
}

static mut RATE_SLOTS: [RateLimitSlot; MAX_RATE_SLOTS] = [
    RateLimitSlot::empty(),
    RateLimitSlot::empty(),
    RateLimitSlot::empty(),
    RateLimitSlot::empty(),
];

static mut RATE_NEXT: usize = 0;

fn check_rate(idx: usize, _pkt: &mut [u8]) -> Verdict {
    unsafe {
        let slot = &mut RATE_SLOTS[idx];
        slot.tokens = slot.tokens.saturating_add(slot.refill).min(slot.capacity);
        if slot.tokens > 0 {
            slot.tokens -= 1;
            Verdict::Pass
        } else {
            Verdict::Drop
        }
    }
}

const RATE_RUNNERS: [crate::DatapathFn; MAX_RATE_SLOTS] = [
    |pkt| check_rate(0, pkt),
    |pkt| check_rate(1, pkt),
    |pkt| check_rate(2, pkt),
    |pkt| check_rate(3, pkt),
];

pub fn rate_limit(capacity: u32, refill_per_call: u32) -> crate::DatapathFn {
    unsafe {
        if RATE_NEXT >= MAX_RATE_SLOTS {
            return |_| Verdict::Drop;
        }
        let idx = RATE_NEXT;
        RATE_SLOTS[idx] = RateLimitSlot {
            tokens: capacity,
            capacity,
            refill: refill_per_call,
        };
        RATE_NEXT += 1;
        RATE_RUNNERS[idx]
    }
}

pub fn rate_limit_reset() {
    unsafe {
        let mut i = 0;
        while i < MAX_RATE_SLOTS {
            RATE_SLOTS[i] = RateLimitSlot::empty();
            i += 1;
        }
        RATE_NEXT = 0;
    }
}

#[cfg(kani)]
mod verification {
    use super::*;
    use crate::Verdict;

    #[kani::proof]
    fn verify_rate_limit_initial_pass() {
        let cap: u32 = kani::any();
        kani::assume(cap > 0 && cap <= 10);
        let mut slot = RateLimitSlot {
            tokens: cap,
            capacity: cap,
            refill: 0,
        };
        unsafe {
            RATE_SLOTS[0] = RateLimitSlot {
                tokens: slot.tokens,
                capacity: slot.capacity,
                refill: slot.refill,
            };
        }
        let mut pkt = [0u8; 4];
        let result = check_rate(0, &mut pkt);
        assert!(result == Verdict::Pass);
    }

    #[kani::proof]
    #[kani::unwind(12)]
    fn verify_rate_limit_exhaustion() {
        let cap: u32 = kani::any();
        kani::assume(cap > 0 && cap <= 10);
        unsafe {
            RATE_SLOTS[0] = RateLimitSlot {
                tokens: cap,
                capacity: cap,
                refill: 0,
            };
        }
        let mut pkt = [0u8; 4];
        let mut i: u32 = 0;
        while i < cap {
            let v = check_rate(0, &mut pkt);
            assert!(v == Verdict::Pass);
            i += 1;
        }
        let final_v = check_rate(0, &mut pkt);
        assert!(final_v == Verdict::Drop);
    }

    #[kani::proof]
    #[kani::unwind(12)]
    fn verify_rate_limit_refill_caps() {
        let cap: u32 = kani::any();
        let refill: u32 = kani::any();
        kani::assume(cap > 0 && cap <= 10);
        kani::assume(refill <= 10);
        unsafe {
            RATE_SLOTS[0] = RateLimitSlot {
                tokens: cap,
                capacity: cap,
                refill,
            };
        }
        let mut pkt = [0u8; 4];
        let mut i = 0;
        while i < 10 {
            check_rate(0, &mut pkt);
            let tokens = unsafe { RATE_SLOTS[0].tokens };
            assert!(tokens <= cap);
            i += 1;
        }
    }

    #[kani::proof]
    fn verify_rate_limit_no_overflow() {
        let refill: u32 = kani::any();
        let cap: u32 = kani::any();
        kani::assume(cap >= 1 && cap <= 10);
        kani::assume(refill <= 100);
        unsafe {
            RATE_SLOTS[0] = RateLimitSlot {
                tokens: u32::MAX,
                capacity: cap,
                refill,
            };
        }
        let mut pkt = [0u8; 4];
        check_rate(0, &mut pkt);
        let tokens = unsafe { RATE_SLOTS[0].tokens };
        assert!(tokens <= cap);
    }

    #[kani::proof]
    fn verify_rate_limit_packet_untouched() {
        let cap: u32 = kani::any();
        kani::assume(cap <= 10);
        unsafe {
            RATE_SLOTS[0] = RateLimitSlot {
                tokens: cap,
                capacity: cap,
                refill: 0,
            };
        }
        let mut pkt = [0xAA, 0xBB, 0xCC, 0xDD];
        let orig = pkt;
        check_rate(0, &mut pkt);
        assert!(pkt[0] == orig[0]);
        assert!(pkt[1] == orig[1]);
        assert!(pkt[2] == orig[2]);
        assert!(pkt[3] == orig[3]);
    }
}

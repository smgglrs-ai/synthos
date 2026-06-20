use crate::Verdict;

const MAX_REWRITE_SLOTS: usize = 8;
const MAX_REWRITE_LEN: usize = 16;

struct RewriteSlot {
    offset: usize,
    data: [u8; MAX_REWRITE_LEN],
    data_len: usize,
}

impl RewriteSlot {
    const fn empty() -> Self {
        RewriteSlot {
            offset: 0,
            data: [0u8; MAX_REWRITE_LEN],
            data_len: 0,
        }
    }
}

static mut REWRITE_SLOTS: [RewriteSlot; MAX_REWRITE_SLOTS] = [
    RewriteSlot::empty(),
    RewriteSlot::empty(),
    RewriteSlot::empty(),
    RewriteSlot::empty(),
    RewriteSlot::empty(),
    RewriteSlot::empty(),
    RewriteSlot::empty(),
    RewriteSlot::empty(),
];
static mut REWRITE_NEXT: usize = 0;

fn run_rewrite(idx: usize, pkt: &mut [u8]) -> Verdict {
    let slot = unsafe { &REWRITE_SLOTS[idx] };
    rewrite_check(slot.offset, &slot.data[..slot.data_len], pkt)
}

fn rewrite_check(offset: usize, new_bytes: &[u8], pkt: &mut [u8]) -> Verdict {
    let end = match offset.checked_add(new_bytes.len()) {
        Some(e) => e,
        None => return Verdict::Drop,
    };
    if end > pkt.len() {
        return Verdict::Drop;
    }
    let mut i = 0;
    while i < new_bytes.len() {
        pkt[offset + i] = new_bytes[i];
        i += 1;
    }
    Verdict::Modified(pkt.len() as u16)
}

const REWRITE_RUNNERS: [crate::DatapathFn; MAX_REWRITE_SLOTS] = [
    |pkt| run_rewrite(0, pkt),
    |pkt| run_rewrite(1, pkt),
    |pkt| run_rewrite(2, pkt),
    |pkt| run_rewrite(3, pkt),
    |pkt| run_rewrite(4, pkt),
    |pkt| run_rewrite(5, pkt),
    |pkt| run_rewrite(6, pkt),
    |pkt| run_rewrite(7, pkt),
];

pub fn rewrite_bytes(offset: usize, new_bytes: &[u8]) -> crate::DatapathFn {
    unsafe {
        if REWRITE_NEXT >= MAX_REWRITE_SLOTS || new_bytes.len() > MAX_REWRITE_LEN {
            return |_pkt| Verdict::Drop;
        }
        let idx = REWRITE_NEXT;
        REWRITE_SLOTS[idx].offset = offset;
        let mut i = 0;
        while i < new_bytes.len() {
            REWRITE_SLOTS[idx].data[i] = new_bytes[i];
            i += 1;
        }
        REWRITE_SLOTS[idx].data_len = new_bytes.len();
        REWRITE_NEXT += 1;
        REWRITE_RUNNERS[idx]
    }
}

#[cfg(kani)]
mod verification {
    use super::*;
    use crate::Verdict;

    #[kani::proof]
    #[kani::unwind(10)]
    fn verify_rewrite_bounds_safe() {
        let offset: usize = kani::any();
        kani::assume(offset <= 8);
        let data_len: usize = kani::any();
        kani::assume(data_len <= 4);
        let mut new_bytes = [0u8; MAX_REWRITE_LEN];
        let mut i = 0;
        while i < data_len {
            new_bytes[i] = kani::any();
            i += 1;
        }
        let pkt_len: usize = kani::any();
        kani::assume(pkt_len <= 8);
        kani::assume(offset + data_len > pkt_len);
        let mut pkt = [0u8; 8];
        let result = rewrite_check(offset, &new_bytes[..data_len], &mut pkt[..pkt_len]);
        assert!(result == Verdict::Drop);
    }

    #[kani::proof]
    #[kani::unwind(10)]
    fn verify_rewrite_modifies_only_target() {
        let pkt_len: usize = kani::any();
        kani::assume(pkt_len > 0 && pkt_len <= 8);
        let mut pkt = [0u8; 8];
        let mut original = [0u8; 8];
        let mut i = 0;
        while i < pkt_len {
            pkt[i] = kani::any();
            original[i] = pkt[i];
            i += 1;
        }
        let data_len: usize = kani::any();
        kani::assume(data_len <= 4 && data_len <= pkt_len);
        let offset: usize = kani::any();
        kani::assume(offset <= pkt_len);
        kani::assume(offset + data_len <= pkt_len);
        let mut new_bytes = [0u8; MAX_REWRITE_LEN];
        i = 0;
        while i < data_len {
            new_bytes[i] = kani::any();
            i += 1;
        }
        rewrite_check(offset, &new_bytes[..data_len], &mut pkt[..pkt_len]);
        i = 0;
        while i < pkt_len {
            if i < offset || i >= offset + data_len {
                assert!(pkt[i] == original[i]);
            }
            i += 1;
        }
    }

    #[kani::proof]
    #[kani::unwind(10)]
    fn verify_rewrite_returns_modified() {
        let pkt_len: usize = kani::any();
        kani::assume(pkt_len > 0 && pkt_len <= 8);
        let mut pkt = [0u8; 8];
        let data_len: usize = kani::any();
        kani::assume(data_len > 0 && data_len <= 4 && data_len <= pkt_len);
        let offset: usize = kani::any();
        kani::assume(offset <= pkt_len);
        kani::assume(offset + data_len <= pkt_len);
        let mut new_bytes = [0u8; MAX_REWRITE_LEN];
        let mut i = 0;
        while i < data_len {
            new_bytes[i] = kani::any();
            i += 1;
        }
        let result = rewrite_check(offset, &new_bytes[..data_len], &mut pkt[..pkt_len]);
        assert!(result == Verdict::Modified(pkt_len as u16));
    }

    #[kani::proof]
    #[kani::unwind(10)]
    fn verify_rewrite_zero_len() {
        let pkt_len: usize = kani::any();
        kani::assume(pkt_len > 0 && pkt_len <= 8);
        let mut pkt = [0u8; 8];
        let offset: usize = kani::any();
        kani::assume(offset <= pkt_len);
        let result = rewrite_check(offset, &[], &mut pkt[..pkt_len]);
        assert!(result == Verdict::Modified(pkt_len as u16));
    }
}

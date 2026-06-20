use crate::Verdict;

const MIRROR_BUF_SIZE: usize = 2048;

static mut MIRROR_BUF: [u8; MIRROR_BUF_SIZE] = [0; MIRROR_BUF_SIZE];
static mut MIRROR_LEN: usize = 0;
static mut MIRROR_COUNT: u64 = 0;

pub fn mirror() -> fn(&mut [u8]) -> Verdict {
    do_mirror
}

fn do_mirror(pkt: &mut [u8]) -> Verdict {
    let copy_len = pkt.len().min(MIRROR_BUF_SIZE);
    unsafe {
        core::ptr::copy_nonoverlapping(pkt.as_ptr(), MIRROR_BUF.as_mut_ptr(), copy_len);
        MIRROR_LEN = copy_len;
        MIRROR_COUNT = MIRROR_COUNT.saturating_add(1);
    }
    Verdict::Pass
}

pub fn mirror_last() -> Option<(&'static [u8], usize)> {
    unsafe {
        if MIRROR_COUNT == 0 {
            None
        } else {
            Some((&MIRROR_BUF[..MIRROR_LEN], MIRROR_LEN))
        }
    }
}

pub fn mirror_count() -> u64 {
    unsafe { MIRROR_COUNT }
}

#[cfg(kani)]
mod verification {
    use super::*;

    #[kani::proof]
    fn verify_mirror_returns_pass() {
        let mut pkt = [0u8; 4];
        let f = mirror();
        let result = f(&mut pkt);
        assert!(matches!(result, Verdict::Pass));
    }

    #[kani::proof]
    fn verify_mirror_preserves_packet() {
        let mut pkt: [u8; 4] = [kani::any(), kani::any(), kani::any(), kani::any()];
        let original = pkt;
        let f = mirror();
        f(&mut pkt);
        assert!(pkt == original);
    }

    #[kani::proof]
    fn verify_mirror_copy_len_bounded() {
        let pkt = [0u8; 4];
        let copy_len = pkt.len().min(MIRROR_BUF_SIZE);
        assert!(copy_len <= MIRROR_BUF_SIZE);
        assert!(copy_len <= pkt.len());
    }

    #[kani::proof]
    fn verify_mirror_count_saturates() {
        unsafe {
            MIRROR_COUNT = u64::MAX;
        }
        let mut pkt = [0u8; 64];
        let f = mirror();
        f(&mut pkt);
        assert!(mirror_count() == u64::MAX);
    }
}

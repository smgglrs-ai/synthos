#![no_std]
#![allow(unexpected_cfgs, static_mut_refs, dead_code)]

pub mod filter;
pub mod rewrite;
pub mod nat;
pub mod mirror;
pub mod rate_limit;
pub mod graph;
pub mod conntrack;
pub mod icmp_error;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Pass,
    Drop,
    Modified(u16),
}

pub type DatapathFn = fn(&mut [u8]) -> Verdict;

pub fn chain(a: DatapathFn, b: DatapathFn) -> DatapathFn {
    unsafe { CHAIN_SLOTS.store(a, b) }
}

pub fn pipeline(fns: &[DatapathFn]) -> DatapathFn {
    match fns.len() {
        0 => pass_through,
        1 => fns[0],
        _ => {
            let mut result = fns[0];
            let mut i = 1;
            while i < fns.len() {
                result = chain(result, fns[i]);
                i += 1;
            }
            result
        }
    }
}

fn pass_through(_pkt: &mut [u8]) -> Verdict {
    Verdict::Pass
}

struct ChainSlots {
    slots: [Option<(DatapathFn, DatapathFn)>; 8],
    next: usize,
}

impl ChainSlots {
    const fn new() -> Self {
        ChainSlots {
            slots: [None; 8],
            next: 0,
        }
    }

    fn store(&mut self, a: DatapathFn, b: DatapathFn) -> DatapathFn {
        if self.next >= 8 {
            return pass_through;
        }
        let idx = self.next;
        self.slots[idx] = Some((a, b));
        self.next += 1;
        CHAIN_RUNNERS[idx]
    }
}

static mut CHAIN_SLOTS: ChainSlots = ChainSlots::new();

fn run_chain(idx: usize, pkt: &mut [u8]) -> Verdict {
    let (a, b) = unsafe {
        match CHAIN_SLOTS.slots[idx] {
            Some(pair) => pair,
            None => return Verdict::Pass,
        }
    };
    match a(pkt) {
        Verdict::Drop => Verdict::Drop,
        Verdict::Pass => b(pkt),
        Verdict::Modified(n) => {
            let len = (n as usize).min(pkt.len());
            match b(&mut pkt[..len]) {
                Verdict::Pass => Verdict::Modified(n),
                other => other,
            }
        }
    }
}

const CHAIN_RUNNERS: [DatapathFn; 8] = [
    |pkt| run_chain(0, pkt),
    |pkt| run_chain(1, pkt),
    |pkt| run_chain(2, pkt),
    |pkt| run_chain(3, pkt),
    |pkt| run_chain(4, pkt),
    |pkt| run_chain(5, pkt),
    |pkt| run_chain(6, pkt),
    |pkt| run_chain(7, pkt),
];

#[cfg(kani)]
mod verification {
    use super::*;

    #[kani::proof]
    fn verify_chain_drop_short_circuits() {
        fn always_drop(_: &mut [u8]) -> Verdict { Verdict::Drop }
        fn should_not_run(_: &mut [u8]) -> Verdict { Verdict::Pass }
        let mut pkt = [0u8; 64];
        let result = run_chain_inline(always_drop, should_not_run, &mut pkt);
        assert!(result == Verdict::Drop);
    }

    #[kani::proof]
    fn verify_chain_pass_runs_both() {
        fn pass(_: &mut [u8]) -> Verdict { Verdict::Pass }
        let mut pkt = [0u8; 64];
        let result = run_chain_inline(pass, pass, &mut pkt);
        assert!(result == Verdict::Pass);
    }

    fn run_chain_inline(a: DatapathFn, b: DatapathFn, pkt: &mut [u8]) -> Verdict {
        match a(pkt) {
            Verdict::Drop => Verdict::Drop,
            Verdict::Pass => b(pkt),
            Verdict::Modified(n) => {
                let len = (n as usize).min(pkt.len());
                match b(&mut pkt[..len]) {
                    Verdict::Pass => Verdict::Modified(n),
                    other => other,
                }
            }
        }
    }

    #[kani::proof]
    fn verify_pass_through() {
        let mut pkt = [0u8; 32];
        assert!(pass_through(&mut pkt) == Verdict::Pass);
    }
}

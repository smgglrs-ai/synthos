use crate::Verdict;

const MAX_FILTER_SLOTS: usize = 8;

// --- Ethertype filter ---

static mut ETHERTYPE_SLOTS: [u16; MAX_FILTER_SLOTS] = [0; MAX_FILTER_SLOTS];
static mut ETHERTYPE_NEXT: usize = 0;

pub fn filter_ethertype(ethertype: u16) -> fn(&mut [u8]) -> Verdict {
    unsafe {
        if ETHERTYPE_NEXT >= MAX_FILTER_SLOTS {
            return drop_all;
        }
        let idx = ETHERTYPE_NEXT;
        ETHERTYPE_SLOTS[idx] = ethertype;
        ETHERTYPE_NEXT += 1;
        ETHERTYPE_RUNNERS[idx]
    }
}

fn check_ethertype(idx: usize, pkt: &mut [u8]) -> Verdict {
    if pkt.len() < 14 {
        return Verdict::Drop;
    }
    let et = ((pkt[12] as u16) << 8) | pkt[13] as u16;
    let expected = unsafe { ETHERTYPE_SLOTS[idx] };
    if et == expected {
        Verdict::Pass
    } else {
        Verdict::Drop
    }
}

const ETHERTYPE_RUNNERS: [fn(&mut [u8]) -> Verdict; MAX_FILTER_SLOTS] = [
    |pkt| check_ethertype(0, pkt),
    |pkt| check_ethertype(1, pkt),
    |pkt| check_ethertype(2, pkt),
    |pkt| check_ethertype(3, pkt),
    |pkt| check_ethertype(4, pkt),
    |pkt| check_ethertype(5, pkt),
    |pkt| check_ethertype(6, pkt),
    |pkt| check_ethertype(7, pkt),
];

// --- IPv4 protocol filter ---

static mut PROTOCOL_SLOTS: [u8; MAX_FILTER_SLOTS] = [0; MAX_FILTER_SLOTS];
static mut PROTOCOL_NEXT: usize = 0;

pub fn filter_ipv4_protocol(protocol: u8) -> fn(&mut [u8]) -> Verdict {
    unsafe {
        if PROTOCOL_NEXT >= MAX_FILTER_SLOTS {
            return drop_all;
        }
        let idx = PROTOCOL_NEXT;
        PROTOCOL_SLOTS[idx] = protocol;
        PROTOCOL_NEXT += 1;
        PROTOCOL_RUNNERS[idx]
    }
}

fn check_protocol(idx: usize, pkt: &mut [u8]) -> Verdict {
    if pkt.len() < 34 {
        return Verdict::Drop;
    }
    let et = ((pkt[12] as u16) << 8) | pkt[13] as u16;
    if et != 0x0800 {
        return Verdict::Drop;
    }
    let expected = unsafe { PROTOCOL_SLOTS[idx] };
    if pkt[23] == expected {
        Verdict::Pass
    } else {
        Verdict::Drop
    }
}

const PROTOCOL_RUNNERS: [fn(&mut [u8]) -> Verdict; MAX_FILTER_SLOTS] = [
    |pkt| check_protocol(0, pkt),
    |pkt| check_protocol(1, pkt),
    |pkt| check_protocol(2, pkt),
    |pkt| check_protocol(3, pkt),
    |pkt| check_protocol(4, pkt),
    |pkt| check_protocol(5, pkt),
    |pkt| check_protocol(6, pkt),
    |pkt| check_protocol(7, pkt),
];

// --- IPv4 destination IP filter ---

static mut IP_DST_SLOTS: [[u8; 4]; MAX_FILTER_SLOTS] = [[0; 4]; MAX_FILTER_SLOTS];
static mut IP_DST_NEXT: usize = 0;

pub fn filter_ip_dst(ip: [u8; 4]) -> fn(&mut [u8]) -> Verdict {
    unsafe {
        if IP_DST_NEXT >= MAX_FILTER_SLOTS {
            return drop_all;
        }
        let idx = IP_DST_NEXT;
        IP_DST_SLOTS[idx] = ip;
        IP_DST_NEXT += 1;
        IP_DST_RUNNERS[idx]
    }
}

fn check_ip_dst(idx: usize, pkt: &mut [u8]) -> Verdict {
    if pkt.len() < 34 {
        return Verdict::Drop;
    }
    let et = ((pkt[12] as u16) << 8) | pkt[13] as u16;
    if et != 0x0800 {
        return Verdict::Drop;
    }
    let expected = unsafe { IP_DST_SLOTS[idx] };
    if pkt[30] == expected[0]
        && pkt[31] == expected[1]
        && pkt[32] == expected[2]
        && pkt[33] == expected[3]
    {
        Verdict::Pass
    } else {
        Verdict::Drop
    }
}

const IP_DST_RUNNERS: [fn(&mut [u8]) -> Verdict; MAX_FILTER_SLOTS] = [
    |pkt| check_ip_dst(0, pkt),
    |pkt| check_ip_dst(1, pkt),
    |pkt| check_ip_dst(2, pkt),
    |pkt| check_ip_dst(3, pkt),
    |pkt| check_ip_dst(4, pkt),
    |pkt| check_ip_dst(5, pkt),
    |pkt| check_ip_dst(6, pkt),
    |pkt| check_ip_dst(7, pkt),
];

fn drop_all(_: &mut [u8]) -> Verdict {
    Verdict::Drop
}

#[cfg(kani)]
mod verification {
    use crate::Verdict;
    use super::{check_ethertype, check_protocol};

    #[kani::proof]
    fn verify_ethertype_short_packet() {
        let len: usize = kani::any();
        kani::assume(len < 14 && len <= 64);
        let mut buf = [0u8; 64];
        let pkt = &mut buf[..len];
        let result = check_ethertype(0, pkt);
        assert!(matches!(result, Verdict::Drop));
    }

    #[kani::proof]
    fn verify_ethertype_match() {
        let mut pkt = [0u8; 14];
        unsafe {
            super::ETHERTYPE_SLOTS[0] = 0x0800;
        }
        pkt[12] = 0x08;
        pkt[13] = 0x00;
        let result = check_ethertype(0, &mut pkt);
        assert!(matches!(result, Verdict::Pass));
    }

    #[kani::proof]
    fn verify_ethertype_mismatch() {
        let mut pkt = [0u8; 14];
        unsafe {
            super::ETHERTYPE_SLOTS[0] = 0x0800;
        }
        pkt[12] = 0x86;
        pkt[13] = 0xDD;
        let result = check_ethertype(0, &mut pkt);
        assert!(matches!(result, Verdict::Drop));
    }

    #[kani::proof]
    fn verify_ethertype_no_mutation() {
        let mut pkt = [0u8; 14];
        let b12: u8 = kani::any();
        let b13: u8 = kani::any();
        pkt[12] = b12;
        pkt[13] = b13;
        unsafe {
            super::ETHERTYPE_SLOTS[0] = 0x0800;
        }
        let snapshot = pkt;
        let _ = check_ethertype(0, &mut pkt);
        assert!(pkt == snapshot);
    }

    #[kani::proof]
    fn verify_protocol_short_packet() {
        let len: usize = kani::any();
        kani::assume(len < 34 && len <= 64);
        let mut buf = [0u8; 64];
        let pkt = &mut buf[..len];
        let result = check_protocol(0, pkt);
        assert!(matches!(result, Verdict::Drop));
    }
}

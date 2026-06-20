use crate::Verdict;

#[derive(Clone, Copy)]
enum NatDirection {
    Src,
    Dst,
}

#[derive(Clone, Copy)]
struct NatSlot {
    old_ip: [u8; 4],
    new_ip: [u8; 4],
    direction: NatDirection,
}

struct NatSlots {
    slots: [Option<NatSlot>; 8],
    next: usize,
}

impl NatSlots {
    const fn new() -> Self {
        NatSlots {
            slots: [None; 8],
            next: 0,
        }
    }

    fn store(&mut self, slot: NatSlot) -> Option<usize> {
        if self.next >= 8 {
            return None;
        }
        let idx = self.next;
        self.slots[idx] = Some(slot);
        self.next += 1;
        Some(idx)
    }
}

static mut NAT_SLOTS: NatSlots = NatSlots::new();

fn ip_checksum(header: &[u8]) -> u16 {
    let mut sum: u32 = 0;
    let mut i = 0;
    while i + 1 < header.len() {
        sum += ((header[i] as u32) << 8) | header[i + 1] as u32;
        i += 2;
    }
    while sum >> 16 != 0 {
        sum = (sum & 0xFFFF) + (sum >> 16);
    }
    !(sum as u16)
}

fn apply_nat(slot: &NatSlot, pkt: &mut [u8]) -> Verdict {
    if pkt.len() < 34 {
        return Verdict::Pass;
    }
    let ethertype = ((pkt[12] as u16) << 8) | pkt[13] as u16;
    if ethertype != 0x0800 {
        return Verdict::Pass;
    }

    let (offset, old_ip) = match slot.direction {
        NatDirection::Src => (26, slot.old_ip),
        NatDirection::Dst => (30, slot.old_ip),
    };

    if pkt[offset] != old_ip[0]
        || pkt[offset + 1] != old_ip[1]
        || pkt[offset + 2] != old_ip[2]
        || pkt[offset + 3] != old_ip[3]
    {
        return Verdict::Pass;
    }

    pkt[offset] = slot.new_ip[0];
    pkt[offset + 1] = slot.new_ip[1];
    pkt[offset + 2] = slot.new_ip[2];
    pkt[offset + 3] = slot.new_ip[3];

    // Zero checksum field before recalculating
    pkt[24] = 0;
    pkt[25] = 0;
    let cksum = ip_checksum(&pkt[14..34]);
    pkt[24] = (cksum >> 8) as u8;
    pkt[25] = (cksum & 0xFF) as u8;

    Verdict::Modified(pkt.len() as u16)
}

fn run_nat(idx: usize, pkt: &mut [u8]) -> Verdict {
    let slot = unsafe {
        match NAT_SLOTS.slots[idx] {
            Some(s) => s,
            None => return Verdict::Pass,
        }
    };
    apply_nat(&slot, pkt)
}

const NAT_RUNNERS: [crate::DatapathFn; 8] = [
    |pkt| run_nat(0, pkt),
    |pkt| run_nat(1, pkt),
    |pkt| run_nat(2, pkt),
    |pkt| run_nat(3, pkt),
    |pkt| run_nat(4, pkt),
    |pkt| run_nat(5, pkt),
    |pkt| run_nat(6, pkt),
    |pkt| run_nat(7, pkt),
];

fn pass_through(_pkt: &mut [u8]) -> Verdict {
    Verdict::Pass
}

pub fn nat_src(old_ip: [u8; 4], new_ip: [u8; 4]) -> crate::DatapathFn {
    let slot = NatSlot {
        old_ip,
        new_ip,
        direction: NatDirection::Src,
    };
    match unsafe { NAT_SLOTS.store(slot) } {
        Some(idx) => NAT_RUNNERS[idx],
        None => pass_through,
    }
}

pub fn nat_dst(old_ip: [u8; 4], new_ip: [u8; 4]) -> crate::DatapathFn {
    let slot = NatSlot {
        old_ip,
        new_ip,
        direction: NatDirection::Dst,
    };
    match unsafe { NAT_SLOTS.store(slot) } {
        Some(idx) => NAT_RUNNERS[idx],
        None => pass_through,
    }
}

#[cfg(kani)]
mod verification {
    use super::*;

    fn make_ipv4_frame(src: [u8; 4], dst: [u8; 4]) -> [u8; 34] {
        let mut frame = [0u8; 34];
        // Ethertype IPv4
        frame[12] = 0x08;
        frame[13] = 0x00;
        // IPv4 header: version/IHL
        frame[14] = 0x45;
        // Total length = 20
        frame[16] = 0x00;
        frame[17] = 20;
        // TTL + protocol
        frame[22] = 64;
        frame[23] = 6; // TCP
        // Src IP
        frame[26] = src[0];
        frame[27] = src[1];
        frame[28] = src[2];
        frame[29] = src[3];
        // Dst IP
        frame[30] = dst[0];
        frame[31] = dst[1];
        frame[32] = dst[2];
        frame[33] = dst[3];
        // Compute and set checksum
        frame[24] = 0;
        frame[25] = 0;
        let cksum = ip_checksum(&frame[14..34]);
        frame[24] = (cksum >> 8) as u8;
        frame[25] = (cksum & 0xFF) as u8;
        frame
    }

    #[kani::proof]
    fn verify_nat_non_ipv4_passes() {
        let mut frame = [0u8; 34];
        // ARP ethertype
        frame[12] = 0x08;
        frame[13] = 0x06;
        let saved = frame;
        let slot = NatSlot {
            old_ip: [10, 0, 0, 1],
            new_ip: [192, 168, 1, 1],
            direction: NatDirection::Src,
        };
        let result = apply_nat(&slot, &mut frame);
        assert!(result == Verdict::Pass);
        assert!(frame == saved);
    }

    #[kani::proof]
    fn verify_nat_src_replaces_ip() {
        let old_ip = [10, 0, 0, 1];
        let new_ip = [192, 168, 1, 1];
        let dst_ip = [10, 0, 0, 2];
        let mut frame = make_ipv4_frame(old_ip, dst_ip);
        let slot = NatSlot {
            old_ip,
            new_ip,
            direction: NatDirection::Src,
        };
        let result = apply_nat(&slot, &mut frame);
        assert!(matches!(result, Verdict::Modified(_)));
        assert!(frame[26] == new_ip[0]);
        assert!(frame[27] == new_ip[1]);
        assert!(frame[28] == new_ip[2]);
        assert!(frame[29] == new_ip[3]);
    }

    #[kani::proof]
    fn verify_nat_checksum_valid() {
        let old_ip = [10, 0, 0, 1];
        let new_ip = [192, 168, 1, 1];
        let dst_ip = [10, 0, 0, 2];
        let mut frame = make_ipv4_frame(old_ip, dst_ip);
        let slot = NatSlot {
            old_ip,
            new_ip,
            direction: NatDirection::Src,
        };
        let result = apply_nat(&slot, &mut frame);
        if matches!(result, Verdict::Modified(_)) {
            let recomputed = ip_checksum(&frame[14..34]);
            assert!(recomputed == 0);
        }
    }

    #[kani::proof]
    fn verify_nat_only_ip_and_checksum_changed() {
        let old_ip = [10, 0, 0, 1];
        let new_ip = [192, 168, 1, 1];
        let dst_ip = [10, 0, 0, 2];
        let mut frame = make_ipv4_frame(old_ip, dst_ip);
        let saved = frame;
        let slot = NatSlot {
            old_ip,
            new_ip,
            direction: NatDirection::Src,
        };
        apply_nat(&slot, &mut frame);
        // Ethernet header unchanged (0..14)
        let mut i = 0;
        while i < 14 {
            assert!(frame[i] == saved[i]);
            i += 1;
        }
        // IP header bytes outside checksum (24..26) and src IP (26..30) unchanged
        // Bytes 14..24 (version, IHL, DSCP, total len, id, flags, TTL, proto)
        i = 14;
        while i < 24 {
            assert!(frame[i] == saved[i]);
            i += 1;
        }
        // Dst IP unchanged (30..34)
        assert!(frame[30] == saved[30]);
        assert!(frame[31] == saved[31]);
        assert!(frame[32] == saved[32]);
        assert!(frame[33] == saved[33]);
    }

    #[kani::proof]
    fn verify_nat_short_packet() {
        let mut frame = [0u8; 20];
        // Even with IPv4 ethertype, too short
        frame[12] = 0x08;
        frame[13] = 0x00;
        let saved = frame;
        let slot = NatSlot {
            old_ip: [10, 0, 0, 1],
            new_ip: [192, 168, 1, 1],
            direction: NatDirection::Src,
        };
        let result = apply_nat(&slot, &mut frame);
        assert!(result == Verdict::Pass);
        assert!(frame == saved);
    }
}

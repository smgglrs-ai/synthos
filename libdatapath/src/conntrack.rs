#[cfg(not(kani))]
pub(crate) const MAX_FLOWS: usize = 64;
#[cfg(kani)]
pub(crate) const MAX_FLOWS: usize = 4;

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct FlowKey {
    pub src_ip: [u8; 4],
    pub dst_ip: [u8; 4],
    pub src_port: u16,
    pub dst_port: u16,
    pub protocol: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlowState {
    Empty,
    New,
    Established,
    Closing,
}

#[derive(Clone, Copy)]
struct FlowEntry {
    key: FlowKey,
    reverse_key: FlowKey,
    state: FlowState,
    nat_ip: [u8; 4],
    nat_port: u16,
    packets: u32,
}

const EMPTY_KEY: FlowKey = FlowKey {
    src_ip: [0; 4],
    dst_ip: [0; 4],
    src_port: 0,
    dst_port: 0,
    protocol: 0,
};

const EMPTY_ENTRY: FlowEntry = FlowEntry {
    key: EMPTY_KEY,
    reverse_key: EMPTY_KEY,
    state: FlowState::Empty,
    nat_ip: [0; 4],
    nat_port: 0,
    packets: 0,
};

pub struct FlowTable {
    entries: [FlowEntry; MAX_FLOWS],
}

impl FlowTable {
    pub const fn new() -> Self {
        FlowTable {
            entries: [EMPTY_ENTRY; MAX_FLOWS],
        }
    }

    pub fn lookup(&self, key: &FlowKey) -> Option<(usize, FlowState)> {
        let mut i = 0;
        while i < MAX_FLOWS {
            if self.entries[i].state != FlowState::Empty && flow_key_eq(&self.entries[i].key, key) {
                return Some((i, self.entries[i].state));
            }
            i += 1;
        }
        None
    }

    /// Look up a flow by its reverse (return-direction) key.
    ///
    /// Returns the entry index and the original outbound key, which is
    /// what a NAPT inbound translation must restore.
    pub fn lookup_reverse(&self, key: &FlowKey) -> Option<(usize, FlowKey)> {
        let mut i = 0;
        while i < MAX_FLOWS {
            if self.entries[i].state != FlowState::Empty
                && flow_key_eq(&self.entries[i].reverse_key, key)
            {
                return Some((i, self.entries[i].key));
            }
            i += 1;
        }
        None
    }

    /// True if `(ip, port)` is already reserved as a NAPT translation.
    pub fn translated_port_in_use(&self, ip: [u8; 4], port: u16) -> bool {
        let mut i = 0;
        while i < MAX_FLOWS {
            let e = &self.entries[i];
            if e.state != FlowState::Empty && e.nat_port == port && e.nat_ip == ip {
                return true;
            }
            i += 1;
        }
        false
    }

    pub fn insert(&mut self, key: FlowKey, reverse: FlowKey) -> Option<usize> {
        let mut i = 0;
        while i < MAX_FLOWS {
            if self.entries[i].state == FlowState::Empty {
                self.entries[i] = FlowEntry {
                    key,
                    reverse_key: reverse,
                    state: FlowState::New,
                    nat_ip: [0; 4],
                    nat_port: 0,
                    packets: 0,
                };
                return Some(i);
            }
            i += 1;
        }
        None
    }

    pub fn update_state(&mut self, idx: usize, state: FlowState) -> bool {
        if idx >= MAX_FLOWS {
            return false;
        }
        let current = self.entries[idx].state;
        let valid = matches!(
            (current, state),
            (FlowState::New, FlowState::Established) | (FlowState::Established, FlowState::Closing)
        );
        if valid {
            self.entries[idx].state = state;
        }
        valid
    }

    pub fn remove(&mut self, idx: usize) {
        if idx < MAX_FLOWS {
            self.entries[idx] = EMPTY_ENTRY;
        }
    }

    pub fn set_nat(&mut self, idx: usize, ip: [u8; 4], port: u16) {
        if idx < MAX_FLOWS && self.entries[idx].state != FlowState::Empty {
            self.entries[idx].nat_ip = ip;
            self.entries[idx].nat_port = port;
        }
    }

    pub fn get_nat(&self, idx: usize) -> Option<([u8; 4], u16)> {
        if idx >= MAX_FLOWS || self.entries[idx].state == FlowState::Empty {
            return None;
        }
        Some((self.entries[idx].nat_ip, self.entries[idx].nat_port))
    }

    pub fn count_packet(&mut self, idx: usize) {
        if idx < MAX_FLOWS && self.entries[idx].state != FlowState::Empty {
            self.entries[idx].packets = self.entries[idx].packets.saturating_add(1);
        }
    }
}

impl Default for FlowTable {
    fn default() -> Self {
        Self::new()
    }
}

fn flow_key_eq(a: &FlowKey, b: &FlowKey) -> bool {
    a.src_ip == b.src_ip
        && a.dst_ip == b.dst_ip
        && a.src_port == b.src_port
        && a.dst_port == b.dst_port
        && a.protocol == b.protocol
}

pub fn extract_flow_key(frame: &[u8]) -> Option<FlowKey> {
    if frame.len() < 38 {
        return None;
    }
    let ethertype = ((frame[12] as u16) << 8) | frame[13] as u16;
    if ethertype != 0x0800 {
        return None;
    }
    let protocol = frame[23];
    if protocol != 6 && protocol != 17 {
        return None;
    }
    let src_ip = [frame[26], frame[27], frame[28], frame[29]];
    let dst_ip = [frame[30], frame[31], frame[32], frame[33]];
    let src_port = ((frame[34] as u16) << 8) | frame[35] as u16;
    let dst_port = ((frame[36] as u16) << 8) | frame[37] as u16;
    Some(FlowKey {
        src_ip,
        dst_ip,
        src_port,
        dst_port,
        protocol,
    })
}

/// Extract a flow key for an ICMP echo request or reply.
///
/// ICMP has no ports, so the echo identifier is stored in `src_port`
/// and `dst_port` stays zero. The reverse entry is *not*
/// [`reverse_flow_key`] of this key: the reply carries the translated
/// identifier and is addressed to the external address, so the caller
/// records an explicit reverse key.
pub fn extract_icmp_echo_key(frame: &[u8]) -> Option<FlowKey> {
    if frame.len() < 42 {
        return None;
    }
    let ethertype = ((frame[12] as u16) << 8) | frame[13] as u16;
    if ethertype != 0x0800 || frame[14] >> 4 != 4 || frame[23] != 1 {
        return None;
    }
    if crate::ipv4::is_fragment(frame) {
        return None;
    }
    let header_len = ((frame[14] & 0x0F) as usize) * 4;
    if header_len < 20 {
        return None;
    }
    let l4 = crate::ipv4::ETH_HDR_LEN + header_len;
    if frame.len() < l4 + 8 {
        return None;
    }
    let icmp_type = frame[l4];
    let code = frame[l4 + 1];
    // Echo request (8) and echo reply (0) only; errors carry an
    // embedded packet and are not identifier-translated.
    if code != 0 || (icmp_type != 8 && icmp_type != 0) {
        return None;
    }
    let id = ((frame[l4 + 4] as u16) << 8) | frame[l4 + 5] as u16;
    Some(FlowKey {
        src_ip: [frame[26], frame[27], frame[28], frame[29]],
        dst_ip: [frame[30], frame[31], frame[32], frame[33]],
        src_port: id,
        dst_port: 0,
        protocol: 1,
    })
}

pub fn reverse_flow_key(key: &FlowKey) -> FlowKey {
    FlowKey {
        src_ip: key.dst_ip,
        dst_ip: key.src_ip,
        src_port: key.dst_port,
        dst_port: key.src_port,
        protocol: key.protocol,
    }
}

#[cfg(kani)]
mod verification {
    use super::*;

    #[kani::proof]
    #[kani::unwind(6)]
    fn verify_insert_lookup_roundtrip() {
        let mut table = FlowTable::new();
        let key = FlowKey {
            src_ip: [10, 0, 0, 1],
            dst_ip: [10, 0, 0, 2],
            src_port: 1234,
            dst_port: 80,
            protocol: 6,
        };
        let rev = reverse_flow_key(&key);
        let idx = table.insert(key, rev);
        assert!(idx.is_some());
        let idx = idx.unwrap();
        let result = table.lookup(&key);
        assert!(result.is_some());
        let (found_idx, found_state) = result.unwrap();
        assert!(found_idx == idx);
        assert!(found_state == FlowState::New);
    }

    #[kani::proof]
    #[kani::unwind(6)]
    fn verify_table_capacity() {
        let mut table = FlowTable::new();
        let base_key = FlowKey {
            src_ip: [10, 0, 0, 1],
            dst_ip: [10, 0, 0, 2],
            src_port: 1000,
            dst_port: 80,
            protocol: 6,
        };

        // Fill all MAX_FLOWS (4 under kani) slots
        let mut i: u16 = 0;
        while i < MAX_FLOWS as u16 {
            let key = FlowKey {
                src_port: base_key.src_port + i,
                ..base_key
            };
            let rev = reverse_flow_key(&key);
            let result = table.insert(key, rev);
            assert!(result.is_some());
            i += 1;
        }

        let overflow_key = FlowKey {
            src_port: 9999,
            ..base_key
        };
        let rev = reverse_flow_key(&overflow_key);
        assert!(table.insert(overflow_key, rev).is_none());
    }

    #[kani::proof]
    #[kani::unwind(6)]
    fn verify_remove_clears() {
        let mut table = FlowTable::new();
        let key = FlowKey {
            src_ip: [10, 0, 0, 1],
            dst_ip: [10, 0, 0, 2],
            src_port: 1234,
            dst_port: 80,
            protocol: 6,
        };
        let rev = reverse_flow_key(&key);
        let idx = table.insert(key, rev).unwrap();
        table.remove(idx);
        assert!(table.lookup(&key).is_none());
    }

    #[kani::proof]
    #[kani::unwind(6)]
    fn verify_reverse_key_swap() {
        let key = FlowKey {
            src_ip: [10, 0, 0, 1],
            dst_ip: [192, 168, 1, 1],
            src_port: 1234,
            dst_port: 80,
            protocol: 6,
        };
        let rev = reverse_flow_key(&key);
        assert!(rev.src_ip == key.dst_ip);
        assert!(rev.dst_ip == key.src_ip);
        assert!(rev.src_port == key.dst_port);
        assert!(rev.dst_port == key.src_port);
        assert!(rev.protocol == key.protocol);
    }

    #[kani::proof]
    #[kani::unwind(6)]
    fn verify_state_transitions() {
        let mut table = FlowTable::new();
        let key = FlowKey {
            src_ip: [10, 0, 0, 1],
            dst_ip: [10, 0, 0, 2],
            src_port: 1234,
            dst_port: 80,
            protocol: 6,
        };
        let rev = reverse_flow_key(&key);
        let idx = table.insert(key, rev).unwrap();

        // New -> Established: valid
        assert!(table.update_state(idx, FlowState::Established));
        assert!(table.lookup(&key).unwrap().1 == FlowState::Established);

        // Established -> Closing: valid
        assert!(table.update_state(idx, FlowState::Closing));
        assert!(table.lookup(&key).unwrap().1 == FlowState::Closing);

        // Reset for invalid transition tests
        let idx2 = table
            .insert(
                FlowKey {
                    src_port: 5555,
                    ..key
                },
                reverse_flow_key(&FlowKey {
                    src_port: 5555,
                    ..key
                }),
            )
            .unwrap();

        // New -> Closing: invalid
        assert!(!table.update_state(idx2, FlowState::Closing));

        // New -> New: invalid
        assert!(!table.update_state(idx2, FlowState::New));

        // New -> Empty: invalid
        assert!(!table.update_state(idx2, FlowState::Empty));
    }

    #[kani::proof]
    #[kani::unwind(6)]
    fn verify_reverse_lookup_returns_original() {
        let mut table = FlowTable::new();
        let key = FlowKey {
            src_ip: [192, 168, 99, 10],
            dst_ip: [8, 8, 8, 8],
            src_port: 40000,
            dst_port: 80,
            protocol: 6,
        };
        // The translated tuple the remote host sees.
        let translated = FlowKey {
            src_ip: [203, 0, 113, 5],
            src_port: 49152,
            ..key
        };
        let reverse = reverse_flow_key(&translated);
        let idx = table.insert(key, reverse).unwrap();

        let (found, original) = table.lookup_reverse(&reverse).unwrap();
        assert!(found == idx);
        assert!(original == key);
        // The forward key is not a reverse key.
        assert!(table.lookup_reverse(&key).is_none());
    }

    #[kani::proof]
    #[kani::unwind(6)]
    fn verify_translated_port_tracking() {
        let mut table = FlowTable::new();
        let key = FlowKey {
            src_ip: [192, 168, 99, 10],
            dst_ip: [8, 8, 8, 8],
            src_port: 40000,
            dst_port: 80,
            protocol: 6,
        };
        let idx = table.insert(key, reverse_flow_key(&key)).unwrap();
        assert!(!table.translated_port_in_use([203, 0, 113, 5], 49152));
        table.set_nat(idx, [203, 0, 113, 5], 49152);
        assert!(table.translated_port_in_use([203, 0, 113, 5], 49152));
        assert!(!table.translated_port_in_use([203, 0, 113, 6], 49152));
        assert!(!table.translated_port_in_use([203, 0, 113, 5], 49153));
        table.remove(idx);
        assert!(!table.translated_port_in_use([203, 0, 113, 5], 49152));
    }

    fn icmp_frame(icmp_type: u8, id: u16) -> [u8; 42] {
        let mut frame = [0u8; 42];
        frame[12] = 0x08;
        frame[13] = 0x00;
        frame[14] = 0x45;
        frame[16] = 0x00;
        frame[17] = 28;
        frame[23] = 1;
        frame[26..30].copy_from_slice(&[192, 168, 99, 10]);
        frame[30..34].copy_from_slice(&[8, 8, 8, 8]);
        frame[34] = icmp_type;
        frame[38] = (id >> 8) as u8;
        frame[39] = id as u8;
        frame
    }

    #[kani::proof]
    fn verify_icmp_echo_key_extraction() {
        let id: u16 = kani::any();
        let request = icmp_frame(8, id);
        let key = extract_icmp_echo_key(&request).unwrap();
        assert!(key.src_ip == [192, 168, 99, 10]);
        assert!(key.dst_ip == [8, 8, 8, 8]);
        assert!(key.src_port == id);
        assert!(key.dst_port == 0);
        assert!(key.protocol == 1);

        // Replies are keyed the same way: the identifier field does not
        // move between request and reply.
        let reply = icmp_frame(0, id);
        let reply_key = extract_icmp_echo_key(&reply).unwrap();
        assert!(reply_key.src_port == id);
        assert!(reply_key.dst_port == 0);
    }

    #[kani::proof]
    fn verify_icmp_echo_key_rejects_non_echo() {
        // ICMP error (destination unreachable) is not identifier-keyed.
        assert!(extract_icmp_echo_key(&icmp_frame(3, 0x1234)).is_none());
        // TCP is not an echo packet.
        let mut tcp = icmp_frame(8, 0x1234);
        tcp[23] = 6;
        assert!(extract_icmp_echo_key(&tcp).is_none());
        // Fragments have no usable echo header.
        let mut frag = icmp_frame(8, 0x1234);
        frag[20] = 0x20;
        assert!(extract_icmp_echo_key(&frag).is_none());
    }
}

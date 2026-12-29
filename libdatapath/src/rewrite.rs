//! Byte-rewrite operations — in-place patching of packet regions.
//!
//! Purified from the original slot-registry design: a `Rewriter` owns a
//! fixed list of rewrite operations applied in order. All writes are
//! bounds-checked against the packet length before any mutation.

use crate::Verdict;

const MAX_OPS: usize = 8;
const MAX_DATA_LEN: usize = 16;

#[derive(Clone, Copy)]
pub struct RewriteOp {
    pub offset: usize,
    pub data: [u8; MAX_DATA_LEN],
    pub data_len: usize,
}

/// A sequenced set of rewrite operations.
pub struct Rewriter {
    ops: [Option<RewriteOp>; MAX_OPS],
}

impl Rewriter {
    pub const fn new() -> Self {
        Rewriter {
            ops: [None; MAX_OPS],
        }
    }

    /// Queue a rewrite. Fails when the rewriter is full or the data is
    /// too long; nothing is queued in that case.
    pub fn add(&mut self, offset: usize, new_bytes: &[u8]) -> bool {
        if new_bytes.len() > MAX_DATA_LEN {
            return false;
        }
        let mut data = [0u8; MAX_DATA_LEN];
        let mut i = 0;
        while i < new_bytes.len() {
            data[i] = new_bytes[i];
            i += 1;
        }
        let mut slot = 0;
        while slot < MAX_OPS {
            if self.ops[slot].is_none() {
                self.ops[slot] = Some(RewriteOp {
                    offset,
                    data,
                    data_len: new_bytes.len(),
                });
                return true;
            }
            slot += 1;
        }
        false
    }

    /// Apply all queued operations in order.
    pub fn apply(&self, pkt: &mut [u8]) -> Verdict {
        let mut modified = false;
        let mut i = 0;
        while i < MAX_OPS {
            if let Some(op) = self.ops[i] {
                match apply_op(op.offset, &op.data[..op.data_len], pkt) {
                    Verdict::Drop => return Verdict::Drop,
                    Verdict::Modified(_) => modified = true,
                    Verdict::Pass => {}
                }
            }
            i += 1;
        }
        if modified {
            Verdict::Modified(pkt.len() as u16)
        } else {
            Verdict::Pass
        }
    }
}

impl Default for Rewriter {
    fn default() -> Self {
        Self::new()
    }
}

/// Apply a single rewrite in place. Bounds are checked before any byte
/// is written: if `offset + data` does not fit inside the packet, the
/// packet is left untouched and `Drop` is returned (a rewrite that
/// cannot be applied is a configuration error, not a pass).
pub fn apply_op(offset: usize, new_bytes: &[u8], pkt: &mut [u8]) -> Verdict {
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
    if new_bytes.is_empty() {
        Verdict::Pass
    } else {
        Verdict::Modified(pkt.len() as u16)
    }
}

#[cfg(kani)]
mod verification {
    use super::*;

    #[kani::proof]
    #[kani::unwind(10)]
    fn verify_rewrite_bounds_safe() {
        let offset: usize = kani::any();
        kani::assume(offset <= 8);
        let data_len: usize = kani::any();
        kani::assume(data_len <= 4);
        let mut new_bytes = [0u8; MAX_DATA_LEN];
        let mut i = 0;
        while i < data_len {
            new_bytes[i] = kani::any();
            i += 1;
        }
        let pkt_len: usize = kani::any();
        kani::assume(pkt_len <= 8);
        kani::assume(offset + data_len > pkt_len);
        let mut pkt = [0u8; 8];
        let result = apply_op(offset, &new_bytes[..data_len], &mut pkt[..pkt_len]);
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
        let mut new_bytes = [0u8; MAX_DATA_LEN];
        i = 0;
        while i < data_len {
            new_bytes[i] = kani::any();
            i += 1;
        }
        apply_op(offset, &new_bytes[..data_len], &mut pkt[..pkt_len]);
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
        let mut new_bytes = [0u8; MAX_DATA_LEN];
        let mut i = 0;
        while i < data_len {
            new_bytes[i] = kani::any();
            i += 1;
        }
        let result = apply_op(offset, &new_bytes[..data_len], &mut pkt[..pkt_len]);
        assert!(result == Verdict::Modified(pkt_len as u16));
    }

    #[kani::proof]
    fn verify_rewrite_zero_len() {
        let pkt_len: usize = kani::any();
        kani::assume(pkt_len > 0 && pkt_len <= 8);
        let mut pkt = [0u8; 8];
        let offset: usize = kani::any();
        kani::assume(offset <= pkt_len);
        let result = apply_op(offset, &[], &mut pkt[..pkt_len]);
        assert!(result == Verdict::Pass);
    }

    #[kani::proof]
    #[kani::unwind(10)]
    fn verify_rewriter_sequences_ops() {
        let mut rewriter = Rewriter::new();
        assert!(rewriter.add(0, &[0xAA]));
        assert!(rewriter.add(2, &[0xBB, 0xCC]));
        let mut pkt = [0u8; 4];
        assert!(rewriter.apply(&mut pkt) == Verdict::Modified(4));
        assert!(pkt == [0xAA, 0, 0xBB, 0xCC]);
    }

    #[kani::proof]
    fn verify_rewriter_rejects_oversized_data() {
        let mut rewriter = Rewriter::new();
        let data = [0u8; MAX_DATA_LEN + 1];
        assert!(!rewriter.add(0, &data));
    }

    #[kani::proof]
    fn verify_rewriter_drop_short_circuits() {
        let mut rewriter = Rewriter::new();
        // Second op does not fit in a 2-byte packet
        assert!(rewriter.add(0, &[0xAA]));
        assert!(rewriter.add(1, &[0xBB, 0xCC]));
        let mut pkt = [0u8; 2];
        assert!(rewriter.apply(&mut pkt) == Verdict::Drop);
        // First op was applied before the drop
        assert!(pkt[0] == 0xAA);
    }

    #[kani::proof]
    #[kani::unwind(10)]
    fn verify_rewriter_capacity() {
        let mut rewriter = Rewriter::new();
        let mut i = 0;
        while i < MAX_OPS {
            assert!(rewriter.add(i, &[0]));
            i += 1;
        }
        assert!(!rewriter.add(0, &[0]));
    }
}

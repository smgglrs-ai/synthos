//! Verus-verified inter-cell protocol core (SYNTHOS-085 slice (c))
//!
//! Mirror of catalyst-verified/src/cell_protocol.rs — the SPSC
//! message ring and channel-capability checks. Verus proves,
//! for ALL inputs (unbounded):
//!   - the ring invariant (bounds, index well-formedness,
//!     occupancy, strict seq order) is preserved by every
//!     operation,
//!   - enqueue/dequeue fail WITHOUT mutation when full/empty,
//!   - the capability checks are fail-closed: an unauthorized
//!     send can never enqueue; a message can only be received by
//!     the channel's named receiver.
//! Kani (on the catalyst-verified twin) adds bounded interleaving
//! evidence; TLA+ (formal/tla/CellProtocol.tla) specifies the
//! cross-cell protocol behavior.
//!
//! FORMULATION NOTE: slot arithmetic is case-based (wrap at
//! RING_SLOTS expressed by if/else, not `%`) — the modulo form
//! starved the SMT solver; this form is pure linear arithmetic.

#[allow(unused_imports)]
use builtin::*;
#[allow(unused_imports)]
use builtin_macros::*;

verus! {

pub const RING_SLOTS: usize = 8;
pub const MAX_CHANNELS: usize = 4;

/// A fixed-size inter-cell message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CellMessage {
    pub kind: u64,
    pub seq: u64,
    pub payload: u64,
}

/// A message ring over a fixed slot array (the kernel wrapper
/// serializes access with a dedicated lock — lock-mediated by
/// design this slice, see the kernel module docs).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CellRing {
    pub slots: [Option<CellMessage>; RING_SLOTS],
    pub head: usize, // next slot to dequeue (oldest occupant)
    pub tail: usize, // next slot to enqueue
    pub count: usize,
}

/// A channel capability: minted by the authority (cell 0), names
/// exactly one sender cell and one receiver cell per channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChannelCap {
    pub valid: bool,
    pub sender_cell: u8,
    pub receiver_cell: u8,
}

// ===========================================================================
// Specifications (case-based wrap arithmetic — see module docs)
// ===========================================================================

/// The physical slot of the k-th oldest occupant (0 <= k < count).
/// Valid while head < S and k < S; head + k < 2*S so one case
/// suffices.
pub open spec fn occupied(r: &CellRing, k: int) -> int {
    if r.head + k < RING_SLOTS as int {
        r.head + k
    } else {
        r.head + k - RING_SLOTS as int
    }
}

/// The physical slot preceding slot i (cyclically).
pub open spec fn pred_slot(i: int) -> int {
    if i == 0 { RING_SLOTS as int - 1 } else { i - 1 }
}

/// The seq of the message in slot i (0 if the slot is empty).
pub open spec fn seq_at(r: &CellRing, i: int) -> u64 {
    match r.slots[i] {
        Some(m) => m.seq,
        None => 0,
    }
}

/// tail == head + count, wrapped once at S (mod-free form).
pub open spec fn tail_ok(r: &CellRing) -> bool {
    if r.head + r.count < RING_SLOTS as int {
        r.tail == r.head + r.count
    } else {
        r.tail == r.head + r.count - RING_SLOTS as int
    }
}

/// Ring well-formedness:
///  1. indices in range, count within capacity,
///  2. tail/head/count consistent (tail_ok),
///  3. exactly the `count` slots from head forward are occupied,
///  4. reading forward from head, seqs are strictly increasing
///     (the inductive FIFO-order invariant: no loss, no reorder).
pub open spec fn ring_inv(r: &CellRing) -> bool {
    &&& r.head < RING_SLOTS
    &&& r.tail < RING_SLOTS
    &&& r.count <= RING_SLOTS
    &&& tail_ok(r)
    &&& (forall|k: int| 0 <= k < r.count ==> r.slots[occupied(r, k)].is_some())
    &&& (forall|k: int| 0 <= k && k + 1 < r.count ==>
            #[trigger] seq_at(r, occupied(r, k)) < seq_at(r, occupied(r, k + 1)))
}

/// The seq discipline for enqueue: the new message's seq must be
/// strictly greater than the current newest occupant's seq
/// (vacuous when empty). With invariant (4) this makes FIFO order
/// inductive — dequeue order equals enqueue order.
pub open spec fn seq_discipline(r: &CellRing, msg: CellMessage) -> bool {
    r.count == 0 || seq_at(r, pred_slot(r.tail as int)) < msg.seq
}

/// Fail-closed capability checks.
pub open spec fn send_authorized(caps: &[ChannelCap], channel: int, cell: u8) -> bool {
    &&& 0 <= channel < caps.len()
    &&& caps[channel].valid
    &&& caps[channel].sender_cell == cell
}

pub open spec fn receive_authorized(caps: &[ChannelCap], channel: int, cell: u8) -> bool {
    &&& 0 <= channel < caps.len()
    &&& caps[channel].valid
    &&& caps[channel].receiver_cell == cell
}

// ===========================================================================
// Structural lemmas (all case-split linear arithmetic)
// ===========================================================================

/// occupied is INJECTIVE on [0, count] — no two distinct logical
/// positions share a physical slot. (Not monotone: physical
/// slots wrap at S, so e.g. occupied(k)=S-1 < occupied(k+1)=0.)
/// Requires count < S: at count == S (full ring) positions 0 and
/// S coincide at head == tail.
proof fn lemma_occupied_injective(r: &CellRing, k1: int, k2: int)
    requires
        ring_inv(r),
        r.count < RING_SLOTS,
        0 <= k1 < k2 <= r.count,
    ensures occupied(r, k1) != occupied(r, k2),
{
    let h = r.head as int;
    let S = RING_SLOTS as int;
    assert((r.count as int) < S);
    if h + k2 < S {
        // both no-wrap: h+k1 != h+k2
    } else if h + k1 < S {
        // k1 no-wrap, k2 wraps: occupied(k2) = h+k2-S < h (since
        // k2 <= count < S), while occupied(k1) = h+k1 >= h.
        assert(occupied(r, k1) == h + k1);
        assert(occupied(r, k2) == h + k2 - S);
        assert(k2 < S);
        assert(h + k2 - S < h);
        assert(h <= h + k1);
    } else {
        // both wrap: h+k1-S != h+k2-S
        assert(occupied(r, k1) == h + k1 - RING_SLOTS as int);
        assert(occupied(r, k2) == h + k2 - RING_SLOTS as int);
    }
}

/// Positions strictly between 0 and count never land on the head
/// slot (used by dequeue: the removed head is not an occupant of
/// the shifted ring).
proof fn lemma_pos_not_head(r: &CellRing, k: int)
    requires
        ring_inv(r),
        0 < k < r.count,
    ensures occupied(r, k) != r.head as int,
{
    let h = r.head as int;
    let S = RING_SLOTS as int;
    if h + k < S {
        // no wrap: h + k != h since k > 0
    } else {
        // wrap: h + k - S != h since k < count <= S (k == S would
        // need count > S, impossible)
        assert((r.count as int) <= S);
        assert(k != S);
        assert(h + k - S != h);
    }
}

/// The next enqueue slot (tail) is the physical slot of logical
/// position `count`.
proof fn lemma_tail_position(head: usize, count: usize, tail: usize)
    requires
        0 <= head < RING_SLOTS as int,
        0 <= count <= RING_SLOTS as int,
        tail_ok_abstract(head as int, count as int, tail as int),
    ensures slot_at(head as int, count as int) == tail as int,
{
    if head + count < RING_SLOTS as int {
        assert(tail == head + count);
    } else {
        assert(tail == head + count - RING_SLOTS as int);
    }
}

/// For non-empty rings, the predecessor of tail is logical
/// position `count - 1` (the current newest occupant).
proof fn lemma_pred_tail_is_last_occupant(head: usize, count: usize, tail: usize)
    requires
        0 <= head < RING_SLOTS as int,
        0 < count <= RING_SLOTS as int,
        tail_ok_abstract(head as int, count as int, tail as int),
    ensures slot_at(head as int, count as int - 1) == pred_slot(tail as int),
{
    lemma_tail_position(head, count, tail);
    if tail > 0 {
        if head + count < RING_SLOTS as int {
            // no wrap: slot_at(c-1) = head+count-1 = tail-1
            assert(slot_at(head as int, count as int - 1) == (head as int) + (count as int) - 1);
        } else {
            // wrap: boundary head+count-1 == S-1 forces tail == 0
            // (excluded); otherwise slot_at(c-1) = head+count-1-S.
            if (head as int) + (count as int) - 1 >= RING_SLOTS as int {
                assert(slot_at(head as int, count as int - 1)
                    == (head as int) + (count as int) - 1 - RING_SLOTS as int);
            } else {
                assert((head as int) + (count as int) == RING_SLOTS as int);
                assert(tail == 0);
            }
        }
    } else {
        // tail == 0: tail_ok forces the wrap branch (the no-wrap
        // branch would need head+count == 0, impossible with
        // count > 0), so head+count == S.
        if (head as int) + (count as int) < RING_SLOTS as int {
            assert(tail == (head as int) + (count as int));
            assert((head as int) + (count as int) == 0);
            assert(false);
        } else {
            assert((head as int) + (count as int) - RING_SLOTS as int == 0);
        }
        assert(slot_at(head as int, count as int - 1) == RING_SLOTS as int - 1);
    }
}

/// Dequeue's head advance shifts every remaining occupant's
/// logical position down by one: the physical slots coincide.
proof fn lemma_occupied_shift(head_old: usize, head_new: usize, k: int)
    requires
        0 <= head_old < RING_SLOTS as int,
        head_new == (if head_old + 1 < RING_SLOTS { head_old + 1 } else { 0 }),
        0 <= k < RING_SLOTS as int - 1,
    ensures slot_at(head_new as int, k) == slot_at(head_old as int, k + 1),
{
    if head_old + 1 < RING_SLOTS {
        // head_new = head_old + 1: slot_at(h+1, k) == slot_at(h, k+1)
        if (head_old as int) + 1 + k < RING_SLOTS as int {
            assert(slot_at(head_new as int, k) == (head_old as int) + 1 + k);
            assert(slot_at(head_old as int, k + 1) == (head_old as int) + k + 1);
        } else {
            assert(slot_at(head_new as int, k) == (head_old as int) + 1 + k - RING_SLOTS as int);
            assert(slot_at(head_old as int, k + 1) == (head_old as int) + k + 1 - RING_SLOTS as int);
        }
    } else {
        // head_old == S-1, head_new == 0: slot_at(0, k) = k;
        // slot_at(S-1, k+1) = S-1+k+1-S = k.
        assert(head_old as int == RING_SLOTS as int - 1);
        assert(slot_at(head_new as int, k) == k);
        assert(slot_at(head_old as int, k + 1) == k);
    }
}

/// Abstract slot arithmetic (scalar twin of `occupied`).
pub open spec fn slot_at(head: int, k: int) -> int {
    if head + k < RING_SLOTS as int { head + k } else { head + k - RING_SLOTS as int }
}

/// Abstract tail_ok (scalar twin).
pub open spec fn tail_ok_abstract(head: int, count: int, tail: int) -> bool {
    if head + count < RING_SLOTS as int {
        tail == head + count
    } else {
        tail == head + count - RING_SLOTS as int
    }
}

// ===========================================================================
// Ring operations
// ===========================================================================

impl CellRing {
    pub const fn new() -> Self {
        CellRing {
            slots: [None; RING_SLOTS],
            head: 0,
            tail: 0,
            count: 0,
        }
    }

    pub fn is_empty(&self) -> (r: bool)
        ensures r == (self.count == 0),
    {
        self.count == 0
    }

    pub fn is_full(&self) -> (r: bool)
        ensures r == (self.count == RING_SLOTS),
    {
        self.count == RING_SLOTS
    }

    pub fn len(&self) -> (r: usize)
        ensures r == self.count,
    {
        self.count
    }

    /// Enqueue `msg` as the newest message. Fails (returns false,
    /// NO mutation) when the ring is full.
    pub fn enqueue(&mut self, msg: CellMessage) -> (ok: bool)
        requires
            ring_inv(&*old(self)),
            seq_discipline(&*old(self), msg),
        ensures
            ring_inv(&*final(self)),
            ok == (old(self).count < RING_SLOTS),
            ok ==> final(self).count == old(self).count + 1,
            !ok ==> final(self).count == old(self).count,
            ok ==> final(self).tail == (if old(self).tail + 1 < RING_SLOTS {
                old(self).tail + 1
            } else {
                0
            }),
            !ok ==> final(self).tail == old(self).tail,
            final(self).head == old(self).head,
    {
        if self.count == RING_SLOTS {
            return false;
        }
        proof {
            lemma_tail_position(self.head, self.count, self.tail);
            if self.count > 0 {
                lemma_pred_tail_is_last_occupant(self.head, self.count, self.tail);
            }
        }
        // All existing occupants live at slots != tail (tail is
        // logical position `count`, distinct from [0, count)).
        assert forall|k: int| 0 <= k < self.count implies
            occupied(self, k) != self.tail as int
        by {
            assert(occupied(self, self.count as int) == self.tail as int);
            lemma_occupied_injective(&*self, k, self.count as int);
        };
        let write_slot = self.tail;
        self.slots[write_slot] = Some(msg);
        self.count += 1;
        // Advance tail (wrap case-based).
        if self.tail + 1 < RING_SLOTS {
            self.tail += 1;
        } else {
            self.tail = 0;
        }
        // Every slot except the written one is untouched.
        assert forall|i: int| 0 <= i < RING_SLOTS as int && i != write_slot as int implies
            self.slots[i] == old(self).slots[i] by {}
        // Occupancy: old occupants untouched; the new occupant is
        // Some by the write.
        assert forall|k: int| 0 <= k < self.count implies
            self.slots[occupied(self, k)].is_some()
        by {
            assert(occupied(self, k) == occupied(old(self), k));
        };
        // Order: old pairs untouched; the new last pair follows
        // from the seq discipline.
        assert forall|k: int| 0 <= k && k + 1 < self.count implies
            #[trigger] seq_at(self, occupied(self, k)) < seq_at(self, occupied(self, k + 1))
        by {
            if k + 1 < self.count - 1 {
                assert(occupied(self, k + 1) == occupied(old(self), k + 1));
                assert(occupied(old(self), k) != write_slot as int);
                assert(occupied(old(self), k + 1) != write_slot as int);
                assert(seq_at(self, occupied(self, k)) == seq_at(old(self), occupied(old(self), k)));
                assert(seq_at(self, occupied(self, k + 1)) == seq_at(old(self), occupied(old(self), k + 1)));
            } else {
                assert(k + 1 == self.count - 1);
                assert(k == old(self).count - 1);
                assert(occupied(self, k + 1) == write_slot as int);
                assert(occupied(self, k) == slot_at(self.head as int, k));
                assert(slot_at(self.head as int, k)
                    == slot_at(old(self).head as int, old(self).count as int - 1));
                assert(occupied(self, k) == pred_slot(old(self).tail as int));
                assert(pred_slot(old(self).tail as int) != write_slot as int);
                assert(self.slots[write_slot as int] == Option::Some(msg));
                assert(seq_at(self, occupied(self, k))
                    == seq_at(old(self), pred_slot(old(self).tail as int)));
                assert(seq_at(self, occupied(self, k + 1)) == msg.seq);
                assert(seq_at(old(self), pred_slot(old(self).tail as int)) < msg.seq);
            }
        };
        true
    }

    /// Dequeue the oldest message. Returns None (NO mutation)
    /// when empty.
    pub fn dequeue(&mut self) -> (msg: Option<CellMessage>)
        requires ring_inv(&*old(self)),
        ensures
            ring_inv(&*final(self)),
            msg.is_some() == (old(self).count > 0),
            msg.is_some() ==> final(self).count == old(self).count - 1,
            msg.is_none() ==> final(self).count == old(self).count,
            // No loss: the dequeued message is exactly the oldest
            // occupant of the pre-state (implication form: an
            // empty ring's head slot may hold stale bits — the
            // invariant constrains only OCCUPIED slots).
            msg.is_some() ==> msg == old(self).slots[old(self).head as int],
            msg.is_some() ==> final(self).head == (if old(self).head + 1 < RING_SLOTS {
                old(self).head + 1
            } else {
                0
            }),
            msg.is_none() ==> final(self).head == old(self).head,
    {
        if self.count == 0 {
            return None;
        }
        let read_slot = self.head;
        let msg = self.slots[read_slot];
        // The head slot holds the oldest occupant (invariant, k=0).
        assert(old(self).slots[occupied(old(self), 0)].is_some());
        assert(occupied(old(self), 0) == old(self).head as int);
        assert(msg.is_some());
        self.slots[read_slot] = None;
        if self.head + 1 < RING_SLOTS {
            self.head += 1;
        } else {
            self.head = 0;
        }
        self.count -= 1;
        // Every slot except the removed head is untouched.
        assert forall|i: int| 0 <= i < RING_SLOTS as int && i != read_slot as int implies
            self.slots[i] == old(self).slots[i] by {}
        // Occupied slots in the new state are the old ones shifted
        // by one logical position (all past the removed head).
        assert forall|k: int| 0 <= k < self.count implies
            self.slots[occupied(self, k)].is_some()
        by {
            lemma_occupied_shift(old(self).head, self.head, k);
            assert(occupied(self, k) == occupied(old(self), k + 1));
        };
        assert forall|k: int| 0 <= k && k + 1 < self.count implies
            #[trigger] seq_at(self, occupied(self, k)) < seq_at(self, occupied(self, k + 1))
        by {
            lemma_occupied_shift(old(self).head, self.head, k);
            lemma_occupied_shift(old(self).head, self.head, k + 1);
            assert(occupied(self, k) == occupied(old(self), k + 1));
            assert(occupied(self, k + 1) == occupied(old(self), k + 2));
            lemma_pos_not_head(old(self), k + 1);
            lemma_pos_not_head(old(self), k + 2);
            assert(occupied(old(self), k + 1) != read_slot as int);
            assert(occupied(old(self), k + 2) != read_slot as int);
            assert(seq_at(self, occupied(self, k)) == seq_at(old(self), occupied(old(self), k + 1)));
            assert(seq_at(self, occupied(self, k + 1)) == seq_at(old(self), occupied(old(self), k + 2)));
        };
        msg
    }
}

// ===========================================================================
// Capability checks (exec level, spec-level equality proven)
// ===========================================================================

pub fn send_authorized_exec(caps: &[ChannelCap], channel: usize, cell: u8) -> (r: bool)
    requires channel < caps.len(),
    ensures r == send_authorized(caps, channel as int, cell),
{
    caps[channel].valid && caps[channel].sender_cell == cell
}

pub fn receive_authorized_exec(caps: &[ChannelCap], channel: usize, cell: u8) -> (r: bool)
    requires channel < caps.len(),
    ensures r == receive_authorized(caps, channel as int, cell),
{
    caps[channel].valid && caps[channel].receiver_cell == cell
}

// ===========================================================================
// Capability-checked transport
// ===========================================================================

/// Capability-checked send. Fails closed: an unauthorized channel
/// or cell can NEVER enqueue (returns false, no mutation).
pub fn authorized_send(
    caps: &[ChannelCap],
    channel: usize,
    cell: u8,
    ring: &mut CellRing,
    msg: CellMessage,
) -> (ok: bool)
    requires
        channel < caps.len(),
        ring_inv(&*old(ring)),
        seq_discipline(&*old(ring), msg),
    ensures
        ring_inv(&*final(ring)),
        // Fail-closed: a send can only succeed when authorized.
        ok ==> send_authorized(caps, channel as int, cell),
        // Full transparency when authorized: delegates to enqueue.
        send_authorized(caps, channel as int, cell) ==> ok == (old(ring).count < RING_SLOTS),
        ok ==> final(ring).count == old(ring).count + 1,
        !send_authorized(caps, channel as int, cell) ==> final(ring).count == old(ring).count,
{
    if !send_authorized_exec(caps, channel, cell) {
        return false;
    }
    ring.enqueue(msg)
}

/// Capability-checked receive. Fails closed: an unauthorized
/// channel or cell can NEVER dequeue.
pub fn authorized_receive(
    caps: &[ChannelCap],
    channel: usize,
    cell: u8,
    ring: &mut CellRing,
) -> (msg: Option<CellMessage>)
    requires
        channel < caps.len(),
        ring_inv(&*old(ring)),
    ensures
        ring_inv(&*final(ring)),
        // Fail-closed: a message can only be received by the
        // channel's named receiver.
        msg.is_some() ==> receive_authorized(caps, channel as int, cell),
        !receive_authorized(caps, channel as int, cell) ==> msg.is_none(),
        receive_authorized(caps, channel as int, cell)
            && old(ring).count > 0 ==> msg == old(ring).slots[old(ring).head as int],
{
    if !receive_authorized_exec(caps, channel, cell) {
        return None;
    }
    ring.dequeue()
}

} // verus!

// ============================================================================
// Kani harnesses (bounded evidence, complementing Verus)
// ============================================================================

#[cfg(kani)]
mod proofs {
    use super::*;

    /// FIFO order + no loss under arbitrary interleavings of
    /// enqueue/dequeue with disciplined seqs: whatever dequeues
    /// come out are in strictly increasing seq order, payloads
    /// are uncorrupted, and the ring conserves
    /// (sent - received == ring length <= capacity).
    #[kani::proof]
    // Runaway-audit annotation (2026-12-23): the interleaving
    // driver below iterates RING_SLOTS * 2 = 16 (RING_SLOTS = 8 in
    // BOTH the deployed and the cfg(kani) consts), above the
    // sweep's --default-unwind 10 — under 0.67's silent truncation
    // the driver never got past 10 ops, so the full wraparound
    // (fill all 8 slots, drain, refill) was never exercised.
    // enqueue/dequeue are loop-free (Verus-verified index
    // arithmetic). 16 iterations + 1 = 17.
    #[kani::unwind(17)]
    fn verify_ring_fifo_no_loss_no_reorder() {
        let mut ring = CellRing::new();
        let mut next_seq: u64 = 1;
        let mut sent_ok = 0usize; // successful enqueues
        let mut dequeued = 0usize; // successful dequeues
        let mut last_out: u64 = 0;

        for _ in 0..(RING_SLOTS * 2) {
            let do_send: bool = kani::any();
            if do_send {
                // Discipline: strictly increasing seq per sender.
                let msg = CellMessage {
                    kind: 1,
                    seq: next_seq,
                    payload: next_seq * 10,
                };
                if ring.enqueue(msg) {
                    sent_ok += 1;
                    next_seq += 1;
                }
            } else {
                match ring.dequeue() {
                    Some(m) => {
                        // No reorder: strictly increasing seqs out.
                        assert!(m.seq > last_out);
                        last_out = m.seq;
                        // Payload integrity (no corruption).
                        assert!(m.payload == m.seq * 10);
                        dequeued += 1;
                    }
                    None => {
                        // Dequeue-empty only when ring is empty.
                        assert!(sent_ok == dequeued);
                    }
                }
            }
            // No loss (bounded conservation): ring contents ==
            // sent - received, always within capacity.
            assert!(ring.len() == sent_ok - dequeued);
            assert!(ring.len() <= RING_SLOTS);
        }
    }

    /// Fail-closed capability checks under a symbolic table.
    #[kani::proof]
    fn verify_capability_fail_closed() {
        let mut caps: [ChannelCap; MAX_CHANNELS] = [ChannelCap {
            valid: false,
            sender_cell: 0,
            receiver_cell: 0,
        }; MAX_CHANNELS];
        let ch: usize = kani::any();
        kani::assume(ch < MAX_CHANNELS);
        let cell: u8 = kani::any();
        // Symbolic mint of the inspected channel.
        let v: bool = kani::any();
        let s: u8 = kani::any();
        let r: u8 = kani::any();
        caps[ch] = ChannelCap {
            valid: v,
            sender_cell: s,
            receiver_cell: r,
        };

        let mut ring = CellRing::new();
        let msg = CellMessage {
            kind: 1,
            seq: 1,
            payload: 1,
        };

        let ok = authorized_send(&caps, ch, cell, &mut ring, msg);
        // Unauthorized => no send, no mutation.
        if !(v && s == cell) {
            assert!(!ok);
            assert!(ring.len() == 0);
        }
        // Authorized => send succeeds on an empty ring.
        if v && s == cell {
            assert!(ok);
            assert!(ring.len() == 1);
            // Only the named receiver can take it out.
            let got = authorized_receive(&caps, ch, r, &mut ring);
            assert!(got.is_some());
            let wrong = authorized_receive(&caps, ch, cell, &mut ring);
            if cell != r {
                assert!(wrong.is_none());
            }
        }
    }
}

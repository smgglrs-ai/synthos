//! Inter-cell protocol (SYNTHOS-085 slice (c))
//!
//! The kernel wrapper around the verified ring/capability core
//! (catalyst_verified::cell_protocol — Verus-proved, Kani-checked,
//! TLA+-specified as formal/tla/CellProtocol.tla). Channels are
//! minted by the authority (cell 0); endpoints are capability-
//! checked fail-closed on every send/receive.
//!
//! HONESTY NOTES (this slice):
//! - The transport is LOCK-MEDIATED (one global leaf lock), not
//!   lock-free: the verified core is single-threaded, and a lock
//!   preserves exactly its proof obligations. Cross-cell latency
//!   is therefore lock-mediated; a lock-free SPSC ring would need
//!   its own memory-ordering evidence and is deferred until
//!   measurements demand it.
//! - The protocol state is GLOBAL (shared by all cells) — like
//!   the frame allocator, it predates full per-cell memory
//!   separation. Isolation this slice comes from the capability
//!   checks (a cell can only touch its channels), not from
//!   page-level separation.
//! - The deployed constants are the PROOF constants (RING_SLOTS
//!   = 8, MAX_CHANNELS = 4): no proof-bound/deployed-bound drift
//!   in this module.

use catalyst_verified::cell_protocol::{
    authorized_receive, authorized_send, CellMessage, CellRing, ChannelCap,
};

/// Channels: 0 = cell 0 -> cell 1 (commands), 1 = cell 1 -> cell 0
/// (replies). (MAX_CHANNELS = 4 verified slots; two deployed.)
pub const CH_COMMANDS: usize = 0;
pub const CH_REPLIES: usize = 1;

/// Message kinds (fixed protocol vocabulary this slice).
pub const KIND_PING: u64 = 1;
pub const KIND_ECHO: u64 = 2;
/// Gauntlet message: the receiver goes interrupt-dark (cli) and
/// spins — simulating an interrupt storm / SMI-dark cell for the
/// temporal-isolation gauntlet. It stays dark until the authority
/// sends KIND_RELEASE (deterministic; iteration-calibrated spins
/// proved TCG-unreliable).
pub const KIND_LOAD: u64 = 3;
pub const KIND_RELEASE: u64 = 4;
/// SYNTHOS-086 slice (c1) — CELL ROTATION: the receiver's LAST
/// act is to ack on the reply channel and then quiesce forever
/// (cli + hlt — it holds no locks; the INIT IPI resets the core
/// regardless of its state). The authority waits for the ack
/// before resetting the cell's state and re-SIPI-ing the core.
pub const KIND_ROTATE: u64 = 5;
pub const KIND_ROTATE_ACK: u64 = 6;

struct CellProtocolState {
    caps: [ChannelCap; catalyst_verified::cell_protocol::MAX_CHANNELS],
    /// One ring per channel (the channel's direction is fixed by
    /// its capability endpoints).
    rings: [CellRing; catalyst_verified::cell_protocol::MAX_CHANNELS],
    /// Per-sender seq counter — the kernel maintains the strictly
    /// increasing discipline so callers cannot violate it.
    next_seq: [u64; crate::cells::MAX_CELLS],
}

impl CellProtocolState {
    const fn new() -> Self {
        const CAP: ChannelCap = ChannelCap {
            valid: false,
            sender_cell: 0,
            receiver_cell: 0,
        };
        CellProtocolState {
            caps: [CAP; catalyst_verified::cell_protocol::MAX_CHANNELS],
            rings: [
                CellRing::new(),
                CellRing::new(),
                CellRing::new(),
                CellRing::new(),
            ],
            next_seq: [1; crate::cells::MAX_CELLS],
        }
    }
}

/// The protocol state lives in the INTER-CELL SHARED REGION
/// (SYNTHOS-086 slice (c2a), phys 0x501000): with a rotated cell
/// running a patched image (c2b/c2c), the authority and the
/// replacement share NO statics — a per-image Mutex would give
/// two locks over two copies of the rings (no mutual exclusion,
/// split state). The shared spinlock (the lock word at the head
/// of the channels page) keeps the old leaf discipline — never
/// held across another lock — but the per-image lock-order
/// tracker cannot see it (recorded honest gap; enforced by the
/// same code structure as before: send/receive/mint take no
/// other lock while holding it).
fn state() -> &'static mut CellProtocolState {
    unsafe { &mut *(crate::shared_region::channels_state_ptr() as *mut CellProtocolState) }
}

/// Initialize the shared protocol state (BSP, once, after
/// shared_region::init zeroes the pages — a zeroed Option slot
/// is not guaranteed to be None, so the state is explicitly
/// constructed, not relied on zeroing).
pub fn init_shared_state() {
    let st = state();
    *st = CellProtocolState::new();
}

/// Mint a channel capability (authority only: cell 0).
pub fn mint(channel: usize, sender: u8, receiver: u8) -> Result<(), &'static str> {
    if crate::cells::id() != 0 {
        return Err("only the authority (cell 0) mints channels");
    }
    crate::shared_region::lock_channels();
    let st = state();
    let result = (|| {
        if channel >= st.caps.len() {
            return Err("channel out of range");
        }
        if st.caps[channel].valid {
            return Err("channel already minted");
        }
        if sender == receiver {
            return Err("self-channels are meaningless");
        }
        st.caps[channel] = ChannelCap {
            valid: true,
            sender_cell: sender,
            receiver_cell: receiver,
        };
        Ok(())
    })();
    crate::shared_region::unlock_channels();
    result
}

/// Capability-checked send from the calling cell. The seq is
/// assigned by the protocol (per-sender monotonic) so the
/// verified FIFO discipline always holds.
pub fn send(channel: usize, kind: u64, payload: u64) -> Result<(), &'static str> {
    let cell = crate::cells::id() as u8;
    crate::shared_region::lock_channels();
    let st = state();
    let result = (|| {
        if channel >= st.caps.len() {
            return Err("channel out of range");
        }
        let seq = st.next_seq[cell as usize];
        let msg = CellMessage { kind, seq, payload };
        // Copy the small cap table out so the ring can be borrowed
        // mutably through the shared state (field splitting doesn't
        // apply through the raw static reference either).
        let caps = st.caps;
        if authorized_send(&caps, channel, cell, &mut st.rings[channel], msg) {
            st.next_seq[cell as usize] = seq + 1;
            Ok(())
        } else {
            Err("send rejected (unauthorized or ring full)")
        }
    })();
    crate::shared_region::unlock_channels();
    result
}

/// Capability-checked receive by the calling cell (non-blocking).
pub fn try_receive(channel: usize) -> Option<CellMessage> {
    let cell = crate::cells::id() as u8;
    crate::shared_region::lock_channels();
    let st = state();
    let result = (|| {
        if channel >= st.caps.len() {
            return None;
        }
        let caps = st.caps;
        authorized_receive(&caps, channel, cell, &mut st.rings[channel])
    })();
    crate::shared_region::unlock_channels();
    result
}

/// Mint the default topology's two channels (called by the BSP
/// during boot, before any AP polls).
pub fn init_default_channels() {
    mint(CH_COMMANDS, 0, 1).expect("mint commands channel");
    mint(CH_REPLIES, 1, 0).expect("mint replies channel");
    log_info!("CellProtocol: channels minted (0: cell0->cell1, 1: cell1->cell0)\n\r");
}

/// SYNTHOS-086 slice (c1): invalidate every channel capability,
/// empty the rings, and reset the seq counters — the rotation's
/// channel teardown, run by the authority AFTER the rotating cell
/// has acked quiescence (its last sends are the ack + the drain
/// proof) and BEFORE the replacement cell boots. Re-mint with
/// `mint`/`init_default_channels`.
///
/// SYNTHOS-086 slice (c3) — the CHANNEL DRAIN PROTOCOL: the
/// reset no longer DROPS in-flight messages. Undelivered ring
/// contents are snapshotted into a module-static carry buffer
/// (undelivered = still queued; the authority reads them out
/// WITHOUT the receive-side capability check — it acts on behalf
/// of the original senders), the state is reset as before, and
/// `replay_carried` (called after the re-mint) re-injects the
/// snapshot into the fresh rings via the internal
/// authority-replay enqueue: kind/payload preserved, FRESH seqs
/// assigned from the new epoch's counters. The per-epoch
/// FIFO/no-loss/no-reorder invariants (CellProtocol.tla) hold
/// WITHIN an epoch as before; the drain protocol additionally
/// preserves DELIVERY across the boundary within the new epoch —
/// receivers must tolerate the seq restart at the boundary
/// (documented here and modeled in CellRotation.tla).
pub fn reset_channels() -> Result<(), &'static str> {
    if crate::cells::id() != 0 {
        return Err("only the authority (cell 0) resets channels");
    }
    crate::shared_region::lock_channels();
    let st = state();
    let result = (|| {
        // 1. SNAPSHOT the undelivered messages (drain): read out
        //    every ring in full — the CellRing dequeue, applied
        //    by the authority (the capability check belongs to
        //    the RECEIVER; the rotating cell is quiesced and
        //    cannot receive).
        unsafe {
            CARRIED_COUNT = 0;
            for ch in 0..st.caps.len() {
                for _ in 0..st.rings[ch].len() {
                    match st.rings[ch].dequeue() {
                        Some(msg) => {
                            // (CARRY_CAPACITY is a const — no
                            // reference to the static is taken.)
                            if CARRIED_COUNT < CARRY_CAPACITY {
                                CARRIED[CARRIED_COUNT] = Some((ch, msg));
                                CARRIED_COUNT += 1;
                            }
                            // Overflow cannot happen (CARRIED is
                            // sized for every ring slot), but a
                            // silent drop would be the old honest
                            // loss — belt-and-braces: stop draining
                            // this ring rather than drop.
                            else {
                                break;
                            }
                        }
                        None => break,
                    }
                }
            }
        }
        // 2. The c1 reset, unchanged: caps invalid, rings empty,
        //    seqs = 1 (the fresh epoch).
        for ch in 0..st.caps.len() {
            st.caps[ch] = ChannelCap {
                valid: false,
                sender_cell: 0,
                receiver_cell: 0,
            };
            st.rings[ch] = CellRing::new();
        }
        for c in 0..crate::cells::MAX_CELLS {
            st.next_seq[c] = 1;
        }
        Ok(())
    })();
    crate::shared_region::unlock_channels();
    result
}

/// The drain carry buffer: every ring slot of every channel fits
/// (MAX_CHANNELS * RING_SLOTS), so the drain can never drop.
static mut CARRIED: [Option<(usize, CellMessage)>; CARRY_CAPACITY] = [None; CARRY_CAPACITY];
static mut CARRIED_COUNT: usize = 0;
const CARRY_CAPACITY: usize =
    catalyst_verified::cell_protocol::MAX_CHANNELS * catalyst_verified::cell_protocol::RING_SLOTS;

/// SYNTHOS-086 slice (c3): replay the drain carry buffer into
/// the freshly re-minted rings (authority only; called between
/// init_default_channels and the replacement's first poll). The
/// internal enqueue BYPASSES the sender-capability check — the
/// authority re-injects on behalf of the original senders (the
/// original senders may be the quiesced old cell, which can
/// never send again) — and assigns FRESH seqs from the new
/// epoch's per-sender counters. Returns the number of messages
/// carried over.
pub fn replay_carried() -> usize {
    if crate::cells::id() != 0 {
        return 0;
    }
    crate::shared_region::lock_channels();
    let st = state();
    let mut replayed = 0usize;
    unsafe {
        for i in 0..CARRIED_COUNT {
            let Some((ch, msg)) = CARRIED[i] else {
                continue;
            };
            if ch >= st.caps.len() || !st.caps[ch].valid {
                continue; // channel not re-minted: drop (the re-mint defines the epoch's topology)
            }
            let sender = st.caps[ch].sender_cell as usize;
            let seq = st.next_seq[sender];
            let fresh = CellMessage {
                kind: msg.kind,
                seq,
                payload: msg.payload,
            };
            if st.rings[ch].enqueue(fresh) {
                st.next_seq[sender] = seq + 1;
                replayed += 1;
            }
            // A full fresh ring cannot happen (it was just
            // emptied and the carry is bounded by its capacity);
            // if it ever did, the message is dropped — the old
            // honest-loss behavior, never silently assumed.
        }
        CARRIED_COUNT = 0;
    }
    crate::shared_region::unlock_channels();
    replayed
}

#[cfg(kani)]
mod verification {
    use super::*;

    /// Property (SYNTHOS-086 slice (c3), the drain protocol):
    /// after reset, every cap is invalid and every ring is
    /// empty — the teardown leaves the protocol in the pre-mint
    /// state (a fresh channel epoch) — AND the undelivered
    /// messages are in the carry buffer, not dropped. After the
    /// re-mint + replay, the carried messages are back in the
    /// rings with FRESH seqs (per-epoch restart).
    #[kani::proof]
    fn verify_reset_channels_empties_state() {
        // Kani runs pinned to cell 0 (cells::id() == 0), so the
        // authority check passes.
        // Build a state with minted caps and an occupied ring.
        let mut st = CellProtocolState::new();
        st.caps[0] = ChannelCap {
            valid: true,
            sender_cell: 0,
            receiver_cell: 1,
        };
        st.caps[1] = ChannelCap {
            valid: true,
            sender_cell: 1,
            receiver_cell: 0,
        };
        st.next_seq[0] = 42;
        st.next_seq[1] = 7;
        // One in-flight message on the replies channel (the
        // drain-proof shape: sent by cell 1, not yet received).
        let inflight = CellMessage {
            kind: KIND_ECHO,
            seq: 7,
            payload: 0x0D2A_1E12,
        };
        assert!(st.rings[CH_REPLIES].enqueue(inflight));

        // The reset body (mirrors reset_channels' locked section,
        // carry buffer included).
        let mut carried: [Option<(usize, CellMessage)>; CARRY_CAPACITY] = [None; CARRY_CAPACITY];
        let mut carried_count = 0usize;
        for ch in 0..st.caps.len() {
            for _ in 0..st.rings[ch].len() {
                match st.rings[ch].dequeue() {
                    Some(msg) => {
                        if carried_count < carried.len() {
                            carried[carried_count] = Some((ch, msg));
                            carried_count += 1;
                        } else {
                            break;
                        }
                    }
                    None => break,
                }
            }
        }
        for ch in 0..st.caps.len() {
            st.caps[ch] = ChannelCap {
                valid: false,
                sender_cell: 0,
                receiver_cell: 0,
            };
            st.rings[ch] = CellRing::new();
        }
        for c in 0..crate::cells::MAX_CELLS {
            st.next_seq[c] = 1;
        }

        // Post-reset: fresh epoch, nothing lost.
        for ch in 0..st.caps.len() {
            assert!(!st.caps[ch].valid);
            assert_eq!(st.rings[ch].count, 0);
        }
        for c in 0..crate::cells::MAX_CELLS {
            assert_eq!(st.next_seq[c], 1);
        }
        assert_eq!(carried_count, 1);

        // The replay body (mirrors replay_carried's locked
        // section) after re-minting the same topology.
        st.caps[CH_REPLIES] = ChannelCap {
            valid: true,
            sender_cell: 1,
            receiver_cell: 0,
        };
        let mut replayed = 0usize;
        for i in 0..carried_count {
            let Some((ch, msg)) = carried[i] else {
                continue;
            };
            if ch >= st.caps.len() || !st.caps[ch].valid {
                continue;
            }
            let sender = st.caps[ch].sender_cell as usize;
            let seq = st.next_seq[sender];
            let fresh = CellMessage {
                kind: msg.kind,
                seq,
                payload: msg.payload,
            };
            if st.rings[ch].enqueue(fresh) {
                st.next_seq[sender] = seq + 1;
                replayed += 1;
            }
        }

        // The in-flight message survived the boundary: same
        // kind/payload, FRESH seq from the new epoch.
        assert_eq!(replayed, 1);
        let out = st.rings[CH_REPLIES].dequeue();
        assert!(out.is_some());
        let out = out.unwrap();
        assert_eq!(out.kind, inflight.kind);
        assert_eq!(out.payload, inflight.payload);
        assert_eq!(out.seq, 1); // fresh-epoch seq, not the old 7
        assert_eq!(st.next_seq[1], 2);
    }
}

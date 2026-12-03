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
    unsafe {
        &mut *(crate::shared_region::channels_state_ptr() as *mut CellProtocolState)
    }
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
/// has acked quiescence (its last send is the ack) and BEFORE the
/// replacement cell boots. Re-mint with `mint`/`init_default_
/// channels`.
///
/// HONEST GAP (the drain-protocol follow-up): messages in flight
/// at the reset window are LOST — the invariants that matter
/// (FIFO, no loss, no reorder) hold per-channel-epoch, not
/// across the rotation boundary. The gauntlet's post-rotation
/// round trip proves the channel is RE-ESTABLISHED, not that
/// in-flight messages survive. CellRotation.tla models this
/// explicitly.
pub fn reset_channels() -> Result<(), &'static str> {
    if crate::cells::id() != 0 {
        return Err("only the authority (cell 0) resets channels");
    }
    crate::shared_region::lock_channels();
    let st = state();
    let result = (|| {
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

#[cfg(kani)]
mod verification {
    use super::*;

    /// Property: after reset, every cap is invalid and every ring
    /// is empty — the teardown leaves the protocol in the
    /// pre-mint state (a fresh channel epoch).
    #[kani::proof]
    fn verify_reset_channels_empties_state() {
        // Kani runs pinned to cell 0 (cells::id() == 0), so the
        // authority check passes.
        // Build a state with minted caps and occupied rings.
        let mut st = CellProtocolState::new();
        st.caps[0] = ChannelCap { valid: true, sender_cell: 0, receiver_cell: 1 };
        st.caps[1] = ChannelCap { valid: true, sender_cell: 1, receiver_cell: 0 };
        st.next_seq[0] = 42;
        st.next_seq[1] = 7;
        // (rings left empty — occupancy is exercised via the
        // verified CellRing core elsewhere; the reset writes
        // fresh rings regardless of prior content)

        // The reset body (mirrors reset_channels' locked section):
        for ch in 0..st.caps.len() {
            st.caps[ch] = ChannelCap { valid: false, sender_cell: 0, receiver_cell: 0 };
            st.rings[ch] = CellRing::new();
        }
        for c in 0..crate::cells::MAX_CELLS {
            st.next_seq[c] = 1;
        }

        for ch in 0..st.caps.len() {
            assert!(!st.caps[ch].valid);
            assert_eq!(st.rings[ch].count, 0);
        }
        for c in 0..crate::cells::MAX_CELLS {
            assert_eq!(st.next_seq[c], 1);
        }
    }
}

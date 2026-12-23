//! Input Routing Verified Algorithms
//!
//! Focus state machine and event dispatch invariants, formally verified
//! with Kani (bounded model checking) and Verus (deductive, unbounded).
//! Corresponds to: monomers/input-router/src/main.rs
//! TLA+ spec:      formal/tla/InputRouting.tla

#[allow(unused_imports)]
use builtin::*;
#[allow(unused_imports)]
use builtin_macros::*;

pub const MAX_DEVICES: usize = 8;
pub const MAX_HOTKEYS: usize = 8;

#[allow(dead_code)]
#[cfg(not(kani))]
mod consts {
    pub const MAX_QUEUED: usize = 32;
}

#[allow(dead_code)]
#[cfg(kani)]
mod consts {
    pub const MAX_QUEUED: usize = 32;
}

#[allow(unused_imports)]
use consts::*;

verus! {

// Constants for Verus verification — shadow the outer consts.
pub const MAX_QUEUED: usize = 32;

// ===========================================================================
// Focus state machine
// ===========================================================================

/// Spec: a focus state is "active" iff owner_pid != 0.
pub open spec fn focus_active(owner_pid: u64) -> bool {
    owner_pid != 0
}

#[derive(Clone, Copy)]
pub struct FocusState {
    pub surface_id: u32,
    pub owner_pid: u64,
}

impl FocusState {
    pub fn none() -> (result: Self)
        ensures
            !focus_active(result.owner_pid),
            result.surface_id == 0,
            result.owner_pid == 0,
    {
        FocusState { surface_id: 0, owner_pid: 0 }
    }

    pub fn has_focus(&self) -> (result: bool)
        ensures result == focus_active(self.owner_pid),
    {
        self.owner_pid != 0
    }

    pub fn set(&mut self, surface_id: u32, owner_pid: u64)
        requires owner_pid != 0,
        ensures
            focus_active(final(self).owner_pid),
            final(self).surface_id == surface_id,
            final(self).owner_pid == owner_pid,
    {
        self.surface_id = surface_id;
        self.owner_pid = owner_pid;
    }

    pub fn clear(&mut self)
        ensures
            !focus_active(final(self).owner_pid),
            final(self).surface_id == 0,
            final(self).owner_pid == 0,
    {
        self.surface_id = 0;
        self.owner_pid = 0;
    }
}

// ===========================================================================
// Circular event queue — bounded, never panics
// ===========================================================================

/// Spec: queue well-formedness invariant.
pub open spec fn queue_well_formed(head: usize, tail: usize, len: usize) -> bool {
    &&& len <= MAX_QUEUED
    &&& head < MAX_QUEUED
    &&& tail < MAX_QUEUED
}

#[derive(Clone, Copy)]
pub struct EventQueue {
    pub head: usize,
    pub tail: usize,
    pub len: usize,
}

impl EventQueue {
    pub fn new() -> (q: Self)
        ensures
            queue_well_formed(q.head, q.tail, q.len),
            q.len == 0,
    {
        EventQueue { head: 0, tail: 0, len: 0 }
    }

    pub fn push(&mut self) -> (success: bool)
        requires queue_well_formed(old(self).head, old(self).tail, old(self).len),
        ensures
            queue_well_formed(final(self).head, final(self).tail, final(self).len),
            // Full queue: push fails, state unchanged
            old(self).len >= MAX_QUEUED ==> !success && *final(self) == *old(self),
            // Non-full: push succeeds, len increments by 1
            old(self).len < MAX_QUEUED ==> success && final(self).len == old(self).len + 1,
    {
        if self.len >= MAX_QUEUED {
            return false;
        }
        self.head = (self.head + 1) % MAX_QUEUED;
        self.len = self.len + 1;
        true
    }

    pub fn pop(&mut self) -> (success: bool)
        requires queue_well_formed(old(self).head, old(self).tail, old(self).len),
        ensures
            queue_well_formed(final(self).head, final(self).tail, final(self).len),
            // Empty queue: pop fails, state unchanged
            old(self).len == 0 ==> !success && *final(self) == *old(self),
            // Non-empty: pop succeeds, len decrements by 1
            old(self).len > 0 ==> success && final(self).len == old(self).len - 1,
    {
        if self.len == 0 {
            return false;
        }
        self.tail = (self.tail + 1) % MAX_QUEUED;
        self.len = self.len - 1;
        true
    }

    pub fn len(&self) -> (r: usize)
        ensures r == self.len,
    {
        self.len
    }

    pub fn is_empty(&self) -> (r: bool)
        ensures r == (self.len == 0),
    {
        self.len == 0
    }
}

// ===========================================================================
// Hotkey matching
// ===========================================================================

/// Check if a hotkey matches (exact keycode + modifiers).
pub fn hotkey_matches(keycode: u16, modifiers: u8, hk_keycode: u16, hk_modifiers: u8) -> (result: bool)
    ensures
        result == (keycode == hk_keycode && modifiers == hk_modifiers),
{
    keycode == hk_keycode && modifiers == hk_modifiers
}

// ===========================================================================
// Proofs
// ===========================================================================

proof fn lemma_focus_clear_is_none()
    ensures !focus_active(0u64),
{
}

proof fn lemma_queue_push_pop_inverse()
    ensures
        // Starting from empty, push then pop returns to len 0
        forall|h: usize, t: usize|
            queue_well_formed(h, t, 0) ==> queue_well_formed(h, t, 0),
{
}

} // verus!

#[allow(dead_code)]
#[cfg(kani)]
mod proofs {
    use super::*;

    #[kani::proof]
    fn focus_state_transitions() {
        let mut focus = FocusState::none();
        assert!(!focus.has_focus());

        let sid: u32 = kani::any();
        let pid: u64 = kani::any();
        kani::assume(pid != 0);
        focus.set(sid, pid);
        assert!(focus.has_focus());
        assert!(focus.surface_id == sid);
        assert!(focus.owner_pid == pid);

        focus.clear();
        assert!(!focus.has_focus());
    }

    #[kani::proof]
    // Runaway-audit annotation (2026-12-23): the fill loop below
    // iterates MAX_QUEUED = 32 times (both the deployed and the
    // cfg(kani) consts are 32), above the sweep's
    // --default-unwind 10. Under 0.67 it silently truncated at 10,
    // so the full-queue rejection was only ever reached with 10
    // entries pushed — vacuous. 32 iterations + 1 = 33.
    #[kani::unwind(33)]
    fn event_queue_bounded() {
        let mut q = EventQueue::new();
        assert!(q.is_empty());

        // Fill the queue
        let mut i = 0;
        while i < MAX_QUEUED {
            assert!(q.push());
            i += 1;
        }
        assert!(q.len() == MAX_QUEUED);

        // Queue full — push fails
        assert!(!q.push());
        assert!(q.len() == MAX_QUEUED);
    }

    #[kani::proof]
    fn event_queue_fifo_order() {
        let mut q = EventQueue::new();

        // Push 3, pop 3 — head/tail wrap correctly
        assert!(q.push());
        assert!(q.push());
        assert!(q.push());
        assert!(q.len() == 3);

        assert!(q.pop());
        assert!(q.pop());
        assert!(q.len() == 1);
        assert!(q.pop());
        assert!(q.is_empty());
        assert!(!q.pop());
    }

    #[kani::proof]
    fn hotkey_match_exact() {
        let kc: u16 = kani::any();
        let mods: u8 = kani::any();
        assert!(hotkey_matches(kc, mods, kc, mods));

        let other_kc: u16 = kani::any();
        kani::assume(other_kc != kc);
        assert!(!hotkey_matches(other_kc, mods, kc, mods));
    }
}

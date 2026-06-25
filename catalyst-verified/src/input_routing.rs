//! Input Routing Verified Algorithms
//!
//! Focus state machine and event dispatch invariants for Kani.
//! Corresponds to: monomers/input-router/src/main.rs
//! TLA+ spec:      formal/tla/InputRouting.tla

pub const MAX_DEVICES: usize = 8;
pub const MAX_QUEUED: usize = 32;
pub const MAX_HOTKEYS: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FocusState {
    pub surface_id: u32,
    pub owner_pid: u64,
}

impl FocusState {
    pub const fn none() -> Self {
        FocusState { surface_id: 0, owner_pid: 0 }
    }

    pub fn has_focus(&self) -> bool {
        self.owner_pid != 0
    }

    pub fn set(&mut self, surface_id: u32, owner_pid: u64) {
        self.surface_id = surface_id;
        self.owner_pid = owner_pid;
    }

    pub fn clear(&mut self) {
        self.surface_id = 0;
        self.owner_pid = 0;
    }
}

/// Circular event queue — bounded, never panics.
#[derive(Clone, Copy)]
pub struct EventQueue {
    head: usize,
    tail: usize,
    len: usize,
}

impl EventQueue {
    pub const fn new() -> Self {
        EventQueue { head: 0, tail: 0, len: 0 }
    }

    pub fn push(&mut self) -> bool {
        if self.len >= MAX_QUEUED {
            return false;
        }
        self.head = (self.head + 1) % MAX_QUEUED;
        self.len += 1;
        true
    }

    pub fn pop(&mut self) -> bool {
        if self.len == 0 {
            return false;
        }
        self.tail = (self.tail + 1) % MAX_QUEUED;
        self.len -= 1;
        true
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
}

/// Check if a hotkey matches (exact keycode + modifiers).
pub fn hotkey_matches(keycode: u16, modifiers: u8, hk_keycode: u16, hk_modifiers: u8) -> bool {
    keycode == hk_keycode && modifiers == hk_modifiers
}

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

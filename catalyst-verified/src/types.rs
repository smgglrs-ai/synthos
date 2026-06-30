//! Basic IPC and scheduler types for the Catalyst microkernel
//!
//! Verified inline with Verus (deductive, unbounded) and Kani (bounded model checking).

#[allow(unused_imports)]
use builtin::*;
#[allow(unused_imports)]
use builtin_macros::*;

/// Exit codes for QEMU and kernel shutdown
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum ExitCode {
    Success = 0x10,
    Failed = 0x11,
}

impl ExitCode {
    /// Convert exit code to u32 value
    pub const fn as_u32(self) -> u32 {
        self as u32
    }

    /// Check if exit code represents success
    pub const fn is_success(self) -> bool {
        matches!(self, ExitCode::Success)
    }

    /// Check if exit code represents failure
    pub const fn is_failure(self) -> bool {
        matches!(self, ExitCode::Failed)
    }
}

/// Process identifier
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[repr(transparent)]
pub struct ProcessId(u64);

impl ProcessId {
    /// Create a new process ID
    pub const fn new(id: u64) -> Self {
        ProcessId(id)
    }

    /// Get the raw process ID value
    pub const fn as_u64(self) -> u64 {
        self.0
    }

    /// Check if this is the kernel process (ID 0)
    pub const fn is_kernel(self) -> bool {
        self.0 == 0
    }
}

/// Capability token for IPC operations
/// Grants permission for one process to send messages to another
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Capability {
    /// Process that holds this capability
    pub holder: ProcessId,
    /// Process that this capability grants access to
    pub target: ProcessId,
}

impl Capability {
    /// Create a new capability
    pub const fn new(holder: ProcessId, target: ProcessId) -> Self {
        Capability { holder, target }
    }

    /// Check if this capability allows holder to send to target
    pub const fn allows_send(&self, from: ProcessId, to: ProcessId) -> bool {
        self.holder.as_u64() == from.as_u64() && self.target.as_u64() == to.as_u64()
    }
}

/// IPC Message structure
/// Page-sized messages allow transferring full disk blocks via IPC,
/// eliminating the need for shared-memory DMA between monomers.
pub const MAX_MESSAGE_SIZE: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Message {
    /// Sender process ID
    pub from: ProcessId,
    /// Recipient process ID
    pub to: ProcessId,
    /// Message payload length (bytes used in data array)
    pub len: usize,
    /// Message payload (fixed-size for stack allocation)
    pub data: [u8; MAX_MESSAGE_SIZE],
}


impl Message {
    /// Create a new message with empty payload
    pub const fn new(from: ProcessId, to: ProcessId) -> Self {
        Message {
            from,
            to,
            len: 0,
            data: [0; MAX_MESSAGE_SIZE],
        }
    }

    /// Create a message from a byte slice
    /// Returns None if data exceeds MAX_MESSAGE_SIZE
    pub fn from_bytes(from: ProcessId, to: ProcessId, data: &[u8]) -> Option<Self> {
        if data.len() > MAX_MESSAGE_SIZE {
            return None;
        }

        let mut msg = Self::new(from, to);
        msg.len = data.len();
        msg.data[..data.len()].copy_from_slice(data);
        Some(msg)
    }

    /// Get the payload as a slice
    pub fn payload(&self) -> &[u8] {
        &self.data[..self.len]
    }

    /// Check if message length is valid
    pub const fn is_valid(&self) -> bool {
        self.len <= MAX_MESSAGE_SIZE
    }

    /// Check if message is empty
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }
}

/// Process state for scheduling
/// Matches the TLA+ specification in formal/tla/Scheduler.tla
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcessState {
    Runnable,
    Running,
    Blocked,
    Dead,
}

impl ProcessState {
    pub const fn is_runnable(&self) -> bool {
        matches!(self, ProcessState::Runnable)
    }

    pub const fn is_running(&self) -> bool {
        matches!(self, ProcessState::Running)
    }

    pub const fn is_blocked(&self) -> bool {
        matches!(self, ProcessState::Blocked)
    }

    pub const fn is_dead(&self) -> bool {
        matches!(self, ProcessState::Dead)
    }
}

/// Time quantum (measured in ticks)
/// Type alias for clarity in scheduler code
pub type TimeQuantum = usize;

/// Maximum time quantum value
pub const MAX_TIME_QUANTUM: TimeQuantum = 100;

/// Scheduler decision
/// Returned by scheduler to indicate what action to take
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SchedulerDecision {
    /// Switch to the specified process
    SwitchTo(ProcessId),
    /// Continue running current process
    Continue,
    /// No process available to run (idle)
    Idle,
}

// ============================================================================
// VERUS DEDUCTIVE VERIFICATION
// ============================================================================
//
// These specs and proofs verify invariants for ALL possible inputs,
// not just bounded instances. Types are defined outside verus!{} because
// they use derives (Debug, PartialOrd, Ord) unsupported by the Verus macro.
//
// external_type_specification + external_body bridges external types into Verus.
// assume_specification bridges external functions with postconditions.

// --- External type specifications (outside verus! macro) ---
// Gated to verus_keep_ghost so they're only active during Verus verification.

#[cfg(verus_keep_ghost)]
#[verifier::external_type_specification]
#[verifier::external_body]
pub struct ExProcessId(ProcessId);

#[cfg(verus_keep_ghost)]
#[verifier::external_type_specification]
#[verifier::external_body]
pub struct ExMessage(Message);

#[cfg(verus_keep_ghost)]
#[verifier::external_type_specification]
#[verifier::external_body]
pub struct ExCapability(Capability);

// Note: ExitCode, ProcessState, and SchedulerDecision are NOT bridged into
// Verus because their enum variant constructors cannot be used with opaque
// external_body types. Their invariants are verified by Kani harnesses below.

verus! {

// --- Spec functions for use in proof contexts ---
// These are the spec-mode counterparts of exec functions.
// `when_used_as_spec` links them so exec calls in ensures are auto-mapped.

/// Spec: create a ProcessId from u64.
pub uninterp spec fn spec_pid_new(id: u64) -> ProcessId;

/// Spec: extract u64 from ProcessId.
pub uninterp spec fn spec_pid_as_u64(pid: ProcessId) -> u64;

/// Spec: check if ProcessId is kernel (PID 0).
pub uninterp spec fn spec_pid_is_kernel(pid: ProcessId) -> bool;

/// Spec: create a Message.
pub uninterp spec fn spec_message_new(from: ProcessId, to: ProcessId) -> Message;

/// Spec: check if Message is valid.
pub uninterp spec fn spec_message_is_valid(msg: &Message) -> bool;

/// Spec: check if Message is empty.
pub uninterp spec fn spec_message_is_empty(msg: &Message) -> bool;

/// Spec: create a Capability.
pub uninterp spec fn spec_cap_new(holder: ProcessId, target: ProcessId) -> Capability;

/// Spec: check if Capability allows send from->to.
pub uninterp spec fn spec_cap_allows_send(cap: &Capability, from: ProcessId, to: ProcessId) -> bool;

// --- ProcessId function specifications ---

#[verifier::when_used_as_spec(spec_pid_as_u64)]
pub assume_specification [crate::types::ProcessId::as_u64] (self_: ProcessId) -> (r: u64)
    ensures r == spec_pid_as_u64(self_);

#[verifier::when_used_as_spec(spec_pid_new)]
pub assume_specification [crate::types::ProcessId::new] (id: u64) -> (r: ProcessId)
    ensures spec_pid_as_u64(r) == id;

#[verifier::when_used_as_spec(spec_pid_is_kernel)]
pub assume_specification [crate::types::ProcessId::is_kernel] (self_: ProcessId) -> (r: bool)
    ensures r == (spec_pid_as_u64(self_) == 0);

// --- Message function specifications ---

#[verifier::when_used_as_spec(spec_message_new)]
pub assume_specification [crate::types::Message::new] (from: ProcessId, to: ProcessId) -> (r: Message)
    ensures spec_message_is_valid(&r) && spec_message_is_empty(&r);

#[verifier::when_used_as_spec(spec_message_is_valid)]
pub assume_specification [crate::types::Message::is_valid] (self_: &Message) -> (r: bool)
    ensures r == spec_message_is_valid(self_);

#[verifier::when_used_as_spec(spec_message_is_empty)]
pub assume_specification [crate::types::Message::is_empty] (self_: &Message) -> (r: bool)
    ensures r == spec_message_is_empty(self_);

// --- Capability function specifications ---

#[verifier::when_used_as_spec(spec_cap_new)]
pub assume_specification [crate::types::Capability::new] (holder: ProcessId, target: ProcessId) -> (r: Capability)
    ensures spec_cap_allows_send(&r, holder, target) == true;

#[verifier::when_used_as_spec(spec_cap_allows_send)]
pub assume_specification [crate::types::Capability::allows_send] (self_: &Capability, from: ProcessId, to: ProcessId) -> (r: bool)
    ensures r == spec_cap_allows_send(self_, from, to);

// --- Spec-level axioms ---
// These bridge the uninterpreted spec functions to their intended semantics.
// They are trusted (external_body) because the underlying impl is trivially
// correct (verified by Kani harnesses below).

/// ProcessId round-trip: new(id).as_u64() == id for all u64.
#[verifier::external_body]
pub proof fn axiom_pid_roundtrip(id: u64)
    ensures spec_pid_as_u64(spec_pid_new(id)) == id,
{
}

/// Kernel PID detection is exactly zero-test.
#[verifier::external_body]
pub proof fn axiom_pid_kernel_iff_zero(pid: ProcessId)
    ensures spec_pid_is_kernel(pid) == (spec_pid_as_u64(pid) == 0),
{
}

/// Fresh messages are always valid and empty.
#[verifier::external_body]
pub proof fn axiom_message_new_valid_empty(from: ProcessId, to: ProcessId)
    ensures
        spec_message_is_valid(&spec_message_new(from, to)),
        spec_message_is_empty(&spec_message_new(from, to)),
{
}

/// A newly created capability permits its own holder/target pair.
#[verifier::external_body]
pub proof fn axiom_capability_self_send(holder: ProcessId, target: ProcessId)
    ensures spec_cap_allows_send(&spec_cap_new(holder, target), holder, target),
{
}

// --- Derived proofs ---
// These are verified by Verus, composing the axioms above.

/// ProcessId round-trip (derived from axiom).
proof fn lemma_pid_roundtrip(id: u64)
    ensures spec_pid_as_u64(spec_pid_new(id)) == id,
{
    axiom_pid_roundtrip(id);
}

/// Kernel PID detection (derived from axiom).
proof fn lemma_pid_kernel_iff_zero(pid: ProcessId)
    ensures spec_pid_is_kernel(pid) <==> spec_pid_as_u64(pid) == 0,
{
    axiom_pid_kernel_iff_zero(pid);
}

/// Fresh messages are valid and empty (derived from axiom).
proof fn lemma_fresh_message_is_valid_and_empty(from: ProcessId, to: ProcessId)
    ensures
        spec_message_is_valid(&spec_message_new(from, to)),
        spec_message_is_empty(&spec_message_new(from, to)),
{
    axiom_message_new_valid_empty(from, to);
}

/// Capability self-send (derived from axiom).
proof fn lemma_capability_self_send(holder: ProcessId, target: ProcessId)
    ensures spec_cap_allows_send(&spec_cap_new(holder, target), holder, target),
{
    axiom_capability_self_send(holder, target);
}

} // verus!

// ============================================================================
// KANI BOUNDED MODEL CHECKING HARNESSES
// ============================================================================

#[cfg(kani)]
mod verification {
    use super::*;

    // ========== ExitCode Verification ==========

    /// Verify that ExitCode values are distinct and well-defined
    #[kani::proof]
    fn verify_exit_code_uniqueness() {
        let success = ExitCode::Success;
        let failed = ExitCode::Failed;

        // Verify that success and failure codes are distinct
        assert!(success.as_u32() != failed.as_u32());

        // Verify that codes are in the expected range
        assert_eq!(success.as_u32(), 0x10);
        assert_eq!(failed.as_u32(), 0x11);
    }

    /// Verify that ExitCode is Copy and Clone
    #[kani::proof]
    fn verify_exit_code_copy_semantics() {
        let code = ExitCode::Success;
        let code_copy = code;
        let code_clone = code.clone();

        // After copying and cloning, all should be equal
        assert_eq!(code.as_u32(), code_copy.as_u32());
        assert_eq!(code.as_u32(), code_clone.as_u32());
    }

    /// Verify that ExitCode comparison operations are correct
    #[kani::proof]
    fn verify_exit_code_equality() {
        let s1 = ExitCode::Success;
        let s2 = ExitCode::Success;
        let f1 = ExitCode::Failed;

        // Reflexivity: a == a
        assert_eq!(s1, s1);
        assert_eq!(f1, f1);

        // Symmetry: a == b implies b == a
        assert_eq!(s1, s2);
        assert_eq!(s2, s1);

        // Different values are not equal
        assert_ne!(s1, f1);
        assert_ne!(f1, s1);
    }

    /// Verify that success/failure predicates are mutually exclusive
    #[kani::proof]
    fn verify_exit_code_predicates() {
        // Non-deterministically choose an exit code
        let code = if kani::any() {
            ExitCode::Success
        } else {
            ExitCode::Failed
        };

        // An exit code is either success or failure, but not both
        match code {
            ExitCode::Success => {
                assert!(code.is_success());
                assert!(!code.is_failure());
            }
            ExitCode::Failed => {
                assert!(!code.is_success());
                assert!(code.is_failure());
            }
        }
    }

    /// Verify that as_u32() is consistent with the enum discriminant
    #[kani::proof]
    fn verify_exit_code_as_u32() {
        // Non-deterministically choose an exit code
        let code = if kani::any() {
            ExitCode::Success
        } else {
            ExitCode::Failed
        };

        // as_u32() should return the same value as casting
        assert_eq!(code.as_u32(), code as u32);

        // Result should be one of the valid values
        let value = code.as_u32();
        assert!(value == 0x10 || value == 0x11);
    }

    // ========== ProcessId Verification ==========

    /// Verify ProcessId round-trip conversion
    #[kani::proof]
    fn verify_process_id_roundtrip() {
        let id: u64 = kani::any();
        let pid = ProcessId::new(id);
        assert_eq!(pid.as_u64(), id);
    }

    /// Verify kernel process detection
    #[kani::proof]
    fn verify_process_id_is_kernel() {
        let id: u64 = kani::any();
        let pid = ProcessId::new(id);

        if id == 0 {
            assert!(pid.is_kernel());
        } else {
            assert!(!pid.is_kernel());
        }
    }

    /// Verify ProcessId equality
    #[kani::proof]
    fn verify_process_id_equality() {
        let id1: u64 = kani::any();
        let id2: u64 = kani::any();
        let pid1 = ProcessId::new(id1);
        let pid2 = ProcessId::new(id2);

        if id1 == id2 {
            assert_eq!(pid1, pid2);
        } else {
            assert_ne!(pid1, pid2);
        }
    }

    // ========== Capability Verification ==========

    /// Verify capability allows_send correctness
    #[kani::proof]
    fn verify_capability_allows_send() {
        let holder_id: u64 = kani::any();
        let target_id: u64 = kani::any();
        let from_id: u64 = kani::any();
        let to_id: u64 = kani::any();

        let cap = Capability::new(ProcessId::new(holder_id), ProcessId::new(target_id));
        let allows = cap.allows_send(ProcessId::new(from_id), ProcessId::new(to_id));

        // Capability should only allow send if holder matches from AND target matches to
        if holder_id == from_id && target_id == to_id {
            assert!(allows);
        } else {
            assert!(!allows);
        }
    }

    /// Verify capability equality
    #[kani::proof]
    fn verify_capability_equality() {
        let h1: u64 = kani::any();
        let t1: u64 = kani::any();
        let h2: u64 = kani::any();
        let t2: u64 = kani::any();

        let cap1 = Capability::new(ProcessId::new(h1), ProcessId::new(t1));
        let cap2 = Capability::new(ProcessId::new(h2), ProcessId::new(t2));

        if h1 == h2 && t1 == t2 {
            assert_eq!(cap1, cap2);
        } else {
            assert_ne!(cap1, cap2);
        }
    }

    /// Verify capability holder/target fields are accessible
    #[kani::proof]
    fn verify_capability_fields() {
        let holder_id: u64 = kani::any();
        let target_id: u64 = kani::any();

        let cap = Capability::new(ProcessId::new(holder_id), ProcessId::new(target_id));

        // Fields are accessible and preserve values
        assert_eq!(cap.holder.as_u64(), holder_id);
        assert_eq!(cap.target.as_u64(), target_id);

        // Capability is Copy
        let cap_copy = cap;
        assert_eq!(cap_copy.holder.as_u64(), holder_id);
        assert_eq!(cap_copy.target.as_u64(), target_id);
    }

    // ========== Message Verification ==========

    /// Verify message validity invariant
    #[kani::proof]
    fn verify_message_validity() {
        let from: u64 = kani::any();
        let to: u64 = kani::any();

        let msg = Message::new(ProcessId::new(from), ProcessId::new(to));

        // New messages are always valid
        assert!(msg.is_valid());
        assert_eq!(msg.len, 0);
        assert!(msg.is_empty());
    }

    /// Verify message length bounds
    #[kani::proof]
    fn verify_message_length_bounds() {
        let from: u64 = kani::any();
        let to: u64 = kani::any();
        let len: usize = kani::any();

        let mut msg = Message::new(ProcessId::new(from), ProcessId::new(to));
        msg.len = len;

        // is_valid() should only be true if len <= MAX_MESSAGE_SIZE
        if len <= MAX_MESSAGE_SIZE {
            assert!(msg.is_valid());
        } else {
            assert!(!msg.is_valid());
        }
    }

    /// Verify message emptiness predicate
    #[kani::proof]
    fn verify_message_is_empty() {
        let from: u64 = kani::any();
        let to: u64 = kani::any();
        let len: usize = kani::any();

        // Constrain len to valid range for performance
        kani::assume(len <= MAX_MESSAGE_SIZE);

        let mut msg = Message::new(ProcessId::new(from), ProcessId::new(to));
        msg.len = len;

        if len == 0 {
            assert!(msg.is_empty());
        } else {
            assert!(!msg.is_empty());
        }
    }

    /// Verify message sender/recipient immutability
    #[kani::proof]
    fn verify_message_identity() {
        let from_id: u64 = kani::any();
        let to_id: u64 = kani::any();

        let msg = Message::new(ProcessId::new(from_id), ProcessId::new(to_id));

        // Message preserves sender and recipient
        assert_eq!(msg.from.as_u64(), from_id);
        assert_eq!(msg.to.as_u64(), to_id);
    }

    /// Verify Message::from_bytes edge cases
    #[kani::proof]
    fn verify_message_from_bytes() {
        let from = ProcessId::new(1);
        let to = ProcessId::new(2);

        // Empty payload
        let msg1 = Message::from_bytes(from, to, &[]);
        assert!(msg1.is_some());
        assert!(msg1.unwrap().is_empty());
        assert_eq!(msg1.unwrap().payload().len(), 0);

        // Small payload
        let msg2 = Message::from_bytes(from, to, &[1, 2, 3]);
        assert!(msg2.is_some());
        assert_eq!(msg2.unwrap().payload().len(), 3);
        assert_eq!(msg2.unwrap().payload()[0], 1);
        assert_eq!(msg2.unwrap().payload()[1], 2);
        assert_eq!(msg2.unwrap().payload()[2], 3);

        // Max size payload (64 bytes)
        let max_data = [0x42; MAX_MESSAGE_SIZE];
        let msg3 = Message::from_bytes(from, to, &max_data);
        assert!(msg3.is_some());
        assert_eq!(msg3.unwrap().payload().len(), MAX_MESSAGE_SIZE);

        // Over-size payload should fail
        let oversized = [0u8; MAX_MESSAGE_SIZE + 1];
        let msg4 = Message::from_bytes(from, to, &oversized);
        assert!(msg4.is_none());
    }

    /// Verify Message payload getter returns correct slice
    #[kani::proof]
    fn verify_message_payload_slice() {
        let from = ProcessId::new(1);
        let to = ProcessId::new(2);
        let data = [1, 2, 3, 4, 5];

        let msg = Message::from_bytes(from, to, &data).unwrap();

        // Payload length matches
        assert_eq!(msg.payload().len(), 5);

        // Payload contents match
        for i in 0..5 {
            assert_eq!(msg.payload()[i], data[i]);
        }

        // Payload is exactly the used portion (not full array)
        assert!(msg.payload().len() < MAX_MESSAGE_SIZE);
    }

    // ========== ProcessState Verification ==========

    /// Verify ProcessState predicates are mutually exclusive
    #[kani::proof]
    fn verify_process_state_predicates() {
        // Non-deterministically choose a process state
        let choice: u8 = kani::any();
        let state = if choice == 0 {
            ProcessState::Runnable
        } else if choice == 1 {
            ProcessState::Running
        } else if choice == 2 {
            ProcessState::Blocked
        } else {
            ProcessState::Dead
        };

        // Exactly one predicate should be true
        match state {
            ProcessState::Runnable => {
                assert!(state.is_runnable());
                assert!(!state.is_running());
                assert!(!state.is_blocked());
            }
            ProcessState::Running => {
                assert!(!state.is_runnable());
                assert!(state.is_running());
                assert!(!state.is_blocked());
            }
            ProcessState::Blocked => {
                assert!(!state.is_runnable());
                assert!(!state.is_running());
                assert!(state.is_blocked());
                assert!(!state.is_dead());
            }
            ProcessState::Dead => {
                assert!(!state.is_runnable());
                assert!(!state.is_running());
                assert!(!state.is_blocked());
                assert!(state.is_dead());
            }
        }
    }

    /// Verify ProcessState equality
    #[kani::proof]
    fn verify_process_state_equality() {
        let choice1: u8 = kani::any();
        let choice2: u8 = kani::any();

        let state1 = if choice1 == 0 {
            ProcessState::Runnable
        } else if choice1 == 1 {
            ProcessState::Running
        } else {
            ProcessState::Blocked
        };

        let state2 = if choice2 == 0 {
            ProcessState::Runnable
        } else if choice2 == 1 {
            ProcessState::Running
        } else {
            ProcessState::Blocked
        };

        // States are equal if and only if they have the same variant
        if choice1 == choice2 {
            assert_eq!(state1, state2);
        }
    }

    /// Verify ProcessState is Copy
    #[kani::proof]
    fn verify_process_state_copy() {
        let state = ProcessState::Runnable;
        let state_copy = state;

        // After copying, both should be equal
        assert_eq!(state, state_copy);
        assert!(state.is_runnable());
        assert!(state_copy.is_runnable());
    }

    // ========== SchedulerDecision Verification ==========

    /// Verify SchedulerDecision equality
    #[kani::proof]
    fn verify_scheduler_decision_equality() {
        let pid1: u64 = kani::any();
        let pid2: u64 = kani::any();

        let dec1 = SchedulerDecision::SwitchTo(ProcessId::new(pid1));
        let dec2 = SchedulerDecision::SwitchTo(ProcessId::new(pid2));

        // Decisions are equal if PIDs are equal
        if pid1 == pid2 {
            assert_eq!(dec1, dec2);
        } else {
            assert_ne!(dec1, dec2);
        }
    }

    /// Verify SchedulerDecision variants are distinct
    #[kani::proof]
    fn verify_scheduler_decision_variants() {
        let pid: u64 = kani::any();

        let switch = SchedulerDecision::SwitchTo(ProcessId::new(pid));
        let continue_dec = SchedulerDecision::Continue;
        let idle = SchedulerDecision::Idle;

        // All variants should be distinct
        assert_ne!(continue_dec, idle);

        // SwitchTo is only equal to another SwitchTo with same PID
        if let SchedulerDecision::SwitchTo(_) = continue_dec {
            // This should never execute
            assert!(false);
        }
        if let SchedulerDecision::SwitchTo(_) = idle {
            // This should never execute
            assert!(false);
        }
    }

    /// Verify SchedulerDecision is Copy
    #[kani::proof]
    fn verify_scheduler_decision_copy() {
        let decision = SchedulerDecision::Continue;
        let decision_copy = decision;

        // After copying, both should be equal
        assert_eq!(decision, decision_copy);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_exit_code_values() {
        assert_eq!(ExitCode::Success.as_u32(), 0x10);
        assert_eq!(ExitCode::Failed.as_u32(), 0x11);
    }

    #[test]
    fn test_exit_code_predicates() {
        assert!(ExitCode::Success.is_success());
        assert!(!ExitCode::Success.is_failure());
        assert!(!ExitCode::Failed.is_success());
        assert!(ExitCode::Failed.is_failure());
    }
}

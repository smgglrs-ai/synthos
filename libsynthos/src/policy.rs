//! PolicyServer syscall wrappers
//!
//! Privileged operations for the PolicyServer monomer:
//! register as PolicyServer, read/write process manifests,
//! resume held processes.

use crate::syscall;
use crate::types::{ProcessId, SyscallError};

const SYS_GET_INFO: u64 = 0xF2;
const INFO_SET_MANIFEST: u64 = 0x30;
const INFO_GET_MANIFEST: u64 = 0x31;
const INFO_RESUME_PROCESS: u64 = 0x32;
const INFO_REGISTER_POLICY_SERVER: u64 = 0x33;
const INFO_SET_SECURITY_LABEL: u64 = 0x34;
const INFO_GET_SECURITY_LABEL: u64 = 0x35;
const INFO_GET_POLICY_SERVER_PID: u64 = 0x38;

pub fn register_policy_server() -> Result<(), SyscallError> {
    let ret = unsafe { syscall::invoke(SYS_GET_INFO, INFO_REGISTER_POLICY_SERVER, 0, 0, 0, 0, 0) };
    if ret == 0 {
        Ok(())
    } else {
        Err(SyscallError::from_code(ret))
    }
}

pub fn set_manifest(target_pid: u64, manifest: &[u8; 700]) -> Result<(), SyscallError> {
    let ret = unsafe {
        syscall::invoke(
            SYS_GET_INFO,
            INFO_SET_MANIFEST,
            target_pid,
            manifest.as_ptr() as u64,
            0,
            0,
            0,
        )
    };
    if ret == 0 {
        Ok(())
    } else {
        Err(SyscallError::from_code(ret))
    }
}

pub fn get_manifest(target_pid: u64, buf: &mut [u8; 700]) -> Result<(), SyscallError> {
    let ret = unsafe {
        syscall::invoke(
            SYS_GET_INFO,
            INFO_GET_MANIFEST,
            target_pid,
            buf.as_mut_ptr() as u64,
            0,
            0,
            0,
        )
    };
    if ret == 0 {
        Ok(())
    } else {
        Err(SyscallError::from_code(ret))
    }
}

pub fn resume_process(target_pid: u64) -> Result<(), SyscallError> {
    let ret = unsafe { syscall::invoke(SYS_GET_INFO, INFO_RESUME_PROCESS, target_pid, 0, 0, 0, 0) };
    if ret == 0 {
        Ok(())
    } else {
        Err(SyscallError::from_code(ret))
    }
}

pub fn set_security_label(target_pid: u64, label: u64) -> Result<(), SyscallError> {
    let ret = unsafe {
        syscall::invoke(
            SYS_GET_INFO,
            INFO_SET_SECURITY_LABEL,
            target_pid,
            label,
            0,
            0,
            0,
        )
    };
    if ret == 0 {
        Ok(())
    } else {
        Err(SyscallError::from_code(ret))
    }
}

pub fn get_security_label(target_pid: u64) -> Result<u64, SyscallError> {
    let ret = unsafe {
        syscall::invoke(
            SYS_GET_INFO,
            INFO_GET_SECURITY_LABEL,
            target_pid,
            0,
            0,
            0,
            0,
        )
    };
    match SyscallError::from_raw(ret) {
        Some(e) => Err(e),
        None => Ok(ret),
    }
}

/// Maximum number of live sessions (reduced under Kani).
#[cfg(not(kani))]
pub const MAX_SESSIONS: usize = 16;
#[cfg(kani)]
pub const MAX_SESSIONS: usize = 2;

/// Maximum number of process-to-session associations (reduced under Kani).
#[cfg(not(kani))]
pub const MAX_MEMBERS: usize = 32;
#[cfg(kani)]
pub const MAX_MEMBERS: usize = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionRecord {
    pub id: u64,
    pub creator: u64,
    pub active: bool,
}

impl SessionRecord {
    pub const fn empty() -> Self {
        SessionRecord {
            id: 0,
            creator: 0,
            active: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionMember {
    pub pid: u64,
    pub session_id: u64,
    pub active: bool,
}

impl SessionMember {
    pub const fn empty() -> Self {
        SessionMember {
            pid: 0,
            session_id: 0,
            active: false,
        }
    }
}

/// Fixed-size session and membership table.
///
/// A session is minted by an authenticated login principal and is owned
/// by the PID that created it: only the creator may attach processes or
/// terminate it. A member is authorized only while its session record
/// is still active, so termination revokes access even if a membership
/// entry lingers.
pub struct SessionTable {
    sessions: [SessionRecord; MAX_SESSIONS],
    members: [SessionMember; MAX_MEMBERS],
    next_id: u64,
}

impl SessionTable {
    pub const fn new() -> Self {
        SessionTable {
            sessions: [SessionRecord::empty(); MAX_SESSIONS],
            members: [SessionMember::empty(); MAX_MEMBERS],
            next_id: 1,
        }
    }

    /// Mint a new session owned by `creator`. Returns None when the
    /// table is full.
    pub fn create(&mut self, creator: u64) -> Option<u64> {
        let mut i = 0;
        while i < MAX_SESSIONS {
            if !self.sessions[i].active {
                let id = self.next_id;
                self.next_id = if id == u64::MAX { 1 } else { id + 1 };
                self.sessions[i] = SessionRecord {
                    id,
                    creator,
                    active: true,
                };
                return Some(id);
            }
            i += 1;
        }
        None
    }

    /// True when `creator` owns a live session with this ID.
    pub fn owns(&self, creator: u64, session_id: u64) -> bool {
        let mut i = 0;
        while i < MAX_SESSIONS {
            let record = self.sessions[i];
            if record.active && record.id == session_id && record.creator == creator {
                return true;
            }
            i += 1;
        }
        false
    }

    /// Associate `pid` with a session owned by `creator`. Re-associates
    /// an existing PID to the new session.
    pub fn set_member(&mut self, creator: u64, pid: u64, session_id: u64) -> bool {
        if !self.owns(creator, session_id) {
            return false;
        }

        let mut i = 0;
        while i < MAX_MEMBERS {
            if self.members[i].active && self.members[i].pid == pid {
                self.members[i].session_id = session_id;
                return true;
            }
            i += 1;
        }

        i = 0;
        while i < MAX_MEMBERS {
            if !self.members[i].active {
                self.members[i] = SessionMember {
                    pid,
                    session_id,
                    active: true,
                };
                return true;
            }
            i += 1;
        }
        false
    }

    /// Terminate a session owned by `creator`, revoking every member.
    /// Returns the number of members revoked, or None if the creator
    /// does not own a live session with this ID.
    pub fn terminate(&mut self, creator: u64, session_id: u64) -> Option<u64> {
        if !self.owns(creator, session_id) {
            return None;
        }

        let mut removed = 0u64;
        let mut i = 0;
        while i < MAX_SESSIONS {
            if self.sessions[i].active && self.sessions[i].id == session_id {
                self.sessions[i].active = false;
            }
            i += 1;
        }
        i = 0;
        while i < MAX_MEMBERS {
            if self.members[i].active && self.members[i].session_id == session_id {
                self.members[i].active = false;
                removed += 1;
            }
            i += 1;
        }
        Some(removed)
    }

    /// True when `pid` is a member of a session that is still live.
    pub fn is_member(&self, pid: u64) -> bool {
        let mut i = 0;
        while i < MAX_MEMBERS {
            let member = self.members[i];
            if member.active && member.pid == pid && self.session_active(member.session_id) {
                return true;
            }
            i += 1;
        }
        false
    }

    fn session_active(&self, session_id: u64) -> bool {
        let mut i = 0;
        while i < MAX_SESSIONS {
            let record = self.sessions[i];
            if record.active && record.id == session_id {
                return true;
            }
            i += 1;
        }
        false
    }
}

#[cfg(kani)]
mod session_verification {
    use super::*;

    #[kani::proof]
    #[kani::unwind(8)]
    fn verify_session_ids_are_unique() {
        let mut table = SessionTable::new();
        let first = table.create(1).unwrap();
        let second = table.create(1).unwrap();
        assert!(first != second);
        // Kani runs with MAX_SESSIONS = 2.
        assert!(table.create(1).is_none());
    }

    #[kani::proof]
    #[kani::unwind(8)]
    fn verify_set_member_requires_session_creator() {
        let mut table = SessionTable::new();
        let id = table.create(7).unwrap();
        assert!(!table.set_member(8, 42, id));
        assert!(!table.is_member(42));
        assert!(table.set_member(7, 42, id));
        assert!(table.is_member(42));
    }

    #[kani::proof]
    #[kani::unwind(8)]
    fn verify_terminate_revokes_all_members() {
        let mut table = SessionTable::new();
        let id = table.create(7).unwrap();
        assert!(table.set_member(7, 42, id));
        assert!(table.set_member(7, 43, id));
        assert!(table.terminate(7, id) == Some(2));
        assert!(!table.is_member(42));
        assert!(!table.is_member(43));
        // A revoked session cannot be re-used.
        assert!(!table.set_member(7, 44, id));
    }

    #[kani::proof]
    #[kani::unwind(8)]
    fn verify_only_creator_can_terminate() {
        let mut table = SessionTable::new();
        let id = table.create(7).unwrap();
        assert!(table.set_member(7, 42, id));
        assert!(table.terminate(8, id).is_none());
        assert!(table.is_member(42));
        assert!(table.terminate(7, id) == Some(1));
    }

    #[kani::proof]
    #[kani::unwind(8)]
    fn verify_membership_is_not_shared_by_pid() {
        let mut table = SessionTable::new();
        let id = table.create(7).unwrap();
        assert!(table.set_member(7, 42, id));
        assert!(table.is_member(42));
        assert!(!table.is_member(43));
        assert!(!table.is_member(0));
    }

    #[kani::proof]
    #[kani::unwind(8)]
    fn verify_member_capacity_bounded() {
        let mut table = SessionTable::new();
        let id = table.create(7).unwrap();
        assert!(table.set_member(7, 1, id));
        assert!(table.set_member(7, 2, id));
        // Kani runs with MAX_MEMBERS = 2.
        assert!(!table.set_member(7, 3, id));
        assert!(table.is_member(1));
        assert!(table.is_member(2));
        assert!(!table.is_member(3));
    }

    #[kani::proof]
    #[kani::unwind(8)]
    fn verify_reassociation_moves_membership() {
        let mut table = SessionTable::new();
        let first = table.create(7).unwrap();
        let second = table.create(7).unwrap();
        assert!(table.set_member(7, 42, first));
        assert!(table.set_member(7, 42, second));
        // Terminating the first session must not revoke the moved PID.
        assert!(table.terminate(7, first) == Some(0));
        assert!(table.is_member(42));
        assert!(table.terminate(7, second) == Some(1));
        assert!(!table.is_member(42));
    }

    #[kani::proof]
    #[kani::unwind(8)]
    fn verify_non_member_is_not_authorized() {
        let mut table = SessionTable::new();
        let id = table.create(7).unwrap();
        // A PID that was never attached cannot forward configuration.
        assert!(!table.is_member(42));
        assert!(table.set_member(7, 42, id));
        assert!(table.is_member(42));
        // An unrelated PID is still denied.
        assert!(!table.is_member(43));
    }

    #[kani::proof]
    fn verify_is_policy_sender_requires_registration() {
        let sender = ProcessId::new(kani::any());
        // No registered policy server: every sender is denied.
        assert!(!is_policy_sender(None, sender));
    }

    #[kani::proof]
    fn verify_is_policy_sender_is_exact() {
        let policy_pid: u64 = kani::any();
        let sender: u64 = kani::any();
        let registered = Some(ProcessId::new(policy_pid));
        assert!(is_policy_sender(registered, ProcessId::new(policy_pid)));
        assert!(is_policy_sender(registered, ProcessId::new(sender)) == (sender == policy_pid));
    }
}

/// Return the PID of the kernel-registered PolicyServer, or `None` when
/// no policy server has registered (or it has exited).
///
/// This is the kernel-attested identity used by services that need to
/// recognize the system's policy authority. It is deliberately not a
/// service-registry lookup: service names are first-come and can be
/// squatted, while this value is set only by the privileged
/// `register_policy_server` syscall and cleared on policy-server exit.
pub fn server_pid() -> Option<ProcessId> {
    let ret = unsafe { syscall::invoke(SYS_GET_INFO, INFO_GET_POLICY_SERVER_PID, 0, 0, 0, 0, 0) };
    if ret == 0 || ret >= 0xFFFF_FFFF_FFFF_FFF0 {
        None
    } else {
        Some(ProcessId::new(ret))
    }
}

/// Pure authority predicate for control-plane senders.
///
/// A command is accepted only when the kernel reports a registered
/// policy server *and* the sender is exactly that PID. The pure form
/// is what the Kani harnesses check; [`is_server`] supplies the
/// kernel-attested value at runtime.
pub fn is_policy_sender(registered: Option<ProcessId>, sender: ProcessId) -> bool {
    match registered {
        Some(policy_pid) => policy_pid.as_u64() == sender.as_u64(),
        None => false,
    }
}

/// True when `sender` is the kernel-registered PolicyServer.
pub fn is_server(sender: ProcessId) -> bool {
    is_policy_sender(server_pid(), sender)
}

pub fn set_session(target_pid: u64, session_id: u64) -> Result<(), SyscallError> {
    let ret = unsafe { syscall::invoke(SYS_GET_INFO, 0x61, target_pid, session_id, 0, 0, 0) };
    if ret == 0 {
        Ok(())
    } else {
        Err(SyscallError::from_code(ret))
    }
}

pub fn terminate_session(session_id: u64) -> Result<u64, SyscallError> {
    let ret = unsafe { syscall::invoke(SYS_GET_INFO, 0x62, session_id, 0, 0, 0, 0) };
    match SyscallError::from_raw(ret) {
        Some(e) => Err(e),
        None => Ok(ret),
    }
}

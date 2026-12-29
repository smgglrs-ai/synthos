//! Security audit log
//!
//! Logs security-relevant events to serial output when enabled.
//! Zero overhead when disabled — guarded by atomic bool.
#![allow(dead_code)]

use core::sync::atomic::{AtomicBool, Ordering};

static ENABLED: AtomicBool = AtomicBool::new(false);

pub fn enable() {
    ENABLED.store(true, Ordering::Release);
}

#[inline(always)]
pub fn is_enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

pub fn ifc_denied(sender: u64, target: u64, sender_label: u64, target_label: u64) {
    if !is_enabled() {
        return;
    }
    crate::serial_println!(
        "[AUDIT] IFC_DENIED: PID {} -> PID {} (label {:#x} !<= {:#x})",
        sender,
        target,
        sender_label,
        target_label
    );
}

pub fn cap_grant(granter: u64, target: u64, cap_idx: u64) {
    if !is_enabled() {
        return;
    }
    crate::serial_println!(
        "[AUDIT] CAP_GRANT: PID {} -> PID {} cap_idx={}",
        granter,
        target,
        cap_idx
    );
}

pub fn cap_revoke(revoker: u64, cap_id: u64) {
    if !is_enabled() {
        return;
    }
    crate::serial_println!("[AUDIT] CAP_REVOKE: PID {} cap_id={}", revoker, cap_id);
}

pub fn cap_derive_denied(pid: u64, target: u64) {
    if !is_enabled() {
        return;
    }
    crate::serial_println!(
        "[AUDIT] CAP_DERIVE_DENIED: PID {} target PID {} (manifest)",
        pid,
        target
    );
}

pub fn manifest_denied(pid: u64, syscall: &str) {
    if !is_enabled() {
        return;
    }
    crate::serial_println!("[AUDIT] MANIFEST_DENIED: PID {} syscall={}", pid, syscall);
}

pub fn io_denied(pid: u64, port: u64) {
    if !is_enabled() {
        return;
    }
    crate::serial_println!("[AUDIT] IO_DENIED: PID {} port={:#x}", pid, port);
}

pub fn spawn_held(pid: u64) {
    if !is_enabled() {
        return;
    }
    crate::serial_println!("[AUDIT] SPAWN_HELD: PID {} awaiting PolicyServer", pid);
}

pub fn spawn_resumed(pid: u64) {
    if !is_enabled() {
        return;
    }
    crate::serial_println!("[AUDIT] SPAWN_RESUMED: PID {}", pid);
}

pub fn session_terminated(session_id: u64, by_pid: u64) {
    if !is_enabled() {
        return;
    }
    crate::serial_println!(
        "[AUDIT] SESSION_TERMINATED: session={} by PID {}",
        session_id,
        by_pid
    );
}

/// SYNTHOS-082: RT admission granted (the utilization-budget
/// capability was available)
pub fn rt_admitted(pid: u64, period: u64, wcet: u64) {
    if !is_enabled() {
        return;
    }
    crate::serial_println!(
        "[AUDIT] RT_ADMITTED: PID={} period={} wcet={}",
        pid,
        period,
        wcet
    );
}

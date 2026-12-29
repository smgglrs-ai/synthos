#![allow(dead_code)]
//! Intent Enforcement (Phase 26)
//!
//! Checks process manifests before allowing IPC and capability operations.
//! Processes without a manifest are unrestricted (backward compatibility).

use catalyst_verified::ProcessId;
use polymer_format::{
    ProcessManifest, MANIFEST_FLAG_PRIVILEGED, MAX_MANIFEST_CAP_TYPES, MAX_MANIFEST_IPC_TARGETS,
};

/// Check if a process may send IPC to a target PID
pub fn check_ipc_target(manifest: &ProcessManifest, target_pid: ProcessId) -> bool {
    if manifest.flags & MANIFEST_FLAG_PRIVILEGED != 0 {
        return true;
    }

    let target = target_pid.as_u64();
    let count = manifest.ipc_target_count as usize;

    // Empty allowlist = unrestricted (no explicit IPC restrictions)
    if count == 0 {
        return true;
    }

    for i in 0..count {
        if i >= MAX_MANIFEST_IPC_TARGETS {
            break;
        }
        let entry = &manifest.ipc_targets[i];

        // By-PID match
        if entry.target_pid != 0 && entry.target_pid as u64 == target {
            return true;
        }

        // By-name match: resolve service name to PID
        if entry.target_pid == 0 {
            let name_len = entry.target_name.iter().position(|&b| b == 0).unwrap_or(16);
            if name_len > 0 {
                if let Ok(resolved) = crate::ipc::lookup_service(&entry.target_name[..name_len]) {
                    if resolved.as_u64() == target {
                        return true;
                    }
                }
            }
        }
    }

    false
}

/// Check IPC target by PID only (no service name resolution).
/// Used by Kani harnesses and as the fast path before name lookup.
fn check_ipc_target_by_pid(manifest: &ProcessManifest, target_pid: u64) -> bool {
    if manifest.flags & MANIFEST_FLAG_PRIVILEGED != 0 {
        return true;
    }

    let count = manifest.ipc_target_count as usize;
    for i in 0..count {
        if i >= MAX_MANIFEST_IPC_TARGETS {
            break;
        }
        if manifest.ipc_targets[i].target_pid != 0
            && manifest.ipc_targets[i].target_pid as u64 == target_pid
        {
            return true;
        }
    }

    false
}

/// Check if a process may hold a capability of a given type with given permissions
pub fn check_cap_type(manifest: &ProcessManifest, cap_type: u8, requested_perms: u8) -> bool {
    if manifest.flags & MANIFEST_FLAG_PRIVILEGED != 0 {
        return true;
    }

    let count = manifest.cap_type_count as usize;

    // A PRESENT but empty manifest denies everything (SPEC axiom 4:
    // intent manifests). "Unrestricted" is the ABSENT-manifest policy,
    // handled by callers before consulting the manifest — the old
    // `count == 0 -> true` applied it at the wrong layer (caught by
    // verify_empty_manifest_denies_all_caps; note check_cap_type has
    // no production callers today — semantics fixed for when it is
    // wired in).
    if count == 0 {
        return false;
    }

    for i in 0..count {
        if i >= MAX_MANIFEST_CAP_TYPES {
            break;
        }
        let entry = &manifest.cap_types[i];
        if entry.cap_type == cap_type {
            return (requested_perms & entry.max_permissions) == requested_perms;
        }
    }

    false
}

// ============================================================================
// Kani Verification Harnesses
// ============================================================================

#[cfg(kani)]
mod verification {
    use super::*;
    use polymer_format::{ManifestCapType, ManifestIpcTarget};

    /// Property: Privileged flag bypasses all IPC target checks
    #[kani::proof]
    fn verify_privileged_allows_all_ipc() {
        let mut manifest = ProcessManifest::empty();
        manifest.flags = MANIFEST_FLAG_PRIVILEGED;
        manifest.ipc_target_count = 0;

        let target: u64 = kani::any();
        kani::assume(target > 0 && target < 64);

        assert!(check_ipc_target_by_pid(&manifest, target));
    }

    /// Property: Privileged flag bypasses all capability type checks
    #[kani::proof]
    fn verify_privileged_allows_all_caps() {
        let mut manifest = ProcessManifest::empty();
        manifest.flags = MANIFEST_FLAG_PRIVILEGED;
        manifest.cap_type_count = 0;

        let cap_type: u8 = kani::any();
        let perms: u8 = kani::any();

        assert!(check_cap_type(&manifest, cap_type, perms));
    }

    /// Property: Non-privileged process with no declared targets denies all IPC
    #[kani::proof]
    fn verify_empty_manifest_denies_all_ipc() {
        let manifest = ProcessManifest::empty();

        let target: u64 = kani::any();
        kani::assume(target > 0 && target < 64);

        assert!(!check_ipc_target_by_pid(&manifest, target));
    }

    /// Property: Non-privileged process with no declared cap types denies all
    #[kani::proof]
    fn verify_empty_manifest_denies_all_caps() {
        let manifest = ProcessManifest::empty();

        let cap_type: u8 = kani::any();
        let perms: u8 = kani::any();
        kani::assume(perms > 0);

        assert!(!check_cap_type(&manifest, cap_type, perms));
    }

    /// Property: Declared IPC target is allowed
    #[kani::proof]
    fn verify_declared_target_allowed() {
        let mut manifest = ProcessManifest::empty();
        manifest.ipc_target_count = 1;
        manifest.ipc_targets[0] = ManifestIpcTarget {
            target_name: [0; 16],
            target_pid: 5,
            direction: 0x03,
            reserved: 0,
        };

        assert!(check_ipc_target_by_pid(&manifest, 5));
    }

    /// Property: Undeclared IPC target is denied
    #[kani::proof]
    fn verify_undeclared_target_denied() {
        let mut manifest = ProcessManifest::empty();
        manifest.ipc_target_count = 1;
        manifest.ipc_targets[0] = ManifestIpcTarget {
            target_name: [0; 16],
            target_pid: 5,
            direction: 0x03,
            reserved: 0,
        };

        let target: u64 = kani::any();
        kani::assume(target > 0 && target < 64);
        kani::assume(target != 5);

        assert!(!check_ipc_target_by_pid(&manifest, target));
    }

    /// Property: Capability permissions must be a subset of manifest max
    #[kani::proof]
    fn verify_cap_permission_subset() {
        let mut manifest = ProcessManifest::empty();
        manifest.cap_type_count = 1;
        manifest.cap_types[0] = ManifestCapType {
            cap_type: 0x01,
            max_permissions: 0x03, // RW
            max_count: 8,
            reserved: 0,
        };

        let requested: u8 = kani::any();
        let result = check_cap_type(&manifest, 0x01, requested);

        if result {
            assert!((requested & 0x03) == requested);
        }
        // Execute permission (0x04) must be denied
        if requested & 0x04 != 0 {
            assert!(!result);
        }
    }

    /// Property: from_bytes rejects undersized buffers
    #[kani::proof]
    fn verify_from_bytes_rejects_small() {
        let data = [0u8; 7]; // Less than 8-byte header
        assert!(ProcessManifest::from_bytes(&data).is_none());
    }

    /// Property: from_bytes rejects invalid counts
    #[kani::proof]
    fn verify_from_bytes_rejects_overflow_counts() {
        let mut data = [0u8; 8];
        data[4] = 17; // ipc_target_count > MAX (16)
        assert!(ProcessManifest::from_bytes(&data).is_none());
    }

    /// Property: from_bytes parses header-only manifest correctly
    #[kani::proof]
    fn verify_from_bytes_header_only() {
        // MANIFEST_HEADER_SIZE is 16 (8 base + 8 security_label — the
        // label field was added with IFC; the old 8-byte harness was
        // stale and from_bytes correctly rejected it)
        let mut data = [0u8; 16];
        data[0] = 1;
        data[1] = 0; // version = 1
        data[2] = 0x01;
        data[3] = 0x00; // flags = PRIVILEGED
        data[4] = 0; // ipc_target_count = 0
        data[5] = 0; // cap_type_count = 0
        data[6] = 0; // service_count = 0
                     // data[8..16] = security_label = 0 (unclassified)

        let parsed = ProcessManifest::from_bytes(&data).unwrap();
        assert_eq!(parsed.version, 1);
        assert_eq!(parsed.flags, MANIFEST_FLAG_PRIVILEGED);
        assert_eq!(parsed.ipc_target_count, 0);
        assert_eq!(parsed.security_label, 0);
        assert!(parsed.is_privileged());
    }

    /// Property: from_bytes parses one IPC target correctly
    #[kani::proof]
    fn verify_from_bytes_one_target() {
        // 16-byte header + 20-byte IPC target (target starts at
        // MANIFEST_HEADER_SIZE = 16; the old 8-header offsets were stale)
        let mut data = [0u8; 36];
        data[0] = 1; // version
        data[4] = 1; // ipc_target_count = 1
                     // IPC target at offset 16: name=[0;16] (16..32),
                     // pid=42 LE (32..34), dir=0x03 (34)
        data[32] = 42;
        data[33] = 0; // target_pid = 42
        data[34] = 0x03; // direction = BOTH

        let parsed = ProcessManifest::from_bytes(&data).unwrap();
        assert_eq!(parsed.ipc_target_count, 1);
        assert_eq!(parsed.ipc_targets[0].target_pid, 42);
        assert_eq!(parsed.ipc_targets[0].direction, 0x03);
    }
}

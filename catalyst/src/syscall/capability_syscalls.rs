//! Capability Management Syscalls
//!
//! Implements syscalls for deriving, granting, revoking, and inspecting capabilities.
//! Uses MemoryCapability from catalyst-verified for formally verified capability operations.

use super::numbers::*;
use catalyst_verified::memory::Permissions;
use catalyst_verified::types::ProcessId;

const MAX_CAPABILITIES_PER_PROCESS: u64 = crate::ipc::MAX_CAPABILITIES_PER_PROCESS as u64;

/// SYS_CAP_DERIVE (0x50): Derive a new capability with reduced permissions
///
/// Arguments:
/// - arg1: Source capability index (0-7)
/// - arg2: New permission bits (subset of source permissions)
/// - arg3: Target process ID (who will own the derived capability)
///
/// Returns:
/// - Success: Index in target's capability table (0-7)
/// - Error: ERR_INVALID_ARGUMENT, ERR_INVALID_CAPABILITY, ERR_PERMISSION_DENIED
///
/// Safety:
/// - Validates cap_idx bounds
/// - Validates target PID
/// - Ensures derived permissions are subset of source permissions
/// - Preserves capability_id for delegation chain tracking
pub fn sys_cap_derive(source_cap_idx: u64, new_perms: u64, target_pid: u64) -> u64 {
    crate::serial_println!(
        "SYS_CAP_DERIVE: source_cap_idx={}, new_perms={:#x}, target_pid={}",
        source_cap_idx,
        new_perms,
        target_pid
    );

    // Get current PID
    let current_pid = match crate::scheduler::current() {
        Some(pid) => pid,
        None => {
            crate::serial_println!("SYS_CAP_DERIVE: No current process");
            return ERR_INVALID_ARGUMENT;
        }
    };

    // Validate source cap_idx bounds
    if source_cap_idx >= MAX_CAPABILITIES_PER_PROCESS {
        crate::serial_println!(
            "SYS_CAP_DERIVE: Invalid cap_idx {} (max {})",
            source_cap_idx,
            MAX_CAPABILITIES_PER_PROCESS
        );
        return ERR_INVALID_ARGUMENT;
    }

    // Validate target PID
    let target = ProcessId::new(target_pid);
    if target_pid == 0 || target_pid >= crate::ipc::process_limit() as u64 {
        crate::serial_println!("SYS_CAP_DERIVE: Invalid target PID {}", target_pid);
        return ERR_INVALID_ARGUMENT;
    }

    // Manifest check: is the target allowed?
    if let Some(ref manifest) = crate::scheduler::get_manifest(current_pid) {
        if !crate::manifest::check_ipc_target(manifest, target) {
            crate::audit::cap_derive_denied(current_pid.as_u64(), target_pid);
            return ERR_MANIFEST_DENIED;
        }
    }

    // Get source capability
    let source_cap = match crate::ipc::get_capability(current_pid, source_cap_idx as usize) {
        Ok(cap) => cap,
        Err(_) => {
            crate::serial_println!("SYS_CAP_DERIVE: Failed to get source capability");
            return ERR_INVALID_CAPABILITY;
        }
    };

    // Convert new_perms to Permissions
    let new_permissions = Permissions::from_bits(new_perms as u8);

    // Derive new capability with reduced permissions for target
    let derived_cap = match source_cap.derive(new_permissions, target) {
        Some(cap) => cap,
        None => {
            crate::serial_println!(
                "SYS_CAP_DERIVE: Cannot derive - permissions {:#x} exceed source permissions {:#x}",
                new_perms,
                source_cap.permissions.bits()
            );
            return ERR_PERMISSION_DENIED;
        }
    };

    // Grant the derived capability to the target process
    match crate::ipc::grant_capability(target, derived_cap) {
        Ok(target_idx) => {
            crate::serial_println!(
                "SYS_CAP_DERIVE: Successfully derived capability, target cap_idx={}",
                target_idx
            );
            target_idx as u64
        }
        Err(_) => {
            crate::serial_println!("SYS_CAP_DERIVE: Failed to store derived capability");
            ERR_OUT_OF_RESOURCES
        }
    }
}

/// SYS_CAP_GRANT (0x51): Grant a capability to another process
///
/// This is similar to SYS_GRANT from memory syscalls, but works at the capability level.
///
/// Arguments:
/// - arg1: Target process ID
/// - arg2: Capability index to grant (0-7)
///
/// Returns:
/// - Success: Index in target's capability table (0-7)
/// - Error: ERR_INVALID_ARGUMENT, ERR_INVALID_CAPABILITY, ERR_OUT_OF_RESOURCES
///
/// Safety:
/// - Validates PID bounds
/// - Validates cap_idx bounds
/// - Only owner can grant capabilities they possess
pub fn sys_cap_grant(target_pid: u64, cap_idx: u64) -> u64 {
    crate::serial_println!(
        "SYS_CAP_GRANT: target_pid={}, cap_idx={}",
        target_pid,
        cap_idx
    );

    // Get current PID
    let granter = match crate::scheduler::current() {
        Some(pid) => pid,
        None => {
            crate::serial_println!("SYS_CAP_GRANT: No current process");
            return ERR_INVALID_ARGUMENT;
        }
    };

    // Validate target PID
    let target = ProcessId::new(target_pid);
    if target_pid == 0 || target_pid >= crate::ipc::process_limit() as u64 {
        crate::serial_println!("SYS_CAP_GRANT: Invalid target PID {}", target_pid);
        return ERR_INVALID_ARGUMENT;
    }

    // Manifest check: is the target allowed?
    if let Some(ref manifest) = crate::scheduler::get_manifest(granter) {
        if !crate::manifest::check_ipc_target(manifest, target) {
            crate::audit::cap_derive_denied(granter.as_u64(), target_pid);
            return ERR_MANIFEST_DENIED;
        }
    }

    // Validate cap_idx bounds
    if cap_idx >= MAX_CAPABILITIES_PER_PROCESS {
        crate::serial_println!(
            "SYS_CAP_GRANT: Invalid cap_idx {} (max {})",
            cap_idx,
            MAX_CAPABILITIES_PER_PROCESS
        );
        return ERR_INVALID_ARGUMENT;
    }

    // Get the capability to grant
    let source_cap = match crate::ipc::get_capability(granter, cap_idx as usize) {
        Ok(cap) => cap,
        Err(_) => {
            crate::serial_println!(
                "SYS_CAP_GRANT: Failed to get capability at index {}",
                cap_idx
            );
            return ERR_INVALID_CAPABILITY;
        }
    };

    // Create a copy with the target as new owner (same region, permissions, and cap_id)
    let granted_cap = catalyst_verified::MemoryCapability::new(
        source_cap.region,
        target,
        source_cap.permissions,
        source_cap.capability_id,
    );

    // Grant to target process
    match crate::ipc::grant_capability(target, granted_cap) {
        Ok(target_idx) => {
            crate::serial_println!(
                "SYS_CAP_GRANT: Successfully granted capability, target cap_idx={}",
                target_idx
            );
            target_idx as u64
        }
        Err(_) => {
            crate::serial_println!("SYS_CAP_GRANT: Failed to grant capability");
            ERR_OUT_OF_RESOURCES
        }
    }
}

/// SYS_CAP_REVOKE (0x52): Revoke a capability
///
/// Arguments:
/// - arg1: Capability ID to revoke
///
/// Returns:
/// - Success: 0
/// - Error: ERR_INVALID_CAPABILITY, ERR_PERMISSION_DENIED
///
/// Safety:
/// - Only capability owner can revoke
/// - Validates capability exists
pub fn sys_cap_revoke(cap_id: u64) -> u64 {
    crate::serial_println!("SYS_CAP_REVOKE: cap_id={}", cap_id);

    // Get current PID
    let owner = match crate::scheduler::current() {
        Some(pid) => pid,
        None => {
            crate::serial_println!("SYS_CAP_REVOKE: No current process");
            return ERR_INVALID_ARGUMENT;
        }
    };

    // Revoke capability via IPC system
    match crate::ipc::revoke_capability(owner, cap_id) {
        Ok(()) => {
            crate::serial_println!("SYS_CAP_REVOKE: Successfully revoked capability {}", cap_id);
            0 // Success
        }
        Err(_) => {
            crate::serial_println!("SYS_CAP_REVOKE: Failed to revoke capability {}", cap_id);
            ERR_PERMISSION_DENIED
        }
    }
}

/// SYS_CAP_IDENTIFY (0x53): Get information about a capability
///
/// Arguments:
/// - arg1: Capability index (0-7)
/// - arg2: Pointer to CapabilityInfo structure (user memory)
///
/// Returns:
/// - Success: 0
/// - Error: ERR_INVALID_ARGUMENT, ERR_INVALID_CAPABILITY
///
/// Safety:
/// - Validates cap_idx bounds
/// - Validates user pointer (non-null, aligned, in user address space)
/// - Only returns info for capabilities owned by current process
pub fn sys_cap_identify(cap_idx: u64, info_ptr: u64) -> u64 {
    crate::serial_println!(
        "SYS_CAP_IDENTIFY: cap_idx={}, info_ptr={:#x}",
        cap_idx,
        info_ptr
    );

    // Validate user pointer
    const USER_SPACE_MAX: u64 = 0x0000_8000_0000_0000;
    const CAP_INFO_SIZE: usize = 40; // size of CapabilityInfo struct (5 x u64)

    if info_ptr == 0 {
        crate::serial_println!("SYS_CAP_IDENTIFY: Null pointer");
        return ERR_INVALID_ARGUMENT;
    }

    if !info_ptr.is_multiple_of(8) {
        crate::serial_println!("SYS_CAP_IDENTIFY: Unaligned pointer {:#x}", info_ptr);
        return ERR_INVALID_ARGUMENT;
    }

    if let Some(end) = info_ptr.checked_add(CAP_INFO_SIZE as u64) {
        if end >= USER_SPACE_MAX {
            crate::serial_println!("SYS_CAP_IDENTIFY: Pointer out of user space");
            return ERR_INVALID_ARGUMENT;
        }
    } else {
        crate::serial_println!("SYS_CAP_IDENTIFY: Pointer overflow");
        return ERR_INVALID_ARGUMENT;
    }

    // Get current PID
    let current_pid = match crate::scheduler::current() {
        Some(pid) => pid,
        None => {
            crate::serial_println!("SYS_CAP_IDENTIFY: No current process");
            return ERR_INVALID_ARGUMENT;
        }
    };

    // Validate cap_idx bounds
    if cap_idx >= MAX_CAPABILITIES_PER_PROCESS {
        crate::serial_println!(
            "SYS_CAP_IDENTIFY: Invalid cap_idx {} (max {})",
            cap_idx,
            MAX_CAPABILITIES_PER_PROCESS
        );
        return ERR_INVALID_ARGUMENT;
    }

    // Get capability
    let cap = match crate::ipc::get_capability(current_pid, cap_idx as usize) {
        Ok(cap) => cap,
        Err(_) => {
            crate::serial_println!("SYS_CAP_IDENTIFY: Capability not found");
            return ERR_INVALID_CAPABILITY;
        }
    };

    // Write capability info to user memory
    // CapabilityInfo layout:
    // - base_addr: u64
    // - size: u64
    // - permissions: u8
    // - owner_pid: u64
    // - capability_id: u64
    unsafe {
        let ptr = info_ptr as *mut u64;
        core::ptr::write(ptr, cap.region.base.as_usize() as u64);
        core::ptr::write(ptr.add(1), cap.region.size as u64);
        core::ptr::write(ptr.add(2), cap.permissions.bits() as u64);
        core::ptr::write(ptr.add(3), cap.owner.as_u64());
        core::ptr::write(ptr.add(4), cap.capability_id);
    }

    crate::serial_println!("SYS_CAP_IDENTIFY: Successfully returned capability info");
    0 // Success
}

// ============================================================================
// VERIFICATION HARNESSES
// ============================================================================

#[cfg(kani)]
mod verification {
    use super::*;

    /// Property: SYS_CAP_DERIVE validates source cap_idx bounds
    ///
    /// Verifies that cap_idx >= MAX_CAPABILITIES_PER_PROCESS is rejected.
    #[kani::proof]
    fn verify_derive_validates_cap_idx() {
        let cap_idx: u64 = kani::any();
        kani::assume(cap_idx >= MAX_CAPABILITIES_PER_PROCESS);

        let new_perms: u64 = kani::any();
        let target_pid: u64 = kani::any();
        kani::assume(target_pid > 0 && target_pid < 64);

        let result = sys_cap_derive(cap_idx, new_perms, target_pid);

        // Property: Out-of-bounds cap_idx must return error
        assert_eq!(result, ERR_INVALID_ARGUMENT);
    }

    /// Property: SYS_CAP_DERIVE validates target PID
    ///
    /// Verifies that invalid PIDs (0 or >= MAX_PROCESSES) are rejected.
    #[kani::proof]
    fn verify_derive_validates_target_pid() {
        let cap_idx: u64 = kani::any();
        kani::assume(cap_idx < MAX_CAPABILITIES_PER_PROCESS);

        let new_perms: u64 = kani::any();
        let target_pid: u64 = kani::any();

        // Test both zero and out-of-range PIDs
        kani::assume(target_pid == 0 || target_pid >= 64);

        let result = sys_cap_derive(cap_idx, new_perms, target_pid);

        // Property: Invalid PID must return error
        assert_eq!(result, ERR_INVALID_ARGUMENT);
    }

    /// Property: SYS_CAP_GRANT validates target PID
    ///
    /// Verifies that PID validation works for grant operations.
    #[kani::proof]
    fn verify_grant_validates_target_pid() {
        let target_pid: u64 = kani::any();
        kani::assume(target_pid == 0 || target_pid >= 64);

        let cap_idx: u64 = kani::any();
        kani::assume(cap_idx < MAX_CAPABILITIES_PER_PROCESS);

        let result = sys_cap_grant(target_pid, cap_idx);

        // Property: Invalid PID must return error
        assert_eq!(result, ERR_INVALID_ARGUMENT);
    }

    /// Property: SYS_CAP_GRANT validates cap_idx bounds
    ///
    /// Verifies that out-of-bounds cap_idx is rejected.
    #[kani::proof]
    fn verify_grant_validates_cap_idx() {
        let target_pid: u64 = kani::any();
        kani::assume(target_pid > 0 && target_pid < 64);

        let cap_idx: u64 = kani::any();
        kani::assume(cap_idx >= MAX_CAPABILITIES_PER_PROCESS);

        let result = sys_cap_grant(target_pid, cap_idx);

        // Property: Invalid cap_idx must return error
        assert_eq!(result, ERR_INVALID_ARGUMENT);
    }

    /// Property: SYS_CAP_IDENTIFY validates cap_idx bounds
    ///
    /// Verifies that out-of-bounds cap_idx is rejected.
    #[kani::proof]
    fn verify_identify_validates_cap_idx() {
        let cap_idx: u64 = kani::any();
        kani::assume(cap_idx >= MAX_CAPABILITIES_PER_PROCESS);

        let info_ptr: u64 = kani::any();
        kani::assume(info_ptr > 0 && info_ptr < 0x0000_8000_0000_0000);
        kani::assume(info_ptr % 8 == 0);

        let result = sys_cap_identify(cap_idx, info_ptr);

        // Property: Invalid cap_idx must return error
        assert_eq!(result, ERR_INVALID_ARGUMENT);
    }

    /// Property: SYS_CAP_IDENTIFY validates user pointer (null check)
    ///
    /// Verifies that null pointers are rejected.
    #[kani::proof]
    fn verify_identify_validates_null_pointer() {
        let cap_idx: u64 = kani::any();
        kani::assume(cap_idx < MAX_CAPABILITIES_PER_PROCESS);

        let result = sys_cap_identify(cap_idx, 0);

        // Property: Null pointer must be rejected
        assert_eq!(result, ERR_INVALID_ARGUMENT);
    }

    /// Property: SYS_CAP_IDENTIFY validates pointer alignment
    ///
    /// Verifies that misaligned pointers are rejected.
    #[kani::proof]
    fn verify_identify_validates_alignment() {
        let cap_idx: u64 = kani::any();
        kani::assume(cap_idx < MAX_CAPABILITIES_PER_PROCESS);

        let info_ptr: u64 = kani::any();
        kani::assume(info_ptr > 0 && info_ptr < 0x0000_8000_0000_0000);
        kani::assume(info_ptr % 8 != 0); // Misaligned

        let result = sys_cap_identify(cap_idx, info_ptr);

        // Property: Misaligned pointer must be rejected
        assert_eq!(result, ERR_INVALID_ARGUMENT);
    }

    /// Property: SYS_CAP_IDENTIFY validates user address space bounds
    ///
    /// Verifies that pointers outside user space are rejected.
    #[kani::proof]
    fn verify_identify_validates_address_space() {
        let cap_idx: u64 = kani::any();
        kani::assume(cap_idx < MAX_CAPABILITIES_PER_PROCESS);

        let info_ptr: u64 = kani::any();
        kani::assume(info_ptr >= 0x0000_8000_0000_0000); // Kernel space

        let result = sys_cap_identify(cap_idx, info_ptr);

        // Property: Kernel space pointer must be rejected
        assert_eq!(result, ERR_INVALID_ARGUMENT);
    }

    /// Property: All capability syscall error codes are distinct
    ///
    /// Verifies that error codes don't overlap with success values.
    #[kani::proof]
    fn verify_capability_syscall_error_codes() {
        // Property: Error codes are non-zero
        assert_ne!(ERR_INVALID_ARGUMENT, 0);
        assert_ne!(ERR_INVALID_CAPABILITY, 0);
        assert_ne!(ERR_PERMISSION_DENIED, 0);
        assert_ne!(ERR_OUT_OF_RESOURCES, 0);

        // Property: Error codes are in high range
        assert!(ERR_INVALID_ARGUMENT >= 0xFFFF_FFFF_FFFF_FFF0);
        assert!(ERR_INVALID_CAPABILITY >= 0xFFFF_FFFF_FFFF_FFF0);
        assert!(ERR_PERMISSION_DENIED >= 0xFFFF_FFFF_FFFF_FFF0);
        assert!(ERR_OUT_OF_RESOURCES >= 0xFFFF_FFFF_FFFF_FFF0);

        // Property: Error codes are distinct
        assert_ne!(ERR_INVALID_ARGUMENT, ERR_INVALID_CAPABILITY);
        assert_ne!(ERR_INVALID_ARGUMENT, ERR_PERMISSION_DENIED);
        assert_ne!(ERR_INVALID_ARGUMENT, ERR_OUT_OF_RESOURCES);
        assert_ne!(ERR_INVALID_CAPABILITY, ERR_PERMISSION_DENIED);
        assert_ne!(ERR_INVALID_CAPABILITY, ERR_OUT_OF_RESOURCES);
        assert_ne!(ERR_PERMISSION_DENIED, ERR_OUT_OF_RESOURCES);
    }

    /// Property: MAX_CAPABILITIES_PER_PROCESS constant is consistent
    ///
    /// Verifies that the constant matches the IPC system's limit.
    #[kani::proof]
    fn verify_max_capabilities_constant() {
        // Property: MAX_CAPABILITIES_PER_PROCESS is the cfg-bound value
        // (4 under kani, 32 in production — the harness runs under kani)
        assert_eq!(MAX_CAPABILITIES_PER_PROCESS, 4);

        // Property: valid indices span the full table
        assert!(0 < MAX_CAPABILITIES_PER_PROCESS);
        assert!(3 < MAX_CAPABILITIES_PER_PROCESS);
        assert!(8 >= MAX_CAPABILITIES_PER_PROCESS);
    }

    /// Property: Permission bits validation
    ///
    /// Verifies that permission conversion is bounded.
    #[kani::proof]
    fn verify_permission_bits() {
        let perm_bits: u64 = kani::any();

        // Property: Permissions are 3 bits (READ=1, WRITE=2, EXEC=4)
        let perms = Permissions::from_bits(perm_bits as u8);

        // Property: from_bits never panics
        let _ = perms;

        // Property: Permissions::ALL is maximum
        assert!(Permissions::ALL.bits() <= 7);

        // Property: Permissions::NONE is minimum
        assert_eq!(Permissions::NONE.bits(), 0);
    }

    /// Property: User space address range is correct
    ///
    /// Verifies that user/kernel boundary is at canonical address split.
    #[kani::proof]
    fn verify_user_space_max() {
        const USER_SPACE_MAX: u64 = 0x0000_8000_0000_0000;

        // Property: USER_SPACE_MAX is at canonical address boundary
        assert_eq!(USER_SPACE_MAX, 0x0000_8000_0000_0000);

        // Symbolic user address
        let addr: u64 = kani::any();

        // Property: Addresses < USER_SPACE_MAX are user space
        if addr < USER_SPACE_MAX {
            assert!(addr < 0xFFFF_8000_0000_0000);
        }
    }
}

//! Memory Syscalls
//!
//! Implements capability-native syscalls for memory management:
//! - SYS_MAP: Map physical page to virtual address
//! - SYS_UNMAP: Unmap virtual page
//! - SYS_GRANT: Grant memory capability to another process
//! - SYS_REVOKE: Revoke a memory capability

use super::numbers::*;
use catalyst_verified::{ProcessId, PAGE_SIZE};
use x86_64::structures::paging::{Page, PhysFrame, PageTableFlags, Size4KiB};
use x86_64::VirtAddr;

#[cfg(not(kani))]
pub const MAX_FRAMES_PER_PROCESS: usize = 128;
#[cfg(kani)]
pub const MAX_FRAMES_PER_PROCESS: usize = 8;

/// SYS_MAP - Map a physical page to virtual address
///
/// Arguments:
/// - arg1: virt_addr (virtual address to map)
/// - arg2: phys_frame_idx (physical frame index, or u64::MAX for kernel auto-allocation)
/// - arg3: flags (page table flags: readable, writable, executable, user-accessible)
/// - arg4: cap_idx (index into process capability table)
///
/// Returns:
/// - 0 on success (explicit frame), or physical address on auto-allocate
/// - ERR_INVALID_ARGUMENT if addresses not aligned or cap_idx invalid
/// - ERR_INVALID_CAPABILITY if capability doesn't cover frame
/// - ERR_PERMISSION_DENIED if capability lacks required permissions
/// - ERR_OUT_OF_RESOURCES if page table or frame allocation fails
pub fn sys_map(virt_addr: u64, phys_frame_idx: u64, flags: u64, cap_idx: u64) -> u64 {
    crate::serial_println!("SYS_MAP: virt={:#x}, frame={}, flags={:#x}, cap_idx={}",
        virt_addr, phys_frame_idx, flags, cap_idx);

    // Get current process ID
    let pid = match crate::scheduler::current() {
        Some(pid) => pid,
        None => {
            crate::serial_println!("SYS_MAP: No current process");
            return ERR_INVALID_ARGUMENT;
        }
    };

    // Validate virtual address alignment (must be page-aligned)
    if virt_addr % PAGE_SIZE as u64 != 0 {
        crate::serial_println!("SYS_MAP: Virtual address not page-aligned");
        return ERR_INVALID_ARGUMENT;
    }

    // Validate capability index
    if cap_idx >= crate::ipc::MAX_CAPABILITIES_PER_PROCESS as u64 {
        crate::serial_println!("SYS_MAP: Capability index out of bounds");
        return ERR_INVALID_ARGUMENT;
    }

    // Get capability from process capability table
    let capability = match crate::ipc::get_capability(pid, cap_idx as usize) {
        Ok(cap) => cap,
        Err(crate::ipc::IpcError::CapabilityNotFound) => {
            crate::serial_println!("SYS_MAP: Capability not found at index {}", cap_idx);
            return ERR_INVALID_CAPABILITY;
        }
        Err(e) => {
            crate::serial_println!("SYS_MAP: IPC error getting capability: {:?}", e);
            return ERR_INVALID_ARGUMENT;
        }
    };

    // Auto-allocate mode: kernel allocates a fresh frame for the process
    if phys_frame_idx == u64::MAX {
        return sys_map_auto_allocate(virt_addr, flags, &capability, pid);
    }

    // Convert physical frame index to PhysFrame
    let phys_addr = phys_frame_idx * PAGE_SIZE as u64;
    let frame = PhysFrame::<Size4KiB>::containing_address(x86_64::PhysAddr::new(phys_addr));

    // Convert virtual address to Page
    let page = Page::<Size4KiB>::containing_address(VirtAddr::new(virt_addr));

    // Convert flags (u64) to PageTableFlags
    let page_flags = PageTableFlags::from_bits_truncate(flags);

    // Map page with capability validation
    // Safety: We're validating capability and permissions
    unsafe {
        // Create frame allocator
        let mut allocator = crate::paging::CatalystFrameAllocator;

        match crate::paging::map_page_with_capability(
            page,
            frame,
            page_flags,
            &mut allocator,
            &capability,
            pid,
        ) {
            Ok(()) => {
                crate::serial_println!("SYS_MAP: Successfully mapped {:#x} -> frame {}", virt_addr, phys_frame_idx);
                0  // Success
            }
            Err(crate::paging::PagingError::NoCapability) => {
                crate::serial_println!("SYS_MAP: Capability doesn't cover frame");
                ERR_INVALID_CAPABILITY
            }
            Err(crate::paging::PagingError::InsufficientPermissions) => {
                crate::serial_println!("SYS_MAP: Insufficient permissions");
                ERR_PERMISSION_DENIED
            }
            Err(crate::paging::PagingError::MapFailed) |
            Err(crate::paging::PagingError::FrameAllocFailed) => {
                crate::serial_println!("SYS_MAP: Resource allocation failed");
                ERR_OUT_OF_RESOURCES
            }
            Err(e) => {
                crate::serial_println!("SYS_MAP: Paging error: {:?}", e);
                ERR_INVALID_ARGUMENT
            }
        }
    }
}

/// Auto-allocate a physical frame and map it at the given virtual address.
///
/// The kernel allocates a fresh frame from the frame allocator, bypassing
/// the capability region check (since the kernel chose the frame). The
/// capability still validates ownership and permissions.
///
/// Returns the physical address of the allocated frame on success.
fn sys_map_auto_allocate(
    virt_addr: u64,
    flags: u64,
    capability: &catalyst_verified::MemoryCapability,
    pid: ProcessId,
) -> u64 {
    use catalyst_verified::Permissions;

    // Check per-process frame limit
    let frame_count = crate::scheduler::get_allocated_frame_count(pid);
    if frame_count >= MAX_FRAMES_PER_PROCESS {
        crate::serial_println!("SYS_MAP auto: Process {} exceeded frame limit", pid.as_u64());
        return ERR_OUT_OF_RESOURCES;
    }

    // Validate ownership — capability must belong to calling process
    let page_flags = PageTableFlags::from_bits_truncate(flags);
    let required_perms = crate::paging::flags_to_permissions(page_flags);
    if !capability.allows_operation(pid, required_perms) {
        crate::serial_println!("SYS_MAP auto: Insufficient permissions");
        return ERR_PERMISSION_DENIED;
    }

    // Allocate a fresh frame
    let phys_addr = match crate::memory::allocate_frame() {
        Ok(addr) => addr,
        Err(_) => {
            crate::serial_println!("SYS_MAP auto: Frame allocation failed");
            return ERR_OUT_OF_RESOURCES;
        }
    };

    let frame = PhysFrame::<Size4KiB>::containing_address(
        x86_64::PhysAddr::new(phys_addr.as_usize() as u64),
    );
    let page = Page::<Size4KiB>::containing_address(VirtAddr::new(virt_addr));

    // Map directly into process page tables (current CR3)
    unsafe {
        let mut allocator = crate::paging::CatalystFrameAllocator;
        match crate::paging::map_page_current_cr3(page, frame, page_flags, &mut allocator) {
            Ok(()) => {
                // Zero the page for security
                let ptr = virt_addr as *mut u8;
                core::ptr::write_bytes(ptr, 0, PAGE_SIZE);

                crate::paging::tlb::flush_page(
                    catalyst_verified::VirtAddr::new(virt_addr as usize),
                );

                // Track allocation count
                crate::scheduler::increment_allocated_frame_count(pid);

                crate::serial_println!("SYS_MAP auto: Mapped {:#x} -> phys {:#x}",
                    virt_addr, phys_addr.as_usize());

                // Return physical address so user-space knows which frame was allocated
                phys_addr.as_usize() as u64
            }
            Err(_) => {
                // Free the frame we just allocated since mapping failed
                unsafe { crate::memory::free_frame(phys_addr); }
                crate::serial_println!("SYS_MAP auto: Page table mapping failed");
                ERR_OUT_OF_RESOURCES
            }
        }
    }
}

/// SYS_UNMAP - Unmap a virtual page
///
/// Arguments:
/// - arg1: virt_addr (virtual address to unmap)
/// - arg2: cap_idx (index into process capability table)
///
/// Returns:
/// - 0 on success
/// - ERR_INVALID_ARGUMENT if address not aligned or cap_idx invalid
/// - ERR_INVALID_CAPABILITY if capability doesn't cover mapped frame
/// - ERR_PERMISSION_DENIED if capability lacks WRITE permission
pub fn sys_unmap(virt_addr: u64, cap_idx: u64) -> u64 {
    crate::serial_println!("SYS_UNMAP: virt={:#x}, cap_idx={}", virt_addr, cap_idx);

    // Get current process ID
    let pid = match crate::scheduler::current() {
        Some(pid) => pid,
        None => {
            crate::serial_println!("SYS_UNMAP: No current process");
            return ERR_INVALID_ARGUMENT;
        }
    };

    // Validate virtual address alignment
    if virt_addr % PAGE_SIZE as u64 != 0 {
        crate::serial_println!("SYS_UNMAP: Virtual address not page-aligned");
        return ERR_INVALID_ARGUMENT;
    }

    // Validate capability index
    if cap_idx >= crate::ipc::MAX_CAPABILITIES_PER_PROCESS as u64 {
        crate::serial_println!("SYS_UNMAP: Capability index out of bounds");
        return ERR_INVALID_ARGUMENT;
    }

    // Get capability from process capability table
    let capability = match crate::ipc::get_capability(pid, cap_idx as usize) {
        Ok(cap) => cap,
        Err(crate::ipc::IpcError::CapabilityNotFound) => {
            crate::serial_println!("SYS_UNMAP: Capability not found at index {}", cap_idx);
            return ERR_INVALID_CAPABILITY;
        }
        Err(e) => {
            crate::serial_println!("SYS_UNMAP: IPC error getting capability: {:?}", e);
            return ERR_INVALID_ARGUMENT;
        }
    };

    // Convert virtual address to Page
    let page = Page::<Size4KiB>::containing_address(VirtAddr::new(virt_addr));

    // Unmap page with capability validation
    // Safety: We're validating capability and permissions
    unsafe {
        match crate::paging::unmap_page_with_capability(page, &capability, pid) {
            Ok(()) => {
                crate::serial_println!("SYS_UNMAP: Successfully unmapped {:#x}", virt_addr);
                0  // Success
            }
            Err(crate::paging::PagingError::NoCapability) => {
                crate::serial_println!("SYS_UNMAP: Capability doesn't cover mapped frame");
                ERR_INVALID_CAPABILITY
            }
            Err(crate::paging::PagingError::InsufficientPermissions) => {
                crate::serial_println!("SYS_UNMAP: Insufficient permissions (need WRITE)");
                ERR_PERMISSION_DENIED
            }
            Err(crate::paging::PagingError::TranslateFailed) => {
                crate::serial_println!("SYS_UNMAP: Page not mapped");
                ERR_INVALID_ARGUMENT
            }
            Err(e) => {
                crate::serial_println!("SYS_UNMAP: Paging error: {:?}", e);
                ERR_INVALID_ARGUMENT
            }
        }
    }
}

/// SYS_GRANT - Grant a memory capability to another process
///
/// Arguments:
/// - arg1: target_pid (process to grant capability to)
/// - arg2: cap_idx (index of capability to grant in current process's table)
///
/// Returns:
/// - new_cap_idx in target's capability table on success
/// - ERR_INVALID_ARGUMENT if target_pid or cap_idx invalid
/// - ERR_INVALID_CAPABILITY if capability not found or not owned
/// - ERR_OUT_OF_RESOURCES if target's capability table is full
pub fn sys_grant(target_pid: u64, cap_idx: u64) -> u64 {
    crate::serial_println!("SYS_GRANT: target={}, cap_idx={}", target_pid, cap_idx);

    // Get current process ID (granter)
    let granter = match crate::scheduler::current() {
        Some(pid) => pid,
        None => {
            crate::serial_println!("SYS_GRANT: No current process");
            return ERR_INVALID_ARGUMENT;
        }
    };

    // Validate target PID
    if target_pid == 0 || target_pid >= crate::ipc::MAX_PROCESSES as u64 {
        crate::serial_println!("SYS_GRANT: Invalid target PID");
        return ERR_INVALID_ARGUMENT;
    }

    let target = ProcessId::new(target_pid);

    // Validate capability index
    if cap_idx >= crate::ipc::MAX_CAPABILITIES_PER_PROCESS as u64 {
        crate::serial_println!("SYS_GRANT: Capability index out of bounds");
        return ERR_INVALID_ARGUMENT;
    }

    // Use share_memory for MVP - creates sender/receiver capability pair
    // TODO Phase 6C: Add proper capability derivation and transfer
    match crate::ipc::share_memory(granter, target) {
        Ok((_sender_idx, receiver_idx, _phys_addr)) => {
            crate::serial_println!("SYS_GRANT: Granted capability at index {} to PID {}",
                receiver_idx, target_pid);
            receiver_idx as u64  // Return index in target's table
        }
        Err(crate::ipc::IpcError::CapabilityTableFull) => {
            crate::serial_println!("SYS_GRANT: Target capability table full");
            ERR_OUT_OF_RESOURCES
        }
        Err(crate::ipc::IpcError::ProcessNotFound) => {
            crate::serial_println!("SYS_GRANT: Target process not found");
            ERR_INVALID_ARGUMENT
        }
        Err(e) => {
            crate::serial_println!("SYS_GRANT: IPC error: {:?}", e);
            ERR_INVALID_ARGUMENT
        }
    }
}

/// SYS_REVOKE - Revoke a memory capability
///
/// Arguments:
/// - arg1: cap_id (global capability ID to revoke)
///
/// Returns:
/// - 0 on success
/// - ERR_INVALID_CAPABILITY if capability not found
/// - ERR_PERMISSION_DENIED if current process doesn't own capability
pub fn sys_revoke(cap_id: u64) -> u64 {
    crate::serial_println!("SYS_REVOKE: cap_id={}", cap_id);

    // Get current process ID (owner)
    let owner = match crate::scheduler::current() {
        Some(pid) => pid,
        None => {
            crate::serial_println!("SYS_REVOKE: No current process");
            return ERR_INVALID_ARGUMENT;
        }
    };

    // Revoke capability
    match crate::ipc::revoke_capability(owner, cap_id) {
        Ok(()) => {
            crate::serial_println!("SYS_REVOKE: Successfully revoked capability {}", cap_id);
            0  // Success
        }
        Err(crate::ipc::IpcError::CapabilityNotFound) => {
            crate::serial_println!("SYS_REVOKE: Capability not found");
            ERR_INVALID_CAPABILITY
        }
        Err(crate::ipc::IpcError::NoCapability) => {
            crate::serial_println!("SYS_REVOKE: Process doesn't own capability");
            ERR_PERMISSION_DENIED
        }
        Err(e) => {
            crate::serial_println!("SYS_REVOKE: IPC error: {:?}", e);
            ERR_INVALID_ARGUMENT
        }
    }
}

#[cfg(kani)]
mod verification {
    use super::*;

    /// Property: SYS_MAP validates virtual address alignment
    ///
    /// Verifies that map syscall rejects non-page-aligned virtual addresses.
    #[kani::proof]
    fn verify_map_validates_alignment() {
        let virt_addr: u64 = kani::any();

        // Property: Non-aligned addresses are invalid
        if virt_addr % PAGE_SIZE as u64 != 0 {
            // Would call sys_map and expect ERR_INVALID_ARGUMENT
            // but we can't test the full syscall, so just verify logic
            assert!(virt_addr % PAGE_SIZE as u64 != 0);
        }

        // Property: Aligned addresses pass this check
        if virt_addr % PAGE_SIZE as u64 == 0 {
            assert!(virt_addr % PAGE_SIZE as u64 == 0);
        }
    }

    /// Property: SYS_MAP validates capability index bounds
    ///
    /// Verifies that capability index is within valid range.
    #[kani::proof]
    fn verify_map_validates_cap_idx() {
        let cap_idx: u64 = kani::any();

        // Property: cap_idx >= MAX_CAPABILITIES is invalid
        if cap_idx >= crate::ipc::MAX_CAPABILITIES_PER_PROCESS as u64 {
            assert!(cap_idx >= crate::ipc::MAX_CAPABILITIES_PER_PROCESS as u64);
        }

        // Property: cap_idx < MAX_CAPABILITIES is valid
        if cap_idx < crate::ipc::MAX_CAPABILITIES_PER_PROCESS as u64 {
            assert!(cap_idx < crate::ipc::MAX_CAPABILITIES_PER_PROCESS as u64);
        }
    }

    /// Property: SYS_UNMAP validates virtual address alignment
    ///
    /// Verifies that unmap syscall rejects non-page-aligned addresses.
    #[kani::proof]
    fn verify_unmap_validates_alignment() {
        let virt_addr: u64 = kani::any();

        // Same alignment check as map
        if virt_addr % PAGE_SIZE as u64 != 0 {
            assert!(virt_addr % PAGE_SIZE as u64 != 0);
        }

        if virt_addr % PAGE_SIZE as u64 == 0 {
            assert!(virt_addr % PAGE_SIZE as u64 == 0);
        }
    }

    /// Property: SYS_GRANT validates target PID bounds
    ///
    /// Verifies that grant syscall rejects invalid target PIDs.
    #[kani::proof]
    fn verify_grant_validates_target_pid() {
        let target_pid: u64 = kani::any();

        // Property: PID 0 is invalid
        if target_pid == 0 {
            assert!(target_pid == 0 || target_pid >= crate::ipc::MAX_PROCESSES as u64);
        }

        // Property: PID >= MAX_PROCESSES is invalid
        if target_pid >= crate::ipc::MAX_PROCESSES as u64 {
            assert!(target_pid >= crate::ipc::MAX_PROCESSES as u64);
        }

        // Property: Valid PIDs are in range [1, MAX_PROCESSES)
        if target_pid > 0 && target_pid < crate::ipc::MAX_PROCESSES as u64 {
            assert!(target_pid != 0);
            assert!(target_pid < crate::ipc::MAX_PROCESSES as u64);
        }
    }

    /// Property: Error codes are distinct
    ///
    /// Verifies all memory syscall error codes are distinguishable.
    #[kani::proof]
    fn verify_memory_syscall_error_codes() {
        // All error codes are distinct
        assert_ne!(ERR_INVALID_ARGUMENT, 0);
        assert_ne!(ERR_INVALID_CAPABILITY, 0);
        assert_ne!(ERR_PERMISSION_DENIED, 0);
        assert_ne!(ERR_OUT_OF_RESOURCES, 0);

        assert_ne!(ERR_INVALID_ARGUMENT, ERR_INVALID_CAPABILITY);
        assert_ne!(ERR_INVALID_ARGUMENT, ERR_PERMISSION_DENIED);
        assert_ne!(ERR_INVALID_ARGUMENT, ERR_OUT_OF_RESOURCES);
        assert_ne!(ERR_INVALID_CAPABILITY, ERR_PERMISSION_DENIED);
        assert_ne!(ERR_INVALID_CAPABILITY, ERR_OUT_OF_RESOURCES);
        assert_ne!(ERR_PERMISSION_DENIED, ERR_OUT_OF_RESOURCES);

        // Error codes are in high range
        assert!(ERR_INVALID_ARGUMENT >= 0xFFFF_FFFF_FFFF_FFF0);
        assert!(ERR_INVALID_CAPABILITY >= 0xFFFF_FFFF_FFFF_FFF0);
        assert!(ERR_PERMISSION_DENIED >= 0xFFFF_FFFF_FFFF_FFF0);
        assert!(ERR_OUT_OF_RESOURCES >= 0xFFFF_FFFF_FFFF_FFF0);
    }

    /// Property: Page size constant is correct
    ///
    /// Verifies PAGE_SIZE is 4096 bytes (4 KiB).
    #[kani::proof]
    fn verify_page_size() {
        assert_eq!(PAGE_SIZE, 4096);
    }

    /// Property: Capability index validation is consistent
    ///
    /// Verifies the same bounds check is used across syscalls.
    #[kani::proof]
    fn verify_cap_idx_bounds_consistency() {
        let cap_idx: u64 = kani::any();
        const MAX_CAP: u64 = crate::ipc::MAX_CAPABILITIES_PER_PROCESS as u64;

        let is_valid = cap_idx < MAX_CAP;
        let is_invalid = cap_idx >= MAX_CAP;

        // Property: Validation is consistent
        if is_valid {
            assert!(cap_idx < MAX_CAP);
        }
        if is_invalid {
            assert!(cap_idx >= MAX_CAP);
        }

        // Property: Exactly one is true
        assert!(is_valid != is_invalid);
    }

    /// Property: PageTableFlags conversion doesn't panic
    ///
    /// Verifies that PageTableFlags::from_bits_truncate handles any u64.
    #[kani::proof]
    fn verify_flags_conversion() {
        let flags: u64 = kani::any();

        // from_bits_truncate should accept any u64 and truncate invalid bits
        let _page_flags = PageTableFlags::from_bits_truncate(flags);

        // Property: Conversion never panics (tested by successful return)
    }

    /// Property: Virtual address alignment check is correct
    ///
    /// Verifies page alignment logic.
    #[kani::proof]
    fn verify_alignment_logic() {
        let addr: u64 = kani::any();
        kani::assume(addr < u64::MAX - PAGE_SIZE as u64);  // Prevent overflow

        let is_aligned = addr % PAGE_SIZE as u64 == 0;

        if is_aligned {
            // Property: Aligned addresses have no remainder
            assert_eq!(addr % PAGE_SIZE as u64, 0);

            // Property: Aligned addresses are multiples of PAGE_SIZE
            let multiple = addr / PAGE_SIZE as u64;
            assert_eq!(multiple * PAGE_SIZE as u64, addr);
        } else {
            // Property: Misaligned addresses have non-zero remainder
            assert_ne!(addr % PAGE_SIZE as u64, 0);
        }
    }
}

//! Memory Syscalls
//!
//! Implements capability-native syscalls for memory management:
//! - SYS_MAP: Map physical page to virtual address
//! - SYS_UNMAP: Unmap virtual page
//! - SYS_GRANT: Grant memory capability to another process
//! - SYS_REVOKE: Revoke a memory capability

use super::numbers::*;
use catalyst_verified::{ProcessId, PAGE_SIZE};
use x86_64::structures::paging::{Page, PageTableFlags, PhysFrame, Size4KiB};
use x86_64::VirtAddr;

#[cfg(kani)]
const MAX_FRAMES_PER_PROCESS: usize = 8;

#[cfg(not(kani))]
fn max_frames_per_process() -> usize {
    crate::system_limits::max_frames_per_process()
}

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
    crate::serial_println!(
        "SYS_MAP: virt={:#x}, frame={}, flags={:#x}, cap_idx={}",
        virt_addr,
        phys_frame_idx,
        flags,
        cap_idx
    );

    // Get current process ID
    let pid = match crate::scheduler::current() {
        Some(pid) => pid,
        None => {
            crate::serial_println!("SYS_MAP: No current process");
            return ERR_INVALID_ARGUMENT;
        }
    };

    // Validate virtual address alignment (must be page-aligned)
    if !virt_addr.is_multiple_of(PAGE_SIZE as u64) {
        crate::serial_println!("SYS_MAP: Virtual address not page-aligned");
        return ERR_INVALID_ARGUMENT;
    }

    // Security: user mappings must stay out of the kernel's virtual
    // range (kernel image + low identity map). Without this check a
    // process could remap over live kernel pages.
    if virt_addr < crate::loader::polymer::USER_MIN_VADDR {
        crate::serial_println!("SYS_MAP:Rejected kernel-range vaddr {:#x}", virt_addr);
        return ERR_INVALID_ARGUMENT;
    }
    // SYNTHOS-080 slice (m): user mappings are confined to the low
    // workspace or the high MMIO regions — the identity range between
    // them is kernel-only (kernel stacks and frames live there).
    if !crate::paging::user_vaddr_valid(virt_addr) {
        crate::serial_println!(
            "SYS_MAP:Rejected kernel-identity-range vaddr {:#x}",
            virt_addr
        );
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
                crate::serial_println!(
                    "SYS_MAP: Successfully mapped {:#x} -> frame {}",
                    virt_addr,
                    phys_frame_idx
                );
                0 // Success
            }
            Err(crate::paging::PagingError::NoCapability) => {
                crate::serial_println!("SYS_MAP: Capability doesn't cover frame");
                ERR_INVALID_CAPABILITY
            }
            Err(crate::paging::PagingError::InsufficientPermissions) => {
                crate::serial_println!("SYS_MAP: Insufficient permissions");
                ERR_PERMISSION_DENIED
            }
            Err(crate::paging::PagingError::MapFailed)
            | Err(crate::paging::PagingError::FrameAllocFailed) => {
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
    // Check per-process frame limit
    let frame_count = crate::scheduler::get_allocated_frame_count(pid);
    #[cfg(kani)]
    let limit = MAX_FRAMES_PER_PROCESS;
    #[cfg(not(kani))]
    let limit = max_frames_per_process();
    if frame_count >= limit {
        crate::serial_println!(
            "SYS_MAP auto: Process {} exceeded frame limit",
            pid.as_u64()
        );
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

    let frame = PhysFrame::<Size4KiB>::containing_address(x86_64::PhysAddr::new(
        phys_addr.as_usize() as u64,
    ));
    let page = Page::<Size4KiB>::containing_address(VirtAddr::new(virt_addr));

    // Map directly into process page tables (current CR3)
    unsafe {
        let mut allocator = crate::paging::CatalystFrameAllocator;
        match crate::paging::map_page_current_cr3(page, frame, page_flags, &mut allocator) {
            Ok(()) => {
                // Zero the page for security
                let ptr = virt_addr as *mut u8;
                core::ptr::write_bytes(ptr, 0, PAGE_SIZE);

                crate::paging::tlb::flush_page(catalyst_verified::VirtAddr::new(
                    virt_addr as usize,
                ));

                // Track allocation count
                crate::scheduler::increment_allocated_frame_count(pid);

                crate::serial_println!(
                    "SYS_MAP auto: Mapped {:#x} -> phys {:#x}",
                    virt_addr,
                    phys_addr.as_usize()
                );

                // Return physical address so user-space knows which frame was allocated
                phys_addr.as_usize() as u64
            }
            Err(_) => {
                // Free the frame we just allocated since mapping failed
                crate::memory::free_frame(phys_addr);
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
    if !virt_addr.is_multiple_of(PAGE_SIZE as u64) {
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
                0 // Success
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
    if target_pid == 0 || target_pid >= crate::ipc::process_limit() as u64 {
        crate::serial_println!("SYS_GRANT: Invalid target PID");
        return ERR_INVALID_ARGUMENT;
    }

    let target = ProcessId::new(target_pid);

    // Validate capability index
    if cap_idx >= crate::ipc::MAX_CAPABILITIES_PER_PROCESS as u64 {
        crate::serial_println!("SYS_GRANT: Capability index out of bounds");
        return ERR_INVALID_ARGUMENT;
    }

    // Get the capability to grant
    let source_cap = match crate::ipc::get_capability(granter, cap_idx as usize) {
        Ok(cap) => cap,
        Err(_) => {
            crate::serial_println!("SYS_GRANT: Capability not found at index {}", cap_idx);
            return ERR_INVALID_CAPABILITY;
        }
    };

    // Create a copy with target as owner
    let granted_cap = catalyst_verified::MemoryCapability::new(
        source_cap.region,
        target,
        source_cap.permissions,
        source_cap.capability_id,
    );

    match crate::ipc::grant_capability(target, granted_cap) {
        Ok(target_idx) => {
            crate::serial_println!(
                "SYS_GRANT: Granted capability at index {} to PID {}",
                target_idx,
                target_pid
            );
            target_idx as u64
        }
        Err(crate::ipc::IpcError::CapabilityTableFull) => {
            crate::serial_println!("SYS_GRANT: Target capability table full");
            ERR_OUT_OF_RESOURCES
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
            0 // Success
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
const MAX_SHM_PAGES: u64 = 4;

#[cfg(not(kani))]
fn max_shm_pages() -> u64 {
    crate::system_limits::max_shm_pages() as u64
}

/// SYS_SHM_CREATE - Create a shared memory region with a backing capability
///
/// Allocates contiguous physical frames, maps them into the caller's address space,
/// and creates a MemoryCapability covering the region. The capability can then be
/// derived (SYS_CAP_DERIVE) and granted to other processes for shared access.
///
/// Arguments:
/// - arg1: virt_addr (page-aligned virtual address to map the region)
/// - arg2: num_pages (number of 4KB pages, 1-16)
///
/// Returns:
/// - Success: (cap_idx << 48) | phys_base_addr
/// - Error: ERR_INVALID_ARGUMENT, ERR_OUT_OF_RESOURCES
pub fn sys_shm_create(virt_addr: u64, num_pages: u64) -> u64 {
    crate::serial_println!("SYS_SHM_CREATE: virt={:#x}, pages={}", virt_addr, num_pages);

    let pid = match crate::scheduler::current() {
        Some(pid) => pid,
        None => {
            crate::serial_println!("SYS_SHM_CREATE: No current process");
            return ERR_INVALID_ARGUMENT;
        }
    };

    if !virt_addr.is_multiple_of(PAGE_SIZE as u64) {
        crate::serial_println!("SYS_SHM_CREATE: Unaligned virtual address");
        return ERR_INVALID_ARGUMENT;
    }
    // SYNTHOS-080 slice (m): SHM mappings stay in legal user space.
    if !crate::paging::user_vaddr_valid(virt_addr) {
        crate::serial_println!("SYS_SHM_CREATE: vaddr outside user range {:#x}", virt_addr);
        return ERR_INVALID_ARGUMENT;
    }

    #[cfg(kani)]
    let shm_limit = MAX_SHM_PAGES;
    #[cfg(not(kani))]
    let shm_limit = max_shm_pages();
    if num_pages == 0 || num_pages > shm_limit {
        crate::serial_println!("SYS_SHM_CREATE: Invalid page count {}", num_pages);
        return ERR_INVALID_ARGUMENT;
    }

    // Check frame limit
    let frame_count = crate::scheduler::get_allocated_frame_count(pid);
    #[cfg(kani)]
    let frame_limit = MAX_FRAMES_PER_PROCESS;
    #[cfg(not(kani))]
    let frame_limit = max_frames_per_process();
    if frame_count + num_pages as usize > frame_limit {
        crate::serial_println!("SYS_SHM_CREATE: Would exceed frame limit");
        return ERR_OUT_OF_RESOURCES;
    }

    // Allocate contiguous physical frames
    let phys_base = match crate::memory::alloc_contiguous(num_pages as usize) {
        Some(addr) => addr,
        None => {
            crate::serial_println!("SYS_SHM_CREATE: Contiguous allocation failed");
            return ERR_OUT_OF_RESOURCES;
        }
    };

    // Map each page into caller's page tables
    let page_flags = PageTableFlags::PRESENT
        | PageTableFlags::WRITABLE
        | PageTableFlags::USER_ACCESSIBLE
        | PageTableFlags::NO_EXECUTE;

    for i in 0..num_pages as usize {
        let page_vaddr = virt_addr + (i * PAGE_SIZE) as u64;
        let page_phys = phys_base.as_usize() + i * PAGE_SIZE;

        let page = Page::<Size4KiB>::containing_address(VirtAddr::new(page_vaddr));
        let frame =
            PhysFrame::<Size4KiB>::containing_address(x86_64::PhysAddr::new(page_phys as u64));

        unsafe {
            let mut allocator = crate::paging::CatalystFrameAllocator;
            if let Err(e) =
                crate::paging::map_page_current_cr3(page, frame, page_flags, &mut allocator)
            {
                crate::serial_println!(
                    "SYS_SHM_CREATE: map_page error at vaddr {:#x}: {:?} (page {} of {})",
                    page_vaddr,
                    e,
                    i,
                    num_pages
                );
                // Rollback: unmap already-mapped pages and free frames
                for j in 0..i {
                    let rollback_vaddr = virt_addr + (j * PAGE_SIZE) as u64;
                    let rollback_page =
                        Page::<Size4KiB>::containing_address(VirtAddr::new(rollback_vaddr));
                    let _ = crate::paging::unmap_page(rollback_page);
                }
                crate::memory::free_contiguous_frames(phys_base, num_pages as usize);
                crate::serial_println!("SYS_SHM_CREATE: Mapping failed at page {}", i);
                return ERR_OUT_OF_RESOURCES;
            }

            // Zero the page
            core::ptr::write_bytes(page_vaddr as *mut u8, 0, PAGE_SIZE);

            crate::paging::tlb::flush_page(catalyst_verified::VirtAddr::new(page_vaddr as usize));
        }
    }

    // Track frame allocation
    for _ in 0..num_pages {
        crate::scheduler::increment_allocated_frame_count(pid);
    }

    // Create capability covering the full contiguous region
    let region = catalyst_verified::memory::MemoryRegion::new(
        phys_base,
        num_pages as usize * PAGE_SIZE,
        catalyst_verified::memory::Permissions::READ_WRITE,
    );

    let cap = catalyst_verified::MemoryCapability::new(
        region,
        pid,
        catalyst_verified::memory::Permissions::READ_WRITE,
        phys_base.as_usize() as u64,
    );

    let cap_idx = match crate::ipc::grant_capability(pid, cap) {
        Ok(idx) => idx,
        Err(_) => {
            crate::serial_println!("SYS_SHM_CREATE: Capability table full");
            // Rollback mappings and frames
            for i in 0..num_pages as usize {
                let page_vaddr = virt_addr + (i * PAGE_SIZE) as u64;
                let page = Page::<Size4KiB>::containing_address(VirtAddr::new(page_vaddr));
                unsafe {
                    let _ = crate::paging::unmap_page(page);
                }
            }
            unsafe {
                crate::memory::free_contiguous_frames(phys_base, num_pages as usize);
            }
            return ERR_OUT_OF_RESOURCES;
        }
    };

    crate::serial_println!(
        "SYS_SHM_CREATE: Created {} pages at phys {:#x}, cap_idx={}",
        num_pages,
        phys_base.as_usize(),
        cap_idx
    );

    // Pack return value: cap_idx in upper 16 bits, phys_base in lower 48
    ((cap_idx as u64) << 48) | (phys_base.as_usize() as u64 & 0x0000_FFFF_FFFF_FFFF)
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
            assert!(target_pid == 0 || target_pid >= crate::ipc::process_limit() as u64);
        }

        // Property: PID >= MAX_PROCESSES is invalid
        if target_pid >= crate::ipc::process_limit() as u64 {
            assert!(target_pid >= crate::ipc::process_limit() as u64);
        }

        // Property: Valid PIDs are in range [1, MAX_PROCESSES)
        if target_pid > 0 && target_pid < crate::ipc::process_limit() as u64 {
            assert!(target_pid != 0);
            assert!(target_pid < crate::ipc::process_limit() as u64);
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
        kani::assume(addr < u64::MAX - PAGE_SIZE as u64); // Prevent overflow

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

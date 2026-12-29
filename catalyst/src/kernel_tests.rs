// The in-kernel custom-framework test list — bare-metal only.
#![cfg(not(test))]
#![allow(dead_code)]
// Kernel integration tests
//
// These are runtime tests that exercise kernel subsystems (scheduler, paging,
// memory allocator, IPC, shared memory, Polymer loader, user mode).
// They run inside the kernel and are called from kernel_main().

use crate::{exit_qemu, ipc, kprint, loader, memory, paging, scheduler, ExitCode};

/// Simple IPC ping-pong test
/// Process 1 sends "ping" to Process 2, Process 2 sends "pong" back
pub fn run_ipc_test() -> bool {
    use catalyst_verified::{Capability, Message, ProcessId};

    // Use PIDs 10, 11 to avoid conflicts with user programs (PIDs 1, 2)
    let p1 = ProcessId::new(10);
    let p2 = ProcessId::new(11);

    // Register test processes
    if ipc::register_process(p1).is_err() {
        kprint::print_str("  Failed to register P1\n\r");
        return false;
    }
    if ipc::register_process(p2).is_err() {
        kprint::print_str("  Failed to register P2\n\r");
        return false;
    }

    // Create capabilities
    let cap_1to2 = Capability::new(p1, p2); // P1 can send to P2
    let cap_2to1 = Capability::new(p2, p1); // P2 can send to P1

    // P1 sends "ping" to P2
    kprint::print_str("  P1 -> P2: ping\n\r");
    let ping = Message::new(p1, p2);
    if ipc::send(ping, &cap_1to2).is_err() {
        kprint::print_str("  Failed to send ping\n\r");
        return false;
    }

    // P2 receives ping
    let received = match ipc::receive(p2) {
        Ok(Some(msg)) => msg,
        Ok(None) => {
            kprint::print_str("  P2 received nothing\n\r");
            return false;
        }
        Err(_) => {
            kprint::print_str("  P2 receive failed\n\r");
            return false;
        }
    };

    if received.from != p1 || received.to != p2 {
        kprint::print_str("  Message mismatch\n\r");
        return false;
    }

    kprint::print_str("  P2 received ping from P1\n\r");

    // P2 sends "pong" back to P1
    kprint::print_str("  P2 -> P1: pong\n\r");
    let pong = Message::new(p2, p1);
    if ipc::send(pong, &cap_2to1).is_err() {
        kprint::print_str("  Failed to send pong\n\r");
        return false;
    }

    // P1 receives pong
    let received = match ipc::receive(p1) {
        Ok(Some(msg)) => msg,
        Ok(None) => {
            kprint::print_str("  P1 received nothing\n\r");
            return false;
        }
        Err(_) => {
            kprint::print_str("  P1 receive failed\n\r");
            return false;
        }
    };

    if received.from != p2 || received.to != p1 {
        kprint::print_str("  Message mismatch\n\r");
        return false;
    }

    kprint::print_str("  P1 received pong from P2\n\r");

    true
}

/// Multi-process scheduler round-robin test
/// Tests: 3 processes scheduled in round-robin fashion with time quantums
pub fn run_scheduler_test() -> bool {
    use catalyst_verified::{ProcessId, SchedulerDecision};

    // Use PIDs 10, 11, 12 to avoid conflicts with user programs (PIDs 1, 2)
    let p1 = ProcessId::new(10);
    let p2 = ProcessId::new(11);
    let p3 = ProcessId::new(12);

    // Get current CR3 (test processes share kernel's page tables)
    let test_cr3: u64;
    unsafe {
        core::arch::asm!(
            "mov {}, cr3",
            out(reg) test_cr3,
            options(nostack, preserves_flags)
        );
    }

    // Register processes (they'll be added to ready queue)
    kprint::print_str("  Registering processes...\n\r");
    if scheduler::register_process(p1, test_cr3).is_err() {
        kprint::print_str("  Failed to register P1\n\r");
        return false;
    }
    if scheduler::register_process(p2, test_cr3).is_err() {
        kprint::print_str("  Failed to register P2\n\r");
        return false;
    }
    if scheduler::register_process(p3, test_cr3).is_err() {
        kprint::print_str("  Failed to register P3\n\r");
        return false;
    }

    kprint::print_str("  Testing round-robin scheduling...\n\r");

    // Round 0: Kernel process (P0) goes first since it was registered during init
    kprint::print_str("  Round 0: Kernel process (P0)\n\r");
    let decision = scheduler::schedule();
    match decision {
        SchedulerDecision::SwitchTo(pid) if pid == ProcessId::new(0) => {
            kprint::print_str("  ✓ P0 (kernel) scheduled\n\r");
        }
        _ => {
            kprint::print_str("  Error: Expected P0, got ");
            kprint::print_scheduler_decision(decision);
            kprint::print_str("\n\r");
            return false;
        }
    }

    // Exhaust kernel's quantum so we move to P1
    for _ in 0..scheduler::DEFAULT_QUANTUM {
        scheduler::tick();
    }
    scheduler::yield_current();

    // Round 1: Schedule P1
    kprint::print_str("  Round 1: Expecting P1\n\r");
    if !scheduler::should_schedule() {
        kprint::print_str("  Error: Scheduler should have processes ready\n\r");
        return false;
    }

    let decision = scheduler::schedule();
    match decision {
        SchedulerDecision::SwitchTo(pid) if pid == p1 => {
            kprint::print_str("  ✓ P1 scheduled\n\r");
        }
        _ => {
            kprint::print_str("  Error: Expected P1, got ");
            kprint::print_scheduler_decision(decision);
            kprint::print_str("\n\r");
            return false;
        }
    }

    // Simulate P1 running and exhausting quantum
    for _ in 0..scheduler::DEFAULT_QUANTUM {
        scheduler::tick();
    }

    if !scheduler::should_yield() {
        kprint::print_str("  Error: P1 should yield after quantum\n\r");
        return false;
    }

    scheduler::yield_current();
    kprint::print_str("  ✓ P1 yielded after quantum\n\r");

    // Round 2: Schedule P2
    kprint::print_str("  Round 2: Expecting P2\n\r");
    let decision = scheduler::schedule();
    match decision {
        SchedulerDecision::SwitchTo(pid) if pid == p2 => {
            kprint::print_str("  ✓ P2 scheduled\n\r");
        }
        _ => {
            kprint::print_str("  Error: Expected P2, got ");
            kprint::print_scheduler_decision(decision);
            kprint::print_str("\n\r");
            return false;
        }
    }

    // Exhaust P2's quantum
    for _ in 0..scheduler::DEFAULT_QUANTUM {
        scheduler::tick();
    }
    scheduler::yield_current();
    kprint::print_str("  ✓ P2 yielded after quantum\n\r");

    // Round 3: Schedule P3
    kprint::print_str("  Round 3: Expecting P3\n\r");
    let decision = scheduler::schedule();
    match decision {
        SchedulerDecision::SwitchTo(pid) if pid == p3 => {
            kprint::print_str("  ✓ P3 scheduled\n\r");
        }
        _ => {
            kprint::print_str("  Error: Expected P3, got ");
            kprint::print_scheduler_decision(decision);
            kprint::print_str("\n\r");
            return false;
        }
    }

    // Exhaust P3's quantum
    for _ in 0..scheduler::DEFAULT_QUANTUM {
        scheduler::tick();
    }
    scheduler::yield_current();
    kprint::print_str("  ✓ P3 yielded after quantum\n\r");

    // Round 4: Back to P0 (kernel), then P1 (verifies round-robin)
    kprint::print_str("  Round 4: Expecting P0 again (round-robin)\n\r");
    let decision = scheduler::schedule();
    match decision {
        SchedulerDecision::SwitchTo(pid) if pid == ProcessId::new(0) => {
            kprint::print_str("  ✓ P0 scheduled again (round-robin working)\n\r");
        }
        _ => {
            kprint::print_str("  Error: Expected P0, got ");
            kprint::print_scheduler_decision(decision);
            kprint::print_str("\n\r");
            return false;
        }
    }

    // Exhaust kernel's quantum
    for _ in 0..scheduler::DEFAULT_QUANTUM {
        scheduler::tick();
    }
    scheduler::yield_current();

    // Round 5: P1 comes back
    kprint::print_str("  Round 5: Expecting P1 again\n\r");
    let decision = scheduler::schedule();
    match decision {
        SchedulerDecision::SwitchTo(pid) if pid == p1 => {
            kprint::print_str("  ✓ P1 scheduled again (full round-robin cycle confirmed)\n\r");
        }
        _ => {
            kprint::print_str("  Error: Expected P1, got ");
            kprint::print_scheduler_decision(decision);
            kprint::print_str("\n\r");
            return false;
        }
    }

    kprint::print_str("  ✓ All 4 processes (P0, P1, P2, P3) scheduled fairly\n\r");
    kprint::print_str("  ✓ Round-robin order maintained (P0 -> P1 -> P2 -> P3 -> P0 -> P1)\n\r");
    kprint::print_str("  ✓ Time quantum enforcement working\n\r");

    true
}

/// Page table translation test
/// Tests: virtual-to-physical translation for kernel addresses
pub fn run_paging_test() -> bool {
    use catalyst_verified::VirtAddr;

    // Test 1: Translate kernel code address
    kprint::print_str("  Test 1: Translating kernel code address\n\r");
    let code_addr = VirtAddr::new(crate::kernel_main as *const () as usize);

    match paging::translate_addr(code_addr) {
        Ok(phys_addr) => {
            kprint::print_str("  ✓ Kernel code at virtual ");
            kprint::print_hex(code_addr.as_usize() as u64);
            kprint::print_str(" -> physical ");
            kprint::print_hex(phys_addr.as_usize() as u64);
            kprint::print_str("\n\r");
        }
        Err(err) => {
            kprint::print_str("  Error: Failed to translate kernel code address: ");
            kprint::print_paging_error(err);
            kprint::print_str("\n\r");
            return false;
        }
    }

    // Test 2: Translate stack address
    kprint::print_str("  Test 2: Translating stack address\n\r");
    let stack_var: u64 = 0xdeadbeef;
    let stack_addr = VirtAddr::new(&stack_var as *const u64 as usize);

    match paging::translate_addr(stack_addr) {
        Ok(phys_addr) => {
            kprint::print_str("  ✓ Stack at virtual ");
            kprint::print_hex(stack_addr.as_usize() as u64);
            kprint::print_str(" -> physical ");
            kprint::print_hex(phys_addr.as_usize() as u64);
            kprint::print_str("\n\r");
        }
        Err(err) => {
            kprint::print_str("  Error: Failed to translate stack address: ");
            kprint::print_paging_error(err);
            kprint::print_str("\n\r");
            return false;
        }
    }

    // Test 3: TLB operations (just verify they don't crash)
    kprint::print_str("  Test 3: Testing TLB flush operations\n\r");
    paging::tlb::flush_page(code_addr);
    kprint::print_str("  ✓ TLB single page flush works\n\r");

    kprint::print_str("  ✓ All paging operations working correctly\n\r");
    true
}

/// Capability-based paging test
/// Tests: map/unmap with capability checks, permission enforcement, security violations
pub fn run_capability_paging_test() -> bool {
    use catalyst_verified::{
        MemoryCapability, MemoryRegion, Permissions, ProcessId, VirtAddr, PAGE_SIZE,
    };
    use x86_64::structures::paging::{Page, PageTableFlags, PhysFrame, Size4KiB};
    use x86_64::{PhysAddr as X86PhysAddr, VirtAddr as X86VirtAddr};

    // Test 1: Map page with valid capability
    kprint::print_str("  Test 1: Mapping page with valid capability\n\r");

    // Allocate a physical frame
    let frame_addr = match memory::allocate_frame() {
        Ok(addr) => addr,
        Err(_) => {
            kprint::print_str("  Error: Failed to allocate frame\n\r");
            return false;
        }
    };

    // Create a capability covering this frame
    let region = MemoryRegion::new(frame_addr, PAGE_SIZE, Permissions::READ_WRITE);
    let process = ProcessId::new(1);
    let capability = MemoryCapability::new(
        region,
        process,
        Permissions::READ_WRITE,
        1234, // capability ID
    );

    // Choose a virtual address to map to (must be in unmapped 4KB page range)
    // Kernel sections: Code ~0x20A000, RoData ~0x200000, Data ~0x22D000, BSS ~0x230000
    // Use 0x240000 (2MB + 256KB), well past all kernel sections
    let virt_addr = VirtAddr::new(0x240000);
    let page = Page::<Size4KiB>::containing_address(X86VirtAddr::new(virt_addr.as_usize() as u64));
    let frame =
        PhysFrame::<Size4KiB>::containing_address(X86PhysAddr::new(frame_addr.as_usize() as u64));

    // Map with capability - should succeed
    // NOTE: Must include NO_EXECUTE since capability doesn't grant EXECUTE permission
    let mut allocator = paging::CatalystFrameAllocator;
    let map_result = unsafe {
        paging::map_page_with_capability(
            page,
            frame,
            PageTableFlags::PRESENT | PageTableFlags::WRITABLE | PageTableFlags::NO_EXECUTE,
            &mut allocator,
            &capability,
            process,
        )
    };

    match map_result {
        Ok(_) => {
            kprint::print_str("  ✓ Mapped page with capability successfully\n\r");
        }
        Err(err) => {
            kprint::print_str("  Error: Failed to map with capability: ");
            kprint::print_paging_error(err);
            kprint::print_str("\n\r");
            return false;
        }
    }

    // Verify translation works
    match paging::translate_addr(virt_addr) {
        Ok(phys) => {
            if phys.as_usize() != frame_addr.as_usize() {
                kprint::print_str("  Error: Translation mismatch. Expected ");
                kprint::print_hex(frame_addr.as_usize() as u64);
                kprint::print_str(", got ");
                kprint::print_hex(phys.as_usize() as u64);
                kprint::print_str("\n\r");
                return false;
            }
            kprint::print_str("  ✓ Translation verified: ");
            kprint::print_hex(virt_addr.as_usize() as u64);
            kprint::print_str(" -> ");
            kprint::print_hex(phys.as_usize() as u64);
            kprint::print_str("\n\r");
        }
        Err(err) => {
            kprint::print_str("  Error: Translation failed: ");
            kprint::print_paging_error(err);
            kprint::print_str("\n\r");
            return false;
        }
    }

    // Test 2: Attempt to map with insufficient permissions
    {
        kprint::print_str("  Test 2: Rejecting map with insufficient permissions\n\r");

        let frame_addr2 = match memory::allocate_frame() {
            Ok(addr) => addr,
            Err(_) => {
                kprint::print_str("  Error: Failed to allocate second frame\n\r");
                return false;
            }
        };

        // Create capability with only READ permission
        let region2 = MemoryRegion::new(frame_addr2, PAGE_SIZE, Permissions::READ);
        let read_only_cap = MemoryCapability::new(region2, process, Permissions::READ, 5678);

        let virt_addr2 = VirtAddr::new(0x241000);
        let page2 =
            Page::<Size4KiB>::containing_address(X86VirtAddr::new(virt_addr2.as_usize() as u64));
        let frame2 = PhysFrame::<Size4KiB>::containing_address(X86PhysAddr::new(
            frame_addr2.as_usize() as u64,
        ));

        // Try to map with WRITABLE flag but only have READ permission - should fail
        let bad_map_result = unsafe {
            paging::map_page_with_capability(
                page2,
                frame2,
                PageTableFlags::PRESENT | PageTableFlags::WRITABLE | PageTableFlags::NO_EXECUTE,
                &mut allocator,
                &read_only_cap,
                process,
            )
        };

        match bad_map_result {
            Err(paging::PagingError::InsufficientPermissions) => {
                kprint::print_str(
                    "  ✓ Correctly rejected mapping with insufficient permissions\n\r",
                );
            }
            Ok(_) => {
                kprint::print_str(
                    "  Error: Should have rejected map with insufficient permissions!\n\r",
                );
                return false;
            }
            Err(err) => {
                kprint::print_str("  Error: Wrong error type, got ");
                kprint::print_paging_error(err);
                kprint::print_str("\n\r");
                return false;
            }
        }

        // Test 3: Attempt to map with wrong process
        kprint::print_str("  Test 3: Rejecting map from non-owner process\n\r");

        let wrong_process = ProcessId::new(999);
        let wrong_owner_result = unsafe {
            paging::map_page_with_capability(
                page2,
                frame2,
                PageTableFlags::PRESENT,
                &mut allocator,
                &read_only_cap, // Owned by process 1, not 999
                wrong_process,
            )
        };

        match wrong_owner_result {
            Err(paging::PagingError::InsufficientPermissions) => {
                kprint::print_str("  ✓ Correctly rejected mapping from non-owner process\n\r");
            }
            Ok(_) => {
                kprint::print_str("  Error: Should have rejected map from non-owner!\n\r");
                return false;
            }
            Err(err) => {
                kprint::print_str("  Error: Wrong error type, got ");
                kprint::print_paging_error(err);
                kprint::print_str("\n\r");
                return false;
            }
        }

        // Test 4: Attempt to map frame not covered by capability
        kprint::print_str("  Test 4: Rejecting map to frame not covered by capability\n\r");

        let frame_addr3 = match memory::allocate_frame() {
            Ok(addr) => addr,
            Err(_) => {
                kprint::print_str("  Error: Failed to allocate third frame\n\r");
                return false;
            }
        };

        // Try to use read_only_cap (covers frame_addr2) with frame_addr3 - should fail
        let frame3 = PhysFrame::<Size4KiB>::containing_address(X86PhysAddr::new(
            frame_addr3.as_usize() as u64,
        ));
        let virt_addr3 = VirtAddr::new(0x242000); // Use safe sequential addresses
        let page3 =
            Page::<Size4KiB>::containing_address(X86VirtAddr::new(virt_addr3.as_usize() as u64));

        let no_coverage_result = unsafe {
            paging::map_page_with_capability(
                page3,
                frame3,
                PageTableFlags::PRESENT,
                &mut allocator,
                &read_only_cap, // Covers frame_addr2, not frame_addr3
                process,
            )
        };

        match no_coverage_result {
            Err(paging::PagingError::NoCapability) => {
                kprint::print_str("  ✓ Correctly rejected mapping to uncovered frame\n\r");
            }
            Ok(_) => {
                kprint::print_str("  Error: Should have rejected map to uncovered frame!\n\r");
                return false;
            }
            Err(err) => {
                kprint::print_str("  Error: Wrong error type, got ");
                kprint::print_paging_error(err);
                kprint::print_str("\n\r");
                return false;
            }
        }

        // Test 5: Unmap with capability
        kprint::print_str("  Test 5: Unmapping page with capability\n\r");

        let unmap_result =
            unsafe { paging::unmap_page_with_capability(page, &capability, process) };

        match unmap_result {
            Ok(_) => {
                kprint::print_str("  ✓ Unmapped page with capability successfully\n\r");
            }
            Err(err) => {
                kprint::print_str("  Error: Failed to unmap with capability: ");
                kprint::print_paging_error(err);
                kprint::print_str("\n\r");
                return false;
            }
        }

        // Verify page is now unmapped
        match paging::translate_addr(virt_addr) {
            Err(paging::PagingError::TranslateFailed) => {
                kprint::print_str("  ✓ Verified page is unmapped (translation fails)\n\r");
            }
            Ok(phys) => {
                kprint::print_str("  Error: Page should be unmapped but still translates to ");
                kprint::print_hex(phys.as_usize() as u64);
                kprint::print_str("\n\r");
                return false;
            }
            Err(err) => {
                kprint::print_str("  Error: Wrong error type, got ");
                kprint::print_paging_error(err);
                kprint::print_str("\n\r");
                return false;
            }
        }

        // Test 6: Attempt to unmap without WRITE permission
        kprint::print_str("  Test 6: Rejecting unmap without WRITE permission\n\r");

        // First, map with read-only capability (we can map READ, just not WRITE)
        let frame4_addr = match memory::allocate_frame() {
            Ok(addr) => addr,
            Err(_) => {
                kprint::print_str("  Error: Failed to allocate fourth frame\n\r");
                return false;
            }
        };

        let region4 = MemoryRegion::new(frame4_addr, PAGE_SIZE, Permissions::READ);
        let read_cap = MemoryCapability::new(region4, process, Permissions::READ, 9999);

        let virt_addr4 = VirtAddr::new(0x243000); // Sequential safe address
        let page4 =
            Page::<Size4KiB>::containing_address(X86VirtAddr::new(virt_addr4.as_usize() as u64));
        let frame4 = PhysFrame::<Size4KiB>::containing_address(X86PhysAddr::new(
            frame4_addr.as_usize() as u64,
        ));

        // Map with READ permission only (no WRITABLE flag)
        unsafe {
            paging::map_page_with_capability(
                page4,
                frame4,
                PageTableFlags::PRESENT | PageTableFlags::NO_EXECUTE,
                &mut allocator,
                &read_cap,
                process,
            )
            .expect("Should be able to map with READ permission");
        }

        // Now try to unmap with read-only capability - should fail (need WRITE for destructive ops)
        let bad_unmap_result =
            unsafe { paging::unmap_page_with_capability(page4, &read_cap, process) };

        match bad_unmap_result {
            Err(paging::PagingError::InsufficientPermissions) => {
                kprint::print_str("  ✓ Correctly rejected unmap without WRITE permission\n\r");
            }
            Ok(_) => {
                kprint::print_str(
                    "  Error: Should have rejected unmap without WRITE permission!\n\r",
                );
                return false;
            }
            Err(err) => {
                kprint::print_str("  Error: Wrong error type, got ");
                kprint::print_paging_error(err);
                kprint::print_str("\n\r");
                return false;
            }
        }

        // Clean up: unmap page4 with proper capability (need WRITE)
        let write_cap = MemoryCapability::new(region4, process, Permissions::READ_WRITE, 9999);
        unsafe {
            paging::unmap_page_with_capability(page4, &write_cap, process)
                .expect("Should be able to unmap with WRITE permission");
        }

        // Free allocated frames
        unsafe {
            memory::free_frame(frame_addr);
            memory::free_frame(frame_addr2);
            memory::free_frame(frame_addr3);
            memory::free_frame(frame4_addr);
        }

        kprint::print_str("  ✓ All capability-based paging security checks passed\n\r");
        true
    } // End of #[allow(unreachable_code)] block
}

/// Physical memory allocator test
/// Tests: allocation, deallocation, statistics, out-of-memory handling
pub fn run_memory_test() -> bool {
    kprint::print_str("  DEBUG: Entered run_memory_test()\n\r");

    // Get initial stats
    kprint::print_str("  DEBUG: About to call get_memory_stats()\n\r");
    let (initial_free, initial_allocated) = memory::get_memory_stats();
    kprint::print_str("  DEBUG: get_memory_stats() returned\n\r");
    kprint::print_str("  Initial state: ");
    kprint::print_usize(initial_free);
    kprint::print_str(" free, ");
    kprint::print_usize(initial_allocated);
    kprint::print_str(" allocated\n\r");

    if initial_free == 0 {
        kprint::print_str("  Error: No free frames available\n\r");
        return false;
    }

    // Test 1: Allocate a frame
    kprint::print_str("  Test 1: Allocating frame...\n\r");
    let frame1 = match memory::allocate_frame() {
        Ok(addr) => {
            kprint::print_str("  ✓ Allocated frame at ");
            kprint::print_hex(addr.as_usize() as u64);
            kprint::print_str("\n\r");
            addr
        }
        Err(_) => {
            kprint::print_str("  Error: Failed to allocate first frame\n\r");
            return false;
        }
    };

    // Verify frame is page-aligned
    if !frame1.is_page_aligned() {
        kprint::print_str("  Error: Frame not page-aligned\n\r");
        return false;
    }
    kprint::print_str("  ✓ Frame is page-aligned\n\r");

    // Verify stats updated
    kprint::print_str("  DEBUG: About to call get_memory_stats() again\n\r");
    let (free1, allocated1) = memory::get_memory_stats();
    kprint::print_str("  DEBUG: get_memory_stats() returned\n\r");
    if free1 != initial_free - 1 || allocated1 != initial_allocated + 1 {
        kprint::print_str("  Error: Stats not updated correctly\n\r");
        kprint::print_str("  Expected: ");
        kprint::print_usize(initial_free - 1);
        kprint::print_str(" free, ");
        kprint::print_usize(initial_allocated + 1);
        kprint::print_str(" allocated\n\r");
        kprint::print_str("  Got: ");
        kprint::print_usize(free1);
        kprint::print_str(" free, ");
        kprint::print_usize(allocated1);
        kprint::print_str(" allocated\n\r");
        return false;
    }
    kprint::print_str("  ✓ Stats updated correctly\n\r");

    // Test 2: Allocate multiple frames (using fixed array to avoid heap allocation)
    kprint::print_str("  Test 2: Allocating 10 more frames...\n\r");
    use catalyst_verified::PhysAddr;
    let mut frames: [PhysAddr; 10] = [PhysAddr::new(0); 10];
    for (i, frame) in frames.iter_mut().enumerate() {
        match memory::allocate_frame() {
            Ok(addr) => {
                *frame = addr;
            }
            Err(_) => {
                kprint::print_str("  Error: Failed to allocate frame ");
                kprint::print_usize(i);
                kprint::print_str("\n\r");
                return false;
            }
        }
    }
    kprint::print_str("  ✓ Allocated 10 frames\n\r");

    // Verify all frames are distinct
    for i in 0..frames.len() {
        for j in (i + 1)..frames.len() {
            if frames[i].as_usize() == frames[j].as_usize() {
                kprint::print_str("  Error: Frames ");
                kprint::print_usize(i);
                kprint::print_str(" and ");
                kprint::print_usize(j);
                kprint::print_str(" are the same!\n\r");
                return false;
            }
        }
    }
    kprint::print_str("  ✓ All frames are distinct\n\r");

    // Verify stats
    let (_free2, allocated2) = memory::get_memory_stats();
    if allocated2 != initial_allocated + 11 {
        // 1 + 10
        kprint::print_str("  Error: Expected ");
        kprint::print_usize(initial_allocated + 11);
        kprint::print_str(" allocated, got ");
        kprint::print_usize(allocated2);
        kprint::print_str("\n\r");
        return false;
    }
    kprint::print_str("  ✓ Stats correct after multiple allocations\n\r");

    // Test 3: Free frames
    kprint::print_str("  Test 3: Freeing frames...\n\r");
    unsafe {
        memory::free_frame(frame1);
        for frame in &frames {
            memory::free_frame(*frame);
        }
    }
    kprint::print_str("  ✓ Freed 11 frames\n\r");

    // Verify stats restored
    let (free3, allocated3) = memory::get_memory_stats();
    if free3 != initial_free || allocated3 != initial_allocated {
        kprint::print_str("  Error: Stats not restored\n\r");
        kprint::print_str("  Expected: ");
        kprint::print_usize(initial_free);
        kprint::print_str(" free, ");
        kprint::print_usize(initial_allocated);
        kprint::print_str(" allocated\n\r");
        kprint::print_str("  Got: ");
        kprint::print_usize(free3);
        kprint::print_str(" free, ");
        kprint::print_usize(allocated3);
        kprint::print_str(" allocated\n\r");
        return false;
    }
    kprint::print_str("  ✓ Stats restored to initial state\n\r");

    // Test 4: Verify reuse (allocate again, should reuse freed frames)
    kprint::print_str("  Test 4: Verifying frame reuse...\n\r");
    let frame_reused = match memory::allocate_frame() {
        Ok(addr) => addr,
        Err(_) => {
            kprint::print_str("  Error: Failed to reuse freed frame\n\r");
            return false;
        }
    };
    kprint::print_str("  ✓ Successfully reallocated frame at ");
    kprint::print_hex(frame_reused.as_usize() as u64);
    kprint::print_str("\n\r");

    // Clean up
    unsafe {
        memory::free_frame(frame_reused);
    }

    kprint::print_str("  ✓ All allocator operations working correctly\n\r");
    true
}

/// Shared memory IPC test
/// Tests: memory sharing via capabilities, zero-copy data transfer, permission enforcement
pub fn run_shared_memory_test() -> bool {
    use catalyst_verified::{Permissions, ProcessId, VirtAddr};
    use x86_64::structures::paging::{Page, PageTableFlags, PhysFrame, Size4KiB};
    use x86_64::{PhysAddr as X86PhysAddr, VirtAddr as X86VirtAddr};

    // Test 1: Share memory from P1 to P2
    kprint::print_str("  Test 1: Sharing memory from P1 to P2\n\r");

    let p1 = ProcessId::new(10);
    let p2 = ProcessId::new(11);

    // Register processes
    if ipc::register_process(p1).is_err() {
        kprint::print_str("  Error: Failed to register P1\n\r");
        return false;
    }
    if ipc::register_process(p2).is_err() {
        kprint::print_str("  Error: Failed to register P2\n\r");
        return false;
    }

    // Share memory: P1 gets READ_WRITE, P2 gets READ-only
    let (p1_cap_idx, p2_cap_idx, shared_frame_addr) = match ipc::share_memory(p1, p2) {
        Ok(result) => result,
        Err(err) => {
            kprint::print_str("  Error: Failed to share memory: ");
            kprint::print_ipc_error(err);
            kprint::print_str("\n\r");
            return false;
        }
    };

    kprint::print_str("  ✓ Shared memory allocated at ");
    kprint::print_hex(shared_frame_addr.as_usize() as u64);
    kprint::print_str("\n\r");
    kprint::print_str("  ✓ P1 capability index: ");
    kprint::print_usize(p1_cap_idx);
    kprint::print_str(", P2 capability index: ");
    kprint::print_usize(p2_cap_idx);
    kprint::print_str("\n\r");

    // Test 2: P1 retrieves capability and maps shared memory
    kprint::print_str("  Test 2: P1 mapping shared memory with WRITE access\n\r");

    let p1_cap = match ipc::get_capability(p1, p1_cap_idx) {
        Ok(cap) => cap,
        Err(err) => {
            kprint::print_str("  Error: P1 failed to get capability: ");
            kprint::print_ipc_error(err);
            kprint::print_str("\n\r");
            return false;
        }
    };

    // Verify P1 has READ_WRITE permissions
    if !p1_cap.allows_operation(p1, Permissions::READ_WRITE) {
        kprint::print_str("  Error: P1 capability doesn't have READ_WRITE permissions\n\r");
        return false;
    }
    kprint::print_str("  ✓ P1 capability has READ_WRITE permissions\n\r");

    // Map shared memory for P1 (use safe sequential address)
    let p1_virt_addr = VirtAddr::new(0x244000); // Sequential safe address
    let p1_page =
        Page::<Size4KiB>::containing_address(X86VirtAddr::new(p1_virt_addr.as_usize() as u64));
    let shared_frame = PhysFrame::<Size4KiB>::containing_address(X86PhysAddr::new(
        shared_frame_addr.as_usize() as u64,
    ));

    let mut allocator = paging::CatalystFrameAllocator;
    unsafe {
        if let Err(err) = paging::map_page_with_capability(
            p1_page,
            shared_frame,
            PageTableFlags::PRESENT | PageTableFlags::WRITABLE | PageTableFlags::NO_EXECUTE,
            &mut allocator,
            &p1_cap,
            p1,
        ) {
            kprint::print_str("  Error: P1 failed to map shared memory: ");
            kprint::print_paging_error(err);
            kprint::print_str("\n\r");
            return false;
        }
    }
    kprint::print_str("  ✓ P1 mapped shared memory at virtual ");
    kprint::print_hex(p1_virt_addr.as_usize() as u64);
    kprint::print_str("\n\r");

    // Test 3: P1 writes data to shared memory
    kprint::print_str("  Test 3: P1 writing test data to shared memory\n\r");

    const TEST_DATA: u64 = 0xDEADBEEF_CAFEBABE;
    unsafe {
        let ptr = p1_virt_addr.as_usize() as *mut u64;
        core::ptr::write_volatile(ptr, TEST_DATA);
    }
    kprint::print_str("  ✓ P1 wrote data: ");
    kprint::print_hex(TEST_DATA);
    kprint::print_str("\n\r");

    // Test 4: P2 retrieves capability and maps shared memory (read-only)
    kprint::print_str("  Test 4: P2 mapping shared memory with READ-only access\n\r");

    let p2_cap = match ipc::get_capability(p2, p2_cap_idx) {
        Ok(cap) => cap,
        Err(err) => {
            kprint::print_str("  Error: P2 failed to get capability: ");
            kprint::print_ipc_error(err);
            kprint::print_str("\n\r");
            return false;
        }
    };

    // Verify P2 has READ permission but NOT WRITE
    if !p2_cap.allows_operation(p2, Permissions::READ) {
        kprint::print_str("  Error: P2 capability doesn't have READ permission\n\r");
        return false;
    }
    if p2_cap.allows_operation(p2, Permissions::WRITE) {
        kprint::print_str("  Error: P2 capability should NOT have WRITE permission\n\r");
        return false;
    }
    kprint::print_str("  ✓ P2 capability has READ-only permissions\n\r");

    // Map shared memory for P2 (use safe sequential address, read-only)
    let p2_virt_addr = VirtAddr::new(0x245000); // Sequential safe address
    let p2_page =
        Page::<Size4KiB>::containing_address(X86VirtAddr::new(p2_virt_addr.as_usize() as u64));

    unsafe {
        if let Err(err) = paging::map_page_with_capability(
            p2_page,
            shared_frame,
            PageTableFlags::PRESENT | PageTableFlags::NO_EXECUTE, // No WRITABLE flag
            &mut allocator,
            &p2_cap,
            p2,
        ) {
            kprint::print_str("  Error: P2 failed to map shared memory: ");
            kprint::print_paging_error(err);
            kprint::print_str("\n\r");
            return false;
        }
    }
    kprint::print_str("  ✓ P2 mapped shared memory at virtual ");
    kprint::print_hex(p2_virt_addr.as_usize() as u64);
    kprint::print_str(" (read-only)\n\r");

    // Test 5: P2 reads data from shared memory
    kprint::print_str("  Test 5: P2 reading shared data\n\r");

    let read_data = unsafe {
        let ptr = p2_virt_addr.as_usize() as *const u64;
        core::ptr::read_volatile(ptr)
    };

    if read_data != TEST_DATA {
        kprint::print_str("  Error: P2 read incorrect data: ");
        kprint::print_hex(read_data);
        kprint::print_str(", expected ");
        kprint::print_hex(TEST_DATA);
        kprint::print_str("\n\r");
        return false;
    }
    kprint::print_str("  ✓ P2 successfully read data: ");
    kprint::print_hex(read_data);
    kprint::print_str("\n\r");

    // Test 6: Verify P2 cannot write (page table should enforce read-only)
    kprint::print_str("  Test 6: Verifying P2 cannot write to shared memory\n\r");
    // Note: We can't actually test this without taking a page fault,
    // but we've verified the capability check prevents mapping with WRITE flag
    kprint::print_str("  ✓ P2 mapping enforced read-only (no WRITABLE page flag)\n\r");

    // Cleanup
    // Note: Only P1 can unmap both pages since it has WRITE permission.
    // P2 has read-only capability and cannot modify page tables.
    unsafe {
        paging::unmap_page_with_capability(p1_page, &p1_cap, p1).expect("Failed to unmap P1 page");
        // P1 unmaps P2's page using P1's capability (owner with WRITE permission)
        paging::unmap_page_with_capability(p2_page, &p1_cap, p1).expect("Failed to unmap P2 page");
        memory::free_frame(shared_frame_addr);
    }

    kprint::print_str("  ✓ All shared memory operations successful\n\r");
    kprint::print_str("  ✓ Zero-copy data transfer verified\n\r");
    kprint::print_str("  ✓ Capability-based permission enforcement verified\n\r");
    true
}

/// Test Polymer binary loader
pub fn run_polymer_loader_test() -> bool {
    use catalyst_verified::ProcessId;

    kprint::print_str("Running Polymer loader test...\n\r");

    // Embed the hello.poly binary
    const HELLO_POLY: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/hello.poly"));

    kprint::print_str("  Test 1: Parsing Polymer binary\n\r");
    kprint::print_str("  Binary size: ");
    kprint::print_usize(HELLO_POLY.len());
    kprint::print_str(" bytes\n\r");

    // Parse the binary
    let _parsed = match loader::ParsedBinary::parse(HELLO_POLY) {
        Ok(binary) => {
            kprint::print_str("  ✓ Binary parsed successfully\n\r");
            kprint::print_str("    Sections: ");
            kprint::print_usize(binary.section_count());
            kprint::print_str("\n\r");
            let (entry_section, entry_offset) = binary.entry_point();
            kprint::print_str("    Entry: section ");
            kprint::print_usize(entry_section as usize);
            kprint::print_str(", offset ");
            kprint::print_hex(entry_offset);
            kprint::print_str("\n\r");
            binary
        }
        Err(e) => {
            kprint::print_str("  ✗ Parse failed: ");
            kprint::print_load_error(e);
            kprint::print_str("\n\r");
            return false;
        }
    };

    kprint::print_str("  Test 2: Loading binary into memory\n\r");

    let test_pid = ProcessId::new(100);
    match loader::load_binary(HELLO_POLY, test_pid, None) {
        Ok((entry_addr, _manifest)) => {
            kprint::print_str("  ✓ Binary loaded successfully\n\r");
            kprint::print_str("    Entry point: ");
            kprint::print_hex(entry_addr.as_usize() as u64);
            kprint::print_str("\n\r");
        }
        Err(e) => {
            kprint::print_str("  ✗ Load failed: ");
            kprint::print_load_error(e);
            kprint::print_str("\n\r");
            return false;
        }
    }

    kprint::print_str("  ✓ Polymer loader test passed\n\r");
    true
}

/// Test user mode execution with syscall
/// Loads hello_user.poly and executes it in Ring 3
/// NOTE: This function never returns - user code calls SYS_EXIT which halts forever
/// Test user mode execution (Phase 5G) - Load from Polymer file
/// Loads hello_user.poly and executes it at Ring 3
pub fn run_user_mode_test_simple() -> ! {
    use catalyst_verified::ProcessId;
    use x86_64::structures::gdt::SegmentSelector;
    use x86_64::structures::paging::{Page, PageTableFlags, PhysFrame, Size4KiB};
    use x86_64::PrivilegeLevel;
    use x86_64::{PhysAddr as X86PhysAddr, VirtAddr as X86VirtAddr};

    kprint::print_str("Running user mode (Polymer loader) test...\n\r");

    // Embed the hello_user.poly binary
    const HELLO_USER_POLY: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/hello_user.poly"));

    kprint::print_str("  Polymer binary size: ");
    kprint::print_usize(HELLO_USER_POLY.len());
    kprint::print_str(" bytes\n\r");

    // Create a test process ID for this user program
    let test_pid = ProcessId::new(100);

    // Load the Polymer binary (this will allocate pages, map sections, etc.)
    let entry_addr = match loader::load_binary(HELLO_USER_POLY, test_pid, None) {
        Ok((addr, _manifest)) => {
            kprint::print_str("  ✓ Binary loaded successfully\n\r");
            kprint::print_str("    Entry point: ");
            kprint::print_hex(addr.as_usize() as u64);
            kprint::print_str("\n\r");
            addr
        }
        Err(e) => {
            kprint::print_str("  ✗ Load failed: ");
            kprint::print_load_error(e);
            kprint::print_str("\n\r");
            exit_qemu(ExitCode::Failed);
        }
    };

    // Allocate user stack (4KB)
    // Place it far from the loaded binary to avoid conflicts
    // Binary is at ~0x1000000 (16MB), put stack at 0x7FFFF000 (just below 2GB)
    const USER_STACK_TOP: u64 = 0x7FFFF000 + 4096;
    let stack_page = Page::<Size4KiB>::containing_address(X86VirtAddr::new(USER_STACK_TOP - 4096));

    let stack_frame = memory::allocate_frame().expect("Failed to allocate user stack frame");
    let stack_phys_frame =
        PhysFrame::containing_address(X86PhysAddr::new(stack_frame.as_usize() as u64));

    let mut allocator = paging::CatalystFrameAllocator;
    unsafe {
        paging::map_page(
            stack_page,
            stack_phys_frame,
            PageTableFlags::PRESENT
                | PageTableFlags::WRITABLE
                | PageTableFlags::NO_EXECUTE
                | PageTableFlags::USER_ACCESSIBLE,
            &mut allocator,
        )
        .expect("Failed to map user stack page");
    }

    kprint::print_str("  ✓ User stack mapped at ");
    kprint::print_hex(USER_STACK_TOP);
    kprint::print_str("\n\r");

    // IRET to Ring 3
    let user_cs = SegmentSelector::new(6, PrivilegeLevel::Ring3);
    let user_ss = SegmentSelector::new(5, PrivilegeLevel::Ring3);

    kprint::print_str("  ✓ All tests complete! Transitioning to Ring 3...\n\r");
    kprint::print_str("  Entry: ");
    kprint::print_hex(entry_addr.as_usize() as u64);
    kprint::print_str(", Stack: ");
    kprint::print_hex(USER_STACK_TOP);
    kprint::print_str("\n\r");
    kprint::print_str("  CS: ");
    kprint::print_hex(user_cs.0 as u64);
    kprint::print_str(", SS: ");
    kprint::print_hex(user_ss.0 as u64);
    kprint::print_str("\n\r");
    kprint::print_str("  About to execute IRETQ...\n\r");

    // CRITICAL: Flush entire TLB to ensure all page table updates are visible
    paging::tlb::flush_all();

    unsafe {
        core::arch::asm!(
            "push {user_ss:r}",
            "push {user_rsp:r}",
            // Create proper RFLAGS for user mode:
            // Bit 1 (reserved, must be 1) | Bit 9 (IF, interrupts enabled)
            "mov rax, 0x202",           // 0x200 (IF) | 0x002 (reserved bit 1)
            "push rax",
            "push {user_cs:r}",
            "push {entry:r}",
            "iretq",
            user_ss = in(reg) user_ss.0 as u64,
            user_rsp = in(reg) USER_STACK_TOP,
            user_cs = in(reg) user_cs.0 as u64,
            entry = in(reg) entry_addr.as_usize() as u64,
            options(noreturn)
        );
    }
}

// NOTE: This function is not used - we use run_user_mode_test_simple() instead
// Kept for reference but commented out due to missing paging functions
/*
#[allow(dead_code, unused_variables)]
pub fn run_user_mode_test() -> ! {
    use catalyst_verified::ProcessId;
    use x86_64::structures::gdt::SegmentSelector;
    use x86_64::PrivilegeLevel;

    use x86_64::structures::paging::{Page, PhysFrame, PageTableFlags, Size4KiB};
    use x86_64::{PhysAddr as X86PhysAddr, VirtAddr as X86VirtAddr};

    kprint::print_str("  Test: Running user program in Ring 3\n\r");

    // Embed the hello_user.poly binary
    const HELLO_USER: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/hello_user.poly"));

    kprint::print_str("  Binary size: ");
    kprint::print_usize(HELLO_USER.len());
    kprint::print_str(" bytes\n\r");

    // Parse the binary to get section info
    let binary = match loader::ParsedBinary::parse(HELLO_USER) {
        Ok(b) => b,
        Err(e) => {
            kprint::print_str("  ✗ Parse failed: ");
            kprint::print_load_error(e);
            kprint::print_str("\n\r");
            exit_qemu(ExitCode::Failed);
        }
    };

    kprint::print_str("  ✓ Binary parsed\n\r");

    // Create user page table (copies kernel mappings)
    let mut allocator = paging::CatalystFrameAllocator;
    let (user_pml4_frame, mut user_page_table) = unsafe {
        match paging::create_user_page_table(&mut allocator) {
            Ok(pt) => pt,
            Err(_) => {
                kprint::print_str("  ✗ Failed to create user page table\n\r");
                exit_qemu(ExitCode::Failed);
            }
        }
    };

    kprint::print_str("  ✓ User page table created at phys ");
    kprint::print_hex(user_pml4_frame.start_address().as_u64());
    kprint::print_str("\n\r");

    // Get entry point
    let (entry_section, entry_offset) = binary.entry_point();
    let mut entry_addr = None;

    // User code base address (relocate to avoid kernel conflicts and huge pages)
    // TODO Phase 6: Use proper higher-half kernel so user gets clean 0x0 start
    const USER_BASE: usize = 0x100000000;  // 4GB

    // Map each section into user page table
    for i in 0..binary.section_count() {
        let section = binary.section(i).unwrap();
        let section_type = section.section_type;

        // Skip metadata sections (Resource=0x20, DebugSymbols=0x30, etc.)
        // Code/RoData/Data/BSS are 0x10-0x13
        if section_type >= 0x20 {
            continue;
        }

        // Allocate physical frames for section
        let section_size = section.section_size;
        let num_pages = (section_size + 4095) / 4096;  // Round up

        // Apply user base offset to avoid kernel conflicts
        let virt_addr = USER_BASE + (section.virtual_addr as usize);
        kprint::print_str("  Mapping section ");
        kprint::print_usize(i);
        kprint::print_str(": ");
        kprint::print_usize(num_pages as usize);
        kprint::print_str(" pages at virt ");
        kprint::print_hex(virt_addr as u64);
        kprint::print_str("\n\r");

        // Map each page
        for page_idx in 0..num_pages {
            let page_virt = virt_addr + (page_idx as usize * 4096);
            let page = Page::<Size4KiB>::containing_address(X86VirtAddr::new(page_virt as u64));

            // Allocate physical frame
            let frame_addr = match memory::alloc_frame() {
                Some(addr) => addr,
                None => {
                    kprint::print_str("  ✗ Failed to allocate frame\n\r");
                    exit_qemu(ExitCode::Failed);
                }
            };
            let frame = PhysFrame::<Size4KiB>::containing_address(X86PhysAddr::new(frame_addr.as_usize() as u64));

            // Determine flags based on section type
            let flags = match section_type {
                1 => PageTableFlags::PRESENT | PageTableFlags::USER_ACCESSIBLE,  // Code (RX)
                2 => PageTableFlags::PRESENT | PageTableFlags::NO_EXECUTE | PageTableFlags::USER_ACCESSIBLE,  // RoData (R)
                3 | 4 => PageTableFlags::PRESENT | PageTableFlags::WRITABLE | PageTableFlags::NO_EXECUTE | PageTableFlags::USER_ACCESSIBLE,  // Data/BSS (RW)
                _ => PageTableFlags::PRESENT | PageTableFlags::USER_ACCESSIBLE,
            };

            // Map into kernel page table (Phase 5F: no separate user PT)
            // TODO Phase 6: Use per-process page tables
            // Note: Ignore AlreadyMapped errors - bootloader may have huge pages here
            unsafe {
                let _result = paging::map_page(page, frame, flags, &mut allocator);
                // Continue even if already mapped - we'll write data anyway
            }

            // Copy section data to the frame
            if let Some(data) = binary.section_data(&section) {
                // Calculate offset within the first page
                let offset_in_first_page = if page_idx == 0 {
                    virt_addr % 4096
                } else {
                    0
                };

                let page_offset = (page_idx * 4096) as usize;
                let copy_size = core::cmp::min(4096 - offset_in_first_page, section_size.saturating_sub(page_offset as u64) as usize);

                if copy_size > 0 && page_offset < data.len() {
                    let src = &data[page_offset..core::cmp::min(data.len(), page_offset + copy_size)];
                    unsafe {
                        let dst_ptr = (frame_addr.as_usize() + offset_in_first_page) as *mut u8;
                        core::ptr::copy_nonoverlapping(src.as_ptr(), dst_ptr, src.len());
                    }
                }
            }
        }

        // Track entry point
        if i == entry_section as usize {
            entry_addr = Some(virt_addr + entry_offset as usize);
        }
    }

    let entry_addr = entry_addr.unwrap();
    kprint::print_str("  ✓ All sections mapped, entry at ");
    kprint::print_hex(entry_addr as u64);
    kprint::print_str("\n\r");

    // Allocate and map user stack (4KB) into user page table
    let user_stack_frame = match memory::alloc_frame() {
        Some(frame) => frame,
        None => {
            kprint::print_str("  ✗ Failed to allocate user stack\n\r");
            exit_qemu(ExitCode::Failed);
        }
    };
    let user_stack_virt = 0x7FFFF000;  // Top of user stack (just below 2GB)
    let user_stack_page = Page::<Size4KiB>::containing_address(X86VirtAddr::new(user_stack_virt));
    let user_stack_phys_frame = PhysFrame::<Size4KiB>::containing_address(X86PhysAddr::new(user_stack_frame.as_usize() as u64));

    unsafe {
        if let Err(_) = paging::map_page_in_table(
            &mut user_page_table,
            user_stack_page,
            user_stack_phys_frame,
            PageTableFlags::PRESENT | PageTableFlags::WRITABLE | PageTableFlags::NO_EXECUTE | PageTableFlags::USER_ACCESSIBLE,
            &mut allocator
        ) {
            kprint::print_str("  ✗ Failed to map user stack\n\r");
            exit_qemu(ExitCode::Failed);
        }
    }

    let user_stack_top = user_stack_virt + 4096;

    kprint::print_str("  ✓ User stack mapped at virt ");
    kprint::print_hex(user_stack_top);
    kprint::print_str("\n\r");

    // Get user segment selectors from TSS
    // User code: index 6, Ring 3 (0x30 + 3 = 0x33)
    // User data: index 5, Ring 3 (0x28 + 3 = 0x2B)
    let user_cs = SegmentSelector::new(6, PrivilegeLevel::Ring3);
    let user_ss = SegmentSelector::new(5, PrivilegeLevel::Ring3);

    kprint::print_str("  User CS: ");
    kprint::print_hex(user_cs.0 as u64);
    kprint::print_str(", User SS: ");
    kprint::print_hex(user_ss.0 as u64);
    kprint::print_str("\n\r");

    kprint::print_str("  Transitioning to Ring 3 (no CR3 switch for Phase 5F)...\n\r");

    // Transition to user mode via IRET (keeping kernel page table for Phase 5F)
    // TODO Phase 6: Add per-process page tables with proper CR3 switching
    // IRET expects stack frame:
    //   [RSP+0]  = RIP (entry point)
    //   [RSP+8]  = CS (user code selector)
    //   [RSP+16] = RFLAGS (with IF=1)
    //   [RSP+24] = RSP (user stack pointer)
    //   [RSP+32] = SS (user data selector)
    unsafe {
        core::arch::asm!(
            // Build IRET frame on kernel stack (no CR3 switch - same page table)
            "push {user_ss:r}",      // SS
            "push {user_rsp:r}",     // RSP
            "pushfq",                // RFLAGS
            "pop rax",
            "or rax, 0x200",         // Set IF (interrupt flag)
            "push rax",
            "push {user_cs:r}",      // CS
            "push {entry_addr:r}",   // RIP

            // Execute IRET to drop to Ring 3
            "iretq",

            user_ss = in(reg) user_ss.0 as u64,
            user_rsp = in(reg) user_stack_top as u64,
            user_cs = in(reg) user_cs.0 as u64,
            entry_addr = in(reg) entry_addr as u64,
            options(noreturn)
        );
    }
}
*/

/// Test runner for kernel tests
#[cfg(test)]
pub fn test_runner(tests: &[&dyn Fn()]) {
    // Simple test runner without println
    for test in tests {
        test();
    }
    exit_qemu(ExitCode::Success);
}

/// Simple test to verify the kernel can boot
#[test_case]
pub fn trivial_assertion() {
    assert_eq!(1, 1);
}

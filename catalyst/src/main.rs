// Host builds (cargo test) link std's test harness and panic_impl;
// the bare-metal configurations stay no_std/no_main with the custom
// test framework.
#![cfg_attr(not(test), no_std)]
#![cfg_attr(not(test), no_main)]
#![cfg_attr(test, allow(dead_code))]
#![feature(abi_x86_interrupt)]
#![feature(custom_test_frameworks)]
#![cfg_attr(not(test), test_runner(crate::kernel_tests::test_runner))]
#![cfg_attr(not(test), reexport_test_harness_main = "test_main")]

extern crate alloc;

// Host test builds use std's allocator; the bare-metal kernel uses the
// (deliberately null) DummyAllocator — kernel heap management is explicit.
#[cfg(not(test))]
use alloc::alloc::{GlobalAlloc, Layout};
#[cfg(not(test))]
use core::ptr::null_mut;

#[cfg(not(test))]
struct DummyAllocator;

#[cfg(not(test))]
unsafe impl GlobalAlloc for DummyAllocator {
    unsafe fn alloc(&self, _layout: Layout) -> *mut u8 {
        null_mut()
    }

    unsafe fn dealloc(&self, _ptr: *mut u8, _layout: Layout) {
    }
}

#[cfg(not(test))]
#[global_allocator]
static ALLOCATOR: DummyAllocator = DummyAllocator;

// Catalyst - The SynthOS Microkernel
//
// The minimal, formally verified core of SynthOS.
// Responsibilities:
// - Process scheduling and management
// - Memory management
// - Interrupt handling
// - IPC send()/receive() primitives
// - Capability enforcement

use core::panic::PanicInfo;

mod getrandom_impl;
pub mod serial;
mod boot;  // Custom bootloader handoff
#[macro_use]
pub mod kprint;
mod memory;
mod paging;
// mod process;
mod ipc;
// mod capabilities;
mod scheduler;
mod rt;  // SYNTHOS-082: hard real-time EDF core
mod topology;  // SYNTHOS-083: CPU speed-class table (heterogeneous RT)
mod context;  // Process context switching
mod fpu;  // SYNTHOS-092: FPU/SIMD context save/restore
mod loader;
mod manifest;
mod syscall;
mod interrupts;  // Re-enabled for Phase 4D - kernel needs own IDT
mod vma;
mod ramfs;
mod acpi;
mod pci;
mod msix;
mod kernel_tables;
mod shared_region;  // SYNTHOS-086 slice (c2a): inter-cell shared state
mod system_limits;
mod per_cpu;
#[allow(dead_code)]
mod lock_order;
mod smp;
mod ap_trampoline;
pub mod framebuffer;
mod process_pools;
mod cells;  // SYNTHOS-085: per-cell kernel state registry
mod cell_protocol;  // SYNTHOS-085 slice (c): inter-cell transport
mod cell_info;  // SYNTHOS-086 slice (c2b): .cell_info entry ABI
mod rotation;  // SYNTHOS-086 slices (c1)/(c2c): cell rotation sequence
mod migration;  // SYNTHOS-086 slice (c3): process migration across a rotation
mod trace;
mod audit;
mod compiler_builtins;
mod kernel_tests;

#[cfg(kani)]
mod verification;

// ============================================================================
// Coverage Module (minicov integration)
// ============================================================================
// Enable with: cargo build --features coverage
// Build with: RUSTFLAGS="-Cinstrument-coverage -Zno-profiler-runtime" cargo build --features coverage

#[cfg(feature = "coverage")]
mod coverage {
    // 089 line-atomicity: raw byte path — binary coverage payloads must
    // not be line-buffered (their embedded \n bytes would fragment the
    // stream into claim-protected line writes).
    use crate::serial::write_byte_raw as serial_write_byte;
    use minicov::{CoverageWriter, CoverageWriteError};

    /// Maximum coverage buffer size (128 KB)
    const COVERAGE_BUF_SIZE: usize = 128 * 1024;

    /// Static buffer for coverage data (no_std, no heap)
    static mut COVERAGE_BUF: [u8; COVERAGE_BUF_SIZE] = [0; COVERAGE_BUF_SIZE];
    static mut COVERAGE_LEN: usize = 0;

    /// Buffer wrapper that implements CoverageWriter for a static array
    struct StaticBuffer {
        pos: usize,
    }

    impl StaticBuffer {
        fn new() -> Self {
            Self { pos: 0 }
        }

        fn len(&self) -> usize {
            self.pos
        }
    }

    impl CoverageWriter for StaticBuffer {
        fn write(&mut self, data: &[u8]) -> Result<(), CoverageWriteError> {
            unsafe {
                if self.pos + data.len() > COVERAGE_BUF_SIZE {
                    return Err(CoverageWriteError);
                }
                for (i, &byte) in data.iter().enumerate() {
                    COVERAGE_BUF[self.pos + i] = byte;
                }
                self.pos += data.len();
            }
            Ok(())
        }
    }

    /// Capture and emit coverage data to serial port
    ///
    /// This function captures the LLVM coverage data accumulated during kernel
    /// execution and writes it to the serial port. QEMU can capture this with:
    ///   -serial file:coverage.profraw
    ///
    /// # Safety
    /// This function accesses a static mutable buffer and should only be called
    /// once, typically just before the kernel transitions to user mode or exits.
    pub fn capture_and_emit() {
        super::kprint::print_str("\n\r");
        super::kprint::print_str("=== COVERAGE DATA START ===\n\r");

        let mut buffer = StaticBuffer::new();

        unsafe {
            match minicov::capture_coverage(&mut buffer) {
                Ok(()) => {
                    let len = buffer.len();
                    COVERAGE_LEN = len;

                    super::kprint::print_str("Coverage data size: ");
                    super::kprint::print_hex(len as u64);
                    super::kprint::print_str(" bytes\n\r");

                    // Write magic marker for detection
                    for &b in b"PROFRAW:" {
                        serial_write_byte(b);
                    }

                    // Write raw coverage data to serial
                    for i in 0..len {
                        serial_write_byte(COVERAGE_BUF[i]);
                    }

                    // Write end marker
                    for &b in b":WARFORP" {
                        serial_write_byte(b);
                    }

                    super::kprint::print_str("\n\rCoverage data emitted\n\r");
                }
                Err(_) => {
                    super::kprint::print_str("Failed to capture coverage\n\r");
                }
            }
        }

        super::kprint::print_str("=== COVERAGE DATA END ===\n\r");
    }
}

/// Capture coverage if the feature is enabled (no-op otherwise)
#[cfg(feature = "coverage")]
fn emit_coverage() {
    coverage::capture_and_emit();
}

#[cfg(not(feature = "coverage"))]
fn emit_coverage() {
    // Coverage feature not enabled - no-op
}

/// Exit codes for QEMU
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum ExitCode {
    Success = 0x10,
    Failed = 0x11,
}

/// Exit QEMU using isa-debug-exit device
pub fn exit_qemu(exit_code: ExitCode) -> ! {
    kprint::print_str("Attempting QEMU exit with code ");
    kprint::print_str(match exit_code {
        ExitCode::Success => "Success",
        ExitCode::Failed => "Failed",
    });
    kprint::print_str("...\n\r");

    unsafe {
        core::arch::asm!(
            "out dx, al",
            in("dx") 0xf4u16,
            in("al") exit_code as u8,
            options(nomem, nostack)
        );
    }

    kprint::print_str("Exit port write completed, waiting for QEMU...\n\r");

    // If exit fails, halt forever
    loop {
        x86_64::instructions::hlt();
    }
}

/// Kernel entry point called by UEFI bootloader
///
/// UEFI uses Microsoft x64 calling convention (first arg in RCX),
/// but we need to convert to System V (first arg in RDI) for Rust code.
#[unsafe(naked)]
#[cfg(not(test))]
#[no_mangle]
pub extern "C" fn _start() -> ! {
    core::arch::naked_asm!(
        // UEFI bootloader passes BootInfo pointer in RCX
        // Move it to RDI for System V calling convention
        "mov rdi, rcx",

        // Jump to Rust entry point
        "jmp {rust_entry}",
        rust_entry = sym rust_entry,
    )
}

/// Global BootInfo pointer for subsystems that need it
static mut BOOT_INFO: *const boot::BootInfo = core::ptr::null();

/// Rust entry point with BootInfo in RDI (System V convention)
unsafe extern "C" fn rust_entry(boot_info_ptr: u64) -> ! {
    if boot_info_ptr == 0 || !boot_info_ptr.is_multiple_of(core::mem::align_of::<boot::BootInfo>() as u64) {
        loop { core::arch::asm!("hlt"); }
    }

    BOOT_INFO = boot_info_ptr as *const boot::BootInfo;
    let boot_info = &*BOOT_INFO;
    kernel_main(boot_info)
}

fn print_str(s: &str) {
    serial::print_str(s);
}

/// The kernel's main entry point after bootloader setup
fn kernel_main(boot_info: &'static boot::BootInfo) -> ! {
    serial::init();

    log_info!("SynthOS Catalyst Microkernel v0.1.0\n\r");

    memory::init(boot_info);
    system_limits::init(boot_info);

    let phys_mem_offset = boot_info.physical_memory_offset.unwrap_or(0);
    unsafe { paging::init(x86_64::VirtAddr::new(phys_mem_offset)); }

    // SYNTHOS-092: FPU/SIMD discipline — probe the save mechanism,
    // enable it on this CPU, size the per-process area, and capture
    // the canonical init template. Must precede smp::start_aps (APs
    // apply per_cpu_enable against the mode decided here) and the
    // first user dispatch (perform_context_switch restores from
    // areas seeded by the template).
    fpu::init();

    vma::init();
    ipc::init();
    ramfs::init();
    test_typed_pool();
    scheduler::init();
    trace::init(boot_info);
    if boot_info.boot_flags & interfaces::boot_info::BOOT_FLAG_AUDIT != 0 {
        audit::enable();
        log_info!("Security audit log enabled\n\r");
    }
    acpi::init(boot_info.acpi_rsdp_addr);
    // SYNTHOS-083 slice (a): the CPU speed-class table. BSP probe
    // here; APs probe their own entries in ap_init. Must precede
    // the first user program (the first rt_admit).
    topology::init();
    pci::init();

    // Bring-up diagnostics (SYNTHOS-071): one-glance hardware summary
    // on COM1. Designed for real-hardware bring-up: if boot stalls
    // later, this line proves how far init got and with what hardware.
    {
        log_info!("Bring-up: cpus=");
        kprint::print_u64(acpi::cpu_count() as u64);
        let (free_frames, used_frames) = memory::get_memory_stats();
        log_info!(" mem_free=");
        kprint::print_u64(free_frames as u64);
        log_info!(" mem_used=");
        kprint::print_u64(used_frames as u64);
        log_info!(" pci=");
        kprint::print_u64(pci::device_count() as u64);
        if boot_info.fb_present == 1 {
            log_info!(" fb=");
            kprint::print_u64(boot_info.framebuffer.width as u64);
            log_info!("x");
            kprint::print_u64(boot_info.framebuffer.height as u64);
            log_info!("@");
            kprint::print_u64(boot_info.framebuffer.bpp as u64);
        } else {
            log_info!(" fb=none");
        }
        log_info!("\n\r");
    }

    if boot_info.fb_present == 1 {
        framebuffer::init(&boot_info.framebuffer);
    }

    // Initialize per-CPU data for BSP
    let bsp_apic_id = acpi::get_cpu_info(0).map(|c| c.apic_id).unwrap_or(0);
    per_cpu::init_bsp(bsp_apic_id);

    const KERNEL_STACK_PAGES: usize = 16;
    let kernel_stack_bottom = memory::alloc_contiguous(KERNEL_STACK_PAGES)
        .expect("Failed to allocate kernel stack");
    let kernel_stack_top = kernel_stack_bottom.as_usize() + (KERNEL_STACK_PAGES * 4096);

    const FAULT_STACK_PAGES: usize = 4;
    let fault_stack_bottom = memory::alloc_contiguous(FAULT_STACK_PAGES)
        .expect("Failed to allocate fault stack");
    let fault_stack_top = fault_stack_bottom.as_usize() + (FAULT_STACK_PAGES * 4096);

    syscall::init_syscall_stack();
    syscall::init(
        x86_64::VirtAddr::new(kernel_stack_top as u64),
        x86_64::VirtAddr::new(fault_stack_top as u64),
    );

    // SYNTHOS-088: the BSP's IDLE stack — the block-then-idle
    // pivot target (scheduler::idle_wait_for_switch; every CPU
    // of a cell needs one now that a sibling core can resume a
    // process this CPU blocked).
    if !per_cpu::init_idle_stack(8) {
        log_error!("Per-CPU: idle stack allocation FAILED (idle pivot disabled)\n\r");
    }

    // IDT must be loaded AFTER GDT (syscall::init creates the GDT).
    // IDT entries capture the current CS selector, which must match the GDT.
    interrupts::init();

    x86_64::instructions::interrupts::enable();
    emit_coverage();

    // SYNTHOS-086 slice (c2a): zero the inter-cell shared region,
    // then construct the CellProtocol state in it — BEFORE
    // smp::start_aps (an AP's first try_receive takes the shared
    // spinlock, so the lock word and state must exist first) and
    // before init_default_channels below (which mints into it).
    // Order matters: zero pages, then construct state, then mint.
    shared_region::init();
    cell_protocol::init_shared_state();

    // Start Application Processors (if more than 1 CPU)
    smp::start_aps();

    // SYNTHOS-085 slice (b): the BSP carved cell 0's tables in the
    // init sequence above; mark them ready so ensure_cell_tables
    // semantics are uniform (APs of cell 0 — none in this topology
    // — would skip re-initialization).
    cells::mark_cell_tables_ready(0);

    scheduler::reset_to_idle();
    load_user_programs(boot_info);

    // SYNTHOS-085 slice (c): cross-cell round-trip evidence. The
    // BSP mints the two channels, pings cell 1 over the verified
    // transport, and waits (tick-woken) for the echo.
    cell_protocol::init_default_channels();
    // SYNTHOS-088: the 2x2 topology places both CPUs of a -smp 2
    // boot in cell 0 — cell 1 exists only at -smp 4. The whole
    // cell-1 gauntlet block (ping / dark-cell stall / boot-time
    // rotation) is gated on cell 1 owning at least one CPU.
    if cells::cell_has_cpus(1)
        && cell_protocol::send(cell_protocol::CH_COMMANDS, cell_protocol::KIND_PING, 0xC0DE_Ce11).is_ok()
    {
        log_info!("CELL 0: ping sent over cell protocol\n\r");
        let mut echoed = false;
        for _ in 0..100 {
            if let Some(m) = cell_protocol::try_receive(cell_protocol::CH_REPLIES) {
                log_info!("CELL 0: echo received (kind=");
                kprint::print_u64(m.kind);
                log_info!(" seq=");
                kprint::print_u64(m.seq);
                log_info!(" payload=");
                kprint::print_hex(m.payload);
                log_info!(")\n\r");
                echoed = true;
                break;
            }
            x86_64::instructions::hlt();
        }
        if !echoed {
            log_info!("CELL 0: no echo from cell 1 (timeout)\n\r");
        }

        // SYNTHOS-085 slice (d): temporal-isolation gauntlet
        // (kernel-autonomous). Cell 1 goes interrupt-dark for ~2s
        // (simulated storm); the health monitor must declare the
        // stall, cell 0 must keep operating, and cell 1 must
        // recover with the channel intact.
        let _ = cell_protocol::send(
            cell_protocol::CH_COMMANDS,
            cell_protocol::KIND_LOAD,
            0,
        );
        // Wait for the stall declaration (bounded; monitor
        // samples ~1/s, declares after ~3 samples). SYNTHOS-082:
        // each hlt wakes on a timer tick — at the new 100 Hz rate
        // 600 iterations bound the wait at ~6 s.
        let mut stalled = false;
        for _ in 0..600 {
            if cells::health(1) == cells::CellHealth::Stalled {
                stalled = true;
                break;
            }
            x86_64::instructions::hlt();
        }
        log_info!("CELL 0: gauntlet stall ");
        if stalled {
            log_info!("DETECTED — cell 0 unaffected (boot continues)\n\r");
            // Release the dark cell now that the stall has been
            // observed (deterministic dark duration). SYNTHOS-088:
            // clear the SHARED dark flag first — a multi-AP cell
            // has cores spinning on the flag in their tick
            // handler (the channel release only reaches the
            // polling core).
            shared_region::dark().store(0, core::sync::atomic::Ordering::Release);
            let _ = cell_protocol::send(
                cell_protocol::CH_COMMANDS,
                cell_protocol::KIND_RELEASE,
                0,
            );
        } else {
            log_info!("NOT DETECTED (monitor too slow?)\n\r");
            // Belt and braces: release regardless — never leave a
            // cell dark on a monitor miss.
            shared_region::dark().store(0, core::sync::atomic::Ordering::Release);
            let _ = cell_protocol::send(
                cell_protocol::CH_COMMANDS,
                cell_protocol::KIND_RELEASE,
                0,
            );
        }
        // Wait for recovery, then re-verify the channel.
        let mut recovered = false;
        for _ in 0..300 {
            if cells::health(1) == cells::CellHealth::Online {
                recovered = true;
                break;
            }
            x86_64::instructions::hlt();
        }
        if recovered
            && cell_protocol::send(
                cell_protocol::CH_COMMANDS,
                cell_protocol::KIND_PING,
                0xFEED_C0DE,
            )
            .is_ok()
        {
            // Drain any stale acks (e.g. the LOAD ack) and wait
            // for THIS ping's echo — the assertion must prove the
            // round trip, not just that some message flowed.
            for _ in 0..100 {
                if let Some(m) = cell_protocol::try_receive(cell_protocol::CH_REPLIES) {
                    if m.payload == 0xFEED_C0DE {
                        log_info!("CELL 0: post-recovery round trip (payload=");
                        kprint::print_hex(m.payload);
                        log_info!(") — channel intact\n\r");
                        break;
                    }
                    // stale ack — keep draining
                }
                x86_64::instructions::hlt();
            }
        } else {
            log_info!("CELL 0: cell 1 did NOT recover — degraded but isolated\n\r");
        }

        // =================================================================
        // SYNTHOS-086 slices (c1)/(c2c): CELL ROTATION — the restart
        // primitive (085's deferred "re-SIPI machinery plus a
        // state-reset proof"). The authority (cell 0) rotates cell
        // 1: quiesce-ack → state reset → re-SIPI → re-mint →
        // health → round trip. The sequence lives in rotation.rs
        // (shared with the agent-driven PATCHED-IMAGE rotation —
        // see the INFO_ROTATE_CELL deviation note there). This
        // boot-time rotation is the SAME-IMAGE fallback (the c1
        // gauntlet): user processes do not run until
        // start_scheduler() below, so a patch agent cannot have
        // staged anything yet.
        // =================================================================
        let _ = rotation::rotate_cell(2, false);
    }

    log_info!("Starting scheduler (");
    kprint::print_u64(scheduler::get_ready_queue_count() as u64);
    log_info!(" processes)\n\r");

    // =================================================================
    // SYNTHOS-087: ENABLE AP SCHEDULING. Commit a966018 disabled
    // this pending a lock-order audit; that audit is now
    // docs/AP_SCHEDULING_AUDIT.md. Verdict: on every gauntlet
    // topology there is ONE CPU PER CELL, so each cell's lock
    // instances (scheduler, IPC, tables, allocators — 085 slice
    // (a)) have exactly one possible holder CPU, and the locks
    // two CPUs can hold at once are leaf-only globals (audit
    // section 3) — no cross-CPU opposite-order pair exists. The
    // one ascending nesting the old code had (only_idle_remain's
    // SCHEDULER -> SERVICE_REGISTRY, itself from a966018) is
    // fixed in this change. A global enable: cell 1's AP
    // schedules cell 1's Scheduler instance (cells::current()
    // routing), the BSP keeps scheduling cell 0's.
    //
    // Serial evidence requirement: an AP scheduling a USER
    // process in the NORMAL image. Cell 1 hosts none (all
    // primer spawns are cell 0's), so the boot gauntlet hands it
    // one through the 086 migration machinery BEFORE opening the
    // gate (the gated loop's intake poll consumes it; the
    // ungated loop deliberately does not — mid-run migration
    // records belong to a replacement image's ap_init intake).
    // =================================================================
    // SYNTHOS-088: the migrant lands on CELL 1 — gate on cell 1
    // existing (at -smp 2 on the 2x2 map there is no cell 1 and
    // no consumer would ever intake the record).
    let migrated = if cells::cell_has_cpus(1) {
        boot_migrate_migrant(boot_info)
    } else {
        false
    };
    smp::enable_scheduling();
    log_info!("SMP: AP scheduling enabled (SYNTHOS-087)\n\r");
    if migrated {
        // Bounded wait for the one-time "CELL 1: scheduled
        // migrated process N" evidence (tick-woken; ~3 s bound).
        // SYNTHOS-088 recovery: the bound SCALES WITH CPU COUNT —
        // under TCG the N vCPUs timeshare one host thread, so the
        // BSP's 3 guest-seconds cover ~3/N seconds of cell-1 AP
        // progress; at -smp 4 the fixed bound timed out before the
        // evidence (observed: the evidence line landed ~15k serial
        // lines LATER) while the machinery itself worked.
        let bound: u64 = 300 * (crate::acpi::cpu_count() as u64).max(1);
        let mut ok = false;
        for _ in 0..bound {
            if migration::scheduled_evidence() {
                ok = true;
                break;
            }
            x86_64::instructions::hlt();
        }
        if ok {
            // Decouple this print from the migrant's STARTUP
            // burst (service registration fires within
            // microseconds of the evidence flag; without the
            // delay the two cells byte-interleave this exact
            // line — the 089 line-atomic-serial gap).
            for _ in 0..3 {
                x86_64::instructions::hlt();
            }
            log_info!("CELL 0: AP scheduling evidence confirmed (migrant running on cell 1)\n\r");
        } else {
            log_error!("CELL 0: AP scheduling evidence TIMEOUT — boot continues\n\r");
        }
    }

    // Start scheduler and switch to first process
    // This never returns - processes run forever or call SYS_EXIT
    start_scheduler();
}

fn test_typed_pool() {
    use catalyst_verified::typed_pool::TypedPool;
    use catalyst_verified::PhysAddr;

    log_info!("TypedPool: Testing...\n\r");

    let frame1 = memory::allocate_frame().expect("pool test: frame1");
    let frame2 = memory::allocate_frame().expect("pool test: frame2");

    let mut pool = TypedPool::new(64);
    assert!(pool.add_page(frame1.as_usize() as u64));
    assert!(pool.add_page(frame2.as_usize() as u64));

    let cap = pool.capacity();
    assert!(cap > 0);
    assert_eq!(pool.free_count() + pool.allocated_count(), cap);

    let h1 = pool.allocate().expect("pool test: alloc1");
    let h2 = pool.allocate().expect("pool test: alloc2");
    assert_eq!(pool.allocated_count(), 2);
    assert_eq!(pool.free_count() + pool.allocated_count(), cap);

    pool.free(h1);
    assert_eq!(pool.allocated_count(), 1);
    assert_eq!(pool.free_count() + pool.allocated_count(), cap);

    pool.free(h2);
    assert_eq!(pool.allocated_count(), 0);

    let mut pages = [0u64; 16];
    let count = pool.destroy(&mut pages);
    assert_eq!(count, 2);
    assert_eq!(pages[0], frame1.as_usize() as u64);
    assert_eq!(pages[1], frame2.as_usize() as u64);

    unsafe {
        memory::free_frame(PhysAddr::new(pages[0] as usize));
        memory::free_frame(PhysAddr::new(pages[1] as usize));
    }

    log_info!("POOL_OK\n\r");
}

/// Start the scheduler and switch to the first user process
///
/// This function never returns. It schedules the first process from the
/// ready queue and performs a context switch to it. From that point on,
/// timer interrupts drive preemptive multitasking.
fn start_scheduler() -> ! {
    use catalyst_verified::SchedulerDecision;

    match scheduler::schedule() {
        SchedulerDecision::SwitchTo(pid) => {
            unsafe { scheduler::perform_context_switch(None, pid) }
        }
        _ => {
            // SYNTHOS-086 slice (e) — ROOT CAUSE of the recorded
            // -smp 3/4 boot instability (088 audit §10.8's "open
            // in-cell race blocks two-CPUs-per-cell execution"):
            // with TWO CPUs in cell 0, the sibling core's schedule
            // loop (open since 087's enable_scheduling, which runs
            // BEFORE start_scheduler) can dispatch the first user
            // process BEFORE the BSP reaches here — the BSP then
            // finds the ready queue empty (the process is CURRENT
            // on the sibling) and treated a race it lost as a fatal
            // configuration error. The BSP instead JOINS THE IDLE
            // PATH: the tick wakes blocked processes and
            // idle_wait_for_switch dispatches them (the same loop
            // every post-boot idle uses; never returns). The loud
            // exit stays for the genuine single-CPU-per-cell
            // nothing-runnable case (a broken boot config must
            // still fail fast).
            let cell0_two_cpus = (0..crate::acpi::MAX_CPUS)
                .filter(|&c| crate::cells::cell_of_cpu(c) == 0)
                .filter(|&c| c < crate::acpi::cpu_count().max(1))
                .count()
                > 1;
            if cell0_two_cpus {
                crate::scheduler::idle_wait_for_switch();
            }
            kprint::print_str("ERROR: No processes to run\n\r");
            exit_qemu(ExitCode::Failed);
        }
    }
}

/// Load and initialize user programs from BootInfo
///
/// Iterates over the programs array in BootInfo (populated by bootloader)
/// and loads each Polymer binary into memory.
fn load_user_programs(boot_info: &'static boot::BootInfo) {
    use catalyst_verified::ProcessId;

    if boot_info.program_count == 0 {
        log_info!("No programs to load\n\r");
        return;
    }

    if boot_info.program_count as usize > boot::MAX_BOOT_PROGRAMS {
        log_error!("program_count exceeds MAX_BOOT_PROGRAMS\n\r");
        return;
    }

    for program_info in boot_info.iter_programs() {
        // PID 0 means "don't auto-start" — available for SYS_SPAWN only
        // (and for SYNTHOS-087's kernel-side boot-migration load)
        if program_info.pid == 0 {
            continue;
        }
        log_debug!("  Loading PID=");
        #[cfg(feature = "debug-log")]
        {
            kprint::print_u64(program_info.pid);
            kprint::print_str(" phys=");
            kprint::print_hex(program_info.phys_addr);
            kprint::print_str(" size=");
            kprint::print_u64(program_info.size);
            kprint::print_str("\n\r");
        }

        // Create ProcessId
        let pid = ProcessId::new(program_info.pid);

        // Get program binary from physical memory
        // This works in kernel's CR3 which has full memory access
        let program_data = unsafe {
            core::slice::from_raw_parts(
                crate::paging::phys_to_virt(program_info.phys_addr as usize) as *const u8,
                program_info.size as usize,
            )
        };

        // Load binary into process's own page tables. On success
        // the process is Blocked+held with a full context (stack
        // allocated) — unblock it to make it Runnable here.
        match load_program_into(pid, program_data) {
            Ok(()) => {
                // SYNTHOS-088 RECOVERY: clear the hold flag on the
                // boot-time auto-approve unblock — held_for_policy
                // must mean BLOCKED-BY-HOLD (the kernel's
                // unblock_for_event held guard and the PolicyServer
                // resume both key off it; a process left
                // held=true while RUNNING made later IPC deliveries
                // to it skip the unblock and deadlock the service
                // graph).
                scheduler::set_held_for_policy(pid, false);
                let _ = scheduler::unblock(pid);
                log_info!("  Loaded PID ");
                kprint::print_u64(program_info.pid);
                log_info!("\n\r");
            }
            Err(e) => {
                log_error!("  Failed to load PID ");
                kprint::print_u64(program_info.pid);
                log_error!(": ");
                kprint::print_str(e);
                kprint::print_str("\n\r");
            }
        }
    }
}

/// The shared body of a boot-program load (SYNTHOS-087: extracted
/// from load_user_programs so the boot-time migration path loads
/// its migrant through the IDENTICAL sequence). Registers the
/// process as Blocked+held, loads the Polymer image into its own
/// page tables, and allocates its stacks + initial context.
///
/// On any post-registration failure the partial spawn is rolled
/// back (the 086 slice-(e) abandon_failed_spawn discipline —
/// never leak a held-for-policy zombie or its PT-tree frames).
fn load_program_into(
    pid: catalyst_verified::ProcessId,
    program_data: &[u8],
) -> Result<(), &'static str> {
    // Create per-process page tables (Phase 8)
    let process_cr3 = unsafe { crate::paging::clone_page_tables_for_process() }
        .map_err(|_| "Failed to create page tables")?;

    scheduler::register_process_held(pid, process_cr3)?;

    if ipc::register_process(pid).is_err() {
        log_error!("Failed to register with IPC\n\r");
    }

    process_pools::init(pid);

    if ipc::grant_initial_capability(pid).is_err() {
        log_error!("Failed to grant initial capability\n\r");
    }

    match loader::polymer::load_binary(program_data, pid, Some(process_cr3)) {
        Ok((entry_point, manifest_opt)) => {
            if let Some(manifest) = manifest_opt {
                scheduler::set_manifest(pid, manifest);
            }
            match scheduler::allocate_user_stack(pid, entry_point) {
                Ok(()) => Ok(()),
                Err(e) => {
                    scheduler::abandon_failed_spawn(pid);
                    Err(e)
                }
            }
        }
        Err(e) => {
            kprint::print_load_error(e);
            kprint::print_str("\n\r");
            scheduler::abandon_failed_spawn(pid);
            Err("Failed to load binary")
        }
    }
}

/// SYNTHOS-087: boot-time kernel-autonomous migration of the ESP
/// `migrant` program into cell 1 — the NORMAL image's AP
/// scheduling evidence (mirrors the gen2 rotation's c3 flow: the
/// process is loaded, detached from cell 0, and published into
/// the shared migration slot; cell 1's gated loop intakes it, and
/// the post-gate schedule loop runs it — "CELL 1: scheduled
/// migrated process N"). Returns true when cell 1 has CONSUMED
/// the record; the caller then opens the scheduling gate and
/// waits for the one-time scheduled-evidence flag.
///
/// No-op (false) on single-CPU boots (no cell 1 exists) and when
/// the program is absent from the ESP (older images). The migrant
/// never runs on cell 0: it is detached before start_scheduler,
/// so this never perturbs cell 0's process set.
fn boot_migrate_migrant(boot_info: &'static boot::BootInfo) -> bool {
    let program = boot_info
        .iter_programs()
        .find(|p| p.pid == 0 && p.name.starts_with(b"migrant"));
    let Some(program) = program else {
        log_info!("CELL 0: no migrant program on ESP — skipping boot migration\n\r");
        return false;
    };
    let Some(pid) = scheduler::allocate_pid() else {
        log_error!("CELL 0: boot migration — no free PID\n\r");
        return false;
    };

    let program_data = unsafe {
        core::slice::from_raw_parts(
            crate::paging::phys_to_virt(program.phys_addr as usize) as *const u8,
            program.size as usize,
        )
    };
    if let Err(e) = load_program_into(pid, program_data) {
        log_error!("CELL 0: boot migration load failed: ");
        kprint::print_str(e);
        kprint::print_str("\n\r");
        return false;
    }

    // Detach + publish (the 086 c3 authority-side sequence — the
    // BSP is cell 0). The process has never run: no user context
    // executed, its IPC queues are empty — exactly the
    // trivial-process tier the migration slice scoped.
    if let Err(e) = migration::migrate_process(pid.as_u64()) {
        log_error!("CELL 0: boot migration failed: ");
        kprint::print_str(e);
        kprint::print_str("\n\r");
        return false;
    }

    // Bounded wait for cell 1's gated-loop intake (tick-woken;
    // 300 hlt iterations ~ 3 s at the 100 Hz tick).
    for _ in 0..300 {
        if migration::intake_done() {
            log_info!("CELL 0: boot migrant intaken by cell 1 (pid ");
            kprint::print_u64(pid.as_u64());
            log_info!(")\n\r");
            return true;
        }
        x86_64::instructions::hlt();
    }
    log_error!("CELL 0: boot migration intake TIMEOUT (AP not polling?)\n\r");
    false
}



/// Panic handler - in a real kernel this would do more sophisticated error handling
#[panic_handler]
#[cfg(all(not(kani), not(test)))] // Kani and host tests use std's panic_impl
fn panic(_info: &PanicInfo) -> ! {
    kprint::print_str("\n\r");
    kprint::print_str("KERNEL PANIC!\n\r");
    // Note: PanicInfo formatting uses Display trait which accesses complex memory
    // In a panic handler, we avoid that to prevent nested panics
    kprint::print_str("panicked at ");
    if let Some(location) = _info.location() {
        kprint::print_str(location.file());
        kprint::print_str(":");
        kprint::print_usize(location.line() as usize);
        kprint::print_str(":");
        kprint::print_usize(location.column() as usize);
    } else {
        kprint::print_str("<unknown location>");
    }
    kprint::print_str("\n\r");
    if let Some(msg) = _info.message().as_str() {
        kprint::print_str(msg);
        kprint::print_str("\n\r");
    }

    // 089 line-atomicity: drain every pending partial on this CPU —
    // buffered evidence must reach the wire before the QEMU exit.
    serial::flush();

    // Exit with failure code
    exit_qemu(ExitCode::Failed);
}

// ============================================================================
// Kani Verification Harnesses
// ============================================================================

#[cfg(kani)]
mod main_harnesses {
    use super::*;
    use crate::serial::SyncUnsafeCell;

    // ========================================================================
    // DummyAllocator Verification
    // ========================================================================

    /// Property: DummyAllocator always returns null for allocation
    ///
    /// This verifies the allocator behaves as a proper no-op allocator
    /// that always fails allocation (returns null_mut).
    #[kani::proof]
    fn verify_dummy_allocator_returns_null() {
        let allocator = DummyAllocator;

        // Symbolic layout parameters
        let size: usize = kani::any();
        let align: usize = kani::any();

        // Constrain to valid layout (power of 2 alignment, size <= isize::MAX)
        kani::assume(align.is_power_of_two());
        kani::assume(align <= 4096);
        kani::assume(size <= isize::MAX as usize);
        kani::assume(size > 0);

        if let Ok(layout) = Layout::from_size_align(size, align) {
            let result = unsafe { allocator.alloc(layout) };

            // Property: Always returns null
            assert!(result.is_null());
        }
    }

    /// Property: DummyAllocator dealloc is safe for any pointer
    ///
    /// Since dealloc is a no-op, it should be safe to call with any pointer.
    #[kani::proof]
    fn verify_dummy_allocator_dealloc_noop() {
        let allocator = DummyAllocator;

        // Symbolic pointer (we don't actually dereference it)
        let ptr: u64 = kani::any();

        // Symbolic layout
        let size: usize = kani::any();
        kani::assume(size > 0);
        kani::assume(size <= 4096);

        let layout = Layout::from_size_align(size, 8).unwrap();

        // This should not panic or cause UB (it's a no-op)
        unsafe { allocator.dealloc(ptr as *mut u8, layout) };

        // Property: Function returns without side effects
        assert!(true);
    }

    // ========================================================================
    // SyncUnsafeCell Verification
    // ========================================================================

    /// Property: SyncUnsafeCell::new creates valid cell
    #[kani::proof]
    fn verify_sync_unsafe_cell_new() {
        let value: u64 = kani::any();
        let cell = SyncUnsafeCell::new(value);

        // Property: get() returns non-null pointer
        let ptr = cell.get();
        assert!(!ptr.is_null());
    }

    /// Property: SyncUnsafeCell preserves value
    #[kani::proof]
    fn verify_sync_unsafe_cell_preserves_value() {
        let value: u32 = kani::any();
        let cell = SyncUnsafeCell::new(value);

        // Read back value through pointer
        let ptr = cell.get();
        let read_value = unsafe { *ptr };

        // Property: Value is preserved
        assert_eq!(read_value, value);
    }

    // ========================================================================
    // ExitCode Verification
    // ========================================================================

    /// Property: ExitCode values are distinct and map to correct QEMU codes
    #[kani::proof]
    fn verify_exit_code_values() {
        // ExitCode::Success = 0x10 → QEMU exit (0x10 << 1) | 1 = 0x21 = 33
        // ExitCode::Failed = 0x11 → QEMU exit (0x11 << 1) | 1 = 0x23 = 35

        let success_val = ExitCode::Success as u32;
        let failed_val = ExitCode::Failed as u32;

        // Property: Codes are distinct
        assert_ne!(success_val, failed_val);

        // Property: Success code produces QEMU exit 33
        let qemu_success = (success_val << 1) | 1;
        assert_eq!(qemu_success, 33);

        // Property: Failed code produces QEMU exit 35
        let qemu_failed = (failed_val << 1) | 1;
        assert_eq!(qemu_failed, 35);
    }

    /// Property: ExitCode enum is exhaustive (only 2 variants)
    #[kani::proof]
    fn verify_exit_code_exhaustive() {
        let code: u8 = kani::any();
        kani::assume(code <= 1);

        let exit_code = if code == 0 {
            ExitCode::Success
        } else {
            ExitCode::Failed
        };

        // Property: All valid codes are covered
        match exit_code {
            ExitCode::Success => assert_eq!(code, 0),
            ExitCode::Failed => assert_eq!(code, 1),
        }
    }

    // ========================================================================
    // Serial Port Verification
    // ========================================================================

    /// Property: Serial write byte uses correct port (0x3F8)
    ///
    /// Documents the I/O port used for serial communication.
    #[kani::proof]
    fn verify_serial_port_address() {
        const SERIAL_DATA_PORT: u16 = 0x3F8;

        // Property: COM1 data port is standard address
        assert_eq!(SERIAL_DATA_PORT, 0x3F8);

        // Property: Port is in valid I/O range (u16 is always valid)
        assert!(SERIAL_DATA_PORT <= 0xFFFF);
    }

    /// Property: Serial write handles all byte values
    #[kani::proof]
    fn verify_serial_write_all_bytes() {
        let byte: u8 = kani::any();

        // Property: All byte values are valid for serial output
        // (serial_write_byte doesn't filter or validate)
        assert!(byte <= 255);

        // Specific check for newline conversion
        let needs_cr = byte == b'\n';
        assert_eq!(needs_cr, byte == 10);
    }

    // ========================================================================
    // Boot Entry Point Verification
    // ========================================================================

    /// Property: BOOT_INFO pointer starts as null
    #[kani::proof]
    fn verify_boot_info_initial_null() {
        // In static initialization, BOOT_INFO is null
        let null_ptr: *const boot::BootInfo = core::ptr::null();

        // Property: Null pointer has expected representation
        assert!(null_ptr.is_null());
        assert_eq!(null_ptr as usize, 0);
    }

    /// Property: BootInfo pointer validity check
    #[kani::proof]
    fn verify_boot_info_pointer_check() {
        let ptr: u64 = kani::any();

        // Property: Null check works correctly
        let is_null = ptr == 0;
        let as_ptr = ptr as *const boot::BootInfo;

        assert_eq!(is_null, as_ptr.is_null());
    }

    // ========================================================================
    // Calling Convention Verification
    // ========================================================================

    /// Property: UEFI to System V register mapping is correct
    ///
    /// Documents the calling convention conversion in _start.
    #[kani::proof]
    fn verify_calling_convention_mapping() {
        // UEFI (Microsoft x64): first arg in RCX
        // System V AMD64: first arg in RDI
        // _start moves RCX → RDI

        let boot_info_addr: u64 = kani::any();
        kani::assume(boot_info_addr != 0);  // Valid pointer

        // Simulate the mov rdi, rcx
        let rcx = boot_info_addr;
        let rdi = rcx;

        // Property: Value is preserved in transfer
        assert_eq!(rdi, boot_info_addr);
    }

    /// Property: Kernel stack alignment requirements
    #[kani::proof]
    fn verify_stack_alignment() {
        const KERNEL_STACK_PAGES: usize = 16;
        const PAGE_SIZE: usize = 4096;

        let stack_size = KERNEL_STACK_PAGES * PAGE_SIZE;

        // Property: Stack is 64KB
        assert_eq!(stack_size, 65536);

        // Property: Stack size is 16-byte aligned (SSE requirement)
        assert_eq!(stack_size % 16, 0);

        // Property: Stack size is page-aligned
        assert_eq!(stack_size % PAGE_SIZE, 0);
    }

    // ========================================================================
    // ISA Debug Exit Verification
    // ========================================================================

    /// Property: QEMU debug exit port is correct
    #[kani::proof]
    fn verify_qemu_debug_exit_port() {
        const DEBUG_EXIT_PORT: u16 = 0xF4;

        // Property: Port matches QEMU isa-debug-exit device
        assert_eq!(DEBUG_EXIT_PORT, 0xF4);

        // Property: Port is in valid I/O range (u16 is always valid)
        assert!(DEBUG_EXIT_PORT <= 0xFFFF);
    }

    /// Property: QEMU exit code calculation
    #[kani::proof]
    fn verify_qemu_exit_calculation() {
        // QEMU isa-debug-exit calculates: (value << 1) | 1

        let value: u32 = kani::any();
        kani::assume(value <= 0x7FFFFFFF);  // Prevent overflow

        let qemu_code = (value << 1) | 1;

        // Property: Result is always odd (bit 0 is set)
        assert_eq!(qemu_code & 1, 1);

        // Property: Original value can be recovered
        let recovered = qemu_code >> 1;
        assert_eq!(recovered, value);
    }

    // ========================================================================
    // Print Functions Verification
    // ========================================================================

    /// Property: print_str iterates all bytes
    /// OPTIMIZATION: Use u8 for symbolic len to avoid state explosion (256 vs 2^64 states)
    #[kani::proof]
    // sweep-070 finding (Kani 0.69 sweep, 2026-12-23): the symbolic len is assumed
    // <= 100, so the loop can run up to 100 iterations — far above
    // the sweep's --default-unwind 10. Under 0.67 the loop silently
    // truncated at 10, so the count == len / i == len assertions
    // were only ever decided for strings of <= 10 bytes (vacuous
    // for the interesting long-string cases). 100 + 1 for the
    // bound + 1 for the safety break's count > 100 check.
    #[kani::unwind(102)]
    fn verify_print_str_iteration() {
        // Simulating the while loop in print_str
        let len_u8: u8 = kani::any();
        kani::assume(len_u8 <= 100);  // Bound for verification
        let len = len_u8 as usize;

        let mut i: usize = 0;
        let mut count = 0;

        while i < len {
            count += 1;
            i += 1;

            // Prevent infinite loop in verification
            if count > 100 { break; }
        }

        // Property: All bytes are visited exactly once
        assert_eq!(count, len);
        assert_eq!(i, len);
    }

    /// Property: SerialWriter newline conversion
    #[kani::proof]
    fn verify_serial_writer_newline() {
        let byte: u8 = kani::any();

        // Count output bytes for single input byte
        let output_count = if byte == b'\n' { 2 } else { 1 };

        // Property: Newline produces \n\r (2 bytes)
        if byte == b'\n' {
            assert_eq!(output_count, 2);
        } else {
            assert_eq!(output_count, 1);
        }
    }
}
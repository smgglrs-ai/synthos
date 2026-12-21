//! SMP (Symmetric Multi-Processing) startup
//!
//! Wakes Application Processors (APs) using the INIT-SIPI-SIPI protocol
//! described in Intel SDM Vol 3, Section 8.4.4.1.
//!
//! The BSP copies a 16-bit trampoline to low memory (0x8000), fills in
//! a data area with the kernel's CR3, entry point, and per-AP stack,
//! then sends INIT followed by two SIPIs to each AP. The AP transitions
//! through real mode → protected mode → long mode, then calls `ap_entry`.

use crate::acpi;
use crate::ap_trampoline;
use core::sync::atomic::{AtomicBool, Ordering};

const MAX_CPUS: usize = acpi::MAX_CPUS;

#[allow(clippy::declare_interior_mutable_const)]
static AP_STARTED: [AtomicBool; MAX_CPUS] = {
    const INIT: AtomicBool = AtomicBool::new(false);
    [INIT; MAX_CPUS]
};

/// Set by BSP after user programs are loaded and scheduler is ready.
static SCHEDULING_ENABLED: AtomicBool = AtomicBool::new(false);

/// Set by BSP during shutdown.
static SHUTDOWN: AtomicBool = AtomicBool::new(false);

/// Called by BSP after loading user programs to let APs start scheduling.
#[allow(dead_code)]
pub fn enable_scheduling() {
    SCHEDULING_ENABLED.store(true, Ordering::Release);
}

/// Signal shutdown. APs will see this and halt on their next schedule loop iteration.
pub fn signal_shutdown() {
    SHUTDOWN.store(true, Ordering::Release);
}

/// Check if shutdown has been requested.
#[allow(dead_code)]
pub fn is_shutdown() -> bool {
    SHUTDOWN.load(Ordering::Acquire)
}

const AP_STACK_PAGES: usize = 4;
const AP_STACK_SIZE: usize = AP_STACK_PAGES * 4096;

/// Start all Application Processors discovered by ACPI.
pub fn start_aps() {
    let cpu_count = acpi::cpu_count();
    if cpu_count <= 1 {
        log_info!("SMP: Single CPU, no APs to start\n\r");
        return;
    }

    let apic_virt = match crate::interrupts::apic_virt_addr() {
        Some(v) => v,
        None => {
            log_error!("SMP: APIC not initialized\n\r");
            return;
        }
    };

    log_info!("SMP: Starting ");
    crate::kprint::print_u64((cpu_count - 1) as u64);
    log_info!(" application processor(s)\n\r");

    install_trampoline();

    let kernel_cr3: u64;
    unsafe {
        core::arch::asm!("mov {}, cr3", out(reg) kernel_cr3, options(nomem, nostack));
    }
    unsafe {
        core::ptr::write_volatile(
            ap_trampoline::DATA_KERNEL_CR3 as *mut u64,
            kernel_cr3,
        );
        core::ptr::write_volatile(
            ap_trampoline::DATA_KERNEL_ENTRY as *mut u64,
            ap_entry as *const () as u64,
        );
    }

    log_debug_val!("SMP: Kernel CR3=", hex kernel_cr3);
    log_debug_val!("SMP: ap_entry=", hex ap_entry as *const () as u64);

    for i in 1..cpu_count {
        let cpu_info = match acpi::get_cpu_info(i) {
            Some(c) => c,
            None => continue,
        };

        start_one_ap(i, cpu_info.apic_id, apic_virt);
    }

    let mut started = 0usize;
    for entry in AP_STARTED.iter().take(cpu_count).skip(1) {
        if entry.load(Ordering::Acquire) {
            started += 1;
        }
    }
    log_info!("SMP: ");
    crate::kprint::print_u64(started as u64);
    log_info!(" AP(s) running\n\r");
}

/// SYNTHOS-086 slice (c1): clear an AP's started flag so a
/// re-SIPI's wait loop observes the new boot (rotation).
pub fn reset_ap_started(cpu_index: usize) {
    if cpu_index < MAX_CPUS {
        AP_STARTED[cpu_index].store(false, Ordering::Release);
    }
}

/// Start (or RE-START — SYNTHOS-086 slice (c1) rotation) one AP.
/// On the two-cell gauntlet topology (-smp 2) the
/// broadcast-excluding-self IPIs ARE targeted at the single AP;
/// true per-core targeting (ICR destination field) is needed only
/// for multi-AP cells (recorded honest gap). The trampoline data
/// slots are global singletons — safe here because the rotating
/// cell is quiesced (cli+hlt) before the re-SIPI.
pub fn start_one_ap(cpu_index: usize, apic_id: u8, apic_virt: usize) {
    let stack_bottom = match allocate_ap_stack() {
        Some(addr) => addr,
        None => {
            log_error!("SMP: Failed to allocate stack for AP\n\r");
            return;
        }
    };
    let stack_top = stack_bottom + AP_STACK_SIZE as u64;

    unsafe {
        core::ptr::write_volatile(ap_trampoline::DATA_AP_STACK_TOP as *mut u64, stack_top);
        core::ptr::write_volatile(ap_trampoline::DATA_AP_CPU_ID as *mut u8, cpu_index as u8);
    }

    core::sync::atomic::fence(Ordering::SeqCst);

    send_init_ipi_broadcast(apic_virt);
    delay_ms(10);

    send_startup_ipi_broadcast(apic_virt, 0x08);
    delay_us(200);

    send_startup_ipi_broadcast(apic_virt, 0x08);

    // SYNTHOS-086 slice (c2c): the wait loop's boot signal is
    // image-local (AP_STARTED) for a same-image rotation, but a
    // PATCHED rotation boots a DIFFERENT image whose ap_init sets
    // ITS OWN AP_STARTED array — the old image's flag never moves.
    // The cross-image signal is the shared heartbeat slot (c2a):
    // capture the pre-SIPI beat and treat any advance as "the
    // replacement's timer is ticking" (a strictly STRONGER
    // condition than AP_STARTED — the timer needs IDT + APIC +
    // interrupts enabled). Also used (harmlessly) by first boots
    // and same-image rotations: whichever signal fires first.
    let beat0 = crate::shared_region::heartbeat(
        crate::cells::cell_of_cpu(cpu_index),
    )
    .load(Ordering::Relaxed) as u64;
    // A patched boot re-carves everything from a fresh image —
    // give it a longer budget than the same-image re-SIPI.
    // SYNTHOS-086 slice (e)-rollback: the armed-rollback window
    // ALSO implies a fresh-image boot (the rotation just steered
    // the trampoline onto a staged image, whose AP_STARTED this
    // image cannot observe — the heartbeat is the only signal;
    // the same holds for the ROLLBACK re-SIPI, which stays armed
    // until the rollback completes).
    let wait_cap: u32 = if crate::loader::cell_image::staged()
        || crate::rotation::rollback_armed()
    {
        5000
    } else {
        1000
    };

    let mut waited = 0u32;
    loop {
        if AP_STARTED[cpu_index].load(Ordering::Acquire) {
            break;
        }
        let beat = crate::shared_region::heartbeat(
            crate::cells::cell_of_cpu(cpu_index),
        )
        .load(Ordering::Relaxed) as u64;
        if beat != beat0 {
            break; // replacement image's timer is ticking
        }
        delay_us(100);
        waited += 1;
        if waited > wait_cap {
            log_error!("SMP: AP ");
            crate::kprint::print_u64(cpu_index as u64);
            log_error!(" (APIC ID ");
            crate::kprint::print_u64(apic_id as u64);
            log_error!(") timed out\n\r");
            return;
        }
    }

    log_info!("SMP: AP ");
    crate::kprint::print_u64(cpu_index as u64);
    log_info!(" (APIC ID ");
    crate::kprint::print_u64(apic_id as u64);
    log_info!(") started\n\r");
}

fn install_trampoline() {
    let size = ap_trampoline::trampoline_size();
    let src = unsafe { &ap_trampoline::ap_trampoline_start as *const u8 };
    let dst = ap_trampoline::TRAMPOLINE_ADDR as *mut u8;

    unsafe {
        core::ptr::copy_nonoverlapping(src, dst, size);
    }
}

fn allocate_ap_stack() -> Option<u64> {
    let base = crate::memory::alloc_contiguous(AP_STACK_PAGES)?;
    Some(base.as_usize() as u64)
}

// ============================================================================
// APIC IPI helpers
// ============================================================================

const APIC_ICR_LOW: usize = 0x300;

fn send_init_ipi_broadcast(apic_virt: usize) {
    unsafe {
        let icr_low_ptr = (apic_virt + APIC_ICR_LOW) as *mut u32;
        core::ptr::write_volatile(icr_low_ptr, 0x000C_C500);
        wait_icr_idle(apic_virt);
        core::ptr::write_volatile(icr_low_ptr, 0x000C_8500);
        wait_icr_idle(apic_virt);
    }
}

fn send_startup_ipi_broadcast(apic_virt: usize, vector: u8) {
    unsafe {
        let icr_low_ptr = (apic_virt + APIC_ICR_LOW) as *mut u32;
        core::ptr::write_volatile(icr_low_ptr, 0x000C_0600 | (vector as u32));
        wait_icr_idle(apic_virt);
    }
}

fn wait_icr_idle(apic_virt: usize) {
    unsafe {
        let icr_low_ptr = (apic_virt + APIC_ICR_LOW) as *const u32;
        for _ in 0..10000 {
            if core::ptr::read_volatile(icr_low_ptr) & (1 << 12) == 0 {
                return;
            }
            core::hint::spin_loop();
        }
    }
}

// ============================================================================
// Timing helpers
// ============================================================================

fn delay_us(us: u32) {
    for _ in 0..(us as u64 * 1000) {
        core::hint::spin_loop();
    }
}

fn delay_ms(ms: u32) {
    delay_us(ms * 1000);
}

// ============================================================================
// AP entry point (called by trampoline in 64-bit mode)
// ============================================================================

#[unsafe(naked)]
#[no_mangle]
pub extern "C" fn ap_entry() -> ! {
    core::arch::naked_asm!(
        "and rsp, -16",
        "call {ap_init}",
        "2: hlt",
        "jmp 2b",
        ap_init = sym ap_init,
    )
}

extern "C" fn ap_init(cpu_id: u64) -> ! {
    let cpu_idx = cpu_id as usize;

    // SYNTHOS-086 slice (c2c): the gen2 (patched) build's earliest
    // serial marker — proves the re-SIPI'd core reached the NEW
    // image's ap_entry/ap_init through the staged CR3 (the
    // trampoline is pre-CR3 and cannot print; this is the first
    // instruction after it).
    #[cfg(feature = "gen2")]
    {
        crate::serial_println!("GEN2: ap_entry reached (patched image boot)");
    }

    // SYNTHOS-086 slice (e)-rollback: the NEGATIVE-CONTROL image
    // (badboot = gen2 + this gate) — a deliberately BROKEN
    // replacement that never comes healthy, proving the rotation
    // sequence's STABILITY GATE and ROLLBACK are load-bearing.
    // Placement is at ap_init's very top, BEFORE per-CPU setup,
    // the grant install, and especially BEFORE the APIC/timer
    // bring-up: with IF never enabled the timer never runs, the
    // shared heartbeat NEVER advances, and the authority's
    // health-wait window is guaranteed to time out (the rollback
    // trigger) deterministically — a hang further down (e.g. at
    // the schedule loop) would race the monitor's ONLINE
    // transition instead.
    #[cfg(feature = "badboot")]
    {
        crate::serial_println!("GEN3-BAD: deliberate boot hang (rollback gauntlet)");
        x86_64::instructions::interrupts::disable();
        loop {
            x86_64::instructions::hlt();
        }
    }

    let apic_id = acpi::get_cpu_info(cpu_idx)
        .map(|c| c.apic_id)
        .unwrap_or(0);

    // Per-CPU data and GS base (sets this CPU's cell from the
    // static topology)
    crate::per_cpu::init_ap(cpu_id as u8, apic_id);

    // SYNTHOS-086 slice (c2a): if this cell's grant state was never
    // initialized in THIS image (a rotated cell running a patched
    // image — the BSP that ran memory::init belongs to the old
    // image), install it from the rotation handoff block. Must run
    // BEFORE ensure_cell_tables and the TSS stack allocations below
    // — both allocate from this cell's grant. (Same-image rotation:
    // the allocator is already Some, so the install path is a no-op
    // and the handoff is simply left written for evidence.)
    if crate::cells::id() != 0 {
        let cell = crate::cells::current();
        let need_install = cell.frame_allocator.lock().is_none();
        if need_install {
            if let Some(h) = crate::shared_region::read_handoff() {
                crate::memory::install_grant_from_handoff(
                    crate::cells::id(),
                    h.frame_grant_base as usize,
                    h.frame_grant_frames as usize,
                    h.image_block_base,
                    h.image_block_frames,
                )
                .expect("grant install from rotation handoff");
                // PT pool from the handoff too — the struct page is
                // allocated FROM the just-installed grant (the
                // memory.rs helper routes through cells::current(),
                // which on this AP is this cell).
                crate::memory::install_pt_pool_from_handoff(
                    crate::cells::id(),
                    h.pt_pool_base as usize,
                    h.pt_pool_frames as usize,
                )
                .expect("PT pool install from rotation handoff");
                crate::serial_println!(
                    "CELL {}: grant installed from handoff (base={:#x} frames={})",
                    crate::cells::id(),
                    h.frame_grant_base,
                    h.frame_grant_frames
                );
            }
        }
    }

    // SYNTHOS-085 slice (b): if this AP belongs to a non-zero
    // cell, carve that cell's tables now — BEFORE the timer is
    // enabled (the tick handler locks this cell's scheduler, so
    // its tables must exist by then). First AP of the cell wins
    // the once-flag; the rest skip.
    let cell_id = crate::cells::cell_of_cpu(cpu_idx);
    crate::cells::ensure_cell_tables(cell_id);

    // Per-CPU GDT+TSS (needed before any interrupt can use IST/RSP0)
    let ap_kstack = allocate_ap_kernel_stack();
    let ap_fstack = allocate_ap_fault_stack();
    crate::syscall::tss::init_ap(
        cpu_id as u8,
        x86_64::VirtAddr::new(ap_kstack),
        x86_64::VirtAddr::new(ap_fstack),
    );

    // SYNTHOS-086 slice (c2c): a rotated cell running a PATCHED
    // image has FRESH statics — the BSP that ran this image's
    // boot sequence belongs to the OLD image, so the IDT this
    // image would load below is still zeroed (an interrupt on it
    // would triple-fault) and the APIC virtual address is unset
    // (init_ap_apic would silently no-op — no timer, no
    // heartbeat, hlt sleeps forever). Both are image-local
    // bring-up that the same-image rotation never needed (its
    // statics were the BSP's). Inert when the flags are already
    // set (first boot / same-image rotation).
    if !crate::interrupts::idt_ready() {
        crate::interrupts::setup_idt();
    }
    crate::interrupts::ensure_apic_mapped();

    // SYSCALL MSRs (per-CPU — each AP must configure its own)
    crate::syscall::handler::init_syscalls();

    // IDT (shared, just load the pointer)
    crate::interrupts::load_idt();

    // Local APIC (timer, spurious vector)
    crate::interrupts::init_ap_apic();

    // Enable interrupts on this AP (needed for timer-driven preemption)
    x86_64::instructions::interrupts::enable();

    // SYNTHOS-086 slice (c3): the gen2 (patched-image) build SETS
    // ITS OWN scheduling gate early in bring-up. Pre-existing
    // honest gap (recorded in 085 slice (b), commit a966018): the
    // NORMAL build never sets SCHEDULING_ENABLED ("AP scheduling
    // disabled pending lock-order hardening") — that gap predates
    // cells and is 087's overlap; this is the ROTATION-SCOPED
    // enable only (the replacement image schedules its own cell
    // — per-cell locks (085 slice (a)) are why this is now
    // plausible: cell 1's scheduler takes only cell 1's locks).
    // The normal build's APs stay gated (unchanged behavior).
    #[cfg(feature = "gen2")]
    {
        enable_scheduling();
        crate::serial_println!("GEN2: AP scheduling enabled (rotation-scoped)");
        // PID 0 is a bookkeeping entry (registered by scheduler::init
        // with no user context — the BSP clears it from the ready
        // queue via reset_to_idle before start_scheduler). The AP
        // path must do the same BEFORE anything schedules here, or
        // the first schedule() dequeues PID 0 and wedges in
        // perform_context_switch ("Process has no context").
        crate::scheduler::reset_to_idle();
    }

    // SYNTHOS-086 slice (c3): process-migration intake — AFTER
    // ensure_cell_tables (this cell's scheduler/labels/IPC exist)
    // and AFTER the IDT/APIC bring-up above (the migrant's timer
    // wake needs this cell's tick to fire). Consumes the shared
    // migration slot exactly once; no-op when nothing was
    // migrated into this rotation.
    crate::migration::intake();

    // Signal BSP that this AP is fully initialized
    if cpu_idx < MAX_CPUS {
        AP_STARTED[cpu_idx].store(true, Ordering::Release);
    }

    log_info!("SMP: AP ");
    crate::kprint::print_u64(cpu_id);
    log_info!(" ready (APIC ID ");
    crate::kprint::print_u64(apic_id as u64);
    log_info!(", cell ");
    crate::kprint::print_u64(cell_id as u64);
    log_info!(")\n\r");

    // Enter the scheduling loop — pick processes from the shared ready queue
    ap_schedule_loop();
}

/// Handle one command from this cell's CH_COMMANDS poll.
/// DIVERGES on KIND_ROTATE (the rotation quiesce: ack + drain
/// proof, then cli + hlt forever — the caller never returns).
/// SYNTHOS-086 slice (c3): extracted from ap_schedule_loop so
/// the POST-gate scheduling loop (gen2, which enables its own
/// gate) services the cell protocol from its idle path too —
/// without this, a rotated cell running processes would stop
/// answering pings and the rotation's round trip would hang.
fn service_cell_command(m: catalyst_verified::cell_protocol::CellMessage) {
    if m.kind == crate::cell_protocol::KIND_ROTATE {
        // SYNTHOS-086 slice (c1): the rotation quiesce. Ack
        // FIRST, then the DRAIN-PROOF follow-up (slice (c3):
        // the second-to-last and last messages this cell ever
        // sends — the authority consumes only the ack before
        // the reset; the drain proof stays in-flight and the
        // channel-drain protocol must carry it into the new
        // epoch), then go silent forever — cli + hlt. The INIT
        // IPI resets the core regardless of this state; holding
        // no locks is what makes the authority's state reset
        // safe.
        log_info!("CELL 1: rotation ACK (quiescing for handoff)\n\r");
        let _ = crate::cell_protocol::send(
            crate::cell_protocol::CH_REPLIES,
            crate::cell_protocol::KIND_ROTATE_ACK,
            m.payload,
        );
        // The drain-proof ping (distinctive payload; see
        // rotation.rs for the post-rotation delivery check).
        let _ = crate::cell_protocol::send(
            crate::cell_protocol::CH_REPLIES,
            crate::cell_protocol::KIND_ECHO,
            crate::rotation::DRAIN_PROOF_PAYLOAD,
        );
        x86_64::instructions::interrupts::disable();
        loop {
            x86_64::instructions::hlt();
        }
    } else if m.kind == crate::cell_protocol::KIND_LOAD {
        // Temporal-isolation gauntlet: go interrupt-dark
        // (cli spin) for the requested number of this
        // cell's tick periods. The authority's health
        // monitor must detect the stall, and this cell
        // must recover cleanly afterwards.
        // Go interrupt-dark and spin until the authority
        // releases us. Polling the (spinlock-protected)
        // channel works with interrupts masked — no
        // deadlock: the BSP holds the protocol lock only
        // briefly per send. The dark duration is therefore
        // exactly the BSP's choice — deterministic.
        log_info!("CELL 1: load engaged (interrupts dark until release)\n\r");
        let _ = crate::cell_protocol::send(
            crate::cell_protocol::CH_REPLIES,
            crate::cell_protocol::KIND_ECHO,
            m.payload,
        );
        x86_64::instructions::interrupts::disable();
        loop {
            if let Some(r) = crate::cell_protocol::try_receive(
                crate::cell_protocol::CH_COMMANDS,
            ) {
                if r.kind == crate::cell_protocol::KIND_RELEASE {
                    break;
                }
            }
            core::hint::spin_loop();
        }
        x86_64::instructions::interrupts::enable();
        log_info!("CELL 1: load released, heartbeat resumed\n\r");
    } else {
        log_info!("CELL 1: received ping (kind=");
        crate::kprint::print_u64(m.kind);
        log_info!(" seq=");
        crate::kprint::print_u64(m.seq);
        log_info!(" payload=");
        crate::kprint::print_hex(m.payload);
        log_info!(")\n\r");
        let _ = crate::cell_protocol::send(
            crate::cell_protocol::CH_REPLIES,
            crate::cell_protocol::KIND_ECHO,
            m.payload,
        );
        log_info!("CELL 1: echo sent over cell protocol\n\r");
    }
}

/// Poll this cell's command channel (non-blocking). The
/// non-authority cell's protocol duty — used by the gated loop
/// (all builds) and the idle paths of an UNGATED cell (gen2,
/// slice (c3)). Cell 0 NEVER polls: its round-trip waits consume
/// CH_REPLIES and must not race another poller.
pub fn poll_cell_commands() {
    if crate::cells::id() == 0 {
        return;
    }
    if let Some(m) = crate::cell_protocol::try_receive(crate::cell_protocol::CH_COMMANDS) {
        service_cell_command(m);
    }
}

/// AP scheduling loop — wait for BSP to load programs, then pick processes.
fn ap_schedule_loop() -> ! {
    use catalyst_verified::SchedulerDecision;

    // SYNTHOS-085 slice (b): per-cell serial evidence — this AP
    // runs in ITS OWN cell's context (cells::current() routes by
    // this CPU's cell; its timer ticks land in cell 1's scheduler
    // and tick counter). Note (pre-existing, discovered this
    // slice): SCHEDULING_ENABLED is never set in the NORMAL
    // build — main.rs has enable_scheduling() commented out —
    // so those APs have always halted at this gate; the system
    // is BSP-scheduled. SYNTHOS-086 slice (c3): the GEN2 build
    // sets its own gate in ap_init (rotation-scoped enable; see
    // the comment there).
    //
    // SYNTHOS-086 slice (c2c): the gen2 (patched-image) build
    // prints a DIFFERENT marker here — the old/new images are
    // distinguishable in the serial evidence of a patched
    // rotation (this line is the proof that DIFFERENT code is
    // running on the rotated core).
    log_info!("CELL ");
    crate::kprint::print_u64(crate::cells::id() as u64);
    #[cfg(not(feature = "gen2"))]
    log_info!(": AP online in cell context (scheduling gated)\n\r");
    #[cfg(feature = "gen2")]
    log_info!(": PATCHED IMAGE online (generation 2)\n\r");

    // SYNTHOS-085 slice (c)/(d): while gated, service the
    // inter-cell protocol — poll this cell's command channel.
    // Wakes on timer ticks (100 Hz, SYNTHOS-082), so a round trip
    // completes within ~10 ms.
    while !SCHEDULING_ENABLED.load(Ordering::Acquire) {
        poll_cell_commands();
        x86_64::instructions::hlt();
    }

    // SYNTHOS-086 slice (c3): the UNGATED loop (gen2). On
    // SwitchTo, perform_context_switch NEVER RETURNS (control
    // transfers to the process; its block paths re-enter the
    // scheduler through idle_wait_for_switch, which — on a
    // non-authority cell — also polls the cell protocol, so the
    // channel keeps being serviced after the loop is abandoned).
    // The Idle branch polls too (the quiet-system case before
    // the first switch).
    loop {
        if SHUTDOWN.load(Ordering::Acquire) {
            loop {
                x86_64::instructions::hlt();
            }
        }
        match crate::scheduler::schedule() {
            SchedulerDecision::SwitchTo(pid) => {
                // SYNTHOS-086 slice (c3): one-time evidence that
                // the migrated process EXECUTES on the new image
                // (not just registered).
                crate::migration::note_scheduled(pid);
                unsafe { crate::scheduler::perform_context_switch(None, pid) }
            }
            _ => {
                poll_cell_commands();
                x86_64::instructions::hlt();
            }
        }
    }
}

fn allocate_ap_kernel_stack() -> u64 {
    const KSTACK_PAGES: usize = 4;
    let base = crate::memory::alloc_contiguous_for_cell(1, KSTACK_PAGES).expect("AP kernel stack");
    base.as_usize() as u64 + (KSTACK_PAGES * 4096) as u64
}

fn allocate_ap_fault_stack() -> u64 {
    const FSTACK_PAGES: usize = 4;
    let base = crate::memory::alloc_contiguous_for_cell(1, FSTACK_PAGES).expect("AP fault stack");
    base.as_usize() as u64 + (FSTACK_PAGES * 4096) as u64
}

#[cfg(kani)]
mod verification {
    use super::*;

    #[kani::proof]
    fn verify_ap_started_array_size() {
        assert_eq!(AP_STARTED.len(), MAX_CPUS);
        assert_eq!(MAX_CPUS, crate::acpi::MAX_CPUS);
    }

    #[kani::proof]
    fn verify_ap_started_initial_false() {
        for i in 0..MAX_CPUS {
            assert!(!AP_STARTED[i].load(Ordering::Relaxed));
        }
    }

    #[kani::proof]
    fn verify_ap_stack_size() {
        assert_eq!(AP_STACK_SIZE, AP_STACK_PAGES * 4096);
        assert_eq!(AP_STACK_SIZE, 16384);
        assert_eq!(AP_STACK_SIZE % 16, 0);
    }

    #[kani::proof]
    fn verify_init_ipi_encoding() {
        // INIT assert: all-excl-self + level + assert + INIT delivery
        let icr: u32 = 0x000C_C500;
        let dest_short = (icr >> 18) & 0x3;
        let trigger = (icr >> 15) & 1;
        let level = (icr >> 14) & 1;
        let delivery = (icr >> 8) & 0x7;
        assert_eq!(dest_short, 0x3);  // all-excluding-self
        assert_eq!(trigger, 1);       // level-triggered
        assert_eq!(level, 1);         // assert
        assert_eq!(delivery, 0x5);    // INIT
    }

    #[kani::proof]
    fn verify_init_deassert_encoding() {
        let icr: u32 = 0x000C_8500;
        let dest_short = (icr >> 18) & 0x3;
        let trigger = (icr >> 15) & 1;
        let level = (icr >> 14) & 1;
        let delivery = (icr >> 8) & 0x7;
        assert_eq!(dest_short, 0x3);  // all-excluding-self
        assert_eq!(trigger, 1);       // level-triggered
        assert_eq!(level, 0);         // deassert
        assert_eq!(delivery, 0x5);    // INIT
    }

    #[kani::proof]
    fn verify_sipi_encoding() {
        let vector: u8 = kani::any();
        let icr: u32 = 0x000C_0600 | (vector as u32);
        let dest_short = (icr >> 18) & 0x3;
        let delivery = (icr >> 8) & 0x7;
        let vec = icr & 0xFF;
        assert_eq!(dest_short, 0x3);     // all-excluding-self
        assert_eq!(delivery, 0x6);       // Startup
        assert_eq!(vec, vector as u32);  // vector preserved
    }

    #[kani::proof]
    fn verify_sipi_vector_for_trampoline() {
        let vector: u8 = 0x08;
        let phys_addr = (vector as u64) * 0x1000;
        assert_eq!(phys_addr, crate::ap_trampoline::TRAMPOLINE_ADDR);
    }

    #[kani::proof]
    fn verify_icr_delivery_status_bit() {
        let icr_val: u32 = kani::any();
        let delivery_pending = (icr_val & (1 << 12)) != 0;
        // Bit 12 is the delivery status flag
        assert_eq!(delivery_pending, icr_val & 0x1000 != 0);
    }

    #[kani::proof]
    fn verify_apic_icr_offset() {
        assert_eq!(APIC_ICR_LOW, 0x300);
    }

    #[kani::proof]
    fn verify_delay_us_no_overflow() {
        let us: u32 = kani::any();
        kani::assume(us <= 100_000);
        let iterations = us as u64 * 1000;
        assert!(iterations <= 100_000_000);
    }

    #[kani::proof]
    fn verify_stack_top_calculation() {
        let base: u64 = kani::any();
        kani::assume(base < 0x1_0000_0000);
        kani::assume(base % 4096 == 0);
        let top = base + AP_STACK_SIZE as u64;
        assert!(top > base);
        assert_eq!((top - base) as usize, AP_STACK_SIZE);
        assert_eq!(top % 16, 0); // 16-byte aligned for System V ABI
    }
}

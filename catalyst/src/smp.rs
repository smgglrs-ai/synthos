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
/// SYNTHOS-088: each start is TARGETED (ICR destination field)
/// and SERIALIZED — start_one_ap waits for the started CPU's
/// ap_init to complete (the shared ap_online counter) before
/// returning, so the single-use trampoline slots are never raced
/// by two APs (the pre-088 broadcast IPIs hit every core: on
/// -smp 4 all three APs would have raced cpu_id=1's slots).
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
/// re-SIPI's wait loop observes the new boot (rotation). The
/// rotation reset calls this for EVERY CPU of the rotating cell
/// (cells::reset_cell_for_rotation — SYNTHOS-088).
pub fn reset_ap_started(cpu_index: usize) {
    if cpu_index < MAX_CPUS {
        AP_STARTED[cpu_index].store(false, Ordering::Release);
    }
}

/// SYNTHOS-088: start (or RE-START — rotation) every AP of a
/// cell, SERIALIZED: each start_one_ap waits for that CPU's
/// ap_init to complete before the next start (the trampoline
/// slots are single-use per invocation). Targeted IPIs mean cell
/// 0's CPUs are never touched by a cell-1 rotation — the
/// pre-088 broadcast would have reset a live cell-0 core.
pub fn start_cell_aps(cell_id: usize, apic_virt: usize) {
    for cpu in crate::cells::cell_cpus(cell_id) {
        if cpu == 0 {
            continue; // the BSP is never (re-)started here
        }
        let apic_id = match acpi::get_cpu_info(cpu) {
            Some(c) => c.apic_id,
            None => continue,
        };
        start_one_ap(cpu, apic_id, apic_virt);
    }
}

/// Start (or RE-START — SYNTHOS-086 slice (c1) rotation) one AP.
/// SYNTHOS-088: the IPIs are TARGETED at `apic_id` (ICR
/// destination field) — the pre-088 broadcast-excluding-self
/// IPIs were "targeted" only while exactly one AP existed. The
/// boot-done wait is the shared-region per-CPU `ap_online`
/// counter: AP_STARTED is image-local (a patched rotation boots
/// a DIFFERENT image whose array the old image cannot observe)
/// and the heartbeat is per-CELL (with two cell-1 CPUs the
/// second start's wait would exit early on the first CPU's
/// beat, breaking the serialization the single-use trampoline
/// slots require). `ap_online` is cross-image AND per-CPU.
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

    // Capture the pre-SIPI boot-done counter (the wait below
    // observes it CHANGE — monotonic across rotations, so no
    // reset is needed).
    let online0 = crate::shared_region::ap_online(cpu_index).load(Ordering::Acquire);

    send_init_ipi(apic_virt, apic_id);
    delay_ms(10);

    send_startup_ipi(apic_virt, apic_id, 0x08);
    delay_us(200);

    send_startup_ipi(apic_virt, apic_id, 0x08);

    // A patched boot re-carves everything from a fresh image —
    // give it a longer budget than the same-image re-SIPI.
    // SYNTHOS-086 slice (e)-rollback: the armed-rollback window
    // ALSO implies a fresh-image boot (the rotation just steered
    // the trampoline onto a staged image whose ap_online the
    // old image CAN observe — the counter is in the shared
    // region — but the badboot negative control hangs at
    // ap_init's top BEFORE the counter moves, so the wait must
    // still time out to let the stability gate fire).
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
        let online = crate::shared_region::ap_online(cpu_index).load(Ordering::Acquire);
        if online != online0 {
            break; // this CPU's ap_init completed (cross-image)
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
const APIC_ICR_HIGH: usize = 0x310;

/// SYNTHOS-088: send one TARGETED IPI — the destination APIC ID
/// goes in the ICR high dword (bits 63:56), no delivery
/// shorthand. Replaces the pre-088 all-excluding-self
/// broadcasts, which were "targeted" only while exactly one AP
/// existed: with several APs a broadcast hits cores it must not
/// touch (at boot all APs would race the single trampoline
/// slots; at rotation it would reset a live cell-0 core).
fn send_ipi(apic_virt: usize, apic_id: u8, icr_low: u32) {
    unsafe {
        let icr_high_ptr = (apic_virt + APIC_ICR_HIGH) as *mut u32;
        core::ptr::write_volatile(icr_high_ptr, (apic_id as u32) << 24);
        wait_icr_idle(apic_virt);
        let icr_low_ptr = (apic_virt + APIC_ICR_LOW) as *mut u32;
        core::ptr::write_volatile(icr_low_ptr, icr_low);
        wait_icr_idle(apic_virt);
    }
}

/// INIT assert + deassert (Intel SDM 8.4.4.1 sequence), targeted.
fn send_init_ipi(apic_virt: usize, apic_id: u8) {
    // edge-triggered assert, INIT, no shorthand (the canonical
    // 0x4500; trigger bit 15 clear). RUNAWAY-AUDIT FIX 2026-12-23:
    // the deassert below was 0x0000_0500 — edge-triggered — but
    // the SDM/MP-spec INIT-DEASSERT must be LEVEL-triggered (bit
    // 15 set) or the target's APIC can miss the deassert entirely
    // (line stays asserted). Caught by the first SOUND sweep
    // (sweep-070: verify_init_deassert_encoding FAILED its
    // trigger-mode claim; the harness was right, the constant was
    // wrong). QEMU tolerates the edge form; real hardware (071)
    // would not.
    send_ipi(apic_virt, apic_id, 0x0000_4500);
    // level-triggered, DEassert, INIT, no shorthand
    send_ipi(apic_virt, apic_id, 0x0000_8500);
}

/// Startup IPI (vector = trampoline page), targeted.
fn send_startup_ipi(apic_virt: usize, apic_id: u8, vector: u8) {
    // Startup delivery, no shorthand, physical destination
    send_ipi(apic_virt, apic_id, 0x0000_0600 | (vector as u32));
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
    // 089 line-atomicity: GS is not up yet in this image, so the
    // buffered path cannot run — flush the whole line explicitly
    // under the SHARED claim (the old image's BSP is still printing
    // rotation progress; this word is the only cross-image exclusion).
    #[cfg(feature = "gen2")]
    {
        crate::serial::write_str_atomic_for(
            cpu_idx,
            "GEN2: ap_entry reached (patched image boot)\n\r",
        );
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
        crate::serial::write_str_atomic_for(
            cpu_idx,
            "GEN3-BAD: deliberate boot hang (rollback gauntlet)\n\r",
        );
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

    // SYNTHOS-092: this CPU's FPU/SIMD enable (CR0.EM/TS clear,
    // CR4.OSFXSR/OSXSAVE set, XCR0 programmed) — XCR0 and CR4 are
    // per-logical-CPU, so every AP applies the mode the BSP's
    // fpu::init probe decided BEFORE this CPU can dispatch
    // processes.
    crate::fpu::per_cpu_enable();

    // SYNTHOS-083: each AP probes its OWN hybrid core type
    // (CPUID must execute on the CPU being classified); the
    // table finalizes lazily at the first topology query, which
    // cannot precede user programs.
    crate::topology::probe_self(cpu_idx);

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

    // SYNTHOS-088: this AP's IDLE stack — the block-then-idle
    // pivot target (scheduler::idle_wait_for_switch). Failure
    // only disables the pivot (single-CPU-era behavior), logged.
    if !crate::per_cpu::init_idle_stack(8) {
        log_error!("SMP: idle stack allocation FAILED for AP\n\r");
    }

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
    // ITS OWN scheduling gate early in bring-up (a rotated cell's
    // replacement image never runs kernel_main, so the normal
    // path's enable in kernel_main cannot reach it). SYNTHOS-087:
    // the NORMAL build now enables the gate from kernel_main after
    // the lock-order audit (docs/AP_SCHEDULING_AUDIT.md) — this
    // gen2 enable is unchanged and still required for rotation
    // boots. PID 0's queue-clearing that used to live here moved
    // to ensure_cell_tables (once-per-carve, all builds).
    #[cfg(feature = "gen2")]
    {
        enable_scheduling();
        crate::serial_println!("GEN2: AP scheduling enabled (rotation-scoped)");
    }

    // SYNTHOS-086 slice (c3): process-migration intake — AFTER
    // ensure_cell_tables (this cell's scheduler/labels/IPC exist)
    // and AFTER the IDT/APIC bring-up above (the migrant's timer
    // wake needs this cell's tick to fire). Consumes the shared
    // migration slot exactly once; no-op when nothing was
    // migrated into this rotation.
    crate::migration::intake();

    // Signal BSP that this AP is fully initialized.
    // SYNTHOS-088: the SHARED per-CPU ap_online counter is the
    // cross-image, per-CPU boot-done signal start_one_ap waits
    // on (AP_STARTED is image-local; the heartbeat is per-CELL
    // and cannot serialize a multi-AP start). Monotonic — the
    // waiter observes it CHANGE, so no reset is ever needed.
    if cpu_idx < MAX_CPUS {
        AP_STARTED[cpu_idx].store(true, Ordering::Release);
        crate::shared_region::ap_online(cpu_idx).fetch_add(1, Ordering::Release);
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
/// DIVERGES on KIND_ROTATE (the rotation quiesce: publish the
/// request cell-wide + ack + drain proof, then cli + hlt forever
/// — the caller never returns).
/// SYNTHOS-086 slice (c3): extracted from ap_schedule_loop so
/// the POST-gate scheduling loop (gen2, which enables its own
/// gate) services the cell protocol from its idle path too —
/// without this, a rotated cell running processes would stop
/// answering pings and the rotation's round trip would hang.
/// SYNTHOS-088: with TWO CPUs in a cell, exactly ONE core
/// consumes the channel message — the request is PUBLISHED in
/// the shared coordination region so the sibling core honors it
/// from its own poll path and its timer tick (check_cell_
/// coordination), acking per-CPU before it halts. The authority
/// waits for ALL of the cell's acks before the reset.
fn service_cell_command(m: catalyst_verified::cell_protocol::CellMessage) {
    if m.kind == crate::cell_protocol::KIND_ROTATE {
        // SYNTHOS-088: publish the quiesce request CELL-WIDE
        // before acking (the sibling core may be running a
        // process and only learns from its timer tick).
        let gen = m.payload;
        crate::shared_region::quiesce_gen().store(gen, core::sync::atomic::Ordering::Release);
        ack_quiesce_self(gen);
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
        // for the requested number of this cell's tick periods.
        // The authority's health monitor must detect the stall,
        // and this cell must recover cleanly afterwards.
        // SYNTHOS-088: the dark request is PUBLISHED cell-wide
        // (both cell-1 cores must go dark or the surviving
        // heartbeat never lets the monitor declare the stall);
        // the release clears the shared flag. Dark is
        // RECOVERABLE — a core that entered the dark spin while
        // holding a cell lock simply resumes and releases it
        // (bounded wait, no reset, no abandonment).
        log_info!("CELL 1: load engaged (interrupts dark until release)\n\r");
        // Monotonic token (never collides with a stale ack from
        // an earlier dark round — the request slot resets to 0).
        let token = crate::shared_region::dark_seq().fetch_add(1, core::sync::atomic::Ordering::AcqRel) + 1;
        crate::shared_region::dark().store(token, core::sync::atomic::Ordering::Release);
        ack_dark_self(token);
        let _ = crate::cell_protocol::send(
            crate::cell_protocol::CH_REPLIES,
            crate::cell_protocol::KIND_ECHO,
            m.payload,
        );
        x86_64::instructions::interrupts::disable();
        loop {
            if crate::shared_region::dark().load(core::sync::atomic::Ordering::Acquire) == 0 {
                break;
            }
            // Belt: consume the channel release too (the
            // authority sends it after clearing the flag).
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
        // The release may have landed in the ring after the
        // flag cleared -- consume it so it never reads as a
        // stray later (best-effort; strays are drained anyway).
        let _ = crate::cell_protocol::try_receive(crate::cell_protocol::CH_COMMANDS);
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

/// SYNTHOS-088: ack this CPU's quiesce slot at `gen`.
fn ack_quiesce_self(gen: u64) {
    let cpu = crate::per_cpu::current_cpu_id() as usize;
    if cpu < MAX_CPUS {
        crate::shared_region::ack_quiesce(cpu).store(gen, core::sync::atomic::Ordering::Release);
    }
}

/// SYNTHOS-088: ack this CPU's dark slot.
fn ack_dark_self(token: u64) {
    let cpu = crate::per_cpu::current_cpu_id() as usize;
    if cpu < MAX_CPUS {
        crate::shared_region::ack_dark(cpu).store(token, core::sync::atomic::Ordering::Release);
    }
}

/// SYNTHOS-088: the multi-AP cell's coordination check. Called
/// from every non-authority core's TIMER TICK (scheduler::
/// timer_interrupt, before any lock) and from the poll paths
/// (poll_cell_commands). Two requests:
///  - QUIESCE (nonzero quiesce_gen != this CPU's ack): ack and
///    halt FOREVER (the rotation's INIT will reset this core;
///    the ack is the authority's gate). May fire while this
///    core holds a cell lock mid-syscall — the rotation's
///    wholesale abandonment (cells::abandon_locks) covers the
///    stale word; recorded honest gap (audit §10.8).
///  - DARK (nonzero dark != this CPU's ack): ack and spin with
///    interrupts masked until the flag clears (recoverable).
pub fn check_cell_coordination() {
    if crate::cells::id() == 0 {
        return; // the authority cell never quiesces/darkens
    }
    let cpu = crate::per_cpu::current_cpu_id() as usize;
    if cpu >= MAX_CPUS {
        return;
    }
    let gen = crate::shared_region::quiesce_gen().load(core::sync::atomic::Ordering::Acquire);
    if gen != 0
        && crate::shared_region::ack_quiesce(cpu).load(core::sync::atomic::Ordering::Acquire) != gen
    {
        crate::shared_region::ack_quiesce(cpu).store(gen, core::sync::atomic::Ordering::Release);
        x86_64::instructions::interrupts::disable();
        loop {
            x86_64::instructions::hlt();
        }
    }
    let dark = crate::shared_region::dark().load(core::sync::atomic::Ordering::Acquire);
    if dark != 0
        && crate::shared_region::ack_dark(cpu).load(core::sync::atomic::Ordering::Acquire) != dark
    {
        crate::shared_region::ack_dark(cpu).store(dark, core::sync::atomic::Ordering::Release);
        x86_64::instructions::interrupts::disable();
        while crate::shared_region::dark().load(core::sync::atomic::Ordering::Acquire) != 0 {
            core::hint::spin_loop();
        }
        // IF is restored by iret (tick path) / re-enabled by the
        // caller (poll path) — do not enable it here: from tick
        // context the interrupted RFLAGS owns it.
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
    // SYNTHOS-088: the coordination check must run even when the
    // channel is empty — a quiesced/dark sibling request arrives
    // via the shared region, not the channel.
    check_cell_coordination();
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
    // and tick counter). SYNTHOS-087: the NORMAL build now opens
    // this gate from kernel_main (commit a966018's "pending
    // lock-order hardening" audit is docs/AP_SCHEDULING_AUDIT.md);
    // the GEN2 build sets its own gate in ap_init (rotation-scoped;
    // see the comment there).
    //
    // SYNTHOS-086 slice (c2c): the gen2 (patched-image) build
    // prints a DIFFERENT marker here — the old/new images are
    // distinguishable in the serial evidence of a patched
    // rotation (this line is the proof that DIFFERENT code is
    // running on the rotated core).
    log_info!("CELL ");
    crate::kprint::print_u64(crate::cells::id() as u64);
    #[cfg(not(feature = "gen2"))]
    log_info!(": AP online in cell context\n\r");
    #[cfg(feature = "gen2")]
    log_info!(": PATCHED IMAGE online (generation 2)\n\r");

    // SYNTHOS-085 slice (c)/(d): while gated, service the
    // inter-cell protocol — poll this cell's command channel.
    // Wakes on timer ticks (100 Hz, SYNTHOS-082), so a round trip
    // completes within ~10 ms.
    //
    // SYNTHOS-087: the gated loop ALSO polls the migration
    // intake — kernel_main's boot-time migration publishes into
    // the shared slot BEFORE opening the gate, and this is where
    // the normal image consumes it (mirroring gen2's ap_init
    // intake). GATED-ONLY, deliberately: an UNGATED cell must not
    // steal a mid-run migration record that belongs to a
    // replacement image (the c3 flow: agent publishes, THEN
    // requests the rotation — only the new image's ap_init
    // intake may consume it).
    while !SCHEDULING_ENABLED.load(Ordering::Acquire) {
        crate::migration::intake();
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
    // SYNTHOS-088: THIS AP's cell's grant (was hardcoded cell 1,
    // valid only while every AP was cell 1 — cell 0's AP would
    // have stolen cell 1's frames on the 2x2 map).
    let cell = crate::cells::id();
    let base =
        crate::memory::alloc_contiguous_for_cell(cell, KSTACK_PAGES).expect("AP kernel stack");
    base.as_usize() as u64 + (KSTACK_PAGES * 4096) as u64
}

fn allocate_ap_fault_stack() -> u64 {
    const FSTACK_PAGES: usize = 4;
    let cell = crate::cells::id();
    let base =
        crate::memory::alloc_contiguous_for_cell(cell, FSTACK_PAGES).expect("AP fault stack");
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

    // SYNTHOS-088: the IPIs are TARGETED (ICR destination field
    // in the high dword; NO delivery shorthand) — the pre-088
    // broadcast encodings were "targeted" only while exactly one
    // AP existed.

    #[kani::proof]
    fn verify_init_ipi_encoding() {
        // INIT assert: edge + assert + INIT delivery, no shorthand.
        // The canonical 0x4500 is EDGE-triggered (bit 15 clear) —
        // the 2026-12-23 runaway audit: this harness's old
        // `trigger == 1` claim was wrong (it described the
        // comment, not the constant); sweep-070 caught the
        // mismatch. Edge assert is the standard encoding (Linux,
        // SeaBIOS both send APIC_DM_INIT edge).
        let icr: u32 = 0x0000_4500;
        let dest_short = (icr >> 18) & 0x3;
        let trigger = (icr >> 15) & 1;
        let level = (icr >> 14) & 1;
        let delivery = (icr >> 8) & 0x7;
        assert_eq!(dest_short, 0x0);  // no shorthand (targeted)
        assert_eq!(trigger, 0);       // edge (bit 15 clear)
        assert_eq!(level, 1);         // assert
        assert_eq!(delivery, 0x5);    // INIT
    }

    #[kani::proof]
    fn verify_init_deassert_encoding() {
        // INIT DEassert: LEVEL + deassert + INIT delivery, no
        // shorthand. RUNAWAY-AUDIT FIX 2026-12-23: the SDM/MP-spec
        // deassert must be level-triggered — the old constant
        // 0x0000_0500 (edge) is the kernel bug sweep-070's first
        // functional catch (see send_init_ipi).
        let icr: u32 = 0x0000_8500;
        let dest_short = (icr >> 18) & 0x3;
        let trigger = (icr >> 15) & 1;
        let level = (icr >> 14) & 1;
        let delivery = (icr >> 8) & 0x7;
        assert_eq!(dest_short, 0x0);  // no shorthand (targeted)
        assert_eq!(trigger, 1);       // level-triggered (required for deassert)
        assert_eq!(level, 0);         // deassert
        assert_eq!(delivery, 0x5);    // INIT
    }

    #[kani::proof]
    fn verify_sipi_encoding() {
        let vector: u8 = kani::any();
        let icr: u32 = 0x0000_0600 | (vector as u32);
        let dest_short = (icr >> 18) & 0x3;
        let delivery = (icr >> 8) & 0x7;
        let vec = icr & 0xFF;
        assert_eq!(dest_short, 0x0);     // no shorthand (targeted)
        assert_eq!(delivery, 0x6);       // Startup
        assert_eq!(vec, vector as u32);  // vector preserved
    }

    #[kani::proof]
    fn verify_targeted_destination_field() {
        // The ICR high dword carries the destination APIC ID in
        // bits 63:56 (xAPIC): high == apic_id << 24.
        let apic_id: u8 = kani::any();
        let high: u32 = (apic_id as u32) << 24;
        assert_eq!((high >> 24) as u8, apic_id);
        assert_eq!(high & 0x00FF_FFFF, 0);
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

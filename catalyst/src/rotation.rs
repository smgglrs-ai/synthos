//! Cell rotation sequence (SYNTHOS-086 slices (c1)/(c2c)).
//!
//! Extracted from kernel_main so the SAME verified sequence serves
//! both callers:
//!  - kernel_main: the boot-time SAME-IMAGE rotation (the c1
//!    gauntlet — fallback when nothing is staged; runs before the
//!    scheduler starts, exactly as before);
//!  - the SYS_GET_INFO INFO_ROTATE_CELL subcommand: the
//!    PATCHED-IMAGE rotation (c2c), agent-driven from syscall
//!    context after stage_cell_image succeeded.
//!
//! Sequence: quiesce (KIND_ROTATE -> ack) -> authority state reset
//! (cells::reset_cell_for_rotation) -> channel teardown + re-mint
//! -> [patched only: trampoline CR3/entry slot override] -> re-SIPI
//! (smp::start_one_ap) -> health -> round trip.
//!
//! HONEST GAPS (inherited from c1, restated):
//!  - in-flight channel messages at the boundary are CARRIED
//!    OVER by the drain protocol (SYNTHOS-086 slice (c3)) — the
//!    c1 honest-loss gap is CLOSED for undelivered ring
//!    contents; what remains lost is only what a SENDER fails to
//!    enqueue before the quiesce (no end-to-end delivery
//!    guarantee across the boundary — the message must already
//!    be in the ring when the reset runs);
//!  - old AP stacks leak a few pages per rotation (cross-cell
//!    free is the migration protocol's (c3) job);
//!  - the rotation stalls the whole system for its duration when
//!    driven from a syscall (no user process runs while the caller
//!    blocks in the sequence) — the bounded-stall theorem (slice
//!    (e), interlocked with 088) is the fix;
//!  - multi-rotation generation counting is hardcoded per call
//!    site (boot-time = generation 2, patched = generation 3);
//!    a counter is the c3 follow-up.

use crate::cell_protocol;
use crate::cells;
use crate::interrupts;
use crate::kprint;
use crate::smp;

/// SYNTHOS-086 slice (c3): the CHANNEL DRAIN PROOF payload. The
/// rotating cell's LAST act (after the quiesce ack) enqueues an
/// echo with this payload on CH_REPLIES that the authority
/// deliberately does NOT consume before the reset — the
/// in-flight message the drain protocol must carry across the
/// epoch boundary. Distinctive enough to never collide with a
/// round-trip payload (0xFEED_C0D0 | generation).
pub const DRAIN_PROOF_PAYLOAD: u64 = 0x0D2A_1E12;

/// Run one cell-1 rotation to `target_generation`. If a patched
/// image is staged (and `allow_patched`), the trampoline's CR3 and
/// entry slots are pointed at it before the re-SIPI — the
/// replacement core boots into the NEW image. Otherwise the slots
/// keep their boot values (same-image rotation, the c1 path).
pub fn rotate_cell(target_generation: u64, allow_patched: bool) -> Result<(), &'static str> {
    let current_generation = target_generation - 1;

    // Consume the staged image (if any and allowed). One-shot:
    // take_staged clears the flag, so a failed rotation cannot
    // re-use stale staged state.
    let staged = if allow_patched {
        crate::loader::cell_image::take_staged()
    } else {
        None
    };

    log_info!("CELL 0: rotation begin (generation ");
    kprint::print_u64(current_generation);
    log_info!(" -> ");
    kprint::print_u64(target_generation);
    log_info!(")\n\r");

    let _ = cell_protocol::send(
        cell_protocol::CH_COMMANDS,
        cell_protocol::KIND_ROTATE,
        target_generation,
    );
    // Wait for the quiesce ack (bounded; the cell polls at
    // 100 Hz). The ack is the message the authority consumes —
    // after it, the cell's drain-proof follow-up (slice (c3))
    // lands in the ring UNCONSUMED (the in-flight message the
    // drain protocol must carry), and the core is cli+hlt and
    // holds no locks.
    let mut acked = false;
    for _ in 0..300 {
        if let Some(m) = cell_protocol::try_receive(cell_protocol::CH_REPLIES) {
            if m.kind == cell_protocol::KIND_ROTATE_ACK {
                acked = true;
                break;
            }
        }
        x86_64::instructions::hlt();
    }
    if !acked {
        log_info!("CELL 0: ROTATION FAILED — no quiesce ack (cell 1 not rotated)\n\r");
        return Err("no quiesce ack");
    }
    log_info!("CELL 0: rotation ack received — cell 1 quiesced\n\r");

    // State reset (authority): flags, health, heartbeat,
    // tables bump region, AP-started. The memory grant and
    // PT pool are INHERITED by the replacement cell (089).
    cells::reset_cell_for_rotation(1).map_err(|e| e)?;

    // Channel teardown + re-mint: a fresh channel epoch — with
    // the DRAIN PROTOCOL (SYNTHOS-086 slice (c3)): reset_channels
    // snapshots the undelivered messages (the drain proof among
    // them), the re-mint recreates the caps, and replay_carried
    // re-injects the snapshot with FRESH seqs (the receivers must
    // tolerate per-epoch seq restart; CellProtocol.tla's
    // NoLossNoReorder is per-epoch — this extends DELIVERY across
    // the boundary within the new epoch).
    cell_protocol::reset_channels().map_err(|e| e)?;
    cell_protocol::init_default_channels();
    let carried = cell_protocol::replay_carried();
    if carried > 0 {
        log_info!("CELL 0: drain protocol carried ");
        kprint::print_u64(carried as u64);
        log_info!(" in-flight message(s) across the epoch boundary\n\r");
    }

    // The drain proof itself: it was replayed synchronously
    // above, so it is already in the fresh CH_REPLIES ring.
    // Consumed here — BEFORE the round trip (whose wait loop
    // discards non-matching messages, which would re-lose it).
    if let Some(m) = cell_protocol::try_receive(cell_protocol::CH_REPLIES) {
        if m.payload == DRAIN_PROOF_PAYLOAD {
            log_info!("CELL 0: drain proof delivered across rotation (payload=");
            kprint::print_hex(m.payload);
            log_info!(")\n\r");
        }
        // Any other residual message is dropped (pre-existing
        // behavior for strays before the ack; only the ack's
        // follow-up is guaranteed carried).
    }

    // Patched rotation: overwrite the trampoline slots the
    // boot-time start_aps filled once (old kernel CR3 + old
    // ap_entry). start_one_ap only rewrites stack+cpu_id; the
    // CR3/entry slots are the rotation's to steer. Raw volatile
    // writes exactly as start_aps does.
    if let Some((pml4, entry)) = staged {
        unsafe {
            core::ptr::write_volatile(
                crate::ap_trampoline::DATA_KERNEL_CR3 as *mut u64,
                pml4,
            );
            core::ptr::write_volatile(
                crate::ap_trampoline::DATA_KERNEL_ENTRY as *mut u64,
                entry,
            );
        }
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
        log_info!("CELL 0: rotation onto PATCHED image (pml4=");
        kprint::print_hex(pml4);
        log_info!(" entry=");
        kprint::print_hex(entry);
        log_info!(")\n\r");
    }

    // Re-SIPI cell 1's core. On -smp 2 the
    // broadcast-excluding-self IPIs ARE targeted at the single
    // AP. The re-booted AP re-runs ap_init: per-CPU setup,
    // ensure_cell_tables (re-carve), TSS stacks from cell 1's
    // OWN grant (089), APIC, then the schedule loop.
    match interrupts::apic_virt_addr() {
        Some(apic_virt) => smp::start_one_ap(1, 1, apic_virt),
        None => {
            log_info!("CELL 0: ROTATION FAILED — no APIC\n\r");
            return Err("no APIC");
        }
    }
    log_info!("CELL 0: cell 1 re-SIPI complete (generation ");
    kprint::print_u64(target_generation);
    log_info!(")\n\r");

    // Wait for the replacement cell's health, then prove the
    // re-established channel with a round trip. The payload
    // encodes the target generation in the low nibble
    // (0xFEED_C0D0 | 2 = feedc0d2 — the c1 evidence line stays
    // byte-identical; generation 3 = feedc0d3).
    let payload = 0xFEED_C0D0 | target_generation;
    let mut online = false;
    for _ in 0..300 {
        if cells::health(1) == cells::CellHealth::Online {
            online = true;
            break;
        }
        x86_64::instructions::hlt();
    }
    if online && cell_protocol::send(cell_protocol::CH_COMMANDS, cell_protocol::KIND_PING, payload).is_ok() {
        for _ in 0..100 {
            if let Some(m) = cell_protocol::try_receive(cell_protocol::CH_REPLIES) {
                if m.payload == payload {
                    log_info!("CELL 0: post-rotation round trip (payload=");
                    kprint::print_hex(m.payload);
                    log_info!(") — ROTATION COMPLETE (generation ");
                    kprint::print_u64(target_generation);
                    log_info!(")\n\r");
                    return Ok(());
                }
            }
            x86_64::instructions::hlt();
        }
    }
    log_info!("CELL 0: replacement cell did not come online\n\r");
    Err("replacement cell did not come online")
}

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
//! SYNTHOS-086 slice (e)-rollback: ROLLBACK RESIDENCY + the
//! STABILITY GATE. The old image is never overwritten — its code
//! and data stay memory-resident; only cell 1's per-cell tables
//! are re-carved. A patched rotation therefore STASHES the
//! pre-rotation trampoline state (the old image's CR3 + ap_entry
//! + generation) and a copy of the migration record BEFORE
//! consuming them, so a REVERSE rotation is possible: if the
//! replacement does not come online within the bounded health
//! window, the authority resets cell 1 again, restores the
//! trampoline slots from the stash, re-SIPIs onto the OLD image,
//! and re-proves it with a health wait + round trip (the scar-
//! tissue analogy: retire the old cell but keep it resident
//! until the replacement passes the health gauntlet). The armed
//! window ENDS when the stability gate passes (health ONLINE +
//! round trip) — the old image stays in memory (abandoning its
//! frames is the honest gap; what ends is the armed-rollback
//! capability).
//!
//! SYNTHOS-088 (multi-AP cells): the sequence generalizes to a
//! cell with TWO CPUs — the quiesce is cell-wide (the receiving
//! core publishes the request in the shared coordination region;
//! every core of the cell acks per-CPU from its poll path or its
//! timer tick; the authority waits for ALL acks before the
//! reset), and the re-SIPI loops start_one_ap over the cell's
//! CPUs (targeted IPIs — a broadcast would reset a live cell-0
//! core). The reset force-unlocks the cell's mutexes: a core
//! acked-and-halted from its timer tick may have been INIT-reset
//! mid-critical-section (audit §10.8 honest gap).
//!
//! SYNTHOS-088 Stage 4 + SYNTHOS-086 slice (e): the
//! ADMISSION-AWARE ROTATION GATE and the BOUNDED-STALL THEOREM.
//! A rotation (and the staging that precedes it) stalls CPUs for
//! a bounded window W (see the B derivation in
//! docs/LIVE_PATCHING_RESEARCH.md; every wait is a hard-capped
//! hlt-poll at 100 Hz). THE KEY ARCHITECTURAL FACT, verified from
//! the code: the timer ISR's preempt path requires USER MODE
//! (interrupts.rs timer_interrupt_inner: `from_user` gate), and
//! the syscall-driven rotation runs in KERNEL mode — its hlt
//! waits are tick-VISIBLE (timer_interrupt runs sched.tick()
//! fully: sleep wakes fire, RT jobs re-queue into their owner
//! CPU's queue, budget accounting advances) but NOT
//! dispatch-YIELDING. The CPU hosting the rotation therefore
//! cannot dispatch user tasks for the window's duration; the
//! naive reading "cell 0's RT tasks run during the wait phases"
//! is FALSE for the hosting CPU.
//!
//! THE THEOREM (the honest form): for every bounded kernel-mode
//! stretch S of the patch operation, all RT tasks pinned to the
//! CPU executing S are demoted BEFORE S begins, and no new RT
//! admission is accepted while the window is open — so no
//! deadline guarantee is ever outstanding on a stalled CPU
//! ("B folded into admission"). Consequences:
//!  - the TARGET cell (cell 1): rt_release_all at rotation entry
//!    (the 088 gate, unchanged);
//!  - the CALLER's cell-0 CPU: rt_release_cpu at STAGING entry
//!    (open_patch_window — staging is a data-proportional
//!    stretch: ML-DSA-44 verify + section copy) and again at
//!    rotation entry (defense in depth: the caller cannot
//!    migrate between syscalls while pinned, but a preemption
//!    window exists in the user-mode gaps — each stretch
//!    re-runs the gate for ITS own CPU);
//!  - SIBLING cell-0 CPUs (at -smp 4): structurally unaffected —
//!    their only interference is the non-preemptible shared
//!    sections (B_np: the scheduler-lock and cell-protocol-spin-
//!    lock stretches, microseconds « one 10 ms tick — inside the
//!    082 U_max 5% kernel margin; the re-SIPI spins and ICR
//!    waits hold NO locks, verified in smp.rs);
//!  - ADMISSION FOLD: sys_rt_admit is REFUSED while the window
//!    is open (fail-closed; the availability cost is recorded —
//!    a crashed agent between stage and rotate leaves admission
//!    refused until reboot, the same one-shot-lifetime class as
//!    the staged flag itself).
//! The boot-time rotation (kernel_main, pre-start_scheduler)
//! cannot affect RT tasks trivially: no user process exists and
//! sys_rt_admit is a syscall — no admission can precede the
//! scheduler.
//! GAUNTLET: the rt_rotation_probe example (config-over-IPC)
//! keeps admitted RT workers on every cell-0 CPU through the
//! full stage->rotate->rollback chain; each worker classifies
//! its deadline misses as HARD (guarantee outstanding — must be
//! ZERO) or SOFT (demoted by the gate — the documented policy).
//! scripts/test-rt-rotation.sh asserts hard=0 for every worker
//! (the theorem) plus the strong zero-total-miss form for the
//! non-hosting worker on the quiet disk.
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
//!  - CLOSED (slice (e), this change): "the rotation stalls the
//!    whole system for its duration when driven from a syscall"
//!    — the bounded-stall theorem now covers it: the stall is
//!    PER-CPU and window-bounded (the gate + the admission fold
//!    above; the boot-time c1 note about a system-wide stall was
//!    written pre-087, when the BSP was the only scheduled CPU —
//!    at -smp 2 the authority cell still has one CPU, so the
//!    hosting CPU's stall is the whole cell-0 dispatch by
//!    construction, which is exactly what the gate demotes);
//!  - multi-rotation generation counting is hardcoded per call
//!    site (boot-time = generation 2); the PATCHED counter below
//!    is the (c3-predicted) follow-up for the agent-driven tier.
//!
//! ROLLBACK honest gaps (this slice):
//!  - the failed image's grant block stays marked used in the
//!    live allocator (abandoned, never freed — cross-cell free
//!    remains the migration protocol's job);
//!  - rollback restores the CELL, not per-process state the
//!    failed image already consumed: a migrated process whose
//!    intake ran on the failed image is re-attachable only from
//!    the rollback record copy (implemented — see
//!    migration::reattach_rollback); the gauntlet's bad-image
//!    rotation migrates NOBODY, so the re-attach path is
//!    implemented but not exercised by the gauntlet (the
//!    negative control deliberately has no migrant — recorded
//!    honest gap; exercising it needs a second trivial process,
//!    the follow-up). BONUS (gauntlet evidence): the quiesced
//!    image's OWN resident processes (the gen2-side migrant) DO
//!    survive the rollback — the restored image re-runs ap_init
//!    over persisted statics and resumes its scheduler where it
//!    left off (the gauntlet asserts the migrant's alive lines
//!    continue past ROLLBACK COMPLETE);
//!  - the restored image re-runs ap_init over PERSISTED statics
//!    (a re-SIPI does not re-zero BSS): its tables once-flags
//!    are still set, so it SKIPS ensure_cell_tables and resumes
//!    on its previous tables. Sound in this flow because the
//!    failed image hangs BEFORE carving (the badboot gate is at
//!    ap_init's very top) — a failed image that got further into
//!    bring-up would have re-carved the shared physical table
//!    region and the restored image's stale once-flags would
//!    skip the needed re-carve; cross-image once-flag coherence
//!    (e.g. a rollback generation counter in the shared region)
//!    is the follow-up.
//!  - the bounded-stall-under-RT half of slice (e) is CLOSED
//!    (this change; it was gated on SYNTHOS-088, which landed).

use crate::cell_protocol;
use crate::cells;
use crate::interrupts;
use crate::kprint;
use crate::smp;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// SYNTHOS-086 slice (c3): the CHANNEL DRAIN PROOF payload. The
/// rotating cell's LAST act (after the quiesce ack) enqueues an
/// echo with this payload on CH_REPLIES that the authority
/// deliberately does NOT consume before the reset — the
/// in-flight message the drain protocol must carry across the
/// epoch boundary. Distinctive enough to never collide with a
/// round-trip payload (0xFEED_C0D0 | generation).
pub const DRAIN_PROOF_PAYLOAD: u64 = 0x0D2A_1E12;

// ============================================================================
// SYNTHOS-086 slice (e)-rollback: ROLLBACK RESIDENCY.
// ============================================================================

/// The rollback stash — the pre-rotation trampoline state (the
/// values start_aps wrote at boot, or the PREVIOUS patched
/// rotation wrote — whichever image cell 1 was running when THIS
/// rotation began), snapshotted BEFORE the trampoline slots are
/// overwritten. While `armed` is set, a rotation whose replacement
/// fails the stability gate can be REVERSED onto the stashed
/// image. `armed` clears when the stability gate passes (health
/// ONLINE + round trip) — the residency window ends.
struct RollbackStash {
    cr3: AtomicU64,
    entry: AtomicU64,
    /// The generation the OLD image was running (restored on
    /// rollback — the reverse rotation's round-trip payload).
    generation: AtomicU64,
    armed: AtomicBool,
    /// Is the migration-record copy valid (a process was migrated
    /// into THIS rotation — re-attachable on rollback)?
    migrant_valid: AtomicBool,
    /// The kernel-side COPY of the shared-region migration record
    /// (the slot itself is consumed by the replacement's intake —
    /// snapshot taken before the re-SIPI; see migration.rs).
    migrant: core::cell::UnsafeCell<crate::shared_region::MigrationRecord>,
}

// SAFETY: the stash is only touched from the rotation sequence,
// which runs entirely on the BSP (cell 0) in syscall context with
// cell 1 quiesced — no concurrent access exists by construction
// (the same argument as the trampoline data slots themselves).
unsafe impl Sync for RollbackStash {}

#[allow(clippy::declare_interior_mutable_const)]
static ROLLBACK: RollbackStash = RollbackStash {
    cr3: AtomicU64::new(0),
    entry: AtomicU64::new(0),
    generation: AtomicU64::new(0),
    armed: AtomicBool::new(false),
    migrant_valid: AtomicBool::new(false),
    // Zeroed bytes: an invalid record (migrant_valid gates every
    // read). A const MigrationRecord constructor does not exist;
    // the record is plain repr(C) data.
    migrant: core::cell::UnsafeCell::new(unsafe { core::mem::zeroed() }),
};

/// Is the armed-rollback window open? (smp.rs consults this to
/// give a rotated core the LONGER boot-wait budget — a rollback
/// re-SIPI boots a patched-generation image whose AP_STARTED the
/// old image cannot observe.)
pub fn rollback_armed() -> bool {
    ROLLBACK.armed.load(Ordering::Acquire)
}

// ============================================================================
// SYNTHOS-086 slice (e): the BOUNDED-STALL WINDOW (the admission
// fold — see the module header's theorem statement).
// ============================================================================

/// The patch-operation window: open from STAGING entry until the
/// rotation sequence returns (stage -> migrate -> rotate ->
/// rollback). While open, sys_rt_admit is REFUSED (fail-closed:
/// no deadline guarantee can be granted onto a CPU whose dispatch
/// is stalled or about to stall) and the gate has demoted the RT
/// load pinned to every CPU that hosts a window stretch. The
/// boot-time rotation (kernel_main, pre-scheduler) opens and
/// closes it vacuously — no user code exists to admit.
static PATCH_WINDOW: AtomicBool = AtomicBool::new(false);

/// Is the patch window open? (sys_rt_admit consults this.)
pub fn patch_window_open() -> bool {
    PATCH_WINDOW.load(Ordering::Acquire)
}

/// Open the patch window at STAGING entry: demote the RT tasks
/// pinned to the CALLER's CPU (staging is a data-proportional
/// kernel-mode stretch — ML-DSA-44 verify + section copy — on the
/// caller's CPU) and refuse new admissions from here until the
/// rotation sequence closes the window. Returns the demoted count
/// (the serial line is the gauntlet's gate-firing evidence).
pub fn open_patch_window() -> usize {
    let caller = crate::per_cpu::current_cpu_id() as usize;
    // Bare caller-cell scheduler acquisition (leaf usage, no
    // other lock held — the audit §10.4 pattern).
    let demoted = {
        let cell = cells::current();
        let mut sched = cell.scheduler.lock();
        sched.rt_release_cpu(caller)
    };
    PATCH_WINDOW.store(true, Ordering::Release);
    demoted
}

/// Close the patch window (the rotation sequence's exit — success,
/// failure, or rollback). The window's one-shot-lifetime hazard is
/// inherited from the staged flag: an agent that stages but never
/// rotates leaves admission refused until reboot (fail-closed,
/// availability-only — recorded honest gap).
fn close_patch_window() {
    PATCH_WINDOW.store(false, Ordering::Release);
}

/// Close the patch window when STAGING ITSELF failed (the stage
/// syscall's error path — the old image keeps running and there is
/// no rotation to close the window). Public for the syscall
/// handler's failure arm; keeps the one-shot-lifetime hazard at
/// its smallest scope (a failed stage does not wedge admission).
pub fn close_patch_window_for_failed_stage() {
    close_patch_window();
}

/// The agent-driven PATCHED-rotation tier: generation counting
/// (the c2b hardcoded-3 honest gap, closed here for this tier —
/// the boot-time same-image rotation keeps its call-site constant
/// because nothing is staged before the scheduler starts).
static PATCHED_ROTATION_COUNT: AtomicU64 = AtomicU64::new(0);

/// SYNTHOS-086 slice (e)-rollback: the agent-driven patched
/// rotation — generation 3 for the first, 4 for the second (the
/// bad-image negative control runs a SECOND patched rotation in
/// the same boot).
pub fn rotate_patched() -> Result<(), &'static str> {
    let n = PATCHED_ROTATION_COUNT.fetch_add(1, Ordering::Relaxed);
    rotate_cell(3 + n, true)
}

/// Stash the pre-rotation trampoline state + migration record so
/// the rotation can be reversed (slice (e)-rollback). Called ONLY
/// in the patched path, BEFORE the trampoline slots are
/// overwritten.
fn stash_rollback_state(current_generation: u64) {
    let (old_cr3, old_entry) = unsafe {
        (
            core::ptr::read_volatile(crate::ap_trampoline::DATA_KERNEL_CR3 as *const u64),
            core::ptr::read_volatile(crate::ap_trampoline::DATA_KERNEL_ENTRY as *const u64),
        )
    };
    ROLLBACK.cr3.store(old_cr3, Ordering::Release);
    ROLLBACK.entry.store(old_entry, Ordering::Release);
    ROLLBACK
        .generation
        .store(current_generation, Ordering::Release);

    // Snapshot the migration record (peek does NOT consume — the
    // replacement's intake still needs the shared slot). No
    // record = no migrant this rotation (the bad-image negative
    // control deliberately migrates nobody).
    match crate::shared_region::migration_peek() {
        Some(r) => {
            unsafe {
                core::ptr::copy_nonoverlapping(
                    r as *const _ as *const u8,
                    ROLLBACK.migrant.get() as *mut u8,
                    core::mem::size_of::<crate::shared_region::MigrationRecord>(),
                );
            }
            ROLLBACK.migrant_valid.store(true, Ordering::Release);
        }
        None => {
            ROLLBACK.migrant_valid.store(false, Ordering::Release);
        }
    }

    ROLLBACK.armed.store(true, Ordering::Release);
    log_info!("CELL 0: rollback residency ARMED (old image cr3=");
    kprint::print_hex(old_cr3);
    log_info!(" entry=");
    kprint::print_hex(old_entry);
    log_info!(")\n\r");
}

/// THE ROLLBACK (SYNTHOS-086 slice (e)-rollback): reverse-rotate
/// cell 1 onto the stashed OLD image after the replacement failed
/// the stability gate. Mirrors the forward sequence: state reset
/// (the failed image's half-initialized tables are abandoned —
/// the same construction argument as the forward reset; the
/// failed image is cli+hlt or hung and holds no locks), trampoline
/// slots restored from the stash, channel epoch torn down and
/// re-minted (the drain machinery runs AGAIN — carried messages
/// survive the same way), re-SIPI, bounded health wait, round
/// trip, and re-attach of the migrated process (if any) to CELL
/// 0's scheduler from the rollback record copy.
///
/// Returns Err even on a SUCCESSFUL rollback: the rotation's goal
/// (the replacement live) was NOT achieved — the caller's error
/// path and the kernel serial lines ("ROLLBACK engaged" /
/// "ROLLBACK COMPLETE") are the evidence. The system is restored,
/// the rotation is not.
fn execute_rollback(failed_generation: u64) -> Result<(), &'static str> {
    // Consume the armed window (one-shot: a rollback cannot be
    // rolled back — there is no second stash).
    ROLLBACK.armed.store(false, Ordering::Release);
    let restored_generation = ROLLBACK.generation.load(Ordering::Acquire);

    log_info!("CELL 0: replacement cell did not come online — STABILITY GATE FAILED (generation ");
    kprint::print_u64(failed_generation);
    log_info!(")\n\r");
    log_info!("CELL 0: ROLLBACK engaged — old image restored\n\r");

    // Drop the failed image's grant-block reservation FIRST (the
    // reset below writes the handoff; the restored image must not
    // be told to reserve the failed image's block). The block
    // stays marked used in the LIVE allocator (abandoned, not
    // freed — honest gap).
    crate::loader::cell_image::forget_image_block();

    // 1. Reset cell 1's state again — the failed image's
    //    half-initialized tables are abandoned (same construction
    //    argument as the forward reset: the core is INIT-reset,
    //    holds no locks).
    cells::reset_cell_for_rotation(1)?;

    // 2. Restore the trampoline slots from the stash — the
    //    re-SIPI below boots the OLD image.
    let cr3 = ROLLBACK.cr3.load(Ordering::Acquire);
    let entry = ROLLBACK.entry.load(Ordering::Acquire);
    unsafe {
        core::ptr::write_volatile(crate::ap_trampoline::DATA_KERNEL_CR3 as *mut u64, cr3);
        core::ptr::write_volatile(crate::ap_trampoline::DATA_KERNEL_ENTRY as *mut u64, entry);
    }
    core::sync::atomic::fence(Ordering::SeqCst);
    log_info!("CELL 0: rollback trampoline restored (pml4=");
    kprint::print_hex(cr3);
    log_info!(" entry=");
    kprint::print_hex(entry);
    log_info!(")\n\r");

    // 3. Channel epoch resets AGAIN — the drain machinery runs a
    //    second time (carried messages survive via the same
    //    carry-over; per-epoch seq restart tolerated by design).
    cell_protocol::reset_channels().map_err(|e| e)?;
    cell_protocol::init_default_channels();
    let carried = cell_protocol::replay_carried();
    if carried > 0 {
        log_info!("CELL 0: drain protocol carried ");
        kprint::print_u64(carried as u64);
        log_info!(" message(s) across the rollback boundary\n\r");
    }
    if let Some(m) = cell_protocol::try_receive(cell_protocol::CH_REPLIES) {
        if m.payload == DRAIN_PROOF_PAYLOAD {
            log_info!("CELL 0: drain proof delivered across rollback (payload=");
            kprint::print_hex(m.payload);
            log_info!(")\n\r");
        }
    }

    // 4. Re-SIPI onto the OLD image. NOTE: the restored image
    //    re-runs ap_init over PERSISTED statics (BSS is not
    //    re-zeroed) — see the module honest-gaps note.
    let apic_virt = match interrupts::apic_virt_addr() {
        Some(v) => v,
        None => {
            log_info!("CELL 0: ROLLBACK FAILED — no APIC\n\r");
            return Err("rollback failed: no APIC");
        }
    };
    smp::start_cell_aps(1, apic_virt);
    log_info!("CELL 0: rollback re-SIPI complete (generation ");
    kprint::print_u64(restored_generation);
    log_info!(" restored)\n\r");

    // 5. Bounded health wait (the same window as the forward
    //    stability gate).
    let mut online = false;
    for _ in 0..300 {
        if cells::health(1) == cells::CellHealth::Online {
            online = true;
            break;
        }
        x86_64::instructions::hlt();
    }
    if !online {
        log_info!("CELL 0: ROLLBACK FAILED — old image did not come online\n\r");
        return Err("rollback failed: old image did not come online");
    }

    // 6. Round trip in the restored epoch. The payload encodes the
    //    RESTORED generation (feedc0d3 for the gauntlet's second
    //    rotation — the prefix "post-rollback" distinguishes it
    //    from the forward gen-3 line).
    let payload = 0xFEED_C0D0 | restored_generation;
    if cell_protocol::send(
        cell_protocol::CH_COMMANDS,
        cell_protocol::KIND_PING,
        payload,
    )
    .is_err()
    {
        log_info!("CELL 0: ROLLBACK FAILED — ping send failed\n\r");
        return Err("rollback failed: ping send failed");
    }
    let mut tripped = false;
    for _ in 0..100 {
        if let Some(m) = cell_protocol::try_receive(cell_protocol::CH_REPLIES) {
            if m.payload == payload {
                tripped = true;
                break;
            }
        }
        x86_64::instructions::hlt();
    }
    if !tripped {
        log_info!("CELL 0: ROLLBACK FAILED — no round trip on the restored image\n\r");
        return Err("rollback failed: no round trip");
    }
    log_info!("CELL 0: post-rollback round trip (payload=");
    kprint::print_hex(payload);
    log_info!(") — ROLLBACK COMPLETE (generation ");
    kprint::print_u64(restored_generation);
    log_info!(" restored)\n\r");

    // 7. Re-attach the migrated process (if one was stashed for
    //    THIS rotation) to CELL 0's scheduler from the rollback
    //    record copy — the shared slot was consumed by the failed
    //    image's intake (or never written), but the process's
    //    tables/stacks were never freed: the detach nulled the
    //    descriptors on cell 0's entry, so the re-attach registers
    //    on a FRESH entry exactly like intake does.
    if ROLLBACK.migrant_valid.load(Ordering::Acquire) {
        let rec = unsafe { &*ROLLBACK.migrant.get() };
        match crate::migration::reattach_rollback(rec) {
            Ok(()) => {}
            Err(e) => {
                log_info!("CELL 0: rollback re-attach REFUSED (");
                kprint::print_str(e);
                log_info!(")\n\r");
            }
        }
        ROLLBACK.migrant_valid.store(false, Ordering::Release);
    } else {
        log_info!("CELL 0: no migrated process to re-attach (this rotation migrated nobody)\n\r");
    }

    // The rotation FAILED (the replacement never passed the gate);
    // the SYSTEM is restored. Err tells the agent its bad-image
    // rotation did not take — the kernel serial above is the
    // authoritative evidence.
    Err("replacement failed the stability gate — ROLLBACK engaged (old image restored)")
}

/// Run one cell-1 rotation to `target_generation`. If a patched
/// image is staged (and `allow_patched`), the trampoline's CR3 and
/// entry slots are pointed at it before the re-SIPI — the
/// replacement core boots into the NEW image. Otherwise the slots
/// keep their boot values (same-image rotation, the c1 path).
///
/// SYNTHOS-086 slice (e): the wrapper owns the BOUNDED-STALL
/// WINDOW — the syscall-driven rotation is a kernel-mode stretch
/// on the caller's CPU, so the window (opened at staging) stays
/// open for the sequence's duration and closes on every exit.
pub fn rotate_cell(target_generation: u64, allow_patched: bool) -> Result<(), &'static str> {
    PATCH_WINDOW.store(true, Ordering::Release);
    let r = rotate_cell_inner(target_generation, allow_patched);
    close_patch_window();
    r
}

fn rotate_cell_inner(target_generation: u64, allow_patched: bool) -> Result<(), &'static str> {
    let current_generation = target_generation - 1;

    // SYNTHOS-088 Stage 4 + SYNTHOS-086 slice (e): ADMISSION-AWARE
    // ROTATION GATE. Demote the TARGET cell's admitted RT tasks
    // first (the 088 policy: a rotation stalls the cell's CPUs
    // for the bounded window, and no RT task may hold a deadline
    // guarantee across it), then re-run the caller-CPU half for
    // THIS stretch (defense in depth: staging demoted the
    // staging-host's CPU, and the caller cannot migrate between
    // syscalls while mid-stretch — but the user-mode gaps between
    // stage/migrate/rotate admit a preemption window, so each
    // stretch re-arms the gate for its own CPU). Bare cross-cell
    // scheduler acquisition (leaf usage, no other lock held —
    // audit §10.4).
    let demoted = {
        let cell = cells::for_cpu(1);
        let mut sched = cell.scheduler.lock();
        sched.rt_release_all()
    };
    if demoted > 0 {
        log_info!("CELL 0: ROTATION RT GATE — demoted ");
        kprint::print_u64(demoted as u64);
        log_info!(
            " RT task(s) on cell 1 (admission-aware rotation, SYNTHOS-088)
\r"
        );
    }
    // SYNTHOS-086 slice (e): the CALLER-CPU half, always logged
    // (the line names the stretch's host CPU — the gauntlet's
    // strong-form check reads it; the demoted count is normally 0
    // here because staging already demoted this CPU and the open
    // window refuses re-admission).
    let caller_cpu = crate::per_cpu::current_cpu_id();
    let demoted_c0 = {
        let cell = cells::current();
        let mut sched = cell.scheduler.lock();
        sched.rt_release_cpu(caller_cpu as usize)
    };
    log_info!("CELL 0: ROTATION RT GATE — caller cpu ");
    kprint::print_u64(caller_cpu as u64);
    log_info!(" (");
    kprint::print_u64(demoted_c0 as u64);
    log_info!(
        " RT task(s) demoted on cell 0, SYNTHOS-086 (e) bounded-stall)
\r"
    );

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

    // SYNTHOS-088: with TWO CPUs in cell 1 the channel ack only
    // proves the RECEIVING core. Wait for every cell-1 CPU's
    // per-CPU quiesce ack (the sibling learns from its tick or
    // poll path; bounded ~3 s) — the "cell holds no locks"
    // reset premise requires ALL cores halted.
    let mut all_quiesced = false;
    for _ in 0..300 {
        all_quiesced = cells::cell_cpus(1).all(|cpu| {
            crate::shared_region::ack_quiesce(cpu).load(core::sync::atomic::Ordering::Acquire)
                == target_generation
        });
        if all_quiesced {
            break;
        }
        x86_64::instructions::hlt();
    }
    if !all_quiesced {
        log_info!("CELL 0: ROTATION FAILED — cell 1 quiesce acks missing (multi-AP)\n\r");
        return Err("cell quiesce acks missing");
    }

    // State reset (authority): flags, health, heartbeat,
    // tables bump region, AP-started. The memory grant and
    // PT pool are INHERITED by the replacement cell (089).
    // SYNTHOS-088 recovery: these two `?` returns were the ONLY
    // silent failure exits in the rotation sequence — an
    // intermittent gen-4-window stall ("rollback never engaged",
    // the BSP alive and ticking with no marker lines) could not
    // be distinguished from a hang until they logged (see audit
    // §10.8's residual-gap record).
    if let Err(e) = cells::reset_cell_for_rotation(1) {
        log_info!("CELL 0: ROTATION FAILED — state reset (");
        kprint::print_str(e);
        log_info!(")\n\r");
        return Err(e);
    }

    // Channel teardown + re-mint: a fresh channel epoch — with
    // the DRAIN PROTOCOL (SYNTHOS-086 slice (c3)): reset_channels
    // snapshots the undelivered messages (the drain proof among
    // them), the re-mint recreates the caps, and replay_carried
    // re-injects the snapshot with FRESH seqs (the receivers must
    // tolerate per-epoch seq restart; CellProtocol.tla's
    // NoLossNoReorder is per-epoch — this extends DELIVERY across
    // the boundary within the new epoch).
    if let Err(e) = cell_protocol::reset_channels() {
        log_info!("CELL 0: ROTATION FAILED — channel reset (");
        kprint::print_str(e);
        log_info!(")\n\r");
        return Err(e);
    }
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
    let mut was_patched = false;
    if let Some((pml4, entry)) = staged {
        was_patched = true;
        // SYNTHOS-086 slice (e)-rollback: STASH the pre-rotation
        // trampoline state BEFORE overwriting — the old image is
        // still fully resident (only cell 1's per-cell tables get
        // re-carved), so a reverse rotation stays possible until
        // the stability gate passes.
        stash_rollback_state(current_generation);
        unsafe {
            core::ptr::write_volatile(crate::ap_trampoline::DATA_KERNEL_CR3 as *mut u64, pml4);
            core::ptr::write_volatile(crate::ap_trampoline::DATA_KERNEL_ENTRY as *mut u64, entry);
        }
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
        log_info!("CELL 0: rotation onto PATCHED image (pml4=");
        kprint::print_hex(pml4);
        log_info!(" entry=");
        kprint::print_hex(entry);
        log_info!(")\n\r");
    }

    // Re-SIPI cell 1's CPUs. SYNTHOS-088: start_cell_aps loops
    // the TARGETED start over every CPU of the cell (serialized
    // by the shared ap_online wait — the trampoline slots are
    // single-use; a broadcast would also reset a live cell-0
    // core). The re-booted APs re-run ap_init: per-CPU setup,
    // ensure_cell_tables (re-carve), TSS stacks from cell 1's
    // OWN grant (089), APIC, then the schedule loop.
    match interrupts::apic_virt_addr() {
        Some(apic_virt) => smp::start_cell_aps(1, apic_virt),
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
    if online
        && cell_protocol::send(
            cell_protocol::CH_COMMANDS,
            cell_protocol::KIND_PING,
            payload,
        )
        .is_ok()
    {
        for _ in 0..100 {
            if let Some(m) = cell_protocol::try_receive(cell_protocol::CH_REPLIES) {
                if m.payload == payload {
                    // SYNTHOS-086 slice (e)-rollback: the STABILITY
                    // GATE PASSED (health ONLINE + round trip) —
                    // end the armed-rollback residency window. The
                    // old image stays resident in memory (abandoning
                    // its frames is the honest gap); what ends is
                    // the armed-rollback capability.
                    if was_patched && ROLLBACK.armed.load(Ordering::Acquire) {
                        ROLLBACK.armed.store(false, Ordering::Release);
                        ROLLBACK.migrant_valid.store(false, Ordering::Release);
                        // Adopt the replacement's LIVE grant
                        // allocator (self-bootstrapped at the grant
                        // base) as this image's view of cell 1's
                        // grant: the two views have DIVERGED (the
                        // replacement bootstrapped fresh), and a
                        // LATER staging (the bad-image negative
                        // control) must not allocate over the live
                        // image's stacks/tables.
                        if let Err(e) = crate::memory::adopt_rotation_grant(1) {
                            log_info!("CELL 0: grant adoption failed (");
                            kprint::print_str(e);
                            log_info!(")\n\r");
                        }
                        log_info!(
                            "CELL 0: rollback residency window CLOSED (stability gate passed)\n\r"
                        );
                    }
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
    // SYNTHOS-086 slice (e)-rollback: the stability gate FAILED —
    // if the armed window is open, REVERSE the rotation onto the
    // stashed old image instead of leaving the cell bricked.
    if ROLLBACK.armed.load(Ordering::Acquire) {
        return execute_rollback(target_generation);
    }
    Err("replacement cell did not come online")
}

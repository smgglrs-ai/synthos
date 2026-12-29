//! Process migration across a cell rotation (SYNTHOS-086 slice
//! (c3)). The trivial-process tier the item scoped: ONE process,
//! quiesced and snapshotted on cell 0 (the authority), detached
//! WITHOUT resource cleanup, re-registered by the replacement
//! image's early AP path, and PROVEN RUNNING on the new image
//! (the gauntlet's "MIGRANT: alive" lines continue past the
//! rotation-complete marker).
//!
//! Two halves:
//!  - `migrate_process` (cell 0, syscall context — the authority
//!    side): quiesce + snapshot into the shared-region migration
//!    slot (0x503000), then detach. Serial evidence:
//!    "MIGRATION: process N detached from cell 0 (cr3=0x...)".
//!  - `intake` (the replacement image, from ap_init AFTER
//!    ensure_cell_tables — this cell's scheduler exists):
//!    consume the slot, PATCH the migrant's kernel page-table
//!    mappings (see patch_kernel_mappings — the load-bearing
//!    step), register the process, publish the one-time
//!    first-schedule evidence hook.
//!
//! HONEST GAPS (beyond those recorded on
//! shared_region::MigrationRecord):
//!  - the migration syscall is NOT authority-gated (any process
//!    may migrate any PID on its cell — the same admission gap
//!    as staging/rotation);
//!  - only cell 0 may migrate OUT (the authority; enforced) and
//!    only the cell the rotation targets migrates IN (the slot
//!    is written by the authority for the replacement cell);
//!  - no IPC queue transfer, no service-registry re-binding on
//!    the target cell, no PT-tree rebuild in the target pool
//!    (exit-path ownership — the migrant never exits in the
//!    gauntlet).

use catalyst_verified::ProcessId;

/// The one-shot "scheduled migrated process" evidence: the pid
/// registered by intake, consumed (printed once) by the schedule
/// loop. 0 = nothing migrated (or already reported).
static MIGRANT_PID: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// SYNTHOS-087: one-shot flags the BSP's boot gauntlet can wait
/// on (same image, so plain statics — unlike a rotated cell's
/// cross-image state, which must cross via the shared region).
/// Set by [`intake`] / [`note_scheduled`] on the INTAKING cell's
/// AP; read by kernel_main's boot-time migration block.
static INTAKE_DONE: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
static SCHEDULED_EVIDENCE: core::sync::atomic::AtomicBool =
    core::sync::atomic::AtomicBool::new(false);

/// SYNTHOS-087: has the (normal-image) intake consumed the shared
/// migration slot? Boot-block witness for the BSP.
pub fn intake_done() -> bool {
    INTAKE_DONE.load(core::sync::atomic::Ordering::Acquire)
}

/// SYNTHOS-087: has the intaken migrant actually been SCHEDULED?
/// Boot-block witness for the BSP ("CELL 1: scheduled migrated
/// process N" has fired).
pub fn scheduled_evidence() -> bool {
    SCHEDULED_EVIDENCE.load(core::sync::atomic::Ordering::Acquire)
}

/// The authority side: quiesce, snapshot, and detach `pid` from
/// cell 0's scheduler. Called from the INFO_MIGRATE_PROCESS
/// syscall (the patch agent, before it requests the rotation).
/// The record stays valid in the shared slot until the
/// replacement image's intake consumes it (or the next
/// shared_region::init zeroes it on a cold boot).
pub fn migrate_process(pid: u64) -> Result<(), &'static str> {
    // Restrict to cell 0, the authority (the caller's cell —
    // syscalls run on the caller's CPU).
    if crate::cells::id() != 0 {
        return Err("only the authority (cell 0) migrates processes out");
    }
    if pid == 0 || pid >= crate::scheduler::table_capacity() as u64 {
        return Err("invalid PID");
    }
    let pid = ProcessId::new(pid);

    let record = crate::scheduler::detach_for_migration(pid)?;

    // Publish into the shared-region slot (sealed LAST — a
    // partially-written record never validates).
    let slot = crate::shared_region::migration_publish();
    slot.pid = record.pid;
    slot.cr3 = record.cr3;
    slot.context = record.context;
    slot.stack_base = record.stack_base;
    slot.kernel_stack_top = record.kernel_stack_top;
    slot.kernel_stack_base = record.kernel_stack_base;
    slot.allocated_frames = record.allocated_frames;
    slot.security_label = record.security_label;
    slot.xsave_area = record.xsave_area;
    crate::shared_region::migration_seal(slot);

    log_info!("MIGRATION: process ");
    crate::kprint::print_u64(record.pid);
    log_info!(" detached from cell 0 (cr3=0x");
    crate::kprint::print_hex(record.cr3);
    log_info!(")\n\r");
    Ok(())
}

/// The replacement image's intake, called from ap_init AFTER
/// ensure_cell_tables (this cell's scheduler, label array, and
/// IPC tables exist). Consumes the shared-region slot EXACTLY
/// ONCE (magic cleared) so a second boot of the same image
/// never double-registers.
pub fn intake() {
    // SYNTHOS-088: ATOMIC consume — two APs of the same cell
    // race their ap_init intake on a multi-AP cell; the magic's
    // compare_exchange makes the consume single-shot (the old
    // check-then-clear pair left a double-registration window).
    let snapshot = match crate::shared_region::migration_take_atomic() {
        Some(r) => r,
        None => return, // no migrant this rotation (or lost the race)
    };

    if crate::scheduler::register_migrated(&snapshot).is_err() {
        log_info!("CELL 1: migration intake REFUSED (pid ");
        crate::kprint::print_u64(snapshot.pid);
        log_info!(")\n\r");
        return;
    }
    // Register with this cell's IPC tables (the migrant uses no
    // IPC in the gauntlet, but a registered pid keeps the
    // invariant "every active pid is ipc-known" locally true).
    let _ = crate::ipc::register_process(ProcessId::new(snapshot.pid));

    // THE load-bearing step: re-point the migrant's kernel
    // page-table mappings at THIS image (see patch_kernel_
    // mappings — without it, the migrant's first syscall would
    // execute the OLD image's code through the cloned kernel
    // mappings).
    unsafe { patch_kernel_mappings(snapshot.cr3) };

    // First-schedule evidence hook for the schedule loop.
    MIGRANT_PID.store(snapshot.pid, core::sync::atomic::Ordering::Release);
    // SYNTHOS-087: the BSP's boot-time migration block waits on
    // this (it publishes into the slot BEFORE enabling AP
    // scheduling; the gated loop's intake poll lands here).
    INTAKE_DONE.store(true, core::sync::atomic::Ordering::Release);

    log_info!("CELL 1: process ");
    crate::kprint::print_u64(snapshot.pid);
    log_info!(" migrated in (cr3=0x");
    crate::kprint::print_hex(snapshot.cr3);
    log_info!(")\n\r");
}

/// One-time "CELL 1: scheduled migrated process N" evidence —
/// called from the schedule loop on every SwitchTo; prints and
/// disarms itself the first time the migrated pid is picked.
pub fn note_scheduled(pid: ProcessId) {
    let m = MIGRANT_PID.load(core::sync::atomic::Ordering::Acquire);
    if m != 0 && m == pid.as_u64() {
        // Disarm first (compare_exchange) so concurrent callers
        // cannot double-print.
        if MIGRANT_PID
            .compare_exchange(
                m,
                0,
                core::sync::atomic::Ordering::AcqRel,
                core::sync::atomic::Ordering::Relaxed,
            )
            .is_ok()
        {
            log_info!("CELL 1: scheduled migrated process ");
            crate::kprint::print_u64(pid.as_u64());
            log_info!("\n\r");
            // SYNTHOS-087: witness for the BSP's boot-time
            // evidence wait (same-image static; the rotated-core
            // gen2 flow never waits on it).
            SCHEDULED_EVIDENCE.store(true, core::sync::atomic::Ordering::Release);
        }
    }
}

/// SYNTHOS-086 slice (e)-rollback: re-attach a migrated process
/// to CELL 0's scheduler after a failed rotation was rolled back
/// onto the OLD image. Mirrors [`intake`] but runs on the
/// AUTHORITY cell (the caller is the BSP mid-rollback): the
/// process's tables/stacks were never freed — the c3 detach
/// NULLED the descriptors on cell 0's entry, so the re-attach
/// registers on a FRESH entry exactly like intake does. The
/// record comes from the kernel-side ROLLBACK COPY (the shared
/// slot was consumed by the failed image's intake — or by this
/// rotation's own intake attempt).
///
/// The load-bearing step is the same as intake's: re-point the
/// migrant's KERNEL page-table mappings at THIS image — the
/// failed image's intake may have patched them at ITSELF, and
/// the process must take its next syscall on the OLD image's
/// code with the OLD image's GS.
///
/// Honest gap: this path is implemented but NOT exercised by the
/// gauntlet (the bad-image negative control deliberately
/// migrates nobody — the migration slot is empty for the bad
/// rotation, so the rollback has no record to re-attach).
/// Exercising it needs a second trivial process migrated in the
/// bad phase — the follow-up.
pub fn reattach_rollback(rec: &crate::shared_region::MigrationRecord) -> Result<(), &'static str> {
    // Restrict to cell 0, the authority (the rollback sequence
    // runs on the BSP).
    if crate::cells::id() != 0 {
        return Err("rollback re-attach is authority-only");
    }
    if crate::scheduler::register_migrated(rec).is_err() {
        log_info!("CELL 0: rollback re-attach REFUSED (pid ");
        crate::kprint::print_u64(rec.pid);
        log_info!(")\n\r");
        return Err("re-attach refused (slot occupied or PID invalid)");
    }
    // Re-register with cell 0's IPC tables (same rationale as
    // intake: keep "every active pid is ipc-known" locally true).
    let _ = crate::ipc::register_process(ProcessId::new(rec.pid));

    // Re-point the kernel mappings at THIS (old) image.
    unsafe { patch_kernel_mappings(rec.cr3) };

    log_info!("CELL 0: process ");
    crate::kprint::print_u64(rec.pid);
    log_info!(" re-attached after rollback (cr3=0x");
    crate::kprint::print_hex(rec.cr3);
    log_info!(")\n\r");
    Ok(())
}

/// Re-point a migrated address space's KERNEL mappings at THIS
/// image. SYNTHOS-086 slice (c3), the critical detail.
///
/// WHY: clone_page_tables_for_process builds every user address
/// space by SHARING the then-current (old-image) kernel's
/// page-table subtrees — PML4[1..511] wholesale, and the low
/// PD0 kernel span (identity + the kernel image's 4KB section
/// PTs). The hardware walks any physical tables, so the
/// migrant's cr3 RUNS on any image — but the syscall/interrupt
/// entry paths execute at kernel vaddrs THROUGH THE PROCESS'S
/// CR3 (syscall_entry does not switch CR3; interrupt stubs run
/// before any switch too). Unpatched, the migrant's first
/// syscall would land on the OLD image's code (still resident,
/// abandoned) with the NEW image's per-CPU GS — incoherent.
///
/// WHAT: while running on this image's kernel CR3 (ap_init
/// never switches away from the staged PML4), copy this image's
/// kernel-region entries over the migrant's corresponding
/// entries:
///   - PML4[1..511] except 222/223 (the migrant's own per-
///     process MMIO/stack PDPTs — its user mappings, untouched);
///   - the migrant's PDPT0[1..511] (above 1GB: this image's
///     identity PDs / empty);
///   - the migrant's PD0[0..USER_PD_START) and
///     [USER_PD_END..512) — the kernel span + identity below
///     and around the user window. PD0[USER_PD_START..
///     USER_PD_END) (the migrant's user code PTs) and the
///     PML4[222]/[223] subtrees are LEFT ALONE.
///
/// The migrant's PML4/PDPT0/PD0 frames themselves live in cell
/// 0's PT pool (abandoned by cell 0, hardware-walked by us —
/// the exit-path honest gap unchanged by this patch). No TLB
/// flush is needed: the migrant's cr3 is not loaded on this CPU
/// yet, and the eventual context switch reloads CR3.
///
/// SAFETY: `migrant_cr3` must be a present PML4 frame whose
/// PML4[0] chain has the clone_page_tables_for_process shape
/// (per-process PDPT0 with per-process PD0); the current CR3
/// must be this image's kernel PML4. Both hold at intake, and
/// both hold at the rollback re-attach (the BSP never leaves the
/// old image's PML4 — slice (e)-rollback).
pub(crate) unsafe fn patch_kernel_mappings(migrant_cr3: u64) {
    const USER_PD_START: usize = (crate::loader::polymer::USER_MIN_VADDR / 0x20_0000) as usize;
    const USER_PD_END: usize = ((crate::loader::polymer::USER_MIN_VADDR
        + crate::loader::polymer::USER_VADDR_SPAN)
        / 0x20_0000) as usize;
    // Per-process subtrees the clone builds fresh (paging.rs).
    const MMIO_PML4_INDEX: usize = 222;
    const STACK_PML4_INDEX: usize = 223;

    let cur_cr3: u64;
    unsafe {
        core::arch::asm!("mov {}, cr3", out(reg) cur_cr3, options(nostack, preserves_flags));
    }
    // PHYS_MEM_OFFSET == 0 on this image (the staged PML4 is
    // identity), so table frames are addressed directly.
    let new_pml4 = cur_cr3 as *mut u64;
    let mig_pml4 = migrant_cr3 as *mut u64;

    unsafe {
        // PML4[1..511] except the migrant's own MMIO/stack PDPTs.
        for i in 1..512usize {
            if i != MMIO_PML4_INDEX && i != STACK_PML4_INDEX {
                core::ptr::write_volatile(
                    mig_pml4.add(i),
                    core::ptr::read_volatile(new_pml4.add(i)),
                );
            }
        }
        // Descend PML4[0]: the migrant keeps its own PDPT0 frame;
        // everything above PD0 within it comes from this image.
        let addr_mask: u64 = 0x000F_FFFF_FFFF_F000;
        let new_pdpt = (core::ptr::read_volatile(new_pml4) & addr_mask) as usize;
        let mig_pdpt = (core::ptr::read_volatile(mig_pml4) & addr_mask) as usize;
        if new_pdpt == 0 || mig_pdpt == 0 {
            return; // malformed — leave untouched (intake evidence shows the failure)
        }
        for i in 1..512usize {
            core::ptr::write_volatile(
                (mig_pdpt as *mut u64).add(i),
                core::ptr::read_volatile((new_pdpt as *const u64).add(i)),
            );
        }
        // PD0: kernel span below and identity above the user
        // window; the user window (the migrant's code PTs) is
        // left alone.
        let new_pd0 = (core::ptr::read_volatile(new_pdpt as *const u64) & addr_mask) as usize;
        let mig_pd0 = (core::ptr::read_volatile(mig_pdpt as *const u64) & addr_mask) as usize;
        if new_pd0 == 0 || mig_pd0 == 0 {
            return;
        }
        for i in 0..USER_PD_START {
            core::ptr::write_volatile(
                (mig_pd0 as *mut u64).add(i),
                core::ptr::read_volatile((new_pd0 as *const u64).add(i)),
            );
        }
        for i in USER_PD_END..512usize {
            core::ptr::write_volatile(
                (mig_pd0 as *mut u64).add(i),
                core::ptr::read_volatile((new_pd0 as *const u64).add(i)),
            );
        }
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
    }
}

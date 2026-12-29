//! Patch agent — SYNTHOS-086 slices (c2c)/(c3)/(e)-rollback.
//!
//! The user-space half of the patched-image rotation gauntlet:
//!
//!   1. stage the SIGNED gen2 kernel image (embedded at build
//!      time — the RT-gauntlet include_bytes pattern, see the
//!      lu_supervisor) via the staging syscall: the kernel
//!      verifies the ML-DSA-44 signature (fail-closed), copies
//!      the sections onto cell 1's grant, and builds the image's
//!      own PML4 (loader/cell_image.rs);
//!   2. resolve + migrate the MIGRANT process (SYNTHOS-086
//!      slice (c3)): lookup b"migrant0", call migrate_process
//!      — the kernel quiesces + snapshots the process into the
//!      shared-region migration slot and detaches it from cell
//!      0 (order: stage -> MIGRATE -> rotate; the replacement
//!      image's ap_init intake consumes the slot);
//!   3. request the rotation: the kernel runs the full rotation
//!      sequence (quiesce-ack -> state reset -> trampoline slot
//!      override -> re-SIPI) and cell 1 reboots INTO THE GEN2
//!      IMAGE — its serial marker ("CELL 1: PATCHED IMAGE online")
//!      proves different code is running on the rotated core;
//!   4. SYNTHOS-086 slice (e)-rollback — the NEGATIVE CONTROL:
//!      after the good rotation's stability window passes (the
//!      kernel closes the rollback residency window on success),
//!      stage the SIGNED badboot image (gen2 + a deliberate
//!      boot hang at ap_init's top) and rotate AGAIN. The bad
//!      image must NEVER come healthy: the kernel's stability
//!      gate times out and the ROLLBACK fires — cell 1 is
//!      restored onto the previous image, the channel round
//!      trip is re-proven, and the SYSTEM survives. This phase
//!      deliberately migrates NOBODY (the migrant stays on cell
//!      1 under the gen2 image until the bad rotation quiesces
//!      it — process-level rollback is the recorded honest gap).
//!
//! The agent itself is UNSIGNED (like every example — absent
//! manifest = unrestricted); the IMAGES it embeds are signed. A
//! corrupted or unsigned embedded image is refused by the kernel
//! and the old image keeps running (the fail-closed path).
//!
//! Build order matters (scripts/test-cells.sh): the gen2 and
//! badboot polys are built from feature-flagged catalyst builds
//! BEFORE this crate compiles, because the polys are embedded
//! via include_bytes!.

#![no_std]
#![no_main]

use libsynthos::{ipc, process, services, ProcessId};

/// The signed gen2 catalyst image (built by scripts/test-cells.sh
/// from `cargo build --features gen2` + polymer-link --sign).
/// (include_bytes is relative to THIS file: src/ -> patch_agent ->
/// live-upgrade -> examples -> repo root.)
const GEN2_POLY: &[u8] = include_bytes!("../../../../catalyst-gen2.poly");

/// SYNTHOS-086 slice (e)-rollback: the signed badboot image (gen2
/// + a deliberate boot hang at ap_init's top) — the NEGATIVE
/// CONTROL for the stability gate. Built by scripts/test-cells.sh
/// from `cargo build --features badboot` + polymer-link --sign.
const BADBOOT_POLY: &[u8] = include_bytes!("../../../../catalyst-badboot.poly");

/// The RT rotation probe parent (SYNTHOS-086 slice (e)) — the
/// bounded-stall theorem's gauntlet witness. EMBEDDED here and
/// spawned BY THE AGENT (include_bytes, the RT-gauntlet pattern):
/// the primer's disk-scan enumeration proved unreliable for
/// late-added files (a pre-existing readdir pagination quirk —
/// doubled `arp`/`infer` entries and a SKIPPED probe observed in
/// a gauntlet run; recorded in the item notes), and the probe's
/// lifetime is exactly the patch chain's anyway. Build order
/// (scripts/test-cells.sh): the probe poly is built BEFORE this
/// crate compiles.
const PROBE_POLY: &[u8] = include_bytes!("../../../rt/rt_rotation_probe/rt_rotation_probe.poly");

fn print(s: &[u8]) {
    process::debug_print(s).ok();
}

fn print_u64_mid(prefix: &[u8], v: u64, suffix: &[u8]) {
    let mut buf = [0u8; 24];
    let mut i = buf.len();
    let mut n = v;
    loop {
        i -= 1;
        buf[i] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    print(prefix);
    print(&buf[i..]);
    print(suffix);
}

#[no_mangle]
pub extern "C" fn _start() -> ! {
    // Give the rest of the boot a moment to settle (the primer
    // spawns us from the standard disk during discovery).
    process::sleep(50);

    // SYNTHOS-086 slice (d2): acquire the live-patch control-plane
    // authority FIRST — the stage/migrate/rotate syscalls are
    // refused for every other process (the negative control is the
    // rogue example on the same disk). Must precede staging.
    if services::register_patch_authority().is_err() {
        print(b"PATCHAGENT: patch authority REFUSED (another process holds it)\n");
        process::exit(1);
    }
    print(b"PATCHAGENT: patch authority acquired\n");

    // SYNTHOS-086 slice (e): the RT ROTATION PROBE coordination.
    // The probe keeps admitted RT workers on every cell-0 CPU; its
    // workers must be ADMITTED before the bounded-stall window
    // opens (our staging below) and their run must span the whole
    // window — the STOP relay below lands after the rollback, so
    // the workers' hard/soft miss reports (the theorem's gauntlet
    // evidence) cover stage -> rotate -> rollback. The probe is
    // spawned HERE (embedded; see PROBE_POLY) with the
    // flood-churn retry pattern.
    let mut probe_pid: u64 = 0;
    for _ in 0..50 {
        match process::spawn_data(PROBE_POLY) {
            Ok(pid) => {
                probe_pid = pid.as_u64();
                break;
            }
            Err(_) => process::sleep(5),
        }
    }
    if probe_pid > 0 {
        // START: the probe spawns + admits its workers, then READY.
        if ipc::send(ProcessId::new(probe_pid), b"START").is_ok() {
            // Bounded wait for READY (the probe spawns + admits
            // its workers first — no guarantee may be granted
            // after the window opens).
            let mut ready = false;
            for _ in 0..100 {
                match ipc::try_receive() {
                    Ok(Some(m)) if m.payload() == b"READY" => {
                        ready = true;
                        break;
                    }
                    _ => process::sleep(5),
                }
            }
            if ready {
                print(b"PATCHAGENT: RT probe READY (workers admitted on cell 0)\n");
            } else {
                print(b"PATCHAGENT: RT probe START sent but no READY (proceeding)\n");
            }
        } else {
            print(b"PATCHAGENT: RT probe START failed (proceeding)\n");
        }
    } else {
        print(b"PATCHAGENT: RT probe spawn FAILED (proceeding without RT coordination)\n");
    }

    // SYNTHOS-086 slice (c3): resolve the MIGRANT's pid before
    // staging. The migrant (a trivial heartbeat process) must
    // have registered b"migrant0" by now; retry a bounded number
    // of times in case the primer spawned it after us.
    let mut migrant_pid: u64 = 0;
    for _ in 0..100 {
        match services::lookup(b"migrant0") {
            Ok(pid) if pid > 0 => {
                migrant_pid = pid;
                break;
            }
            _ => process::sleep(10),
        }
    }
    if migrant_pid == 0 {
        print(b"PATCHAGENT: MIGRANT_NOT_FOUND (lookup failed - rotation skipped)\n");
        process::exit(1);
    }

    // SYNTHOS-086 slice (c3): give the migrant a moment to run on
    // cell 0 BEFORE the migration — the gauntlet must prove the
    // process was alive and executing on the OLD cell first (the
    // stage->migrate sequence itself takes only ~tens of ms — the
    // ML-DSA verify included — which raced the migrant's first
    // 100ms heartbeat sleep down to a single line).
    process::sleep(30);

    print_u64_mid(
        b"PATCHAGENT: staging gen2 image (",
        GEN2_POLY.len() as u64,
        b" bytes)\n",
    );
    match services::stage_cell_image(GEN2_POLY) {
        Ok(()) => {
            // SYNTHOS-086 slice (c3): ORDER MATTERS —
            // stage -> MIGRATE -> rotate. The migration
            // snapshot must be in the shared slot before the
            // rotation re-SIPIs the replacement image (its
            // ap_init intake consumes the slot).
            print_u64_mid(
                b"PATCHAGENT: migrating process ",
                migrant_pid,
                b" before rotation\n",
            );
            if let Err(_) = services::migrate_process(migrant_pid) {
                print(b"PATCHAGENT: MIGRATE_FAILED (rotation skipped)\n");
                process::exit(1);
            }
            print(b"PATCHAGENT: image staged - requesting cell rotation\n");
            let good_rotation_ok = match services::rotate_cell() {
                Ok(()) => {
                    print(b"PATCHAGENT: rotation complete (gen2 image live on cell 1)\n");
                    true
                }
                Err(_) => {
                    print(b"PATCHAGENT: ROTATE_FAILED (rotation sequence failed)\n");
                    false
                }
            };

            // =========================================================
            // SYNTHOS-086 slice (e)-rollback: the NEGATIVE CONTROL.
            // Only if the GOOD rotation passed the stability gate
            // (the kernel closed the rollback residency window —
            // health ONLINE + round trip): stage the badboot image
            // and rotate AGAIN. The bad image hangs at ap_init's
            // top; the kernel's stability gate must time out and
            // engage the ROLLBACK. This phase migrates NOBODY (the
            // migrant stays on cell 1 until the bad rotation
            // quiesces it — process-level rollback is the
            // recorded honest gap).
            // =========================================================
            if good_rotation_ok {
                // Let the migrant settle on the patched image first
                // (the c3 ordering proof needs alive lines past the
                // gen-3 rotation-complete marker — a few beats is
                // ample).
                process::sleep(30);

                print_u64_mid(
                    b"PATCHAGENT: staging badboot image (",
                    BADBOOT_POLY.len() as u64,
                    b" bytes)\n",
                );
                match services::stage_cell_image(BADBOOT_POLY) {
                    Ok(()) => {
                        print(b"PATCHAGENT: badboot staged - requesting rotation (rollback expected)\n");
                        match services::rotate_cell() {
                            Ok(()) => {
                                // Unreachable by construction: the
                                // badboot image never enables its
                                // timer, so health can never go
                                // ONLINE. If this prints, the
                                // stability gate is broken.
                                print(
                                    b"PATCHAGENT: BAD IMAGE CAME ONLINE (stability gate broken)\n",
                                );
                            }
                            Err(_) => {
                                // The expected outcome: the rotation
                                // failed AND the kernel restored the
                                // old image (the serial "ROLLBACK
                                // engaged"/"ROLLBACK COMPLETE" lines
                                // are the authoritative evidence,
                                // asserted by the gauntlet).
                                print(b"PATCHAGENT: bad-image rotation rolled back (system recovered on old image)\n");
                            }
                        }
                    }
                    Err(_) => {
                        print(b"PATCHAGENT: BADBOOT STAGE_FAILED (unexpected - negative control broken)\n");
                    }
                }
            }
        }
        Err(_) => {
            // Fail-closed: the old image keeps running.
            print(b"PATCHAGENT: STAGE_FAILED (image rejected - rotation skipped)\n");
        }
    }

    // SYNTHOS-086 slice (e): signal the RT rotation probe that the
    // patch chain is done — its workers report their hard/soft
    // miss accounting (asserted by scripts/test-rt-rotation.sh and
    // scripts/test-cells.sh) and exit. On every exit path of the
    // chain, success or failure.
    if probe_pid > 0 {
        if ipc::send(ProcessId::new(probe_pid), b"STOP").is_ok() {
            print(b"PATCHAGENT: RT probe STOP sent\n");
        }
    }

    process::exit(0);
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    process::debug_print(b"PATCHAGENT: PANIC!\n").ok();
    loop {
        core::hint::spin_loop();
    }
}

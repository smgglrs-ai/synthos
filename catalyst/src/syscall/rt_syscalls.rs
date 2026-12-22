//! Real-time scheduling syscalls (SYNTHOS-082 slice (b))
//!
//! sys_rt_admit(period, wcet): make the calling process hard real-
//! time — EDF scheduling with a PROVEN deadline guarantee, subject
//! to utilization-based admission control (U <= U_MAX = 0.95 in
//! Q32.32 fixed point; see catalyst/src/rt.rs).
//!
//! The capability story mirrors sys_shm_create: the kernel-managed
//! utilization budget IS the capability — a process may only become
//! RT while total admitted utilization stays under the ceiling, and
//! admission is rejected otherwise (ERR_OUT_OF_RESOURCES). The
//! declared WCET is an untrusted claim that the kernel ENFORCES via
//! demotion (overrun demotes the task to round-robin for the rest
//! of the period).
//!
//! Units: ticks (100 Hz — see rt::TICKS_PER_SECOND; the wall-clock
//! calibration is a recorded honest gap until hardware bring-up).

use super::numbers::{ERR_INVALID_ARGUMENT, ERR_OUT_OF_RESOURCES, ERR_PERMISSION_DENIED};
use crate::scheduler;

/// Parameter validation shared by the admit path (host-testable).
///
/// A valid RT declaration has a nonzero period, a nonzero WCET, and
/// WCET <= period (the WCET is a per-period budget).
#[inline]
pub fn rt_params_valid(period: u64, wcet: u64) -> bool {
    period != 0 && wcet != 0 && wcet <= period
}

/// Admit the calling process as hard real-time.
///
/// Arguments:
/// - arg1: period in ticks (also the relative deadline)
/// - arg2: declared worst-case execution time in ticks per
///   period, at the FASTEST class's reference speed
///   (SYNTHOS-083: the kernel normalizes it per the assigned
///   CPU's speed class; overruns are enforced against the
///   normalized value)
/// - arg3: SYNTHOS-088 pin request — rt::RT_PIN_AUTO (0xFF) for
///   first-fit across the caller's cell (caller's CPU first), or
///   an explicit global CPU id that must belong to the caller's
///   cell (rejected otherwise — a cross-cell pin would route the
///   task to a queue this cell's scheduler never drains)
/// - arg4: SYNTHOS-083 capability-style class mask — bit b set
///   means speed class b is allowed; 0 (the default for old
///   callers) means ANY class. An explicit pin to a disallowed
///   class is rejected; first-fit skips disallowed classes.
///
/// Returns: 0 on success, error code otherwise.
pub fn sys_rt_admit(period: u64, wcet: u64, pin: u64, class_mask: u64) -> u64 {
    let pid = match scheduler::current() {
        Some(pid) => pid,
        None => return ERR_INVALID_ARGUMENT,
    };

    if !rt_params_valid(period, wcet) {
        return ERR_INVALID_ARGUMENT;
    }
    // The pin must be a valid global CPU id or the AUTO sentinel;
    // cell membership is checked under the scheduler lock
    // (against the caller's cell).
    if pin != crate::rt::RT_PIN_AUTO as u64 && pin >= crate::acpi::MAX_CPUS as u64 {
        return ERR_INVALID_ARGUMENT;
    }

    // SYNTHOS-086 slice (e): THE ADMISSION FOLD. While the patch
    // window is open (staging -> rotate -> rollback), the CPU
    // hosting the stretch cannot dispatch user tasks (kernel-mode
    // non-preemptability) and the target cell is mid-rotation —
    // granting a NEW deadline guarantee onto any of those CPUs
    // would violate the bounded-stall theorem. Refuse fail-closed
    // (ERR_OUT_OF_RESOURCES: "no budget available NOW" — the
    // window is seconds-bounded; the caller retries). Conservative
    // scope: ALL admission is refused for the window's duration,
    // including sibling CPUs that are structurally unaffected —
    // the availability cost is recorded (never admits
    // inadmissible; costs only availability).
    if crate::rotation::patch_window_open() {
        return ERR_OUT_OF_RESOURCES;
    }

    match scheduler::rt_admit(pid, period, wcet, pin as u8, class_mask) {
        Ok(()) => {
            crate::audit::rt_admitted(pid.as_u64(), period, wcet);
            0
        }
        Err("Process not found") => ERR_INVALID_ARGUMENT,
        Err("Utilization budget exhausted") => ERR_OUT_OF_RESOURCES,
        // SYNTHOS-083 slice (b): the sporadic cooldown — "no
        // admission available NOW" (the 086 patch-window fail-closed
        // precedent); the caller retries after the released job's
        // deadline boundary.
        Err("RT sporadic cooldown") => ERR_OUT_OF_RESOURCES,
        Err("Pin to a disallowed speed class") => ERR_INVALID_ARGUMENT,
        Err(_) => ERR_PERMISSION_DENIED,
    }
}

/// Release the calling process's RT status (return its utilization
/// to the budget, return to round-robin).
///
/// SYNTHOS-083 slice (b) — THE MIGRATION BOUNDARY. What the kernel
/// promises across a release(-and-readmit) transition: NOTHING.
/// The in-flight job's remaining guarantee is FORFEIT at the
/// release (an explicit, bounded forfeit — the window is the task's
/// own remaining budget, and other tasks' guarantees are untouched:
/// the share returns to the owning CPU's budget atomically under
/// the scheduler lock). Re-admission is a FRESH sporadic release —
/// full class-aware admission test, deadline = now + period, budget
/// reset — never a continuation, and never before the released
/// job's deadline (the sporadic cooldown; a cycling task cannot
/// use this pair to beat its period). Paired with sys_rt_admit's
/// class mask, this syscall IS the deployed release-and-readmit
/// migration policy (pin-to-class otherwise — see topology.rs).
pub fn sys_rt_release() -> u64 {
    let pid = match scheduler::current() {
        Some(pid) => pid,
        None => return ERR_INVALID_ARGUMENT,
    };

    match scheduler::rt_release(pid) {
        Ok(()) => 0,
        Err("Process not found") => ERR_INVALID_ARGUMENT,
        Err(_) => ERR_PERMISSION_DENIED,
    }
}

/// Total admitted RT utilization, Q32.32 fixed point (evidence for
/// the deadline gauntlet: U >> 32 == whole percent * ... — callers
/// divide by 2^32 for the fraction).
pub fn sys_rt_utilization() -> u64 {
    scheduler::rt_utilization()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The admit-path parameter gate: mirrors the scheduler's
    /// "Invalid RT parameters" / "WCET exceeds period" rejections
    /// (scheduler-level admission budget tests live in
    /// scheduler.rs::tests — see test_rt_admission_budget).
    #[test]
    fn test_rt_params_valid() {
        assert!(!rt_params_valid(0, 1)); // zero period
        assert!(!rt_params_valid(100, 0)); // zero wcet
        assert!(!rt_params_valid(100, 101)); // wcet > period
        assert!(rt_params_valid(100, 1));
        assert!(rt_params_valid(100, 100)); // wcet == period is legal
        assert!(rt_params_valid(30, 3)); // gauntlet good citizen
        assert!(rt_params_valid(20, 2)); // gauntlet overrunner
    }

    /// The gauntlet task set must fit the admission ceiling:
    /// 3/30 + 4/50 + 5/80 + 2/20 = 0.3425 <= U_MAX (0.95).
    #[test]
    fn test_gauntlet_task_set_within_budget() {
        let total = crate::rt::task_utilization_fp(3, 30).unwrap()
            + crate::rt::task_utilization_fp(4, 50).unwrap()
            + crate::rt::task_utilization_fp(5, 80).unwrap()
            + crate::rt::task_utilization_fp(2, 20).unwrap();
        assert!(
            total <= crate::rt::U_MAX_DEFAULT,
            "gauntlet utilization {:#x} exceeds U_MAX",
            total
        );
        // And each task individually satisfies the parameter gate.
        for &(p, w) in &[(30u64, 3u64), (50, 4), (80, 5), (20, 2)] {
            assert!(rt_params_valid(p, w));
        }
    }
}

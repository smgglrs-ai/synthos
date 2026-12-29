#![allow(dead_code)]
//! Hard real-time core (SYNTHOS-082)
//!
//! EDF (earliest-deadline-first) scheduling with utilization-based
//! admission control, per the item's locked design:
//!
//! - Uniprocessor, fully preemptive at tick granularity; EDF strictly
//!   above round-robin in the schedule path (RT tasks run whenever
//!   ready; RR only when the EDF queue is empty).
//! - Admission control IS the guarantee: a task is admitted only if
//!   the total utilization stays <= U_max (default 0.95). The exact
//!   utilization test (implicit deadlines, U <= 1) is optimal for
//!   preemptive uniprocessor EDF (Liu & Layland 1973); the margin
//!   bounds non-RT starvation of timer/kernel work.
//! - Demotion on WCET overrun: an RT task that exceeds its declared
//!   wcet within a period is demoted to round-robin for the rest of
//!   that period. This converts the proof's wcet assumption into an
//!   enforced kernel invariant.
//!
//! Utilization is tracked in Q32.32 fixed point (no floats in the
//! kernel; checked arithmetic throughout so admission can never
//! overflow into a false accept).
//!
//! The EDF run queue is runtime-length (SYNTHOS-080 pattern), carved
//! from the kernel-tables region at boot, and lives inside the
//! per-cell Scheduler — never a module-level static (SYNTHOS-085).

use catalyst_verified::ProcessId;

/// LAPIC tick rate after SYNTHOS-082 slice (a). Was ~10 Hz
/// (initial count 1_000_000); raised to 100 Hz so RT periods have
/// meaningful granularity. interrupts.rs derives the initial count
/// from this constant — the two must stay in sync.
pub const TICKS_PER_SECOND: u64 = 100;

/// Fixed-point shift for utilization bookkeeping (Q32.32).
pub const UTIL_SHIFT: u32 = 32;
/// Scale factor as u64 (1 << UTIL_SHIFT).
pub const UTIL_SCALE: u64 = 1u64 << UTIL_SHIFT;

/// Default admission ceiling: 0.95 in Q32.32.
/// The 5% margin bounds non-RT starvation of timer/kernel work;
/// it is NOT slack for wcet lies (demotion enforces those) or for
/// interrupt storms (recorded honest gap).
pub const U_MAX_DEFAULT: u64 = (19 * UTIL_SCALE) / 20; // 0.95

/// SYNTHOS-088: pin request sentinel for sys_rt_admit's third
/// argument — first-fit across the caller's cell (caller's CPU
/// first). Any other value is an EXPLICIT pin (the global CPU
/// id); it must belong to the caller's cell.
pub const RT_PIN_AUTO: u8 = 0xFF;

/// SYNTHOS-088: pure FIRST-FIT admission decision — the index of
/// the first budget (in candidate order) that admits (wcet,
/// period), or None. Partitioned-EDF admission control: never
/// returns an index whose post-admission budget would exceed
/// U_MAX (the guarantee direction); first-fit can REJECT an
/// admissible set (bin-packing availability loss — the recorded
/// 088 honest gap).
#[inline]
pub const fn first_fit_admit(u_fps: &[u64], wcet: u64, period: u64) -> Option<usize> {
    // Loop bound CACHED in a local (the EdfQueue insert lesson,
    // SYNTHOS-082 sweep 5): re-reading the bound through the
    // slice per iteration made CBMC unwind the loop past 6000
    // iterations instead of the concrete 2.
    let n = u_fps.len();
    let mut i = 0;
    while i < n {
        if admission_accepts(u_fps[i], wcet, period) {
            return Some(i);
        }
        i += 1;
    }
    None
}

/// Per-process RT state. Carried in ProcessEntry (`rt: Option<RtTask>`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RtTask {
    /// Period in ticks (also the relative deadline: implicit deadlines).
    pub period: u64,
    /// Declared worst-case execution time in ticks per period,
    /// at the FASTEST class's reference speed (SYNTHOS-083).
    pub wcet: u64,
    /// SYNTHOS-083: the effective WCET on the OWNING CPU's speed
    /// class — `wcet_effective(wcet, capacity_of(rt_cpu))`, fixed
    /// at admit time (the table is boot-constant and the task
    /// never migrates classes, so it is stable for the task's
    /// lifetime). The demotion boundary and the budget-return
    /// paths use THIS value, which equals `wcet` on uniform
    /// hardware (cap == CAP_SCALE).
    pub wcet_eff: u64,
    /// Absolute deadline of the current job (tick units).
    pub deadline: u64,
    /// Execution consumed in the current period (ticks).
    pub budget_used: u64,
    /// Consecutive-period overrun count (for future policy).
    pub overruns: u64,
}

impl RtTask {
    pub const fn new(period: u64, wcet: u64, deadline: u64) -> Self {
        RtTask {
            period,
            wcet,
            wcet_eff: wcet,
            deadline,
            budget_used: 0,
            overruns: 0,
        }
    }

    /// SYNTHOS-083: construct with the class-normalized effective
    /// wcet (the deployed rt_admit path; `wcet_eff` is the
    /// capacity-scaled value used by demotion and budget return).
    pub const fn new_with_effective(period: u64, wcet: u64, wcet_eff: u64, deadline: u64) -> Self {
        RtTask {
            period,
            wcet,
            wcet_eff,
            deadline,
            budget_used: 0,
            overruns: 0,
        }
    }
}

// ============================================================================
// SYNTHOS-083 slice (a): SPEED-NORMALIZED ADMISSION (static asymmetry)
// ============================================================================
//
// WCET SEMANTICS: a task's declared wcet is execution time at the
// FASTEST class's reference speed (topology::CAP_SCALE). On a CPU
// of capacity `cap` (Q16.16, <= CAP_SCALE), the same work takes
// `wcet_effective = ceil(wcet * CAP_SCALE / cap)` ticks of THAT
// CPU's time. The utilization of task t on cpu c is therefore
//
//     U(t, c) = wcet_effective(t, cap_of(c)) * UTIL_SCALE / period
//
// which reduces EXACTLY to the 082 uniform formula when
// cap == CAP_SCALE (ceil of an exact quotient). The ceiling is
// the SOUND rounding direction: it can only overestimate the
// demand of a partially-scaled tick, never under-admit it.
//
// MIGRATION POLICY (SYNTHOS-083 slice (b) — DECIDED: pin-to-class):
// an RT task NEVER migrates between speed classes (see topology.rs's
// module doc for the full decision record); the class of rt_cpu is
// fixed at admit time and the table is boot-constant, so the stored
// wcet_eff is stable for the task's lifetime. "Migration" is the
// user-space sequence sys_rt_release + sys_rt_admit(new_mask) — a
// fresh admission with a constrained mask, clamped by the sporadic
// cooldown (scheduler.rs); no kernel migration API exists.

/// Ceiling of `wcet * CAP_SCALE / cap`: the effective per-period
/// budget of a task whose reference-speed WCET is `wcet`, running
/// on a CPU of Q16.16 capacity `cap`. None on cap == 0 or product
/// overflow. For `cap == CAP_SCALE` this is EXACTLY `wcet` (the
// uniform-hardware regression bar); for `cap <= CAP_SCALE` it is
/// `>= wcet` (the monotonicity lemma — a slower class's
/// utilization is never below the fastest class's).
#[inline]
pub const fn wcet_effective(wcet: u64, cap: u64) -> Option<u64> {
    if cap == 0 || wcet == 0 {
        return None;
    }
    match wcet.checked_mul(crate::topology::CAP_SCALE) {
        Some(prod) => {
            let q = prod / cap;
            let r = prod % cap;
            if r > 0 {
                q.checked_add(1)
            } else {
                Some(q)
            }
        }
        None => None,
    }
}

/// Speed-normalized utilization of one task on a CPU of capacity
/// `cap` (Q16.32? no: Q32.32 as always): the 082 arithmetic over
/// the EFFECTIVE wcet. Checked (None on overflow / invalid).
#[inline]
pub const fn task_utilization_fp_class(wcet: u64, period: u64, cap: u64) -> Option<u64> {
    match wcet_effective(wcet, cap) {
        Some(eff) => task_utilization_fp(eff, period),
        None => None,
    }
}

/// Class-aware admission decision: would admitting (wcet, period)
/// on a CPU of capacity `cap`, on top of that CPU's existing
/// utilization `u_fp`, keep U <= U_MAX?
#[inline]
pub const fn admission_accepts_class(u_fp: u64, wcet: u64, period: u64, cap: u64) -> bool {
    match task_utilization_fp_class(wcet, period, cap) {
        Some(task_fp) => match u_fp.checked_add(task_fp) {
            Some(total) => total <= U_MAX_DEFAULT,
            None => false,
        },
        None => false,
    }
}

/// Pure admission arithmetic: the Q32.32 utilization of one task,
/// `wcet * UTIL_SCALE / period`, checked (None on overflow).
///
/// Extracted per the tick_quantum_step precedent so the Kani/Verus
/// harnesses (slice (c)) can verify the arithmetic without symexing
/// the scheduler tables.
#[inline]
pub const fn task_utilization_fp(wcet: u64, period: u64) -> Option<u64> {
    if period == 0 || wcet == 0 {
        return None;
    }
    match wcet.checked_mul(UTIL_SCALE) {
        Some(n) => match n.checked_div(period) {
            // A single task above the ceiling can never be admitted.
            Some(q) if q <= U_MAX_DEFAULT => Some(q),
            _ => None,
        },
        None => None,
    }
}

/// Pure admission decision: would admitting (wcet, period) on top of
/// the existing utilization `u_fp` keep U <= U_MAX? Overflow-safe in
/// both directions (a saturating reject is always available).
#[inline]
pub const fn admission_accepts(u_fp: u64, wcet: u64, period: u64) -> bool {
    match task_utilization_fp(wcet, period) {
        Some(task_fp) => match u_fp.checked_add(task_fp) {
            Some(total) => total <= U_MAX_DEFAULT,
            None => false,
        },
        None => false,
    }
}

/// Pure demotion decision: has this job exceeded its declared WCET?
/// Exactly-at-wcet does NOT demote; wcet+1 does (the boundary is the
/// provable property — slice (c) pins it with a Kani harness).
#[inline]
pub const fn should_demote(budget_used: u64, wcet: u64) -> bool {
    budget_used > wcet
}

/// Pure period-rollover decision: at tick `now`, is this job's
/// deadline due for re-arm?
#[inline]
pub const fn period_expired(now: u64, deadline: u64) -> bool {
    now >= deadline
}

/// One EDF run-queue entry: a ready RT job and its absolute deadline.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RtReady {
    pub pid: ProcessId,
    pub deadline: u64,
}

/// EDF run queue: runtime-length, deadline-ordered.
///
/// Ordered-insert / pop-earliest over a contiguous slice (no ring:
/// EDF ordering is by deadline, not arrival, so FIFO wrap would be
/// wrong anyway). Tie-break: lower PID first — total order, so the
/// queue is deterministic (the TLA+ model in slice (c) mirrors it).
pub struct EdfQueue {
    entries: &'static mut [Option<RtReady>],
    count: usize,
}

impl EdfQueue {
    pub const fn new() -> Self {
        EdfQueue {
            entries: &mut [],
            count: 0,
        }
    }

    fn capacity(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    pub fn len(&self) -> usize {
        self.count
    }

    /// Reset, KEEPING the boot-allocated slice (ReadyQueue::clear
    /// convention — replacing the queue would orphan the allocation).
    pub fn clear(&mut self) {
        for slot in self.entries.iter_mut() {
            *slot = None;
        }
        self.count = 0;
    }

    /// Attach the boot/test backing storage (alloc_tables /
    /// with_capacity — the same lifecycle as ReadyQueue).
    pub fn attach(&mut self, entries: &'static mut [Option<RtReady>]) {
        self.entries = entries;
        self.count = 0;
    }

    /// Test/Kani constructor.
    #[cfg(any(test, kani))]
    pub fn with_capacity(limit: usize) -> Self {
        let mut q = EdfQueue::new();
        let slice: &'static mut [Option<RtReady>] =
            crate::kernel_tables::alloc_slice(limit).expect("test EDF queue allocation");
        q.attach(slice);
        q
    }

    /// Insert keeping deadline order (earliest at index 0).
    /// Insertion by shift-up from the tail: O(n) worst case, n is
    /// bounded by the process limit.
    ///
    /// Loop bounds are CACHED in locals: the entries slice derives
    /// from a raw static pointer, and CBMC's alias analysis cannot
    /// always prove that writes through it leave `self.count`
    /// unchanged — re-reading the bound through `self` inside the
    /// loop made the shift loops unwind to the global bound and
    /// OOM (verify_quantum_reset_on_schedule, SYNTHOS-082 sweep 5).
    pub fn insert(&mut self, entry: RtReady) -> Result<(), ()> {
        if self.count >= self.capacity() {
            return Err(());
        }
        let n = self.count;
        // Find insertion position: before the first entry whose
        // (deadline, pid) is greater.
        let mut pos = n;
        for i in 0..n {
            if let Some(e) = self.entries[i] {
                if (entry.deadline, entry.pid.as_u64()) < (e.deadline, e.pid.as_u64()) {
                    pos = i;
                    break;
                }
            }
        }
        // Shift [pos, count) right by one.
        let mut i = n;
        while i > pos {
            self.entries[i] = self.entries[i - 1];
            i -= 1;
        }
        self.entries[pos] = Some(entry);
        self.count = n + 1;
        Ok(())
    }

    /// Pop the earliest-deadline entry.
    pub fn pop_earliest(&mut self) -> Option<RtReady> {
        if self.count == 0 {
            return None;
        }
        let head = self.entries[0].take();
        // Shift [1, count) left by one (bound cached — see insert).
        let n = self.count;
        for i in 1..n {
            self.entries[i - 1] = self.entries[i];
            self.entries[i] = None;
        }
        self.count = n - 1;
        head
    }

    /// Peek the earliest-deadline entry without removing it.
    pub fn peek_earliest(&self) -> Option<RtReady> {
        if self.count == 0 {
            return None;
        }
        self.entries[0]
    }

    /// Remove a specific PID (deadline refresh, demotion, exit).
    /// Returns its queued deadline if it was present.
    pub fn remove(&mut self, pid: ProcessId) -> Option<u64> {
        let n = self.count; // bound cached — see insert()
        for i in 0..n {
            if let Some(e) = self.entries[i] {
                if e.pid == pid {
                    let deadline = e.deadline;
                    for j in (i + 1)..n {
                        self.entries[j - 1] = self.entries[j];
                        self.entries[j] = None;
                    }
                    self.count = n - 1;
                    return Some(deadline);
                }
            }
        }
        None
    }

    /// Does an entry with this PID exist?
    pub fn contains(&self, pid: ProcessId) -> bool {
        for i in 0..self.count {
            if let Some(e) = self.entries[i] {
                if e.pid == pid {
                    return true;
                }
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pid(v: u64) -> ProcessId {
        ProcessId::new(v)
    }

    // ---- Admission arithmetic ----

    #[test]
    fn test_utilization_exact() {
        // wcet/period = 1/4 -> 0.25 in Q32.32
        let u = task_utilization_fp(1, 4).unwrap();
        assert_eq!(u, UTIL_SCALE / 4);
    }

    #[test]
    fn test_utilization_rejects_zero_period() {
        assert!(task_utilization_fp(1, 0).is_none());
    }

    #[test]
    fn test_utilization_rejects_overflow() {
        // wcet * 2^32 overflows u64 for wcet >= 2^32
        assert!(task_utilization_fp(u64::MAX, 1).is_none());
        assert!(task_utilization_fp(1 << 32, 1).is_none());
    }

    #[test]
    fn test_utilization_single_task_above_ceiling_rejected() {
        // wcet/period = 0.96 > 0.95
        assert!(task_utilization_fp(96, 100).is_none());
        // exactly 0.95 is fine
        assert!(task_utilization_fp(95, 100).is_some());
    }

    #[test]
    fn test_admission_boundary() {
        // Fill to exactly 0.95 (19/20), then:
        let u = task_utilization_fp(19, 20).unwrap();
        assert!(!admission_accepts(u, 1, 100)); // +0.01 -> 0.96 > 0.95
        assert!(admission_accepts(0, 95, 100)); // 0.95 exactly
        assert!(!admission_accepts(0, 96, 100));
        assert!(admission_accepts(0, 0, 100) == false); // wcet 0 invalid
    }

    #[test]
    fn test_admission_saturating_reject() {
        // u_fp near u64::MAX must not wrap into an accept
        assert!(!admission_accepts(u64::MAX - 1, 1, 1_000_000));
    }

    // ---- SYNTHOS-083: speed-normalized admission ----

    #[test]
    fn test_wcet_effective_identity_on_reference_class() {
        // cap == CAP_SCALE: EXACTLY wcet — the uniform-hardware
        // regression bar (identical arithmetic to 082/088).
        for w in [1u64, 2, 3, 30, 100, 1000] {
            assert_eq!(wcet_effective(w, crate::topology::CAP_SCALE), Some(w));
        }
    }

    #[test]
    fn test_wcet_effective_half_speed_doubles() {
        assert_eq!(wcet_effective(30, crate::topology::CAP_SCALE / 2), Some(60));
        assert_eq!(wcet_effective(1, crate::topology::CAP_SCALE / 2), Some(2));
    }

    #[test]
    fn test_wcet_effective_ceiling_rounds_up() {
        // 1 reference tick at 0.75x capacity: 1 * 65536 / 49152 =
        // 4/3 -> ceil 2 (the SOUND direction — never under-admit).
        let cap34 = (crate::topology::CAP_SCALE * 3) / 4;
        assert_eq!(wcet_effective(1, cap34), Some(2));
        // 3 ticks: 3*4/3 = 4 exactly.
        assert_eq!(wcet_effective(3, cap34), Some(4));
    }

    #[test]
    fn test_wcet_effective_invalid() {
        assert_eq!(wcet_effective(0, crate::topology::CAP_SCALE), None);
        assert_eq!(wcet_effective(1, 0), None);
        // wcet * 2^16 overflows u64 for wcet >= 2^48.
        assert_eq!(wcet_effective(1u64 << 48, crate::topology::CAP_SCALE), None);
    }

    #[test]
    fn test_normalization_monotone_slower_is_larger() {
        // The key new lemma class: for cap <= CAP_SCALE, the slow
        // class's utilization is >= the fastest class's.
        let (wcet, period) = (3u64, 50u64);
        let u_fast = task_utilization_fp_class(wcet, period, crate::topology::CAP_SCALE).unwrap();
        for cap in [
            crate::topology::CAP_SCALE / 2,
            (crate::topology::CAP_SCALE * 3) / 4,
        ] {
            let u_slow = task_utilization_fp_class(wcet, period, cap).unwrap();
            assert!(u_slow >= u_fast);
        }
        // And exactly equal on the reference class.
        assert_eq!(u_fast, task_utilization_fp(wcet, period).unwrap());
    }

    #[test]
    fn test_class_aware_admission_boundary() {
        // The gauntlet's arithmetic core: a 60% task (30/50)
        // ADMITS on an empty FAST budget but is REFUSED on the
        // slow class (effective 60/50 = 120% > U_MAX).
        let cap_fast = crate::topology::CAP_SCALE;
        let cap_slow = crate::topology::CAP_SCALE / 2;
        assert!(admission_accepts_class(0, 30, 50, cap_fast));
        assert!(!admission_accepts_class(0, 30, 50, cap_slow));
        // 50% on fast is 100% on slow: also refused.
        assert!(admission_accepts_class(0, 25, 50, cap_fast));
        assert!(!admission_accepts_class(0, 25, 50, cap_slow));
        // ...but a small task admits on BOTH classes.
        assert!(admission_accepts_class(0, 10, 50, cap_slow));
    }

    // ---- Demotion boundary ----

    #[test]
    fn test_demotion_boundary() {
        assert!(!should_demote(5, 5)); // exactly at wcet: no demote
        assert!(should_demote(6, 5)); // wcet+1: demote
        assert!(!should_demote(0, 5));
    }

    // ---- EDF queue ordering ----

    #[test]
    fn test_edf_insert_pop_order() {
        let mut q = EdfQueue::with_capacity(8);
        q.insert(RtReady {
            pid: pid(3),
            deadline: 300,
        })
        .unwrap();
        q.insert(RtReady {
            pid: pid(1),
            deadline: 100,
        })
        .unwrap();
        q.insert(RtReady {
            pid: pid(2),
            deadline: 200,
        })
        .unwrap();
        assert_eq!(q.len(), 3);
        assert_eq!(q.pop_earliest().unwrap().pid, pid(1));
        assert_eq!(q.pop_earliest().unwrap().pid, pid(2));
        assert_eq!(q.pop_earliest().unwrap().pid, pid(3));
        assert!(q.pop_earliest().is_none());
    }

    #[test]
    fn test_edf_tie_break_lower_pid() {
        let mut q = EdfQueue::with_capacity(8);
        q.insert(RtReady {
            pid: pid(7),
            deadline: 100,
        })
        .unwrap();
        q.insert(RtReady {
            pid: pid(4),
            deadline: 100,
        })
        .unwrap();
        assert_eq!(q.peek_earliest().unwrap().pid, pid(4));
    }

    #[test]
    fn test_edf_remove() {
        let mut q = EdfQueue::with_capacity(8);
        q.insert(RtReady {
            pid: pid(1),
            deadline: 100,
        })
        .unwrap();
        q.insert(RtReady {
            pid: pid(2),
            deadline: 200,
        })
        .unwrap();
        q.insert(RtReady {
            pid: pid(3),
            deadline: 300,
        })
        .unwrap();
        assert_eq!(q.remove(pid(2)), Some(200));
        assert_eq!(q.len(), 2);
        assert!(!q.contains(pid(2)));
        assert_eq!(q.pop_earliest().unwrap().pid, pid(1));
        assert_eq!(q.pop_earliest().unwrap().pid, pid(3));
        assert!(q.remove(pid(2)).is_none());
    }

    #[test]
    fn test_edf_full_rejects() {
        let mut q = EdfQueue::with_capacity(2);
        assert!(q
            .insert(RtReady {
                pid: pid(1),
                deadline: 1
            })
            .is_ok());
        assert!(q
            .insert(RtReady {
                pid: pid(2),
                deadline: 2
            })
            .is_ok());
        assert!(q
            .insert(RtReady {
                pid: pid(3),
                deadline: 3
            })
            .is_err());
        q.clear();
        assert!(q.is_empty());
    }
}

// ============================================================================
// Kani Verification Harnesses (SYNTHOS-082 slice (c))
// ============================================================================
//
// RE-SCOPE (080 playbook, CRITICAL LESSONS): these harnesses verify
// PURE PREDICATES and SMALL CONCRETE STRUCTURES only. Kani's memory
// model leaves unwritten table entries NONDETERMINISTIC, and composed
// tick()/schedule()/unblock() calls over table memory are
// CBMC-intractable (a composed tick harness once ran 30+ hours). The
// EdfQueue harnesses below use with_capacity(n) + concrete
// insert/pop sequences (stack state, not kernel-table memory), with
// one bounded symbolic-deadline variant. The composed scheduler
// scenarios (budget accounting across ticks, demotion-rollover,
// EDF-over-RR) are host tests above and the TLA+ model
// (formal/tla/RTScheduler.tla) — NOT Kani harnesses.

#[cfg(kani)]
mod verification {
    use super::*;

    fn pid(v: u64) -> ProcessId {
        ProcessId::new(v)
    }

    /// TEMPORARY bisect harness (SYNTHOS-082 debugging): bare
    /// EdfQueue pop on an empty queue.
    #[kani::proof]
    fn verify_bisect_edf_pop_empty() {
        let mut q = EdfQueue::with_capacity(8);
        let popped = q.pop_earliest();
        assert!(popped.is_none());
        assert_eq!(q.len(), 0);
    }

    /// Property: task_utilization_fp is EXACT — Some(q) iff the
    /// inputs are valid and q <= U_MAX, with q the precise
    /// fixed-point share. Ranges: wcet 0..=1000; periods CONCRETE
    /// {3, 100} (runaway-audit re-scope, 2026-12-23: a symbolic
    /// period kept the u64 division in the solver's bit-blasting
    /// path — 1085 s of solver time for 22 VCCs in sweep-070, the
    /// verify_admission_accepts ~7h precedent's class; a constant
    /// divisor keeps the division cheap while wcet stays fully
    /// symbolic). Period 3 exercises the non-exact floor semantics;
    /// period 100 puts the share ceiling at wcet 95/96 — the exact
    /// U_MAX boundary. The symbolic-period general property is the
    /// Verus twin (catalyst-verified/rt_model.rs, unbounded); the
    /// overflow-reject path is exercised by the host test
    /// test_utilization_rejects_overflow.
    #[kani::proof]
    fn verify_task_utilization_fp() {
        for period in [3u64, 100u64] {
            let wcet: u64 = kani::any();
            kani::assume(wcet <= 1000);

            let r = task_utilization_fp(wcet, period);
            // In this range the product cannot overflow.
            let exact = wcet * UTIL_SCALE / period;
            match r {
                Some(q) => {
                    assert!(q == exact);
                    assert!(q <= U_MAX_DEFAULT);
                }
                None => {
                    // None is justified: either wcet == 0 or the share
                    // alone exceeds the ceiling (no spurious None).
                    assert!(wcet == 0 || exact > U_MAX_DEFAULT);
                }
            }
        }
    }

    /// Property: admission_accepts <==> u + share <= U_MAX, with NO
    /// overflow path accepting. u_fp is fully symbolic (u64::MAX
    /// covered — checked_add must reject, never wrap into an
    /// accept). RE-SCOPE (runaway audit, 2026-12-23): periods are
    /// CONCRETE {3, 100} — the symbolic period put the u64
    /// division on the solver's bit-blasting path (1446 s of
    /// solver time for 21 VCCs in sweep-070; the ~7h-under-0.67
    /// precedent's class). Constant divisors keep the division
    /// cheap: period 3 exercises the non-exact floor semantics,
    /// period 100 puts the admission ceiling at wcet 95/96 — the
    /// exact U_MAX boundary. wcet stays fully symbolic. The
    /// symbolic-period general property is the Verus twin
    /// (catalyst-verified/rt_model.rs, unbounded).
    #[kani::proof]
    fn verify_admission_accepts() {
        let u_fp: u64 = kani::any();
        let wcet: u64 = kani::any();
        kani::assume(wcet >= 1 && wcet <= 1000);
        for period in [3u64, 100u64] {
            let accepts = admission_accepts(u_fp, wcet, period);
            let share = wcet * UTIL_SCALE / period; // no overflow in range
                                                    // The deployed decision is exactly the checked-sum test.
            let expected = match u_fp.checked_add(share) {
                Some(total) => total <= U_MAX_DEFAULT,
                None => false, // overflow: reject
            };
            assert!(accepts == expected);
        }
    }

    /// Property: should_demote is the strict boundary — demote iff
    /// budget > wcet; exactly-at-wcet NEVER demotes.
    #[kani::proof]
    fn verify_demotion_boundary() {
        let budget: u64 = kani::any();
        let wcet: u64 = kani::any();
        assert!(should_demote(budget, wcet) == (budget > wcet));
        // The boundary case, pinned explicitly.
        if budget == wcet {
            assert!(!should_demote(budget, wcet));
        }
    }

    /// Property: period_expired is total (now >= deadline).
    #[kani::proof]
    fn verify_period_expired() {
        let now: u64 = kani::any();
        let deadline: u64 = kani::any();
        assert!(period_expired(now, deadline) == (now >= deadline));
    }

    /// SYNTHOS-083: wcet_effective is the EXACT ceiling of
    /// wcet*CAP_SCALE/cap, None-justified on cap==0 / wcet==0 /
    /// product overflow; the reference class (cap == CAP_SCALE)
    /// is the IDENTITY (uniform-hardware regression); and for
    /// cap <= CAP_SCALE the result is >= wcet (the normalization
    /// monotonicity deployed code relies on). Ranges: wcet
    /// 1..=1000, cap CONCRETE {CAP_SCALE/2, 3*CAP_SCALE/4,
    /// CAP_SCALE} — concrete caps keep CBMC's division cheap
    /// (the symbolic-u64-division lesson from the 082 harnesses);
    /// the symbolic-cap general property is the Verus twin
    /// (catalyst-verified/rt_model.rs, unbounded).
    #[kani::proof]
    fn verify_wcet_effective() {
        let wcet: u64 = kani::any();
        kani::assume(wcet >= 1 && wcet <= 1000);
        let caps = [
            crate::topology::CAP_SCALE,
            crate::topology::CAP_SCALE / 2,
            (crate::topology::CAP_SCALE * 3) / 4,
        ];
        for &cap in &caps {
            let r = wcet_effective(wcet, cap);
            // In this range the product never overflows.
            let prod = wcet * crate::topology::CAP_SCALE;
            let exact_ceil = prod / cap + if prod % cap > 0 { 1 } else { 0 };
            assert!(r == Some(exact_ceil));
            // Monotonicity: a class at or below the reference
            // capacity never UNDERESTIMATES the reference wcet.
            assert!(exact_ceil >= wcet);
            // Identity on the reference class.
            if cap == crate::topology::CAP_SCALE {
                assert!(r == Some(wcet));
            }
        }
        // The invalid inputs reject.
        assert!(wcet_effective(0, crate::topology::CAP_SCALE).is_none());
        assert!(wcet_effective(wcet, 0).is_none());
    }

    /// SYNTHOS-083: class-aware first-fit never overcommits and
    /// never lands on a DISALLOWED class. Two budgets model the
    /// cell's CPUs with the SYNTHETIC test topology's capacities
    /// (fast CAP_SCALE, slow CAP_SCALE/2) and the deployed
    /// class-mask (already resolved per candidate CPU).
    /// Concrete capacities AND periods (the symbolic-division
    /// lesson, 082/088 playbook — the first-ever run of this
    /// harness ground 4.1 h in CBMC bit-blasting the symbolic
    /// period divisions; enable-070-20261222 fishtank log); the
    /// symbolic-period general property is the Verus twin.
    #[kani::proof]
    fn verify_class_aware_first_fit() {
        use crate::topology::{class_allowed, CAP_SCALE};

        // Concrete periods (082/088 playbook): period 3 exercises
        // the non-exact floor semantics; period 100 puts the fast
        // admission ceiling at wcet 95/96 — the exact U_MAX
        // boundary.
        for period in [3u64, 100u64] {
            let wcet: u64 = kani::any();
            kani::assume(wcet >= 1 && wcet <= 1000);
            let u0: u64 = kani::any();
            let u1: u64 = kani::any();
            kani::assume(u0 <= U_MAX_DEFAULT);
            kani::assume(u1 <= U_MAX_DEFAULT);
            let mask: u64 = kani::any();
            // Mask bits the deployed world can produce: any / fast
            // only (bit 0) / slow only (bit 1).
            kani::assume(mask == 0 || mask == 1 || mask == 2);

            // Cell 0 on the synthetic test topology: CPU 0 fast,
            // CPU 1 slow (cell-local indices; deployed CPU 2 maps to
            // index 1 here — the capacities are what matter).
            let caps = [CAP_SCALE, CAP_SCALE / 2];
            let classes = [0u8, 1u8];
            let fps = [u0, u1];

            // The deployed candidate loop, mirrored: try each allowed
            // candidate in order, admit to the first that fits.
            let mut chosen: Option<usize> = None;
            for i in 0..2 {
                if !class_allowed(mask, classes[i]) {
                    continue;
                }
                if admission_accepts_class(fps[i], wcet, period, caps[i]) {
                    chosen = Some(i);
                    break;
                }
            }

            // Each CPU's effective share (exact, no overflow in range).
            let share0 = wcet * UTIL_SCALE / period; // fast: identity
            let eff1 = {
                let prod = wcet * crate::topology::CAP_SCALE;
                prod / caps[1] + if prod % caps[1] > 0 { 1 } else { 0 }
            };
            let share1 = eff1 * UTIL_SCALE / period;

            match chosen {
                Some(i) => {
                    // The guarantee direction: the CHOSEN CPU's budget
                    // stays within the ceiling (with its class's
                    // normalized share).
                    let (fp, share) = if i == 0 {
                        (fps[0], share0)
                    } else {
                        (fps[1], share1)
                    };
                    assert!(fp + share <= U_MAX_DEFAULT);
                    // The class mask was respected.
                    assert!(class_allowed(mask, classes[i]));
                    // First-fit ORDER (082/088 playbook, loop-free):
                    // the ONLY strictly-earlier case is i == 1, and an
                    // earlier candidate that was ALLOWED must then
                    // have rejected. A mask that disallows class 0
                    // SKIPS candidate 0 — it did not lose by rejection
                    // (first-ever-run finding, 2026-12-23: the
                    // unconditional form failed on mask == 2; the
                    // deployed code is correct, the harness claim was
                    // not — the edf_queue_order precedent).
                    if i == 1 && class_allowed(mask, classes[0]) {
                        assert!(fps[0] + share0 > U_MAX_DEFAULT);
                    }
                }
                None => {
                    // Rejection justified: NO allowed candidate had
                    // headroom for its class's normalized share.
                    if class_allowed(mask, classes[0]) {
                        assert!(u0 + share0 > U_MAX_DEFAULT);
                    }
                    if class_allowed(mask, classes[1]) {
                        assert!(u1 + share1 > U_MAX_DEFAULT);
                    }
                }
            }
        }
    }

    /// SYNTHOS-088: PARTITIONED first-fit never overcommits — the
    /// chosen budget's post-admission total stays <= U_MAX (the
    /// guarantee direction of partitioned admission), first-fit
    /// ORDER holds (an earlier budget only loses by rejecting),
    /// and a rejection is always justified (no budget had
    /// headroom). Two budgets model the cell's CPUs
    /// (CPUS_PER_CELL = 2).
    ///
    /// RE-SCOPE (082 playbook, 2026-12-22): this harness NEVER
    /// completed anywhere — the fishtank 0.67 grind died under
    /// the 32G watchdog cap after 8h35m IN SYMEX (never reached
    /// the solver) at 17,778 unwind iterations of its own
    /// `for j in 0..i` loop. Root cause: `i` is the SYMBOLIC
    /// index returned by first_fit_admit, and the guard
    /// `assert!(i < 2)` does NOT prune symex paths (asserts only
    /// fail at the solver; only assume prunes), so the unwinder
    /// chased i toward usize::MAX — the same unwinder-runaway
    /// class as the 082 grant harness and EdfQueue::insert
    /// precedents. TWO fixes, both per the 080/082 playbook:
    ///
    /// 1. LOOP-FREE first-fit-order restatement: with 2 budgets,
    ///    `i == 1` is the ONLY case with a strictly-earlier
    ///    candidate, so the order property is spelled out as an
    ///    `if` — no loop, no symbolic bound to unwind. (The
    ///    general-n-candidates property is the Verus twin,
    ///    unbounded.)
    /// 2. CONCRETE periods {3, 100}: symbolic-u64 division is
    ///    CBMC's bit-blasting blowup — the 082 sweep's
    ///    verify_admission_accepts ground ~7h on exactly this
    ///    cost, while a concrete-period probe verified in
    ///    seconds. A constant divisor keeps the divisions inside
    ///    first_fit_admit AND the harness's exact-share check
    ///    cheap. Period 3 exercises the non-exact floor
    ///    semantics; period 100 puts the admission ceiling at
    ///    wcet 95/96 — the exact U_MAX boundary. The
    ///    symbolic-period general property is the Verus twin
    ///    (catalyst-verified/rt_model.rs, unbounded). wcet and
    ///    BOTH budgets stay fully symbolic, so the headroom-
    ///    exactly-the-share boundary is still covered.
    #[kani::proof]
    fn verify_first_fit_never_overcommits() {
        for period in [3u64, 100u64] {
            let wcet: u64 = kani::any();
            kani::assume(wcet >= 1 && wcet <= 1000);
            let u0: u64 = kani::any();
            let u1: u64 = kani::any();
            kani::assume(u0 <= U_MAX_DEFAULT);
            kani::assume(u1 <= U_MAX_DEFAULT);
            let fps = [u0, u1];

            let r = first_fit_admit(&fps, wcet, period);
            let share = wcet * UTIL_SCALE / period; // exact, no overflow in range
            match r {
                Some(i) => {
                    assert!(i < 2);
                    // The guarantee direction: the CHOSEN CPU's
                    // budget (with the share added) stays within
                    // the ceiling.
                    assert!(fps[i] + share <= U_MAX_DEFAULT);
                    // First-fit ORDER, loop-free (see re-scope
                    // note): the ONLY strictly-earlier case is
                    // i == 1, and budget 0 must then have
                    // rejected (else index 0 would have won).
                    if i == 1 {
                        assert!(fps[0] + share > U_MAX_DEFAULT);
                    }
                }
                None => {
                    // Rejection justified: NO budget had headroom.
                    assert!(u0 + share > U_MAX_DEFAULT);
                    assert!(u1 + share > U_MAX_DEFAULT);
                }
            }
        }
    }

    /// Property: EdfQueue insert/pop yields (deadline, pid) order —
    /// the exact (deadline, pid) minimum on every pop, with the
    /// lower-PID tie-break at equal deadlines. (First draft of this
    /// harness asserted the wrong expected order — it forgot the
    /// second deadline-100 entry — and Kani caught it. The deployed
    /// tie-break was correct; the harness claim was not.)
    #[kani::proof]
    fn verify_edf_queue_order() {
        let mut q = EdfQueue::with_capacity(4);
        // Mixed deadlines, out of order, with a PID tie-break case
        // (pids 4 and 7 share deadline 100).
        q.insert(RtReady {
            pid: pid(3),
            deadline: 300,
        })
        .unwrap();
        q.insert(RtReady {
            pid: pid(7),
            deadline: 100,
        })
        .unwrap();
        q.insert(RtReady {
            pid: pid(4),
            deadline: 100,
        })
        .unwrap();
        q.insert(RtReady {
            pid: pid(2),
            deadline: 200,
        })
        .unwrap();
        assert_eq!(q.len(), 4);

        // Pops come in exact (deadline, pid) order: the tie at
        // deadline 100 resolves to the LOWER pid first.
        let e1 = q.pop_earliest().unwrap();
        assert_eq!((e1.deadline, e1.pid), (100, pid(4)));
        let e2 = q.pop_earliest().unwrap();
        assert_eq!((e2.deadline, e2.pid), (100, pid(7)));
        let e3 = q.pop_earliest().unwrap();
        assert_eq!((e3.deadline, e3.pid), (200, pid(2)));
        let e4 = q.pop_earliest().unwrap();
        assert_eq!((e4.deadline, e4.pid), (300, pid(3)));
        assert!(q.pop_earliest().is_none());

        // Non-increasing property, restated over the sequence.
        assert!(e1.deadline <= e2.deadline);
        assert!(e2.deadline <= e3.deadline);
        assert!(e3.deadline <= e4.deadline);
    }

    /// Property (symbolic deadlines): with three entries at symbolic
    /// deadlines in 0..=100 and fixed pids, the first pop is the
    /// deadline minimum — its deadline is <= every inserted
    /// deadline — and popping everything yields non-increasing
    /// deadlines.
    #[kani::proof]
    fn verify_edf_queue_symbolic_deadlines() {
        let mut q = EdfQueue::with_capacity(4);
        let d1: u64 = kani::any();
        let d2: u64 = kani::any();
        let d3: u64 = kani::any();
        kani::assume(d1 <= 100 && d2 <= 100 && d3 <= 100);

        q.insert(RtReady {
            pid: pid(1),
            deadline: d1,
        })
        .unwrap();
        q.insert(RtReady {
            pid: pid(2),
            deadline: d2,
        })
        .unwrap();
        q.insert(RtReady {
            pid: pid(3),
            deadline: d3,
        })
        .unwrap();
        assert_eq!(q.len(), 3);

        let p1 = q.pop_earliest().unwrap();
        // The popped entry's deadline is the minimum of the three.
        assert!(p1.deadline <= d1);
        assert!(p1.deadline <= d2);
        assert!(p1.deadline <= d3);
        // And its pid is among the inserted set.
        assert!(p1.pid == pid(1) || p1.pid == pid(2) || p1.pid == pid(3));

        let p2 = q.pop_earliest().unwrap();
        assert!(p2.deadline >= p1.deadline);
        let p3 = q.pop_earliest().unwrap();
        assert!(p3.deadline >= p2.deadline);
        assert!(q.pop_earliest().is_none());
    }

    /// Property: remove preserves the order and count of the
    /// remaining entries; removing an absent pid is a no-op.
    #[kani::proof]
    fn verify_edf_queue_remove() {
        let mut q = EdfQueue::with_capacity(4);
        q.insert(RtReady {
            pid: pid(1),
            deadline: 100,
        })
        .unwrap();
        q.insert(RtReady {
            pid: pid(2),
            deadline: 200,
        })
        .unwrap();
        q.insert(RtReady {
            pid: pid(3),
            deadline: 300,
        })
        .unwrap();

        // Remove the middle entry: returns its deadline, count
        // drops, order preserved for the rest.
        assert_eq!(q.remove(pid(2)), Some(200));
        assert_eq!(q.len(), 2);
        assert!(!q.contains(pid(2)));
        let e1 = q.pop_earliest().unwrap();
        assert_eq!((e1.deadline, e1.pid), (100, pid(1)));
        let e2 = q.pop_earliest().unwrap();
        assert_eq!((e2.deadline, e2.pid), (300, pid(3)));
        assert!(q.pop_earliest().is_none());

        // Absent pid: no-op returning None.
        assert_eq!(q.remove(pid(2)), None);
        assert_eq!(q.len(), 0);
    }
}

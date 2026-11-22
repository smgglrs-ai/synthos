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

/// Per-process RT state. Carried in ProcessEntry (`rt: Option<RtTask>`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RtTask {
    /// Period in ticks (also the relative deadline: implicit deadlines).
    pub period: u64,
    /// Declared worst-case execution time in ticks per period.
    pub wcet: u64,
    /// Absolute deadline of the current job (tick units).
    pub deadline: u64,
    /// Execution consumed in the current period (ticks).
    pub budget_used: u64,
    /// Consecutive-period overrun count (for future policy).
    pub overruns: u64,
}

impl RtTask {
    pub const fn new(period: u64, wcet: u64, deadline: u64) -> Self {
        RtTask { period, wcet, deadline, budget_used: 0, overruns: 0 }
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
        EdfQueue { entries: &mut [], count: 0 }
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
    pub fn insert(&mut self, entry: RtReady) -> Result<(), ()> {
        if self.count >= self.capacity() {
            return Err(());
        }
        // Find insertion position: before the first entry whose
        // (deadline, pid) is greater.
        let mut pos = self.count;
        for i in 0..self.count {
            if let Some(e) = self.entries[i] {
                if (entry.deadline, entry.pid.as_u64()) < (e.deadline, e.pid.as_u64()) {
                    pos = i;
                    break;
                }
            }
        }
        // Shift [pos, count) right by one.
        let mut i = self.count;
        while i > pos {
            self.entries[i] = self.entries[i - 1];
            i -= 1;
        }
        self.entries[pos] = Some(entry);
        self.count += 1;
        Ok(())
    }

    /// Pop the earliest-deadline entry.
    pub fn pop_earliest(&mut self) -> Option<RtReady> {
        if self.count == 0 {
            return None;
        }
        let head = self.entries[0].take();
        // Shift [1, count) left by one.
        for i in 1..self.count {
            self.entries[i - 1] = self.entries[i];
            self.entries[i] = None;
        }
        self.count -= 1;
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
        for i in 0..self.count {
            if let Some(e) = self.entries[i] {
                if e.pid == pid {
                    let deadline = e.deadline;
                    for j in (i + 1)..self.count {
                        self.entries[j - 1] = self.entries[j];
                        self.entries[j] = None;
                    }
                    self.count -= 1;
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
        q.insert(RtReady { pid: pid(3), deadline: 300 }).unwrap();
        q.insert(RtReady { pid: pid(1), deadline: 100 }).unwrap();
        q.insert(RtReady { pid: pid(2), deadline: 200 }).unwrap();
        assert_eq!(q.len(), 3);
        assert_eq!(q.pop_earliest().unwrap().pid, pid(1));
        assert_eq!(q.pop_earliest().unwrap().pid, pid(2));
        assert_eq!(q.pop_earliest().unwrap().pid, pid(3));
        assert!(q.pop_earliest().is_none());
    }

    #[test]
    fn test_edf_tie_break_lower_pid() {
        let mut q = EdfQueue::with_capacity(8);
        q.insert(RtReady { pid: pid(7), deadline: 100 }).unwrap();
        q.insert(RtReady { pid: pid(4), deadline: 100 }).unwrap();
        assert_eq!(q.peek_earliest().unwrap().pid, pid(4));
    }

    #[test]
    fn test_edf_remove() {
        let mut q = EdfQueue::with_capacity(8);
        q.insert(RtReady { pid: pid(1), deadline: 100 }).unwrap();
        q.insert(RtReady { pid: pid(2), deadline: 200 }).unwrap();
        q.insert(RtReady { pid: pid(3), deadline: 300 }).unwrap();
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
        assert!(q.insert(RtReady { pid: pid(1), deadline: 1 }).is_ok());
        assert!(q.insert(RtReady { pid: pid(2), deadline: 2 }).is_ok());
        assert!(q.insert(RtReady { pid: pid(3), deadline: 3 }).is_err());
        q.clear();
        assert!(q.is_empty());
    }
}

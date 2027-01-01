//! Verus-verified hard real-time core model (SYNTHOS-082 slice (c))
//!
//! Reference model of the deployed catalyst/src/rt.rs: the Q32.32
//! admission arithmetic and the EDF run queue. Verus proves, for ALL
//! inputs (unbounded):
//!   - `task_utilization_fp` returns Some(q) EXACTLY when the inputs
//!     are valid, the product wcet*SCALE does not overflow u64, and
//!     q == wcet*SCALE/period <= U_MAX (the exact fixed-point share,
//!     with the floor characterization q*period <= wcet*SCALE);
//!   - the utilization bookkeeping (`UtilBudget`) is monotonically
//!     tracked: admit adds exactly the task's share when accepted,
//!     admission REJECTS iff the exact sum would exceed U_MAX
//!     (overflow-safe: rejection on overflow, never a false accept),
//!     release returns exactly the stored share and subtracts it;
//!   - the EDF queue (`EdfQueueModel`) preserves sorted-by-
//!     (deadline, pid) order on insert/remove, and pop_earliest
//!     returns the minimum-key entry;
//!   - the demotion boundary is total: should_demote(b, w) <==>
//!     b > w (exactly-at-wcet never demotes).
//!
//! Kani (on catalyst/src/rt.rs, the deployed code) adds bounded
//! evidence for the same properties; TLA+ (formal/tla/RTScheduler.tla)
//! specifies the end-to-end schedulability theorem. Model bounds
//! (MAX_RT_TASKS, EDF_CAP) may differ from deployed capacities —
//! existing convention (see spawn.rs / typed_pool.rs).
//!
//! Mirror of verus-verified/src/rt_model.rs (085 twin convention:
//! the two files must stay in sync). This copy is cargo-buildable
//! (host tests / Kani); the verus-verified copy is what
//! scripts/run-verus.sh proves.

#[allow(unused_imports)]
use builtin::*;
#[allow(unused_imports)]
use builtin_macros::*;
#[allow(unused_imports)]
use vstd::arithmetic::div_mod::*;

verus! {

// RT-task bounds: 4 in production and under Verus, 2 under Kani. Both
// arms live INSIDE verus! — an exec const declared in this block
// shadows any same-named glob import at module scope, so the old
// `#[cfg(kani)] mod consts` + `use consts::*` shrink never applied
// (#12 sweep, 2027-01-01). rt_model carries no Kani harnesses (29
// Verus proofs only — the #11 table), so this restores a shrink with
// no harness to re-verdict; the pattern class dies regardless.
#[cfg(not(kani))]
pub const MAX_RT_TASKS: usize = 4;
#[cfg(not(kani))]
pub const EDF_CAP: usize = 4;
#[cfg(kani)]
pub const MAX_RT_TASKS: usize = 2;
#[cfg(kani)]
pub const EDF_CAP: usize = 2;

/// Fixed-point shift for utilization bookkeeping (Q32.32), matching
/// the deployed UTIL_SHIFT = 32.
pub const UTIL_SCALE: u64 = 0x1_0000_0000;

/// Admission ceiling: 19/20 = 0.95 in Q32.32, matching the deployed
/// U_MAX_DEFAULT (19 * UTIL_SCALE / 20).
pub const U_MAX: u64 = 19 * UTIL_SCALE / 20;

// ===========================================================================
// Admission arithmetic (deployed: task_utilization_fp / admission_accepts)
// ===========================================================================

/// The exact Q32.32 utilization share of one task: wcet * SCALE /
/// period (floor), as an unbounded integer.
pub open spec fn task_util_spec(wcet: int, period: int) -> int {
    wcet * UTIL_SCALE as int / period
}

/// Overflow-bound lemmas for the u64 product wcet * SCALE. The exec
/// check `wcet > u64::MAX / SCALE` mirrors the deployed checked_mul.
proof fn lemma_div_bound_axioms()
    ensures
        (u64::MAX as int / UTIL_SCALE as int) * UTIL_SCALE as int
            == u64::MAX as int - u64::MAX as int % UTIL_SCALE as int,
        u64::MAX as int % UTIL_SCALE as int >= 0,
        (u64::MAX as int % UTIL_SCALE as int) < (UTIL_SCALE as int),
{
    lemma_fundamental_div_mod(u64::MAX as int, UTIL_SCALE as int);
}

/// If the exec check passes (wcet <= u64::MAX / SCALE), the product
/// fits in u64.
proof fn lemma_prod_bound(wcet: u64)
    requires wcet as int <= u64::MAX as int / UTIL_SCALE as int,
    ensures wcet as int * UTIL_SCALE as int <= u64::MAX as int,
{
    lemma_div_bound_axioms();
    let w = wcet as int;
    let s = UTIL_SCALE as int;
    let lim = u64::MAX as int / s;
    assert(w * s <= lim * s) by (nonlinear_arith)
        requires w <= lim, s >= 0;
    assert(lim * s == u64::MAX as int - u64::MAX as int % s);
    assert(lim * s <= u64::MAX as int);
    assert(w * s <= u64::MAX as int);
}

/// If the exec check fails (wcet > u64::MAX / SCALE), the product
/// overflows u64.
proof fn lemma_prod_overflows(wcet: u64)
    requires wcet as int > u64::MAX as int / UTIL_SCALE as int,
    ensures wcet as int * UTIL_SCALE as int > u64::MAX as int,
{
    lemma_div_bound_axioms();
    let w = wcet as int;
    let s = UTIL_SCALE as int;
    let lim = u64::MAX as int / s;
    assert(w >= lim + 1);
    assert(w * s >= (lim + 1) * s) by (nonlinear_arith)
        requires w >= lim + 1, s >= 0;
    assert((lim + 1) * s == lim * s + s) by (nonlinear_arith);
    assert(lim * s == u64::MAX as int - u64::MAX as int % s);
    assert(lim * s + s > u64::MAX as int);
    assert(w * s > u64::MAX as int);
}

/// The floor characterization of the share: q is the unique integer
/// with q * period <= wcet * SCALE < (q + 1) * period.
proof fn lemma_share_is_floor(wcet: u64, period: u64)
    requires
        period > 0,
        wcet > 0,
        wcet as int <= u64::MAX as int / UTIL_SCALE as int,
    ensures
        task_util_spec(wcet as int, period as int) >= 0,
        task_util_spec(wcet as int, period as int) * period as int
            <= wcet as int * UTIL_SCALE as int,
        (wcet as int * UTIL_SCALE as int)
            < ((task_util_spec(wcet as int, period as int) + 1) * period as int),
{
    lemma_prod_bound(wcet);
    let a = wcet as int * UTIL_SCALE as int;
    let p = period as int;
    lemma_fundamental_div_mod(a, p);
    let q = a / p;
    let r = a % p;
    assert(a == p * q + r);
    assert(r >= 0);
    assert(r < p);
    assert(q * p <= a) by (nonlinear_arith)
        requires a == p * q + r, r >= 0;
    assert((q + 1) * p == p * q + p) by (nonlinear_arith);
    assert(a < (q + 1) * p);
}

/// The deployed pure admission arithmetic, verified unbounded.
/// Some(q) exactly when: inputs valid, no overflow, and q <= U_MAX.
pub fn task_utilization_fp(wcet: u64, period: u64) -> (r: Option<u64>)
    ensures
        r.is_some() == (wcet > 0 && period > 0
            && wcet as int <= u64::MAX as int / UTIL_SCALE as int
            && task_util_spec(wcet as int, period as int) <= U_MAX as int),
        r.is_some() ==> r.unwrap() == task_util_spec(wcet as int, period as int),
{
    if period == 0 || wcet == 0 {
        return None;
    }
    if wcet > u64::MAX / UTIL_SCALE {
        proof {
            assert(wcet as int > u64::MAX as int / UTIL_SCALE as int) by {}
            lemma_prod_overflows(wcet);
        }
        return None;
    }
    proof {
        assert(wcet as int <= u64::MAX as int / UTIL_SCALE as int) by {}
        lemma_prod_bound(wcet);
        lemma_share_is_floor(wcet, period);
    }
    let prod = wcet * UTIL_SCALE;
    let q = prod / period;
    if q > U_MAX {
        return None;
    }
    Some(q)
}

/// The deployed admission decision: accepts iff the task share is
/// computable and the total stays within the ceiling (overflow-safe
/// in both directions — an overflowing sum can never accept).
pub fn admission_accepts(u_fp: u64, wcet: u64, period: u64) -> (r: bool)
    ensures
        r == (wcet > 0 && period > 0
            && wcet as int <= u64::MAX as int / UTIL_SCALE as int
            && task_util_spec(wcet as int, period as int) <= U_MAX as int
            && u_fp as int + task_util_spec(wcet as int, period as int)
                <= U_MAX as int),
{
    match task_utilization_fp(wcet, period) {
        Option::Some(share) => {
            // Overflow-safe comparison: u_fp <= U_MAX always leaves
            // headroom; anything above the headroom rejects.
            if u_fp > U_MAX {
                return false;
            }
            let headroom = U_MAX - u_fp;
            share <= headroom
        }
        Option::None => false,
    }
}

// ===========================================================================
// Demotion boundary (deployed: should_demote / period_expired)
// ===========================================================================

/// Total: demote exactly when the budget EXCEEDS the declared wcet.
/// Exactly-at-wcet does not demote; wcet+1 does.
pub fn should_demote(budget_used: u64, wcet: u64) -> (r: bool)
    ensures r == (budget_used > wcet),
{
    budget_used > wcet
}

/// Total rollover decision: re-arm at or after the deadline.
pub fn period_expired(now: u64, deadline: u64) -> (r: bool)
    ensures r == (now >= deadline),
{
    now >= deadline
}

// ===========================================================================
// SYNTHOS-083 slice (a): SPEED-NORMALIZED ADMISSION (static asymmetry)
// ===========================================================================
//
// Deployed: catalyst/src/rt.rs wcet_effective / task_utilization_
// fp_class / admission_accepts_class + catalyst/src/topology.rs.
//
// WCET SEMANTICS: the declared wcet is execution time at the
// FASTEST class's reference speed (CAP_SCALE, Q16.16). On a CPU
// of capacity `cap`, the effective per-period budget is
// ceil(wcet * CAP_SCALE / cap) — the CEILING is the sound
// rounding direction (never under-estimates demand).
//
// MIGRATION POLICY: pin-to-class — an RT task never migrates
// between speed classes (topology.rs), so wcet_eff is fixed at
// admit time against a boot-constant capacity.

/// Capacity fixed-point shift, matching the deployed
/// topology::CAP_SHIFT = 16 (Q16.16).
pub const CAP_SCALE: u64 = 0x1_0000;

/// The effective wcet of a reference-speed `wcet` on a CPU of
/// capacity `cap`, as an unbounded integer: the CEILING of
/// wcet * CAP_SCALE / cap. Total for cap > 0.
pub open spec fn wcet_eff_spec(wcet: int, cap: int) -> int {
    (wcet * CAP_SCALE as int + cap - 1) / cap
}

/// The ceiling characterization: eff is the least integer with
/// eff * cap >= wcet * CAP_SCALE, and eff - 1 < that bound.
proof fn lemma_wcet_eff_floor(wcet: int, cap: int)
    requires
        wcet >= 0,
        cap > 0,
    ensures
        wcet_eff_spec(wcet, cap) * cap >= wcet * CAP_SCALE as int,
        (wcet_eff_spec(wcet, cap) - 1) * cap < wcet * CAP_SCALE as int,
{
    let a = wcet * CAP_SCALE as int + cap - 1;
    lemma_fundamental_div_mod(a, cap);
    let q = a / cap;
    let r = a % cap;
    assert(a == cap * q + r);
    assert(0 <= r < cap);
    assert(cap * q <= a) by (nonlinear_arith)
        requires a == cap * q + r, r >= 0;
    assert(cap * q >= a - cap + 1) by (nonlinear_arith)
        requires a == cap * q + r, r < cap;
    assert(a - cap + 1 == wcet * CAP_SCALE as int);
    assert(q * cap >= wcet * CAP_SCALE as int) by (nonlinear_arith)
        requires cap * q >= a - cap + 1, a - cap + 1 == wcet * CAP_SCALE as int;
    assert((q - 1) * cap < wcet * CAP_SCALE as int) by (nonlinear_arith)
        requires cap * q <= a, a == wcet * CAP_SCALE as int + cap - 1, cap > 0;
}

/// The normalization IDENTITY: on the reference class the
/// effective wcet is EXACTLY the declared one (the
/// uniform-hardware regression bar).
proof fn lemma_wcet_eff_identity(wcet: u64)
    ensures wcet_eff_spec(wcet as int, CAP_SCALE as int) == wcet as int,
{
    let a = wcet as int * CAP_SCALE as int + CAP_SCALE as int - 1;
    lemma_fundamental_div_mod(a, CAP_SCALE as int);
    assert(a == CAP_SCALE as int * wcet as int + CAP_SCALE as int - 1);
    assert(a % CAP_SCALE as int == CAP_SCALE as int - 1);
    assert(a / CAP_SCALE as int == wcet as int);
}

/// The normalization MONOTONICITY (the key new lemma class): a
/// class at or below the reference capacity never yields a
/// SMALLER effective wcet — a slower class's utilization is
/// never below the fastest class's for the same task.
proof fn lemma_wcet_eff_monotone(wcet: int, cap: int)
    requires
        wcet >= 0,
        0 < cap <= CAP_SCALE as int,
    ensures
        wcet_eff_spec(wcet, cap) >= wcet,
        wcet_eff_spec(wcet, cap) >= wcet_eff_spec(wcet, CAP_SCALE as int),
{
    lemma_wcet_eff_floor(wcet, cap);
    lemma_wcet_eff_floor(wcet, CAP_SCALE as int);
    assert(wcet_eff_spec(wcet, CAP_SCALE as int) * CAP_SCALE as int
        == wcet * (CAP_SCALE as int)) by (nonlinear_arith)
        requires (wcet_eff_spec(wcet, CAP_SCALE as int) * CAP_SCALE as int)
            >= (wcet * (CAP_SCALE as int)),
        ((wcet_eff_spec(wcet, CAP_SCALE as int) - 1) * CAP_SCALE as int)
            < (wcet * (CAP_SCALE as int));
    // wcet_eff(wcet, cap) is the CEILING of wcet*SCALE/cap >=
    // wcet*SCALE/SCALE = wcet.
    assert(wcet_eff_spec(wcet, cap) * cap >= wcet * cap) by (nonlinear_arith)
        requires wcet_eff_spec(wcet, cap) * cap >= wcet * CAP_SCALE as int,
        cap <= CAP_SCALE as int, cap > 0, wcet >= 0;
    assert(wcet_eff_spec(wcet, cap) >= wcet) by (nonlinear_arith)
        requires wcet_eff_spec(wcet, cap) * cap >= wcet * cap, cap > 0, wcet >= 0;
    // And wcet_eff(wcet, SCALE) == wcet (identity), giving the
    // second conjunct.
}

/// Integer division is monotone in the numerator (for a fixed
/// positive denominator) — the bridge from wcet_eff monotonicity
/// to UTILIZATION monotonicity.
proof fn lemma_div_monotone(a: int, b: int, c: int)
    requires
        c > 0,
        0 <= a <= b,
    ensures a / c <= b / c,
{
    lemma_fundamental_div_mod(a, c);
    lemma_fundamental_div_mod(b, c);
    let qa = a / c;
    let qb = b / c;
    assert(a < c * (qa + 1)) by (nonlinear_arith)
        requires a == c * qa + a % c, a % c < c;
    assert(b >= c * qb);
    if qa > qb {
        assert(qa >= qb + 1);
        assert(a >= c * qa) by (nonlinear_arith)
            requires a == c * qa + a % c, a % c >= 0;
        assert(c * qa >= c * (qb + 1)) by (nonlinear_arith)
            requires qa >= qb + 1, c > 0;
        assert(b < c * (qb + 1)) by (nonlinear_arith)
            requires b == c * qb + b % c, b % c < c;
        assert(a > b) by (nonlinear_arith)
            requires a >= c * qa, c * qa >= c * (qb + 1), b < c * (qb + 1);
        assert(false);
    }
}

/// THE MONOTONICITY THEOREM: for a task (wcet, period), the
/// speed-normalized utilization on a class at or below the
/// reference capacity is >= the fastest class's utilization.
proof fn lemma_util_monotone_in_class(wcet: u64, period: u64, cap: u64)
    requires
        wcet > 0,
        period > 0,
        0 < cap <= CAP_SCALE as int,
    ensures
        task_util_spec(wcet_eff_spec(wcet as int, cap as int), period as int)
            >= task_util_spec(wcet as int, period as int),
{
    lemma_wcet_eff_monotone(wcet as int, cap as int);
    lemma_wcet_eff_identity(wcet);
    let eff = wcet_eff_spec(wcet as int, cap as int);
    assert(eff >= wcet as int);
    assert(eff >= 0);
    assert(eff * UTIL_SCALE as int >= wcet as int * UTIL_SCALE as int) by (nonlinear_arith)
        requires eff >= wcet as int, UTIL_SCALE as int >= 0;
    // Numerator monotonicity of division (a <= b ==> a/p <= b/p).
    lemma_div_monotone(
        wcet as int * UTIL_SCALE as int,
        eff * UTIL_SCALE as int,
        period as int,
    );
}

/// Overflow bound for the u64 product wcet * CAP_SCALE (the
/// deployed checked_mul mirror — same shape as lemma_prod_bound).
proof fn lemma_cap_prod_bound(wcet: u64)
    requires wcet as int <= u64::MAX as int / CAP_SCALE as int,
    ensures wcet as int * CAP_SCALE as int <= u64::MAX as int,
{
    let w = wcet as int;
    let s = CAP_SCALE as int;
    let lim = u64::MAX as int / s;
    assert(w * s <= lim * s) by (nonlinear_arith)
        requires w <= lim, s >= 0;
    assert(lim * s <= u64::MAX as int);
}

/// The deployed effective-wcet arithmetic, verified unbounded:
/// Some(eff) exactly when wcet > 0, cap > 0, the product does
/// not overflow u64, and eff is the exact ceiling.
pub fn wcet_effective(wcet: u64, cap: u64) -> (r: Option<u64>)
    ensures
        r.is_some() == (wcet > 0 && cap > 0
            && wcet as int <= u64::MAX as int / CAP_SCALE as int),
        r.is_some() ==> cap > 0,
        r.is_some() ==> r.unwrap() == wcet_eff_spec(wcet as int, cap as int),
        r.is_some() ==> {
            let eff = r.unwrap();
            &&& eff as int >= 0
            &&& (cap as int <= CAP_SCALE as int ==> eff as int >= wcet as int)
            &&& (cap == CAP_SCALE ==> eff == wcet)
        },
{
    if wcet == 0 || cap == 0 {
        return None;
    }
    if wcet > u64::MAX / CAP_SCALE {
        return None;
    }
    proof {
        lemma_cap_prod_bound(wcet);
        lemma_wcet_eff_floor(wcet as int, cap as int);
        if cap <= CAP_SCALE {
            lemma_wcet_eff_monotone(wcet as int, cap as int);
        }
        if cap == CAP_SCALE {
            lemma_wcet_eff_identity(wcet);
        }
    }
    let prod = wcet * CAP_SCALE;
    let q = prod / cap;
    let rmd = prod % cap;
    proof {
        // The u64 product equals the unbounded one (no overflow —
        // the guard above plus lemma_cap_prod_bound).
        assert(prod as int == wcet as int * CAP_SCALE as int);
        // Tie the exec division to the spec's ceiling: the spec
        // numerator is t = prod + cap - 1 == cap*(q+1) + (rmd-1)
        // when rmd > 0, so spec == q + 1; and t == cap*q + (cap-1)
        // when rmd == 0, so spec == q.
        let t = prod as int + cap as int - 1;
        assert(t == wcet as int * CAP_SCALE as int + cap as int - 1);
        lemma_fundamental_div_mod(prod as int, cap as int);
        assert(prod as int == cap as int * q as int + rmd as int);
        if rmd > 0 {
            assert(t == cap as int * (q as int + 1) + (rmd as int - 1)) by (nonlinear_arith)
                requires t == cap as int * q as int + rmd as int + cap as int - 1,
                    rmd as int > 0;
            assert(0 <= rmd as int - 1 < cap as int);
            assert(t / cap as int == q as int + 1) by (nonlinear_arith)
                requires t == cap as int * (q as int + 1) + (rmd as int - 1),
                0 <= rmd as int - 1 < cap as int;
        } else {
            assert(t == cap as int * q as int + (cap as int - 1)) by (nonlinear_arith)
                requires t == cap as int * q as int + rmd as int + cap as int - 1,
                    rmd as int == 0;
            assert(0 <= cap as int - 1 < cap as int);
            assert(t / cap as int == q as int) by (nonlinear_arith)
                requires t == cap as int * q as int + (cap as int - 1),
                0 <= cap as int - 1 < cap as int;
        }
    }
    if rmd > 0 {
        proof {
            // (q + 1) cannot overflow: prod <= u64::MAX and
            // cap >= 2 (rmd > 0 < cap), so (q+1) <= (prod+1)/2.
            assert((q as int + 1) <= u64::MAX as int) by (nonlinear_arith)
                requires prod as int <= u64::MAX as int,
                prod as int == cap as int * q as int + rmd as int,
                rmd as int >= 1,
                cap as int >= 2;
        }
        Some(q + 1)
    } else {
        Some(q)
    }
}

/// The deployed speed-normalized utilization: the 082 arithmetic
/// over the EFFECTIVE wcet. Some(q) exactly when valid, the
/// effective product does not overflow, and q <= U_MAX.
pub fn task_utilization_fp_class(wcet: u64, period: u64, cap: u64) -> (r: Option<u64>)
    ensures
        r.is_some() == (wcet > 0 && period > 0 && cap > 0
            && wcet as int <= u64::MAX as int / CAP_SCALE as int
            && wcet_eff_spec(wcet as int, cap as int)
                <= u64::MAX as int / UTIL_SCALE as int
            && task_util_spec(wcet_eff_spec(wcet as int, cap as int), period as int)
                <= U_MAX as int),
        r.is_some() ==> r.unwrap()
            == task_util_spec(wcet_eff_spec(wcet as int, cap as int), period as int),
        // The monotonicity corollary, as a callable guarantee: a
        // class at or below the reference never admits MORE than
        // the reference class would.
        r.is_some() && cap <= CAP_SCALE ==>
            r.unwrap() >= task_util_spec(wcet as int, period as int),
{
    let eff = match wcet_effective(wcet, cap) {
        Option::Some(e) => e,
        Option::None => return None,
    };
    if period == 0 {
        return None;
    }
    proof {
        lemma_wcet_eff_floor(wcet as int, cap as int);
        // eff > 0 whenever wcet > 0: the ceiling of a positive
        // numerator over a positive denominator is positive.
        assert(eff as int * cap as int >= wcet as int * CAP_SCALE as int) by (nonlinear_arith)
            requires eff as int == wcet_eff_spec(wcet as int, cap as int),
                wcet_eff_spec(wcet as int, cap as int) * cap as int
                    >= wcet as int * CAP_SCALE as int;
        assert(eff as int > 0) by (nonlinear_arith)
            requires eff as int * cap as int >= wcet as int * CAP_SCALE as int,
                wcet as int > 0, cap as int > 0;
        if cap <= CAP_SCALE {
            lemma_util_monotone_in_class(wcet, period, cap);
        }
        assert(wcet_eff_spec(wcet as int, cap as int) == eff as int);
    }
    let q = match task_utilization_fp(eff, period) {
        Option::Some(v) => v,
        Option::None => return None,
    };
    proof {
        assert(q == task_util_spec(eff as int, period as int));
    }
    Some(q)
}

// ===========================================================================
// Utilization bookkeeping (deployed: rt_admit / rt_release budget)
// ===========================================================================

/// The admitted-share registry: one slot per admitted task, plus the
/// running total. Mirrors the per-CPU utilization accumulator that
/// rt_admit checks and rt_release/mark_dead return.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UtilBudget {
    pub slots: [Option<u64>; MAX_RT_TASKS],
    pub u_total: u64,
}

/// The share stored at slot j (0 when free).
pub open spec fn slot_val(b: &UtilBudget, j: int) -> int {
    match b.slots[j] {
        Option::Some(v) => v as int,
        Option::None => 0,
    }
}

/// Sum of the stored shares from slot `i` upward.
pub open spec fn sum_from(b: &UtilBudget, i: int) -> int
    decreases MAX_RT_TASKS as int - i
{
    if i >= MAX_RT_TASKS as int {
        0
    } else {
        slot_val(b, i) + sum_from(b, i + 1)
    }
}

/// The bookkeeping invariant: the total equals the sum of the stored
/// shares and never exceeds the admission ceiling.
pub open spec fn budget_inv(b: &UtilBudget) -> bool {
    &&& b.u_total as int == sum_from(b, 0)
    &&& b.u_total <= U_MAX
}

/// Pointwise-equal prefixes have equal sums.
proof fn lemma_sum_eq(a: &UtilBudget, b: &UtilBudget, from: int)
    requires
        forall|j: int| from <= j < MAX_RT_TASKS as int ==> a.slots[j] == b.slots[j],
    ensures sum_from(a, from) == sum_from(b, from)
    decreases MAX_RT_TASKS as int - from
{
    if from >= MAX_RT_TASKS as int {
    } else {
        lemma_sum_eq(a, b, from + 1);
    }
}

/// Writing slot `i` changes the sum by exactly the written delta.
proof fn lemma_sum_write(pre: &UtilBudget, post: &UtilBudget, i: int, from: int)
    requires
        0 <= from,
        0 <= i < MAX_RT_TASKS as int,
        from <= i,
        forall|j: int| 0 <= j < MAX_RT_TASKS as int && j != i ==> post.slots[j] == pre.slots[j],
    ensures
        sum_from(post, from) == sum_from(pre, from) + slot_val(post, i) - slot_val(pre, i)
    decreases MAX_RT_TASKS as int - from
{
    if from == i {
        assert(sum_from(post, i) == slot_val(post, i) + sum_from(post, i + 1));
        assert(sum_from(pre, i) == slot_val(pre, i) + sum_from(pre, i + 1));
        lemma_sum_eq(post, pre, from + 1);
    } else {
        assert(sum_from(post, from) == slot_val(post, from) + sum_from(post, from + 1));
        assert(sum_from(pre, from) == slot_val(pre, from) + sum_from(pre, from + 1));
        assert(post.slots[from] == pre.slots[from]);
        assert(slot_val(post, from) == slot_val(pre, from));
        lemma_sum_write(pre, post, i, from + 1);
    }
}

/// An all-empty registry sums to zero.
proof fn lemma_sum_zero(b: &UtilBudget, from: int)
    requires
        0 <= from <= MAX_RT_TASKS as int,
        forall|j: int| from <= j < MAX_RT_TASKS as int ==> b.slots[j].is_none(),
    ensures sum_from(b, from) == 0
    decreases MAX_RT_TASKS as int - from
{
    if from >= MAX_RT_TASKS as int {
    } else {
        assert(slot_val(b, from) == 0);
        lemma_sum_zero(b, from + 1);
    }
}

/// Every stored share is bounded by the total sum (no underflow on
/// release).
proof fn lemma_sum_lower_bound(b: &UtilBudget, from: int)
    requires 0 <= from <= MAX_RT_TASKS as int,
    ensures
        sum_from(b, from) >= 0,
        forall|j: int| from <= j < MAX_RT_TASKS as int ==>
            #[trigger] slot_val(b, j) <= sum_from(b, from),
    decreases MAX_RT_TASKS as int - from
{
    if from >= MAX_RT_TASKS as int {
    } else {
        lemma_sum_lower_bound(b, from + 1);
    }
}

impl UtilBudget {
    pub fn new() -> (r: Self)
        ensures
            budget_inv(&r),
            r.u_total == 0,
            forall|j: int| 0 <= j < MAX_RT_TASKS as int ==> r.slots[j].is_none(),
    {
        let r = UtilBudget { slots: [Option::None; MAX_RT_TASKS], u_total: 0 };
        proof {
            lemma_sum_zero(&r, 0);
        }
        r
    }

    /// Admit a task's share into a free slot. REJECTS (no mutation)
    /// iff the slot is occupied, the share is not computable within
    /// the ceiling, or the exact total would exceed U_MAX.
    pub fn admit(&mut self, slot: usize, wcet: u64, period: u64) -> (ok: bool)
        requires
            budget_inv(&*old(self)),
            slot < MAX_RT_TASKS,
        ensures
            budget_inv(&*final(self)),
            ok == (old(self).slots[slot as int].is_none()
                && wcet > 0 && period > 0
                && wcet as int <= u64::MAX as int / UTIL_SCALE as int
                && task_util_spec(wcet as int, period as int) <= U_MAX as int
                && old(self).u_total as int + task_util_spec(wcet as int, period as int)
                    <= U_MAX as int),
            ok ==> {
                let share = task_util_spec(wcet as int, period as int);
                &&& final(self).u_total as int == old(self).u_total as int + share
                &&& final(self).slots[slot as int] == Option::Some(share as u64)
                &&& forall|j: int| 0 <= j < MAX_RT_TASKS as int && j != slot as int ==>
                    final(self).slots[j] == old(self).slots[j]
            },
            !ok ==> {
                &&& final(self).u_total == old(self).u_total
                &&& forall|j: int| 0 <= j < MAX_RT_TASKS as int ==>
                    final(self).slots[j] == old(self).slots[j]
            },
    {
        if self.slots[slot].is_some() {
            return false;
        }
        let share = match task_utilization_fp(wcet, period) {
            Option::Some(s) => s,
            Option::None => return false,
        };
        // Overflow-safe ceiling check: u_total <= U_MAX (invariant),
        // so headroom never underflows and the addition below cannot
        // overflow u64.
        if self.u_total > U_MAX {
            return false;
        }
        let headroom = U_MAX - self.u_total;
        if share > headroom {
            return false;
        }
        proof {
            lemma_sum_write(old(self), self, slot as int, 0);
        }
        self.slots[slot] = Option::Some(share);
        proof {
            let pre = old(self);
            lemma_sum_write(pre, self, slot as int, 0);
        }
        self.u_total = self.u_total + share;
        proof {
            let pre = old(self);
            lemma_sum_write(pre, self, slot as int, 0);
            lemma_sum_lower_bound(self, 0);
        }
        true
    }

    /// Release a task: returns EXACTLY the share stored at admit
    /// time and subtracts it from the total.
    pub fn release(&mut self, slot: usize) -> (r: Option<u64>)
        requires
            budget_inv(&*old(self)),
            slot < MAX_RT_TASKS,
        ensures
            budget_inv(&*final(self)),
            r == old(self).slots[slot as int],
            r.is_some() ==> {
                let v = r.unwrap();
                &&& final(self).u_total == old(self).u_total - v
                &&& final(self).slots[slot as int] == Option::None
                &&& forall|j: int| 0 <= j < MAX_RT_TASKS as int && j != slot as int ==>
                    final(self).slots[j] == old(self).slots[j]
            },
            r.is_none() ==> {
                &&& final(self).u_total == old(self).u_total
                &&& forall|j: int| 0 <= j < MAX_RT_TASKS as int ==>
                    final(self).slots[j] == old(self).slots[j]
            },
    {
        match self.slots[slot] {
            Option::None => Option::None,
            Option::Some(v) => {
                proof {
                    // u_total == sum >= v: the subtraction cannot
                    // underflow.
                    assert(slot_val(self, slot as int) == v as int);
                    lemma_sum_lower_bound(self, 0);
                    assert(sum_from(self, 0) >= v as int);
                }
                self.slots[slot] = Option::None;
                proof {
                    let pre = old(self);
                    lemma_sum_write(pre, self, slot as int, 0);
                }
                self.u_total = self.u_total - v;
                proof {
                    let pre = old(self);
                    lemma_sum_write(pre, self, slot as int, 0);
                }
                Option::Some(v)
            }
        }
    }

    /// SYNTHOS-083 slice (b): the RELEASE-AND-READMIT BOUNDARY
    /// composition — the user-space "migration" sequence's budget
    /// bookkeeping, proven as one step. release(slot) returns
    /// EXACTLY the share stored at the old admit; the subsequent
    /// admit(slot, wcet, period) charges the NEW share. What is
    /// promised across the transition: NOTHING — no share survives
    /// the boundary, and the budget invariant holds throughout
    /// (each half already ensures it; this pins the composition).
    /// A FAILED re-admission still applies the release (the budget
    /// is returned honestly even when the new share does not fit —
    /// the failed migration leaves the task non-RT, never keeps a
    /// phantom reservation).
    pub fn release_and_readmit(&mut self, slot: usize, wcet: u64, period: u64) -> (ok: bool)
        requires
            budget_inv(&*old(self)),
            slot < MAX_RT_TASKS,
        ensures
            budget_inv(&*final(self)),
            ok == ({
                let share2 = task_util_spec(wcet as int, period as int);
                &&& old(self).slots[slot as int].is_some()
                &&& wcet > 0 && period > 0
                &&& wcet as int <= u64::MAX as int / UTIL_SCALE as int
                &&& share2 <= U_MAX as int
                &&& old(self).u_total as int - old(self).slots[slot as int].unwrap() as int
                    + share2 <= U_MAX as int
            }),
            ok ==> {
                let v = old(self).slots[slot as int].unwrap();
                let share2 = task_util_spec(wcet as int, period as int);
                &&& final(self).u_total as int
                    == old(self).u_total as int - v as int + share2
                &&& final(self).slots[slot as int] == Option::Some(share2 as u64)
                &&& forall|j: int| 0 <= j < MAX_RT_TASKS as int && j != slot as int ==>
                    final(self).slots[j] == old(self).slots[j]
            },
            !ok ==> {
                if old(self).slots[slot as int].is_none() {
                    &&& final(self).u_total == old(self).u_total
                    &&& forall|j: int| 0 <= j < MAX_RT_TASKS as int ==>
                        final(self).slots[j] == old(self).slots[j]
                } else {
                    let v = old(self).slots[slot as int].unwrap();
                    &&& final(self).u_total as int == old(self).u_total as int - v as int
                    &&& final(self).slots[slot as int] == Option::None
                    &&& forall|j: int| 0 <= j < MAX_RT_TASKS as int && j != slot as int ==>
                        final(self).slots[j] == old(self).slots[j]
                }
            },
    {
        let released = self.release(slot);
        if released.is_none() {
            return false;
        }
        self.admit(slot, wcet, period)
    }

    /// SYNTHOS-083 slice (b): CROSS-CLASS release-and-readmit — the
    /// user-space migration between speed classes: release the
    /// slot's share from the OLD CPU-class budget (src) and admit
    /// the new share to the NEW class's budget (dst). The old
    /// class's normalized share (charged to src at the old admit)
    /// is returned EXACTLY; the new share (deployed rt_admit
    /// computes it as wcet_effective against the target class's
    /// capacity) is charged to dst only if it fits. The two budgets
    /// are the per-CPU instances of the 088 composition note; the
    /// sporadic cooldown (deployed rt_sporadic_until) is per-task
    /// state outside this model — carried across the boundary, not
    /// re-proven here.
    pub fn migrate_across(
        src: &mut UtilBudget,
        dst: &mut UtilBudget,
        slot: usize,
        wcet: u64,
        period: u64,
    ) -> (ok: bool)
        requires
            budget_inv(&*old(src)),
            budget_inv(&*old(dst)),
            slot < MAX_RT_TASKS,
        ensures
            budget_inv(&*final(src)),
            budget_inv(&*final(dst)),
            ok == ({
                let share2 = task_util_spec(wcet as int, period as int);
                &&& old(src).slots[slot as int].is_some()
                &&& old(dst).slots[slot as int].is_none()
                &&& wcet > 0 && period > 0
                &&& wcet as int <= u64::MAX as int / UTIL_SCALE as int
                &&& share2 <= U_MAX as int
                &&& old(dst).u_total as int + share2 <= U_MAX as int
            }),
            ok ==> {
                let v = old(src).slots[slot as int].unwrap();
                let share2 = task_util_spec(wcet as int, period as int);
                &&& final(src).u_total as int == old(src).u_total as int - v as int
                &&& final(src).slots[slot as int] == Option::None
                &&& forall|j: int| 0 <= j < MAX_RT_TASKS as int && j != slot as int ==>
                    final(src).slots[j] == old(src).slots[j]
                &&& final(dst).u_total as int == old(dst).u_total as int + share2
                &&& final(dst).slots[slot as int] == Option::Some(share2 as u64)
                &&& forall|j: int| 0 <= j < MAX_RT_TASKS as int && j != slot as int ==>
                    final(dst).slots[j] == old(dst).slots[j]
            },
            !ok ==> {
                if old(src).slots[slot as int].is_none() {
                    &&& final(src).u_total == old(src).u_total
                    &&& forall|j: int| 0 <= j < MAX_RT_TASKS as int ==>
                        final(src).slots[j] == old(src).slots[j]
                    &&& final(dst).u_total == old(dst).u_total
                    &&& forall|j: int| 0 <= j < MAX_RT_TASKS as int ==>
                        final(dst).slots[j] == old(dst).slots[j]
                } else {
                    let v = old(src).slots[slot as int].unwrap();
                    &&& final(src).u_total as int == old(src).u_total as int - v as int
                    &&& final(src).slots[slot as int] == Option::None
                    &&& forall|j: int| 0 <= j < MAX_RT_TASKS as int && j != slot as int ==>
                        final(src).slots[j] == old(src).slots[j]
                    &&& final(dst).u_total == old(dst).u_total
                    &&& forall|j: int| 0 <= j < MAX_RT_TASKS as int ==>
                        final(dst).slots[j] == old(dst).slots[j]
                }
            },
    {
        let released = src.release(slot);
        if released.is_none() {
            return false;
        }
        let admitted = dst.admit(slot, wcet, period);
        assert(admitted == (
            old(dst).slots[slot as int].is_none()
            && wcet > 0 && period > 0
            && wcet as int <= u64::MAX as int / UTIL_SCALE as int
            && task_util_spec(wcet as int, period as int) <= U_MAX as int
            && old(dst).u_total as int + task_util_spec(wcet as int, period as int)
                <= U_MAX as int
        ));
        admitted
    }
}

// ===========================================================================
// EDF run queue (deployed: EdfQueue — deadline-ordered, PID tie-break)
// ===========================================================================

/// One ready RT job: pid + absolute deadline (deployed RtReady).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RtEntry {
    pub pid: u64,
    pub deadline: u64,
}

/// The queue's sort key: (deadline, pid), lexicographic — the
/// deployed EdfQueue::insert tie-break.
pub open spec fn key_le(a: RtEntry, b: RtEntry) -> bool {
    a.deadline < b.deadline || (a.deadline == b.deadline && a.pid <= b.pid)
}

pub open spec fn key_lt(a: RtEntry, b: RtEntry) -> bool {
    a.deadline < b.deadline || (a.deadline == b.deadline && a.pid < b.pid)
}

/// The occupied prefix [0, count) holds the ready jobs in sorted
/// (deadline, pid) order; the tail is empty.
pub open spec fn edf_inv(q: &EdfQueueModel) -> bool {
    &&& q.count <= EDF_CAP
    &&& (forall|k: int| 0 <= k < q.count as int ==> q.entries[k].is_some())
    &&& (forall|k: int| q.count as int <= k < EDF_CAP as int ==> q.entries[k].is_none())
    &&& (forall|k: int| 0 <= k && k + 1 < q.count as int ==>
        #[trigger] key_le(entry_at(q, k), entry_at(q, k + 1)))
}

/// The entry at logical position k (occupied slots only; the dummy
/// is never read at an occupied position).
pub open spec fn entry_at(q: &EdfQueueModel, k: int) -> RtEntry {
    match q.entries[k] {
        Option::Some(e) => e,
        Option::None => RtEntry { pid: 0, deadline: 0 },
    }
}

/// Sortedness is transitive (needed for the pop-minimum property).
proof fn lemma_key_le_trans(a: RtEntry, b: RtEntry, c: RtEntry)
    requires key_le(a, b), key_le(b, c),
    ensures key_le(a, c),
{
    if a.deadline < b.deadline {
        if b.deadline < c.deadline {
        } else {
            assert(b.deadline == c.deadline);
        }
    } else {
        assert(a.deadline == b.deadline);
        if b.deadline < c.deadline {
        } else {
            assert(b.deadline == c.deadline);
            assert(a.deadline == c.deadline);
        }
    }
}

/// Totality: not strictly-before e means at-or-after e in key order.
proof fn lemma_key_total(a: RtEntry, b: RtEntry)
    ensures !key_lt(a, b) <==> key_le(b, a),
{
    if a.deadline < b.deadline {
        assert(key_lt(a, b));
    } else if a.deadline == b.deadline {
        if a.pid < b.pid {
            assert(key_lt(a, b));
        } else {
            assert(a.pid >= b.pid);
        }
    } else {
        assert(a.deadline > b.deadline);
        assert(key_le(b, a));
    }
}

/// The head of a sorted queue dominates position k (induction on k).
proof fn lemma_sorted_min_k(q: &EdfQueueModel, k: int)
    requires
        edf_inv(q),
        0 <= k < q.count as int,
    ensures key_le(entry_at(q, 0), entry_at(q, k)),
    decreases k
{
    if k == 0 {
    } else {
        let km1 = k - 1;
        lemma_sorted_min_k(q, km1);
        assert(key_le(entry_at(q, km1), entry_at(q, km1 + 1)));
        assert(key_le(entry_at(q, km1), entry_at(q, k)));
        lemma_key_le_trans(entry_at(q, 0), entry_at(q, km1), entry_at(q, k));
    }
}

/// The head of a sorted queue is the minimum.
proof fn lemma_sorted_min(q: &EdfQueueModel)
    requires edf_inv(q),
    ensures forall|k: int| 0 <= k < q.count as int ==> key_le(entry_at(q, 0), entry_at(q, k)),
{
    assert forall|k: int| 0 <= k < q.count as int implies
        key_le(entry_at(q, 0), entry_at(q, k))
    by {
        lemma_sorted_min_k(q, k);
    };
}

/// Characterizes "post is pre with e inserted at position k":
/// prefix untouched, e at k, suffix shifted right.
pub open spec fn insert_char(
    q_pre: &EdfQueueModel,
    q_post: &EdfQueueModel,
    k: int,
    e: RtEntry,
) -> bool {
    &&& 0 <= k < q_post.count as int
    &&& q_post.entries[k] == Option::Some(e)
    &&& (forall|j: int| 0 <= j < k ==> q_post.entries[j] == q_pre.entries[j])
    &&& (forall|j: int| k <= j < q_pre.count as int ==> q_post.entries[j + 1] == q_pre.entries[j])
}

/// Fixed-capacity sorted queue (the deployed EdfQueue is
/// runtime-length; the model bounds the capacity — convention).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EdfQueueModel {
    pub entries: [Option<RtEntry>; EDF_CAP],
    pub count: usize,
}

/// Exec-level key comparison (spec-level equality proven).
fn key_lt_exec(a: RtEntry, b: RtEntry) -> (r: bool)
    ensures r == key_lt(a, b),
{
    a.deadline < b.deadline || (a.deadline == b.deadline && a.pid < b.pid)
}

impl EdfQueueModel {
    pub const fn new() -> (r: Self)
        ensures
            edf_inv(&r),
            r.count == 0,
    {
        EdfQueueModel { entries: [Option::None; EDF_CAP], count: 0 }
    }

    pub fn len(&self) -> (r: usize)
        ensures r == self.count,
    {
        self.count
    }

    /// Read the entry at position k (the dummy for a free slot is
    /// entry_at's None branch — the ensures holds either way).
    fn get_entry(&self, k: usize) -> (e: RtEntry)
        requires
            k < EDF_CAP,
        ensures e == entry_at(self, k as int),
    {
        match self.entries[k] {
            Option::Some(e) => e,
            Option::None => RtEntry { pid: 0, deadline: 0 },
        }
    }

    /// Insert keeping (deadline, pid) order. Fails (no mutation)
    /// when full. On success the queue holds exactly the old
    /// entries plus `e`, still sorted, and count grows by one.
    pub fn insert(&mut self, e: RtEntry) -> (ok: bool)
        requires
            edf_inv(&*old(self)),
        ensures
            edf_inv(&*final(self)),
            ok == (old(self).count < EDF_CAP),
            ok ==> {
                &&& final(self).count == old(self).count + 1
                &&& (exists|k: int| insert_char(old(self), final(self), k, e))
            },
            !ok ==> {
                &&& final(self).count == old(self).count
                &&& forall|j: int| 0 <= j < EDF_CAP as int ==>
                    final(self).entries[j] == old(self).entries[j]
            },
    {
        if self.count >= EDF_CAP {
            return false;
        }
        // Find the insertion position: before the first entry whose
        // key is strictly greater than e's.
        let mut pos: usize = 0;
        while pos < self.count && !key_lt_exec(e, self.get_entry(pos))
            invariant
                pos <= self.count < EDF_CAP,
                self.count == old(self).count,
                forall|k: int| 0 <= k < EDF_CAP as int ==>
                    self.entries[k] == old(self).entries[k],
                forall|k: int| 0 <= k < pos as int ==> key_le(entry_at(old(self), k), e),
                forall|k: int| self.count as int <= k < EDF_CAP as int ==>
                    self.entries[k].is_none(),
            decreases self.count - pos,
        {
            proof {
                assert(entry_at(self, pos as int) == entry_at(old(self), pos as int));
                lemma_key_total(e, entry_at(self, pos as int));
            }
            pos += 1;
        }
        // Exit: either scanned the whole queue (insert at the tail)
        // or found the first strictly-greater key at pos.
        assert(pos == self.count || key_lt(e, entry_at(old(self), pos as int)));
        // Shift [pos, count) right by one.
        let mut j: usize = self.count;
        while j > pos
            invariant
                pos <= j <= self.count < EDF_CAP,
                self.count == old(self).count,
                forall|k: int| 0 <= k <= j as int ==> self.entries[k] == old(self).entries[k],
                forall|k: int| (j as int) < k && k <= self.count as int ==>
                    self.entries[k] == old(self).entries[k - 1],
                forall|k: int| (self.count as int) < k && k < EDF_CAP as int ==>
                    self.entries[k] == old(self).entries[k],
            decreases j,
        {
            self.entries[j] = self.entries[j - 1];
            j -= 1;
        }
        // The find-loop exit fact, restated against the immutable
        // pre-state (persists across the writes below).
        assert(pos == self.count || key_lt(e, entry_at(old(self), pos as int)));
        assert(pos < EDF_CAP);
        self.entries[pos] = Option::Some(e);
        self.count += 1;
        // Re-derive the find facts for the shifted prefix (indices
        // < pos were never written, before or after the insert).
        assert forall|k: int| 0 <= k < pos as int implies
            key_le(entry_at(self, k), e)
        by {
            assert(self.entries[k] == old(self).entries[k]);
            assert(entry_at(self, k) == entry_at(old(self), k));
        };
        // Membership witness for the postcondition existential: the
        // final queue is the old one with e inserted at pos.
        assert(pos >= 0 && (pos as int) < self.count as int);
        assert(self.entries[pos as int] == Option::Some(e));
        assert(insert_char(old(self), self, pos as int, e));
        assert(exists|k: int| insert_char(old(self), self, k, e));
        // Sortedness: prefix pairs unchanged; the two pairs around
        // pos follow from the find loop; suffix pairs are shifted
        // old pairs.
        assert forall|k: int| 0 <= k < self.count as int implies
            self.entries[k].is_some()
        by {
            if k < pos as int {
                assert(self.entries[k] == old(self).entries[k]);
            } else if k == pos as int {
                assert(self.entries[k] == Option::Some(e));
            } else {
                assert(self.entries[k] == old(self).entries[k - 1]);
            }
        };
        assert forall|k: int| self.count as int <= k < EDF_CAP as int implies
            self.entries[k].is_none()
        by {
            assert(k > old(self).count as int);
            assert(old(self).entries[k].is_none());
            assert(self.entries[k] == old(self).entries[k]);
        };
        assert forall|k: int| 0 <= k && k + 1 < self.count as int implies
            #[trigger] key_le(entry_at(self, k), entry_at(self, k + 1))
        by {
            if k + 1 < pos as int {
                assert(entry_at(self, k) == entry_at(old(self), k));
                assert(entry_at(self, k + 1) == entry_at(old(self), k + 1));
            } else if k + 1 == pos as int {
                assert(k < pos as int);
                assert(entry_at(self, k) == entry_at(old(self), k));
                assert(entry_at(self, k + 1) == e);
                assert(key_le(entry_at(self, k), e));
            } else if k == pos as int {
                assert(pos != old(self).count as int);
                assert(entry_at(self, k) == e);
                assert(entry_at(self, k + 1) == entry_at(old(self), k));
                assert(key_lt(e, entry_at(old(self), k)));
            } else {
                assert(entry_at(self, k) == entry_at(old(self), k - 1));
                assert(entry_at(self, k + 1) == entry_at(old(self), k));
            }
        };
        true
    }

    /// Pop the earliest-(deadline, pid) entry: the MINIMUM of the
    /// sorted queue. The remainder is exactly the old queue minus
    /// its head.
    pub fn pop_earliest(&mut self) -> (r: Option<RtEntry>)
        requires
            edf_inv(&*old(self)),
        ensures
            edf_inv(&*final(self)),
            r.is_some() == (old(self).count > 0),
            r.is_some() ==> {
                let head = r.unwrap();
                &&& head == entry_at(old(self), 0)
                &&& (forall|k: int| 0 <= k < old(self).count as int ==>
                    key_le(head, entry_at(old(self), k)))
                &&& final(self).count == old(self).count - 1
                &&& (forall|k: int| 0 <= k < final(self).count as int ==>
                    final(self).entries[k] == old(self).entries[k + 1])
            },
            r.is_none() ==> {
                &&& final(self).count == old(self).count
                &&& forall|j: int| 0 <= j < EDF_CAP as int ==>
                    final(self).entries[j] == old(self).entries[j]
            },
    {
        if self.count == 0 {
            return Option::None;
        }
        proof {
            lemma_sorted_min(self);
        }
        let head = self.get_entry(0);
        let mut i: usize = 1;
        while i < self.count
            invariant
                1 <= i <= self.count <= EDF_CAP,
                self.count == old(self).count,
                forall|k: int| 0 <= k < i as int - 1 ==> self.entries[k] == old(self).entries[k + 1],
                forall|k: int| i as int - 1 <= k < self.count as int ==>
                    self.entries[k] == old(self).entries[k],
                forall|k: int| self.count as int <= k < EDF_CAP as int ==>
                    self.entries[k] == old(self).entries[k],
            decreases self.count - i,
        {
            self.entries[i - 1] = self.entries[i];
            i += 1;
        }
        assert(self.count >= 1);
        self.entries[self.count - 1] = Option::None;
        self.count -= 1;
        proof {
            assert(old(self).count as int == self.count as int + 1);
            assert(self.entries[self.count as int] == Option::None);
            assert forall|k: int| 0 <= k < self.count as int implies
                self.entries[k].is_some()
            by {
                assert(self.entries[k] == old(self).entries[k + 1]);
            };
            assert forall|k: int| 0 <= k && k + 1 < self.count as int implies
                #[trigger] key_le(entry_at(self, k), entry_at(self, k + 1))
            by {
                assert(entry_at(self, k) == entry_at(old(self), k + 1));
                assert(entry_at(self, k + 1) == entry_at(old(self), k + 2));
            };
            assert forall|k: int| self.count as int <= k < EDF_CAP as int implies
                self.entries[k].is_none()
            by {
                if k == self.count as int {
                    assert(self.entries[k] == Option::None);
                } else {
                    assert(k > self.count as int);
                    assert(k >= old(self).count as int);
                    assert(old(self).entries[k].is_none());
                    assert(self.entries[k] == old(self).entries[k]);
                }
            };
        }
        Option::Some(head)
    }

    /// Remove the entry with the given pid (demotion, exit,
    /// deadline refresh). Returns its deadline if present; the
    /// remainder keeps (deadline, pid) order.
    pub fn remove(&mut self, pid: u64) -> (r: Option<u64>)
        requires
            edf_inv(&*old(self)),
        ensures
            edf_inv(&*final(self)),
            r.is_some() == (exists|k: int| 0 <= k < old(self).count as int
                && entry_at(old(self), k).pid == pid),
            r.is_some() ==> {
                &&& final(self).count == old(self).count - 1
                &&& (exists|k: int| (0 <= k < old(self).count as int
                    && entry_at(old(self), k).pid == pid
                    && r.unwrap() == entry_at(old(self), k).deadline
                    && (forall|j: int| 0 <= j < k ==> final(self).entries[j] == old(self).entries[j])
                    && (forall|j: int| k <= j < final(self).count as int ==>
                        final(self).entries[j] == old(self).entries[j + 1])))
            },
            r.is_none() ==> {
                &&& final(self).count == old(self).count
                &&& forall|j: int| 0 <= j < EDF_CAP as int ==>
                    final(self).entries[j] == old(self).entries[j]
            },
    {
        let mut i: usize = 0;
        while i < self.count && self.get_entry(i).pid != pid
            invariant
                i <= self.count <= EDF_CAP,
                self.count == old(self).count,
                forall|k: int| 0 <= k < EDF_CAP as int ==>
                    self.entries[k] == old(self).entries[k],
                forall|k: int| 0 <= k < i as int ==> entry_at(self, k).pid != pid,
            decreases self.count - i,
        {
            i += 1;
        }
        if i == self.count {
            // Not present: every occupied slot was scanned.
            assert forall|k: int| 0 <= k < old(self).count as int implies
                entry_at(old(self), k).pid != pid
            by {
                assert(entry_at(old(self), k) == entry_at(self, k));
            };
            return Option::None;
        }
        assert(i < self.count);
        let removed = self.get_entry(i);
        assert(entry_at(self, i as int) == removed);
        // Shift [i+1, count) left by one.
        let mut j: usize = i;
        while j + 1 < self.count
            invariant
                i <= j < self.count <= EDF_CAP,
                self.count == old(self).count,
                forall|k: int| 0 <= k < i as int ==> self.entries[k] == old(self).entries[k],
                forall|k: int| i as int <= k < j as int ==>
                    self.entries[k] == old(self).entries[k + 1],
                forall|k: int| j as int <= k < self.count as int ==>
                    self.entries[k] == old(self).entries[k],
                forall|k: int| self.count as int <= k < EDF_CAP as int ==>
                    self.entries[k] == old(self).entries[k],
            decreases self.count - j,
        {
            self.entries[j] = self.entries[j + 1];
            j += 1;
        }
        assert(j == self.count - 1);
        assert(self.count >= 1);
        self.entries[self.count - 1] = Option::None;
        self.count -= 1;
        proof {
            assert(old(self).count as int == self.count as int + 1);
            assert(self.entries[self.count as int] == Option::None);
            assert forall|k: int| 0 <= k < self.count as int implies
                self.entries[k].is_some()
            by {
                if k < i as int {
                    assert(self.entries[k] == old(self).entries[k]);
                } else {
                    assert(self.entries[k] == old(self).entries[k + 1]);
                }
            };
            assert forall|k: int| 0 <= k && k + 1 < self.count as int implies
                #[trigger] key_le(entry_at(self, k), entry_at(self, k + 1))
            by {
                if k + 1 < i as int {
                    assert(entry_at(self, k) == entry_at(old(self), k));
                    assert(entry_at(self, k + 1) == entry_at(old(self), k + 1));
                } else if k + 1 == i as int {
                    // pair straddles the removed slot: transitivity
                    // through the removed entry.
                    assert(entry_at(self, k) == entry_at(old(self), k));
                    assert(entry_at(self, k + 1) == entry_at(old(self), k + 2));
                    assert(key_le(entry_at(old(self), k), entry_at(old(self), k + 1)));
                    assert(key_le(entry_at(old(self), k + 1), entry_at(old(self), k + 2)));
                    lemma_key_le_trans(
                        entry_at(old(self), k),
                        entry_at(old(self), k + 1),
                        entry_at(old(self), k + 2),
                    );
                } else {
                    assert(entry_at(self, k) == entry_at(old(self), k + 1));
                    assert(entry_at(self, k + 1) == entry_at(old(self), k + 2));
                }
            };
            assert forall|k: int| self.count as int <= k < EDF_CAP as int implies
                self.entries[k].is_none()
            by {
                if k == self.count as int {
                    assert(self.entries[k] == Option::None);
                } else {
                    assert(k > self.count as int);
                    assert(k >= old(self).count as int);
                    assert(old(self).entries[k].is_none());
                    assert(self.entries[k] == old(self).entries[k]);
                }
            };
            // Witness for the existential postcondition: the removed
            // entry was at position i.
            assert(entry_at(old(self), i as int) == removed);
        }
        Option::Some(removed.deadline)
    }
}


// ===========================================================================
// SYNTHOS-088: PARTITIONED PER-CPU BUDGETS (deployed: the
// per-CPU rt_utilization_fp arrays + first-fit rt_admit)
// ===========================================================================

/// CPUs per cell in the model (deployed cells::CPUS_PER_CELL = 2).
pub const CPUS_PER_CELL: usize = 2;

/// The cell's per-CPU admission budgets — one UtilBudget per
/// CPU. Mirrors the deployed Scheduler's rt_utilization_fp[]
/// array: each budget is independently bounded by U_MAX, which
/// is what makes partitioned EDF composable across a cell's
/// CPUs (and across cells via 085's structural isolation).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CellBudgets {
    pub budgets: [UtilBudget; CPUS_PER_CELL],
}

/// Every per-CPU budget invariant holds.
pub open spec fn budgets_inv(c: &CellBudgets) -> bool {
    forall|i: int| 0 <= i < CPUS_PER_CELL as int ==> budget_inv(&c.budgets[i])
}

impl CellBudgets {
    pub fn new() -> (r: Self)
        ensures budgets_inv(&r)
    {
        CellBudgets { budgets: [UtilBudget::new(), UtilBudget::new()] }
    }

    /// FIRST-FIT admission across the cell's CPUs (the deployed
    /// rt_admit's pure core): try each CPU's budget in order;
    /// the first with headroom wins. Guarantees:
    ///  - NEVER admits inadmissible load: on Some(i), budget i's
    ///    post-admission total is exactly pre + share <= U_MAX
    ///    and no other budget mutated;
    ///  - on None, NOTHING mutated (a rejection is free);
    ///  - every budget invariant holds before and after.
    /// Honest gap (088): first-fit can return None for a set a
    /// better packing would admit (bin-packing availability
    /// loss) — the guarantee direction is safe.
    pub fn first_fit_admit(&mut self, slot: usize, wcet: u64, period: u64) -> (r: Option<usize>)
        requires
            budgets_inv(&*old(self)),
            slot < MAX_RT_TASKS,
        ensures
            budgets_inv(&*final(self)),
            // Nothing mutated on rejection (field-wise: a
            // rejection is free).
            r.is_none() ==> forall|j: int| 0 <= j < CPUS_PER_CELL as int ==>
                {&&& final(self).budgets[j].u_total == old(self).budgets[j].u_total
                 &&& forall|k: int| 0 <= k < MAX_RT_TASKS as int ==>
                     final(self).budgets[j].slots[k] == old(self).budgets[j].slots[k]},
            r.is_some() ==> {
                let i = r.unwrap();
                &&& 0 <= i < CPUS_PER_CELL as int
                &&& wcet > 0 && period > 0
                    && wcet as int <= u64::MAX as int / UTIL_SCALE as int
                    && task_util_spec(wcet as int, period as int) <= U_MAX as int
                &&& final(self).budgets[i as int].u_total as int
                    == old(self).budgets[i as int].u_total as int
                        + task_util_spec(wcet as int, period as int)
                &&& final(self).budgets[i as int].u_total <= U_MAX
                // Exactly ONE budget mutated; every other CPU's
                // budget is untouched (field-wise).
                &&& forall|j: int| 0 <= j < CPUS_PER_CELL as int && j != i ==>
                    {&&& final(self).budgets[j].u_total == old(self).budgets[j].u_total
                     &&& forall|k: int| 0 <= k < MAX_RT_TASKS as int ==>
                         final(self).budgets[j].slots[k] == old(self).budgets[j].slots[k]}
            },
    {
        let mut i: usize = 0;
        while i < CPUS_PER_CELL
            invariant
                budgets_inv(self),
                i <= CPUS_PER_CELL,
                slot < MAX_RT_TASKS,
                forall|j: int| 0 <= j < CPUS_PER_CELL as int ==>
                    {&&& self.budgets[j].u_total == old(self).budgets[j].u_total
                     &&& forall|k: int| 0 <= k < MAX_RT_TASKS as int ==>
                         self.budgets[j].slots[k] == old(self).budgets[j].slots[k]},
            decreases CPUS_PER_CELL - i,
        {
            // Value-snapshot call (the 086 service_registry
            // proof-engineering pattern: Copy the budget out,
            // admit on the copy, write back — no &mut-self
            // reference juggling inside the loop).
            assert(budget_inv(&self.budgets[i as int]));
            let mut b = self.budgets[i];
            assert(budget_inv(&b));
            // Used only in the (spec-erased in plain cargo
            // builds) asserts below.
            #[allow(unused_variables)]
            let pre_total = b.u_total;
            let ok = b.admit(slot, wcet, period);
            self.budgets[i] = b;
            if ok {
                // The invariant held at iteration entry for every
                // j; admit mutated ONLY index i (its postcondition
                // touches only slot of THIS budget).
                assert(self.budgets[i as int].u_total as int
                    == pre_total as int + task_util_spec(wcet as int, period as int));
                assert(pre_total == old(self).budgets[i as int].u_total);
                assert(self.budgets[i as int].u_total <= U_MAX);
                assert(budgets_inv(self));
                return Some(i);
            }
            // admit's !ok postcondition: byte-identical budget.
            assert(self.budgets[i as int].u_total == old(self).budgets[i as int].u_total);
            assert forall|k: int| 0 <= k < MAX_RT_TASKS as int implies
                self.budgets[i as int].slots[k] == old(self).budgets[i as int].slots[k]
            by {
                assert(b.slots[k] == self.budgets[i as int].slots[k]);
            };
            assert(budgets_inv(self));
            i += 1;
        }
        None
    }
}

impl CellBudgets {
    /// SYNTHOS-083: CLASS-AWARE first-fit across the cell's CPUs
    /// (the deployed rt_admit's pure core with per-CPU speed
    /// classes). `caps[i]` is CPU i's Q16.16 capacity;
    /// `allowed[i]` is the caller's class-mask resolved per CPU
    /// (true = the class may host the task). The task's declared
    /// `wcet` is at the reference speed; each candidate is
    /// tested against its OWN class's normalized share. Adds to
    /// the 088 guarantees:
    ///  - the chosen CPU's class is ALLOWED (the capability-style
    ///    class mask is never violated);
    ///  - never admits inadmissible load under the CLASS-
    ///    NORMALIZED arithmetic (the guarantee direction of
    ///    heterogeneous admission);
    ///  - rejection is free (no budget mutated).
    /// Honest gap (carried from 088): first-fit availability loss.
    pub fn first_fit_admit_classed(
        &mut self,
        slot: usize,
        wcet: u64,
        period: u64,
        caps: [u64; CPUS_PER_CELL],
        allowed: [bool; CPUS_PER_CELL],
    ) -> (r: Option<usize>)
        requires
            budgets_inv(&*old(self)),
            slot < MAX_RT_TASKS,
            forall|i: int| 0 <= i < CPUS_PER_CELL as int ==> caps[i as int] > 0,
        ensures
            budgets_inv(&*final(self)),
            // Nothing mutated on rejection.
            r.is_none() ==> forall|j: int| 0 <= j < CPUS_PER_CELL as int ==>
                {&&& final(self).budgets[j].u_total == old(self).budgets[j].u_total
                 &&& forall|k: int| 0 <= k < MAX_RT_TASKS as int ==>
                     final(self).budgets[j].slots[k] == old(self).budgets[j].slots[k]},
            r.is_some() ==> {
                let i = r.unwrap();
                &&& 0 <= i < CPUS_PER_CELL as int
                &&& allowed[i as int]
                &&& {
                    let eff = wcet_eff_spec(wcet as int, caps[i as int] as int);
                    &&& wcet > 0 && period > 0
                        && eff <= u64::MAX as int / UTIL_SCALE as int
                        && task_util_spec(eff, period as int) <= U_MAX as int
                    &&& final(self).budgets[i as int].u_total as int
                        == old(self).budgets[i as int].u_total as int
                            + task_util_spec(eff, period as int)
                    &&& final(self).budgets[i as int].u_total <= U_MAX
                    // Exactly ONE budget mutated; every other
                    // CPU's budget is untouched (field-wise).
                    &&& forall|j: int| 0 <= j < CPUS_PER_CELL as int && j != i ==>
                        {&&& final(self).budgets[j].u_total == old(self).budgets[j].u_total
                         &&& forall|k: int| 0 <= k < MAX_RT_TASKS as int ==>
                             final(self).budgets[j].slots[k] == old(self).budgets[j].slots[k]}
                }
            },
    {
        let mut i: usize = 0;
        while i < CPUS_PER_CELL
            invariant
                budgets_inv(self),
                i <= CPUS_PER_CELL,
                slot < MAX_RT_TASKS,
                forall|j: int| 0 <= j < CPUS_PER_CELL as int ==> caps[j as int] > 0,
                forall|j: int| 0 <= j < CPUS_PER_CELL as int ==>
                    {&&& self.budgets[j].u_total == old(self).budgets[j].u_total
                     &&& forall|k: int| 0 <= k < MAX_RT_TASKS as int ==>
                         self.budgets[j].slots[k] == old(self).budgets[j].slots[k]},
            decreases CPUS_PER_CELL - i,
        {
            if allowed[i] {
                let cap = caps[i];
                // The class-normalized effective wcet for THIS
                // candidate (overflow-rejects this candidate
                // only; `continue` is avoided — Verus's frontend
                // rejects it).
                let eff_opt = wcet_effective(wcet, cap);
                if eff_opt.is_some() {
                    let eff = eff_opt.unwrap();
                    assert(budget_inv(&self.budgets[i as int]));
                    let mut b = self.budgets[i];
                    assert(budget_inv(&b));
                    #[allow(unused_variables)]
                    let pre_total = b.u_total;
                    let ok = b.admit(slot, eff, period);
                    self.budgets[i] = b;
                    if ok {
                        assert(eff as int == wcet_eff_spec(wcet as int, cap as int));
                        assert(self.budgets[i as int].u_total as int
                            == pre_total as int
                                + task_util_spec(eff as int, period as int));
                        assert(pre_total == old(self).budgets[i as int].u_total);
                        assert(self.budgets[i as int].u_total <= U_MAX);
                        assert(budgets_inv(self));
                        return Some(i);
                    }
                    // admit's !ok postcondition: byte-identical budget.
                    assert(self.budgets[i as int].u_total
                        == old(self).budgets[i as int].u_total);
                    assert forall|k: int| 0 <= k < MAX_RT_TASKS as int implies
                        self.budgets[i as int].slots[k] == old(self).budgets[i as int].slots[k]
                    by {
                        assert(b.slots[k] == self.budgets[i as int].slots[k]);
                    };
                    assert(budgets_inv(self));
                }
            }
            i += 1;
        }
        None
    }
}


} // verus!

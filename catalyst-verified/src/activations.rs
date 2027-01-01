//! Verified activation functions — SYNTHOS-076 (Silicon phase 3)
//!
//! Transcendental activations with a core-only, deterministic,
//! bit-level exp: range-reduce to |r| <= ln2/2, evaluate a
//! degree-6 Horner polynomial, scale back with a direct exponent-
//! field bit shift (ldexp). No libm, no std.
//!
//! Precision: truncation error of the degree-6 Taylor term on
//! |r| <= 0.3466 is ~3.7e-7 relative; f32 rounding adds ~1e-6.
//! Softmax/layernorm properties are checked against that error
//! budget (Kani harnesses below use embedded reference values
//! computed on the host at full precision).
//!
//! Same safety contract as the other operator modules: total
//! functions, no panics, degenerate inputs documented.

#[allow(unused_imports)]
use builtin::*;
#[allow(unused_imports)]
use builtin_macros::*;

use crate::tensor::Tensor2;

// ============================================================================
// exp — range reduction + polynomial + exponent bit shift
// ============================================================================
//
// NOTE (SYNTHOS-080 slice (h)): this file is NOT under verus!{} — this
// Verus build panics on exec f32 arithmetic inside verus! blocks
// (rust_to_vir_base get_range Float(32)). The float kernels are the
// unverified oracle by design (SYNTHOS-075); their value properties are
// covered by the Kani harnesses below.

/// ln(2) and 1/ln(2) as f32 constants.
const LN2: f32 = 0.693_147_2;
const INV_LN2: f32 = 1.442_695;

/// exp(x) for f32, core-only.
///
/// - x > 88: saturates to ~3.3e37 (exp overflows f32 near 88.72)
/// - x < -80: 0.0 (exp(-80) ~ 1.8e-35; below this the exponent-
///   field construction would underflow — Kani caught a wrap bug
///   in an earlier, wider range where n + 127 went negative)
/// - otherwise: 2^n * P(x - n·ln2), n = round(x/ln2) in
///   [-116, 127], P a degree-6 Horner polynomial, 2^n via
///   exponent-field bits (n + 127 in [11, 254] — always valid)
///
/// exp(0) is EXACTLY 1.0 (n=0, r=0, P(0)=1, 2^0=1).
pub fn exp_f32(x: f32) -> f32 {
    if x > 88.0 {
        return 33_000_000_000_000_000_000_000_000_000_000_000.0; // ~3.3e37 < f32::MAX
    }
    if x < -80.0 {
        return 0.0;
    }
    // n = round(x / ln2): core-safe round-half-away-from-zero
    let t = x * INV_LN2;
    let n = if t >= 0.0 {
        (t + 0.5) as i32
    } else {
        (t - 0.5) as i32
    };
    // Range reduction: |r| <= ln2/2 (+ constant rounding slack)
    let r = x - n as f32 * LN2;
    // Degree-6 Taylor in Horner form: 1 + r + r^2/2 + ... + r^6/720
    let poly = 1.0
        + r * (1.0
            + r * (1.0 / 2.0
                + r * (1.0 / 6.0 + r * (1.0 / 24.0 + r * (1.0 / 120.0 + r * (1.0 / 720.0))))));
    // 2^n via the exponent field. Range analysis: x >= -80 gives
    // n >= -116, x <= 88 gives n <= 127, so n + 127 in [11, 254].
    // Defensive: a future range change must not wrap the field.
    if n < -126 || n > 127 {
        return 0.0;
    }
    let e = (n + 127) as u32;
    let scale = f32::from_bits(e << 23);
    poly * scale
}

// ============================================================================
// Inverse square root — bit-hack seed + Newton-Raphson
// ============================================================================

/// 1/sqrt(x) for x > 0, core-only (f32::sqrt is std-only).
///
/// Quake-style exponent-field seed (0x5f3759df) refined by four
/// Newton-Raphson iterations: relative error < 1e-6 on the
/// positive f32 range used by layernorm. Deterministic — same
/// input, same output bits — which is what verification wants.
/// x <= 0 or NaN: returns 0.0 (documented degenerate behavior).
pub fn inv_sqrt_f32(x: f32) -> f32 {
    if !(x > 0.0) {
        return 0.0; // covers <= 0 and NaN
    }
    let i = f32::to_bits(x);
    let mut y = f32::from_bits(0x5f37_59df - (i >> 1));
    // Newton-Raphson: y_{n+1} = y_n * (1.5 - 0.5*x*y_n^2)
    let half_x = 0.5 * x;
    let mut k = 0usize;
    while k < 4 {
        y = y * (1.5 - half_x * y * y);
        k += 1;
    }
    y
}

// ============================================================================
// Softmax (numerically stable: max subtraction)
// ============================================================================

/// Stable softmax over the FIRST ROW of the tensor view.
///
/// out[0][j] = exp(x[0][j] - max) / Σ exp(x[0][k] - max).
/// Uses the first `len` columns of row 0. Returns false if the
/// shapes mismatch or len is 0 / beyond cols.
pub fn softmax_row(x: &Tensor2, out: &mut Tensor2, len: usize) -> bool {
    if x.rows() == 0 || out.rows() == 0 || out.cols() < x.cols() || len == 0 || len > x.cols() {
        return false;
    }
    // Max of the row
    let mut max = f32::NEG_INFINITY;
    let mut j = 0usize;
    while j < len {
        let v = x.get(0, j).unwrap_or(f32::NEG_INFINITY);
        if v > max {
            max = v;
        }
        j += 1;
    }
    // exp(x - max), summed
    let mut sum = 0.0f32;
    let mut j = 0usize;
    while j < len {
        let e = exp_f32(x.get(0, j).unwrap_or(0.0) - max);
        let _ = out.set(0, j, e);
        sum += e;
        j += 1;
    }
    // Normalize (sum >= 1: the max term contributes exp(0) = 1)
    if sum < 1.0 {
        return false;
    }
    let mut j = 0usize;
    while j < len {
        let e = out.get(0, j).unwrap_or(0.0);
        let _ = out.set(0, j, e / sum);
        j += 1;
    }
    true
}

// ============================================================================
// LayerNorm over a row: (x - mean) / sqrt(var + eps)
// ============================================================================

/// Layernorm the first row (len columns):
/// out[j] = (x[j] - mean) / sqrt(var + eps), eps = 1e-5.
/// Constant rows map to 0 (var = 0 guard).
pub fn layernorm_row(x: &Tensor2, out: &mut Tensor2, len: usize) -> bool {
    if x.rows() == 0 || out.rows() == 0 || out.cols() < x.cols() || len == 0 || len > x.cols() {
        return false;
    }
    // Mean
    let mut sum = 0.0f32;
    let mut j = 0usize;
    while j < len {
        sum += x.get(0, j).unwrap_or(0.0);
        j += 1;
    }
    let mean = sum / len as f32;
    // Variance
    let mut vsum = 0.0f32;
    let mut j = 0usize;
    while j < len {
        let d = x.get(0, j).unwrap_or(0.0) - mean;
        vsum += d * d;
        j += 1;
    }
    let var = vsum / len as f32;
    // Constant row: everything maps to 0
    if var <= 1e-12 {
        let mut j = 0usize;
        while j < len {
            let _ = out.set(0, j, 0.0);
            j += 1;
        }
        return true;
    }
    let inv = inv_sqrt_f32(var + 1e-5);
    let mut j = 0usize;
    while j < len {
        let d = x.get(0, j).unwrap_or(0.0) - mean;
        let _ = out.set(0, j, d * inv);
        j += 1;
    }
    true
}

// ============================================================================
// Kani Verification Harnesses
// ============================================================================

#[cfg(kani)]
mod verification {
    use super::*;

    /// Property: exp(0) is exactly 1
    #[kani::proof]
    fn verify_exp_zero() {
        assert!(exp_f32(0.0) == 1.0);
        assert!(exp_f32(-0.0) == 1.0);
    }

    /// Property: saturation bounds — never inf, never negative,
    /// exp of the clamped ranges is finite and total
    #[kani::proof]
    fn verify_exp_bounds() {
        let x: f32 = kani::any();
        let e = exp_f32(x);
        // Total function: no panic on any input (NaN included —
        // comparisons are false, n = cast(NaN) = 0, r = NaN - 0,
        // poly = NaN, result NaN: documented)
        assert!(e >= 0.0 || e != e); // non-negative or NaN
        if x > 88.0 && x == x {
            assert!(e == 33_000_000_000_000_000_000_000_000_000_000_000.0);
        }
        if x < -80.0 && x == x {
            assert!(e == 0.0);
        }
    }

    /// Property: exp against embedded full-precision reference
    /// values (computed host-side, tolerance 1e-5 relative)
    #[kani::proof]
    fn verify_exp_reference_values() {
        // Parallel f32 arrays (Kani 0.67's tuple-array handling is
        // unreliable — pointer and index check false positives)
        let xs: [f32; 8] = [1.0, -1.0, 2.0, 0.5, -3.7, 10.0, -10.0, 0.25];
        let wants: [f32; 8] = [
            2.718282,
            0.36787945,
            7.389056,
            1.6487212,
            0.024723527,
            22026.465,
            4.539993e-5,
            1.2840254,
        ];
        for i in 0..8 {
            let e = exp_f32(xs[i]);
            let err = (e - wants[i]).abs() / wants[i];
            assert!(err < 1e-5);
        }
    }

    /// Property: monotonicity on an integer grid (exp is increasing)
    #[kani::proof]
    // Runaway-audit annotation (2026-12-23): the grid loop below
    // iterates -10..10 — 20 trips, above the sweep's
    // --default-unwind 10. exp_f32 is loop-free (range reduction +
    // Horner polynomial), so this is the only loop on the path;
    // under 0.67 it silently truncated at 10, so the upper half of
    // the grid was never compared. 20 iterations + 1 = 21.
    #[kani::unwind(21)]
    fn verify_exp_monotone_grid() {
        for k in -10i32..10 {
            let a = exp_f32(k as f32);
            let b = exp_f32((k + 1) as f32);
            assert!(a <= b);
        }
    }

    /// Property: exp(x)·exp(-x) ≈ 1 (reciprocal identity within
    /// the error budget)
    #[kani::proof]
    // Runaway-audit annotation (2026-12-23): the identity grid
    // below iterates -6..6 — 12 trips, above the sweep's
    // --default-unwind 10. exp_f32 is loop-free. 12 + 1 = 13.
    #[kani::unwind(13)]
    fn verify_exp_reciprocal() {
        for k in -6i32..6 {
            let x = k as f32 * 0.25;
            let p = exp_f32(x) * exp_f32(-x);
            assert!((p - 1.0).abs() < 1e-4);
        }
    }

    /// Property: softmax outputs are non-negative, sum to ~1, and
    /// preserve argmax (embedded reference vectors)
    #[kani::proof]
    #[kani::unwind(12)]
    fn verify_softmax_properties() {
        let cases: [[f32; 4]; 3] = [
            [1.0, 2.0, 3.0, 4.0],
            [-5.0, 0.0, 5.0, 10.0],
            [0.5, 0.5, 0.5, 0.5],
        ];
        for vals in cases {
            let mut x = Tensor2::zeros(1, 4).unwrap();
            let mut out = Tensor2::zeros(1, 4).unwrap();
            for j in 0..4 {
                assert!(x.set(0, j, vals[j]));
            }
            assert!(softmax_row(&x, &mut out, 4));
            let mut sum = 0.0f32;
            let mut max_v = f32::NEG_INFINITY;
            let mut max_j = 0usize;
            for j in 0..4 {
                let v = out.get(0, j).unwrap();
                assert!(v >= 0.0);
                sum += v;
                if vals[j] > max_v {
                    max_v = vals[j];
                    max_j = j;
                }
            }
            // Sum ~ 1 within the exp error budget
            assert!((sum - 1.0).abs() < 1e-3);
            // Argmax preserved: the max input gets the max output
            let mut out_max = f32::NEG_INFINITY;
            let mut out_max_j = 0usize;
            for j in 0..4 {
                let v = out.get(0, j).unwrap();
                if v > out_max {
                    out_max = v;
                    out_max_j = j;
                }
            }
            assert!(out_max_j == max_j);
        }
    }

    /// Property: layernorm output has ~zero mean and ~unit std
    /// (embedded reference vectors), constant rows map to 0
    #[kani::proof]
    #[kani::unwind(12)]
    fn verify_layernorm_properties() {
        let vals = [1.0, 2.0, 3.0, 10.0];
        let mut x = Tensor2::zeros(1, 4).unwrap();
        let mut out = Tensor2::zeros(1, 4).unwrap();
        for j in 0..4 {
            assert!(x.set(0, j, vals[j]));
        }
        assert!(layernorm_row(&x, &mut out, 4));
        // Mean ~ 0
        let mut sum = 0.0f32;
        for j in 0..4 {
            sum += out.get(0, j).unwrap();
        }
        assert!((sum / 4.0).abs() < 1e-3);
        // Std ~ 1 (variance of output ~ 1)
        let mean = sum / 4.0;
        let mut vs = 0.0f32;
        for j in 0..4 {
            let d = out.get(0, j).unwrap() - mean;
            vs += d * d;
        }
        let std = (vs / 4.0).sqrt();
        assert!((std - 1.0).abs() < 5e-2);

        // Constant row -> all zeros
        let mut c = Tensor2::zeros(1, 4).unwrap();
        for j in 0..4 {
            assert!(c.set(0, j, 7.5));
        }
        let mut cout = Tensor2::zeros(1, 4).unwrap();
        assert!(layernorm_row(&c, &mut cout, 4));
        for j in 0..4 {
            assert!(cout.get(0, j).unwrap() == 0.0);
        }
    }

    /// Property: inv_sqrt against embedded references (relative
    /// error < 1e-5 after 4 NR iterations), degenerate inputs
    #[kani::proof]
    #[kani::unwind(8)]
    fn verify_inv_sqrt() {
        // Parallel f32 arrays (see note above)
        let xs: [f32; 7] = [1.0, 4.0, 2.0, 0.25, 100.0, 1e-4, 3.7];
        let wants: [f32; 7] = [1.0, 0.5, 0.70710678, 2.0, 0.1, 100.0, 0.51987524];
        for i in 0..7 {
            let y = inv_sqrt_f32(xs[i]);
            let err = (y - wants[i]).abs() / wants[i];
            assert!(err < 1e-5);
        }
        // Degenerate: non-positive and NaN map to 0
        assert!(inv_sqrt_f32(0.0) == 0.0);
        assert!(inv_sqrt_f32(-1.0) == 0.0);
    }

    /// Property: total functions — arbitrary FINITE tensor contents
    /// and lengths never panic (shape rejection covered separately).
    ///
    /// Input model: tensor contents are finite in every real
    /// workload (weights/activations are loaded/derived data, never
    /// raw float-bit degenerates). Raw `kani::any()` bit patterns
    /// make the float-NaN checks fail BY REACHABILITY — Inf-Inf,
    /// Inf+(-Inf), Inf*0 in the softmax/layernorm accumulates —
    /// refuting the input model, not the totality property (every
    /// panic/bounds check is green under the raw model). The
    /// magnitude bound keeps intermediates finite too: worst
    /// intermediate is layernorm's vsum <= 32·B² ≈ 3.2e31 << f32::MAX
    /// at B = 1e15, still 11 orders above any real activation.
    #[kani::proof]
    #[kani::unwind(10)]
    fn verify_activations_totality() {
        let mut x = Tensor2::zeros(1, 8).unwrap();
        let mut out = Tensor2::zeros(1, 8).unwrap();
        for j in 0..8 {
            let v: f32 = kani::any();
            kani::assume(v.is_finite() && v.abs() <= 1e15);
            assert!(x.set(0, j, v));
        }
        let len: usize = kani::any();
        kani::assume(len <= 8);
        let _ = softmax_row(&x, &mut out, len);
        let _ = layernorm_row(&x, &mut out, len);
        // len == 0 and len > cols are rejected, not panicked
        assert!(!softmax_row(&x, &mut out, 0));
        assert!(!layernorm_row(&x, &mut out, 9));
    }
}

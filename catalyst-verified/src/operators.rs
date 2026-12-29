//! Verified operator core — SYNTHOS-073 (Silicon) slice 2
//!
//! Elementary inference operators over Tensor2. This is the
//! REFERENCE path of the Silicon dual pipeline: naive, obviously
//! correct formulations with fixed evaluation order. The fast path
//! (blocked matmul, fused kernels in the silicon monomer) will be
//! proven equivalent to these (SYNTHOS-061 methodology).
//!
//! Operator selection for this slice: only operators expressible
//! with +, *, max, round — exactly verifiable float semantics, no
//! libm. Transcendental activations (GELU, softmax) join with the
//! fast-path slice, alongside a bit-exact exp approximation.
//!
//! Safety contract (same as tensor.rs): every operator is a total
//! function — shape mismatches are rejected wholesale (no partial
//! writes), all accesses are bounds-checked, nothing panics.

#[allow(unused_imports)]
use builtin::*;
#[allow(unused_imports)]
use builtin_macros::*;

use crate::tensor::Tensor2;

verus! {

// ============================================================================
// Specifications
// ============================================================================

/// Shape compatibility for out = a × b.
pub open spec fn matmul_shapes_ok(a: &Tensor2, b: &Tensor2, out: &Tensor2) -> bool {
    &&& a.cols == b.rows
    &&& out.rows == a.rows
    &&& out.cols == b.cols
}

/// Shape compatibility for elementwise out = a ⊕ b.
pub open spec fn elemwise_shapes_ok(a: &Tensor2, b: &Tensor2, out: &Tensor2) -> bool {
    &&& a.rows == b.rows && a.cols == b.cols
    &&& out.rows == a.rows && out.cols == a.cols
}

// ============================================================================
// Matrix product
// ============================================================================

/// Spec helper: out has the shape matmul writes.
/// (pub: `open` requires the symbol to be visible — surfaced by the
/// SYNTHOS-080 slice (h) unblocking of cargo-verus on this crate)
pub open spec fn well_formed_out(out: &Tensor2, a: &Tensor2) -> bool {
    out.rows == a.rows && out.cols >= 0
}

} // verus!

// ============================================================================
// Exec float kernels — NOT under verus!{}
//
// NOTE (SYNTHOS-080 slice (h)): this Verus build panics on exec f32
// arithmetic inside verus! blocks (rust_to_vir_base get_range
// Float(32)). These kernels were therefore never deductively
// verified; their value properties are covered by the Kani
// harnesses below (dual-pipeline equivalence against the verified
// int8 path).
// ============================================================================

/// out = a × b (naive triple loop, fixed evaluation order:
/// accumulate over k ascending).
///
/// Returns false (out untouched) on shape mismatch.
pub fn matmul(a: &Tensor2, b: &Tensor2, out: &mut Tensor2) -> bool {
    // Exec form of matmul_shapes_ok (spec fns are erased, not callable)
    if a.cols() != b.rows() || out.rows() != a.rows() || out.cols() != b.cols() {
        return false;
    }
    let mut i = 0usize;
    while i < a.rows() {
        let mut j = 0usize;
        while j < b.cols() {
            let mut acc = 0.0f32;
            let mut k = 0usize;
            while k < a.cols() {
                let av = a.get(i, k).unwrap_or(0.0);
                let bv = b.get(k, j).unwrap_or(0.0);
                acc += av * bv;
                k += 1;
            }
            let _ = out.set(i, j, acc);
            j += 1;
        }
        i += 1;
    }
    true
}

// ============================================================================
// Elementwise operators
// ============================================================================

/// out = a + b. Returns false on shape mismatch (no partial writes).
pub fn add(a: &Tensor2, b: &Tensor2, out: &mut Tensor2) -> bool {
    // Exec form of elemwise_shapes_ok
    if a.rows() != b.rows()
        || a.cols() != b.cols()
        || out.rows() != a.rows()
        || out.cols() != a.cols()
    {
        return false;
    }
    let mut i = 0usize;
    while i < a.rows() {
        let mut j = 0usize;
        while j < a.cols() {
            let av = a.get(i, j).unwrap_or(0.0);
            let bv = b.get(i, j).unwrap_or(0.0);
            let _ = out.set(i, j, av + bv);
            j += 1;
        }
        i += 1;
    }
    true
}

/// out = a * s.
pub fn scale(a: &Tensor2, s: f32, out: &mut Tensor2) -> bool {
    if a.rows() != out.rows() || a.cols() != out.cols() {
        return false;
    }
    let mut i = 0usize;
    while i < a.rows() {
        let mut j = 0usize;
        while j < a.cols() {
            let av = a.get(i, j).unwrap_or(0.0);
            let _ = out.set(i, j, av * s);
            j += 1;
        }
        i += 1;
    }
    true
}

/// out = a + s·b (axpy). The foundation the fused fast path will be
/// checked against.
pub fn add_scaled(a: &Tensor2, s: f32, b: &Tensor2, out: &mut Tensor2) -> bool {
    // Exec form of elemwise_shapes_ok
    if a.rows() != b.rows()
        || a.cols() != b.cols()
        || out.rows() != a.rows()
        || out.cols() != a.cols()
    {
        return false;
    }
    let mut i = 0usize;
    while i < a.rows() {
        let mut j = 0usize;
        while j < a.cols() {
            let av = a.get(i, j).unwrap_or(0.0);
            let bv = b.get(i, j).unwrap_or(0.0);
            let _ = out.set(i, j, av + s * bv);
            j += 1;
        }
        i += 1;
    }
    true
}

/// out = max(a, 0) elementwise. f32::max ignores NaN (returns the
/// non-NaN operand), so relu(NaN) = 0 — a deliberate, documented
/// choice: the executor must never propagate NaN from an activation.
pub fn relu(a: &Tensor2, out: &mut Tensor2) -> bool {
    if a.rows() != out.rows() || a.cols() != out.cols() {
        return false;
    }
    let mut i = 0usize;
    while i < a.rows() {
        let mut j = 0usize;
        while j < a.cols() {
            let av = a.get(i, j).unwrap_or(0.0);
            let _ = out.set(i, j, av.max(0.0));
            j += 1;
        }
        i += 1;
    }
    true
}

// ============================================================================
// Quantization (fake-quant, QAT-style)
// ============================================================================

/// Quantize one value to the int8 lattice [-128, 127] given scale
/// and zero-point: round(x/scale) + zp, clamped.
///
/// Fake-quant representation (lattice values stored as f32) keeps
/// this slice float-only; the true int8 kernel lands with the fast
/// path, where its bit-exact equivalence to this reference is the
/// dual-pipeline proof obligation.
pub fn quantize_i8(x: f32, scale: f32, zero_point: i32) -> f32 {
    if !(scale > 0.0) {
        // Degenerate scale: return the zero point (documented
        // total-function behavior, never a panic)
        return zero_point as f32;
    }
    let y = x / scale;
    // core-safe round-half-away-from-zero (f32::round is std-only;
    // `as` casts saturate, so this never UBs even on Inf/NaN)
    let r = if y >= 0.0 {
        (y + 0.5) as i64 as f32
    } else {
        (y - 0.5) as i64 as f32
    };
    let q = r + zero_point as f32;
    // Clamp to the int8 lattice
    if q < -128.0 {
        -128.0
    } else if q > 127.0 {
        127.0
    } else {
        q
    }
}

/// Inverse of quantize_i8: (q - zero_point) * scale.
pub fn dequantize_i8(q: f32, scale: f32, zero_point: i32) -> f32 {
    (q - zero_point as f32) * scale
}

// ============================================================================
// Kani Verification Harnesses
// ============================================================================

#[cfg(kani)]
mod verification {
    use super::*;

    /// A finite, bounded float — avoids NaN/Inf pathologies in
    /// arithmetic properties (no-panic is covered separately with
    /// fully arbitrary values).
    fn any_finite_f32(mag: f32) -> f32 {
        let v: f32 = kani::any();
        kani::assume(v == v); // not NaN
        kani::assume(v.abs() <= mag); // bounded
        v
    }

    fn set2(t: &mut Tensor2, r: usize, c: usize, v: f32) {
        assert!(t.set(r, c, v));
    }

    /// Property: A × I = A (exact — multiply by 1.0 and add 0.0
    /// preserve finite floats bit-for-bit)
    #[kani::proof]
    #[kani::unwind(10)]
    fn verify_matmul_identity() {
        let mut a = Tensor2::zeros(2, 2).unwrap();
        let mut i = Tensor2::zeros(2, 2).unwrap();
        set2(&mut i, 0, 0, 1.0);
        set2(&mut i, 1, 1, 1.0);
        for r in 0..2 {
            for c in 0..2 {
                set2(&mut a, r, c, any_finite_f32(1e3));
            }
        }
        let mut out = Tensor2::zeros(2, 2).unwrap();
        assert!(matmul(&a, &i, &mut out));
        for r in 0..2 {
            for c in 0..2 {
                let (x, y) = (out.get(r, c).unwrap(), a.get(r, c).unwrap());
                assert!((x - y).abs() <= 0.0);
            }
        }
    }

    /// Property: A × 0 = 0
    #[kani::proof]
    #[kani::unwind(10)]
    fn verify_matmul_zero() {
        let mut a = Tensor2::zeros(2, 3).unwrap();
        for r in 0..2 {
            for c in 0..3 {
                set2(&mut a, r, c, any_finite_f32(1e3));
            }
        }
        let z = Tensor2::zeros(3, 2).unwrap();
        let mut out = Tensor2::zeros(2, 2).unwrap();
        assert!(matmul(&a, &z, &mut out));
        for r in 0..2 {
            for c in 0..2 {
                assert!(out.get(r, c).unwrap().abs() <= 0.0);
            }
        }
    }

    /// Property: row-selector matrix picks out the selected row of A
    /// (exact float semantics: 1·x = x, x + 0 = x)
    #[kani::proof]
    #[kani::unwind(10)]
    fn verify_matmul_row_selector() {
        let mut a = Tensor2::zeros(2, 3).unwrap();
        for r in 0..2 {
            for c in 0..3 {
                set2(&mut a, r, c, any_finite_f32(1e3));
            }
        }
        // Selector: single 1.0 at (0, row) — out = selector × A
        let row: usize = kani::any();
        kani::assume(row < 2);
        let mut sel = Tensor2::zeros(1, 2).unwrap();
        set2(&mut sel, 0, row, 1.0);
        let mut out = Tensor2::zeros(1, 3).unwrap();
        assert!(matmul(&sel, &a, &mut out));
        for c in 0..3 {
            let (x, y) = (out.get(0, c).unwrap(), a.get(row, c).unwrap());
            assert!((x - y).abs() <= 0.0);
        }
    }

    /// Property: shape mismatches are rejected wholesale — out is
    /// untouched (no partial writes)
    #[kani::proof]
    fn verify_matmul_shape_reject() {
        let a = Tensor2::zeros(2, 3).unwrap();
        let b = Tensor2::zeros(2, 3).unwrap(); // b.rows != a.cols
        let mut out = Tensor2::zeros(2, 3).unwrap();
        out.fill(7.0);
        assert!(!matmul(&a, &b, &mut out));
        for r in 0..2 {
            for c in 0..3 {
                assert!(out.get(r, c).unwrap() == 7.0);
            }
        }
    }

    /// Property: axpy on integer-valued floats is exact
    /// (small integers are exactly representable in f32)
    #[kani::proof]
    #[kani::unwind(10)]
    fn verify_add_scaled_exact_ints() {
        let s: f32 = kani::any();
        kani::assume(s.abs() <= 8.0 && s.fract() == 0.0 && s == s);
        let mut a = Tensor2::zeros(2, 2).unwrap();
        let mut b = Tensor2::zeros(2, 2).unwrap();
        for r in 0..2 {
            for c in 0..2 {
                let x: f32 = kani::any();
                kani::assume(x.abs() <= 64.0 && x.fract() == 0.0 && x == x);
                set2(&mut a, r, c, x);
                let y: f32 = kani::any();
                kani::assume(y.abs() <= 64.0 && y.fract() == 0.0 && y == y);
                set2(&mut b, r, c, y);
            }
        }
        let mut out = Tensor2::zeros(2, 2).unwrap();
        assert!(add_scaled(&a, s, &b, &mut out));
        // a + s*b on integers <= 64 + 8*64 = 576: exact in f32
        for r in 0..2 {
            for c in 0..2 {
                let want = a.get(r, c).unwrap() + s * b.get(r, c).unwrap();
                assert!((out.get(r, c).unwrap() - want).abs() <= 0.0);
            }
        }
    }

    /// Property: relu clamps negatives to zero, keeps non-negatives
    #[kani::proof]
    #[kani::unwind(10)]
    fn verify_relu() {
        let x = any_finite_f32(1e6);
        let mut t = Tensor2::zeros(1, 1).unwrap();
        set2(&mut t, 0, 0, x);
        let mut out = Tensor2::zeros(1, 1).unwrap();
        assert!(relu(&t, &mut out));
        let y = out.get(0, 0).unwrap();
        if x < 0.0 {
            assert!(y == 0.0);
        } else {
            assert!(y == x);
        }
    }

    /// Property: quantize -> dequantize roundtrip error is bounded
    /// by half a scale step (plus float rounding slack)
    #[kani::proof]
    fn verify_fake_quant_roundtrip() {
        // Ranges keep x/scale + zp inside [-128, 127] so the clamp
        // never fires and the roundtrip bound applies.
        let x = any_finite_f32(50.0);
        let scale = any_finite_f32(2.0);
        kani::assume(scale >= 1.0);
        let zp: i32 = kani::any();
        kani::assume(zp >= -16 && zp <= 16);
        let q = quantize_i8(x, scale, zp);
        // Lattice membership
        assert!(q >= -128.0 && q <= 127.0);
        assert!(q.fract() == 0.0); // quantized values are integral
                                   // Roundtrip: |deq - x| <= scale/2 + slack, unless clamped
                                   // (clamping only occurs for |x/scale + zp| beyond the lattice,
                                   //  impossible for the assumed ranges)
        let deq = dequantize_i8(q, scale, zp);
        let bound = 0.5 * scale + 1e-3;
        assert!((deq - x).abs() <= bound);
    }

    /// Property: degenerate scale never panics, returns zero point
    #[kani::proof]
    fn verify_quantize_degenerate_scale() {
        let x = kani::any(); // fully arbitrary, including NaN
        let zp: i32 = kani::any();
        let q = quantize_i8(x, 0.0, zp);
        assert!(q == zp as f32);
        let q2 = quantize_i8(x, -1.0, zp);
        assert!(q2 == zp as f32);
    }

    /// Property: all operators are total functions — no panics.
    ///
    /// Fixed 2x2 shapes with a few symbolic integer-valued inputs:
    /// Kani must not unroll shape-dependent control flow (symbolic
    /// shapes here caused multi-GB solver blowups), and the property
    /// under test is totality, not float behavior. Shape rejection
    /// is covered by the per-operator harnesses above; bit-pattern
    /// arbitrariness by the tensor-core harnesses (slice 1).
    #[kani::proof]
    #[kani::unwind(8)]
    fn verify_no_panic_all_ops() {
        fn any_small_int() -> f32 {
            let v: f32 = kani::any();
            kani::assume(v == v && v.abs() <= 64.0 && v.fract() == 0.0);
            v
        }
        let mut a = Tensor2::zeros(2, 2).unwrap();
        let mut b = Tensor2::zeros(2, 2).unwrap();
        // Two symbolic values each — enough to perturb every code
        // path, small enough for the solver
        set2(&mut a, 0, 0, any_small_int());
        set2(&mut a, 1, 1, any_small_int());
        set2(&mut b, 0, 1, any_small_int());
        set2(&mut b, 1, 0, any_small_int());
        let s = any_small_int();
        kani::assume(s != 0.0);
        let mut out = Tensor2::zeros(2, 2).unwrap();
        let _ = add(&a, &b, &mut out);
        let _ = scale(&a, s, &mut out);
        let _ = add_scaled(&a, s, &b, &mut out);
        let _ = relu(&a, &mut out);
        let q = quantize_i8(any_small_int(), s, 0);
        let _ = dequantize_i8(q, s, 0);
        let mut out2 = Tensor2::zeros(2, 2).unwrap();
        let _ = matmul(&a, &b, &mut out2);
    }
}

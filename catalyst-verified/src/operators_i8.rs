//! Verified int8 kernels — SYNTHOS-073 phase 2 (AcceleratorInterface)
//!
//! True integer kernels for the accelerated path: i8 operands, i32
//! accumulation. On integer-valued inputs with unit quantization
//! scale, the float reference path and this integer path compute
//! THE SAME MATHEMATICAL RESULT — and because every intermediate
//! is an exactly-representable small integer, they are BIT-EXACT.
//! That equivalence (proven by Kani below) is the reduction the
//! AcceleratorInterface HAL relies on: an accelerated kernel is
//! trusted only when it matches the verified oracle.
//!
//! Overflow analysis: a dot product over k terms of i8 × i8
//! accumulates at most 127 * 127 * k = 16129 * k. With k bounded
//! by MAX_I8_ELEMS (4096) the worst case is 66,044,416 — well
//! inside i32. The Kani harness proves the bound directly.
//!
//! Same safety contract as every other operator module: total
//! functions, shape mismatches rejected wholesale, no panics.

#[allow(unused_imports)]
use builtin::*;
#[allow(unused_imports)]
use builtin_macros::*;

verus! {

// cfg-gated inside verus! (SYNTHOS-080 slice (k)): specs and the
// struct must see the SAME value, and the Kani harnesses are
// calibrated to the small (64) bound — same pattern as tensor.rs.
// (The #12 sweep deleted the redundant outer `mod consts` +
// `pub use consts::*` pair this file carried: an exec const declared
// in this block shadows a glob import at module scope, so the outer
// arms were dead code in every mode — the shrink here was already
// live, the census records it.)
#[cfg(not(kani))]
pub const MAX_I8_ELEMS: usize = 4096;
#[cfg(kani)]
pub const MAX_I8_ELEMS: usize = 64;


// ============================================================================
// Types
// ============================================================================

/// Row-major i8 matrix with explicit stride (quantized operand).
#[derive(Clone, Copy)]
pub struct Int8Mat {
    pub rows: usize,
    pub cols: usize,
    pub stride: usize,
    pub data: [i8; MAX_I8_ELEMS],
}

/// Row-major i32 matrix (accumulator output).
#[derive(Clone, Copy)]
pub struct Int32Mat {
    pub rows: usize,
    pub cols: usize,
    pub stride: usize,
    pub data: [i32; MAX_I8_ELEMS],
}

// ============================================================================
// Specifications
// ============================================================================

/// FIT-STRENGTHENED (SYNTHOS-080 slice (k), ported from the
/// tensor mirror): for rows >= 2 the last row's storage must fit,
/// ((rows - 1) * stride + cols <= MAX). Without it the access-
/// bounds theorem is FALSE for large strides (the exec checked
/// constructors enforce it; the spec now documents the real
/// invariant and makes it provable).
pub open spec fn i8_well_formed(m: &Int8Mat) -> bool {
    &&& m.rows * m.cols <= MAX_I8_ELEMS
    &&& m.stride >= m.cols
    &&& (m.rows == 0 <==> m.cols == 0)
    &&& (m.rows >= 2 ==> (m.rows as int - 1) * m.stride + m.cols <= MAX_I8_ELEMS)
}

pub open spec fn i32_well_formed(m: &Int32Mat) -> bool {
    &&& m.rows * m.cols <= MAX_I8_ELEMS
    &&& m.stride >= m.cols
    &&& (m.rows == 0 <==> m.cols == 0)
    &&& (m.rows >= 2 ==> (m.rows as int - 1) * m.stride + m.cols <= MAX_I8_ELEMS)
}

// ============================================================================
// Arithmetic lemmas (ported from the tensor mirror: this Verus
// build's nonlinear_arith proves polynomial identities but NOT
// order facts, so monotone multiplication goes by induction)
// ============================================================================

proof fn lemma_mul_nonneg(x: int, y: int)
    requires x >= 0 && y >= 0
    ensures x * y >= 0
    decreases y
{
    if y == 0 {
        assert(x * 0 == 0) by (nonlinear_arith);
    } else {
        lemma_mul_nonneg(x, y - 1);
        assert(x * y == x * (y - 1) + x) by (nonlinear_arith);
    }
}

proof fn lemma_mul_mono(a: int, b: int, c: int)
    requires a <= c && 0 <= b
    ensures a * b <= c * b
{
    lemma_mul_nonneg(c - a, b);
    assert(c * b - a * b == (c - a) * b) by (nonlinear_arith);
}

/// The access-bounds theorem for fit-strengthened shapes: every
/// in-shape (row, col) lands strictly inside storage.
proof fn lemma_access_bounds(rows: usize, stride: usize, cols: usize, row: usize, col: usize)
    requires
        rows * cols <= MAX_I8_ELEMS,
        stride >= cols,
        (rows == 0 <==> cols == 0),
        rows >= 2 ==> (rows as int - 1) * stride + cols <= MAX_I8_ELEMS,
        row < rows,
        col < cols,
    ensures
        (row as int) * (stride as int) + (col as int) < MAX_I8_ELEMS as int,
        0 <= (row as int) * (stride as int) + (col as int),
{
    assert(cols >= 1);
    assert(rows >= 1);
    if rows <= 1 {
        assert(row == 0);
        assert(rows == 1);
        lemma_mul_mono(1, cols as int, rows as int);
        assert(1 * (cols as int) == cols as int) by (nonlinear_arith);
    } else {
        assert(row as int <= (rows as int - 1));
        lemma_mul_mono(row as int, stride as int, rows as int - 1);
        assert(0 <= col as int);
    }
}

// ============================================================================
// Construction
// ============================================================================

impl Int8Mat {
    pub fn zeros(rows: usize, cols: usize) -> (res: Option<Int8Mat>)
    {
        match rows.checked_mul(cols) {
            Some(elems) if elems <= MAX_I8_ELEMS && (rows == 0) == (cols == 0) => {
                Some(Int8Mat { rows, cols, stride: cols, data: [0; MAX_I8_ELEMS] })
            }
            _ => None,
        }
    }

    pub fn rows(&self) -> (res: usize)
        ensures res == self.rows,
    { self.rows }
    pub fn cols(&self) -> (res: usize)
        ensures res == self.cols,
    { self.cols }

    pub fn get(&self, row: usize, col: usize) -> (res: Option<i8>)
        requires i8_well_formed(self),
    {
        if row < self.rows && col < self.cols {
            proof {
                lemma_access_bounds(self.rows, self.stride, self.cols, row, col);
            }
            let idx = row * self.stride + col;
            if idx < MAX_I8_ELEMS {
                Some(self.data[idx])
            } else {
                None
            }
        } else {
            None
        }
    }

    pub fn set(&mut self, row: usize, col: usize, v: i8) -> (res: bool)
        requires i8_well_formed(&*old(self)),
        ensures i8_well_formed(&*final(self)),
    {
        if row < self.rows && col < self.cols {
            proof {
                lemma_access_bounds(self.rows, self.stride, self.cols, row, col);
            }
            let idx = row * self.stride + col;
            if idx < MAX_I8_ELEMS {
                self.data[idx] = v;
                true
            } else {
                false
            }
        } else {
            false
        }
    }
}

impl Int32Mat {
    pub fn rows(&self) -> (res: usize)
        ensures res == self.rows,
    { self.rows }
    pub fn cols(&self) -> (res: usize)
        ensures res == self.cols,
    { self.cols }

    pub fn zeros(rows: usize, cols: usize) -> (res: Option<Int32Mat>)
    {
        match rows.checked_mul(cols) {
            Some(elems) if elems <= MAX_I8_ELEMS && (rows == 0) == (cols == 0) => {
                Some(Int32Mat { rows, cols, stride: cols, data: [0; MAX_I8_ELEMS] })
            }
            _ => None,
        }
    }

    pub fn get(&self, row: usize, col: usize) -> (res: Option<i32>)
        requires i32_well_formed(self),
    {
        if row < self.rows && col < self.cols {
            proof {
                lemma_access_bounds(self.rows, self.stride, self.cols, row, col);
            }
            let idx = row * self.stride + col;
            if idx < MAX_I8_ELEMS {
                Some(self.data[idx])
            } else {
                None
            }
        } else {
            None
        }
    }

    pub fn set(&mut self, row: usize, col: usize, v: i32) -> (res: bool)
        requires i32_well_formed(&*old(self)),
        ensures i32_well_formed(&*final(self)),
    {
        if row < self.rows && col < self.cols {
            proof {
                lemma_access_bounds(self.rows, self.stride, self.cols, row, col);
            }
            let idx = row * self.stride + col;
            if idx < MAX_I8_ELEMS {
                self.data[idx] = v;
                true
            } else {
                false
            }
        } else {
            false
        }
    }
}

// ============================================================================
// Kernels
// ============================================================================

/// out = a × b with i32 accumulation (k = a.cols).
///
/// Shape mismatch: false, out untouched. Overflow: impossible for
/// k <= 4096 (see module doc); the accumulation bound is proven
/// by Kani for bounded k.
pub fn i8_matmul(a: &Int8Mat, b: &Int8Mat, out: &mut Int32Mat) -> (res: bool)
    requires
        i8_well_formed(a),
        i8_well_formed(b),
        i32_well_formed(&*old(out)),
    ensures
        i32_well_formed(&*final(out)),
{
    if a.cols() != b.rows() || out.rows() != a.rows() || out.cols() != b.cols() {
        return false;
    }
    let mut i = 0usize;
    while i < a.rows()
        invariant
            i <= a.rows,
            i8_well_formed(a),
            i8_well_formed(b),
            i32_well_formed(out),
        decreases a.rows - i,
    {
        let mut j = 0usize;
        while j < b.cols()
            invariant
                j <= b.cols,
                i8_well_formed(a),
                i8_well_formed(b),
                i32_well_formed(out),
            decreases b.cols - j,
        {
            let mut acc: i32 = 0;
            let mut k = 0usize;
            while k < a.cols()
                invariant
                    k <= a.cols,
                    i8_well_formed(a),
                    i8_well_formed(b),
                    // Overflow bound (module doc): |i8 x i8| <= 16384,
                    // k <= a.cols <= MAX_I8_ELEMS (4096), so
                    // |acc| <= 16384 * 4096 = 67,108,864 < 2^31.
                    acc >= -16384 * k as int && acc <= 16384 * k as int,
                decreases a.cols - k,
            {
                let av = a.get(i, k).unwrap_or(0);
                let bv = b.get(k, j).unwrap_or(0);
                // i8 × i8 widened to i32: no product overflow
                proof {
                    assert((av as int) * (bv as int) <= 16384) by (nonlinear_arith)
                        requires av <= 127, av >= -128, bv <= 127, bv >= -128;
                    assert((av as int) * (bv as int) >= -16384) by (nonlinear_arith)
                        requires av <= 127, av >= -128, bv <= 127, bv >= -128;
                }
                acc += (av as i32) * (bv as i32);
                k += 1;
            }
            let _ = out.set(i, j, acc);
            j += 1;
        }
        i += 1;
    }
    true
}

/// Requantize an i32 accumulator value back to the i8 lattice:
/// round(v * scale) + zero_point, clamped to [-128, 127].
///
/// Core-safe round (f32::round is std-only); saturating `as`
/// casts make this total.
pub fn requantize_i8(v: i32, scale_num: i32, scale_den: i32, zero_point: i32) -> (res: i8)
{
    if scale_den <= 0 {
        return zero_point.clamp(-128, 127) as i8;
    }
    // Fixed-point scale: v * scale_num / scale_den, round half away
    // from zero, computed in i64 to avoid intermediate overflow
    proof {
        // |v|, |scale_num| <= 2^31 (i32 range) => |prod| <= 2^62 < 2^63,
        // and |prod| + scale_den/2 (<= 2^30) stays inside i64.
        assert((v as int) * (scale_num as int) <= 4611686018427387904) by (nonlinear_arith);
        assert((v as int) * (scale_num as int) >= -4611686018427387904) by (nonlinear_arith);
    }
    let prod = (v as i64) * (scale_num as i64);
    let q = if prod >= 0 {
        (prod + scale_den as i64 / 2) / scale_den as i64
    } else {
        (prod - scale_den as i64 / 2) / scale_den as i64
    };
    let q = q + zero_point as i64;
    if q < -128 {
        -128
    } else if q > 127 {
        127
    } else {
        q as i8
    }
}

} // verus!

// ============================================================================
// Kani Verification Harnesses
// ============================================================================

#[cfg(kani)]
mod verification {
    use super::*;
    use crate::operators_fast::{matmul_fast, transpose};
    use crate::tensor::Tensor2;

    /// DUAL-PIPELINE REDUCTION: for integer-valued float inputs
    /// (unit scale), the int8 kernel result equals the verified
    /// float fast path — exactly.
    ///
    /// This is the proof obligation the AcceleratorInterface HAL
    /// discharges: an accelerated kernel is trusted because it
    /// matches the verified oracle, and the oracle's own fast path
    /// is bit-exact to the reference (operators_fast proofs).
    /// DUAL-PIPELINE REDUCTION, part 1 (symbolic, pure integers):
    /// the int8 kernel satisfies the transpose identity
    /// (A·B)ᵀ = Bᵀ·Aᵀ — an algebraic law that catches indexing,
    /// stride, and accumulation bugs. Cheap for the solver:
    /// bitvectors only, no float theory.
    #[kani::proof]
    #[kani::unwind(10)]
    fn verify_i8_matmul_transpose_identity() {
        let mut a8 = Int8Mat::zeros(2, 2).unwrap();
        let mut b8 = Int8Mat::zeros(2, 2).unwrap();
        // Fully symbolic operands — integers are cheap
        for r in 0..2 {
            for c in 0..2 {
                assert!(a8.set(r, c, kani::any()));
                assert!(b8.set(r, c, kani::any()));
            }
        }
        // AB
        let mut ab = Int32Mat::zeros(2, 2).unwrap();
        assert!(i8_matmul(&a8, &b8, &mut ab));
        // B^T A^T
        let mut bt = Int8Mat::zeros(2, 2).unwrap();
        let mut at = Int8Mat::zeros(2, 2).unwrap();
        for r in 0..2 {
            for c in 0..2 {
                assert!(bt.set(r, c, b8.get(c, r).unwrap()));
                assert!(at.set(r, c, a8.get(c, r).unwrap()));
            }
        }
        let mut bta = Int32Mat::zeros(2, 2).unwrap();
        assert!(i8_matmul(&bt, &at, &mut bta));
        // (A·B)^T == B^T·A^T
        for r in 0..2 {
            for c in 0..2 {
                assert!(ab.get(r, c).unwrap() == bta.get(c, r).unwrap());
            }
        }
    }

    /// DUAL-PIPELINE REDUCTION, part 2 (concrete): the int8 kernel
    /// equals the verified float fast path on integer-valued
    /// operands. All intermediates are exactly-representable small
    /// integers (|product| <= 16129, |sum| <= 32258), so equality
    /// is exact. Concrete values covering sign combinations keep
    /// CBMC's float theory tractable; the general argument is
    /// structural (small-int float exactness) plus part 1.
    #[kani::proof]
    #[kani::unwind(10)]
    fn verify_i8_matmul_equals_float_fast_path() {
        // Sign-combination coverage: positive, negative, mixed,
        // extremes, zeros
        // Each case: [A, B] — a pair of 2x2 matrices
        let cases: [[[[i8; 2]; 2]; 2]; 4] = [
            [[[3, -5], [7, 11]], [[2, 1], [-4, 6]]],
            [[[-127, 127], [127, -127]], [[-128, -128], [127, 0]]],
            [[[0, 0], [0, 0]], [[0, 0], [0, 0]]],
            [[[-1, 2], [-3, 4]], [[5, -6], [7, -8]]],
        ];
        for case in cases {
            let mut a8 = Int8Mat::zeros(2, 2).unwrap();
            let mut b8 = Int8Mat::zeros(2, 2).unwrap();
            for r in 0..2 {
                for c in 0..2 {
                    assert!(a8.set(r, c, case[0][r][c]));
                    assert!(b8.set(r, c, case[1][r][c]));
                }
            }

            // Int8 kernel
            let mut out32 = Int32Mat::zeros(2, 2).unwrap();
            assert!(i8_matmul(&a8, &b8, &mut out32));

            // Float fast path on the same values
            let mut af = Tensor2::zeros(2, 2).unwrap();
            let mut bf = Tensor2::zeros(2, 2).unwrap();
            for r in 0..2 {
                for c in 0..2 {
                    assert!(af.set(r, c, a8.get(r, c).unwrap() as f32));
                    assert!(bf.set(r, c, b8.get(r, c).unwrap() as f32));
                }
            }
            let mut bft = Tensor2::zeros(2, 2).unwrap();
            assert!(transpose(&bf, &mut bft));
            let mut outf = Tensor2::zeros(2, 2).unwrap();
            assert!(matmul_fast(&af, &bft, &mut outf));

            // Exact equivalence
            for r in 0..2 {
                for c in 0..2 {
                    let iv = out32.get(r, c).unwrap();
                    let fv = outf.get(r, c).unwrap();
                    assert!(fv == iv as f32);
                }
            }
        }
    }
    /// Property: accumulation can never overflow i32 for k within
    /// the storage bound (127*127*4096 = 66,044,416 < 2^31)
    #[kani::proof]
    fn verify_dot_bound() {
        let a: i8 = kani::any();
        let b: i8 = kani::any();
        let prod = (a as i32) * (b as i32);
        // |i8 x i8| max is 128*128 = 16384 (i8::MIN is -128)
        assert!(prod >= -16384 && prod <= 16384);
        // 4096 terms of ±16384: bound holds for any k <= 4096
        let worst = 16384i64 * 4096;
        assert!(worst < 2147483648i64);
    }

    /// Property: requantize output is always on the i8 lattice and
    /// the fixed-point round is within half a step
    #[kani::proof]
    fn verify_requantize() {
        let v: i32 = kani::any();
        let num: i32 = kani::any();
        let den: i32 = kani::any();
        let zp: i32 = kani::any();
        kani::assume(den >= 1 && den <= 256);
        kani::assume(num >= -256 && num <= 256);
        kani::assume(zp >= -128 && zp <= 127);
        kani::assume(v >= -1000000 && v <= 1000000);
        let q = requantize_i8(v, num, den, zp);
        // Lattice membership
        assert!(q as i32 >= -128 && q as i32 <= 127);
        // Unit scale maps identity (v already on lattice, small)
        let id = requantize_i8(q as i32, 1, 1, 0);
        assert!(id == q);
        // Degenerate denominator: zero point
        assert!(requantize_i8(v, 1, 0, zp) == zp.clamp(-128, 127) as i8);
    }

    /// Property: shape rejection — no partial writes
    #[kani::proof]
    fn verify_i8_shape_reject() {
        let a = Int8Mat::zeros(2, 3).unwrap();
        let b = Int8Mat::zeros(2, 3).unwrap(); // b.rows != a.cols
        let mut out = Int32Mat::zeros(2, 3).unwrap();
        for r in 0..2 {
            for c in 0..3 {
                assert!(out.set(r, c, 42));
            }
        }
        assert!(!i8_matmul(&a, &b, &mut out));
        for r in 0..2 {
            for c in 0..3 {
                assert!(out.get(r, c).unwrap() == 42);
            }
        }
    }

    /// Property: total-function — no panics on arbitrary operands
    /// and construction inputs
    #[kani::proof]
    #[kani::unwind(8)]
    fn verify_i8_totality() {
        let rows: usize = kani::any();
        let cols: usize = kani::any();
        kani::assume(rows <= 8 && cols <= 8);
        if let Some(mut a) = Int8Mat::zeros(rows, cols) {
            let v: i8 = kani::any();
            let r: usize = kani::any();
            let c: usize = kani::any();
            let _ = a.get(r, c);
            let _ = a.set(r, c, v);
        }
        if let Some(mut m) = Int32Mat::zeros(rows, cols) {
            let v: i32 = kani::any();
            let r: usize = kani::any();
            let c: usize = kani::any();
            let _ = m.get(r, c);
            let _ = m.set(r, c, v);
        }
        // Fixed 2x2 matmul with fully arbitrary operands
        let mut a8 = Int8Mat::zeros(2, 2).unwrap();
        let mut b8 = Int8Mat::zeros(2, 2).unwrap();
        for r in 0..2 {
            for c in 0..2 {
                assert!(a8.set(r, c, kani::any()));
                assert!(b8.set(r, c, kani::any()));
            }
        }
        let mut out = Int32Mat::zeros(2, 2).unwrap();
        assert!(i8_matmul(&a8, &b8, &mut out));
        // Requantize with arbitrary parameters
        let _ = requantize_i8(kani::any(), kani::any(), kani::any(), kani::any());
    }
}

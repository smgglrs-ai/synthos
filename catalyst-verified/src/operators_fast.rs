//! Fast-path operators — SYNTHOS-073 (Silicon) slice 3
//!
//! The fast half of the Silicon dual pipeline. Every optimization
//! here is ORDER-PRESERVING: it changes memory access patterns and
//! fusion structure, but never the floating-point accumulation
//! order of the reference operators (ascending k, fixed epilogue
//! sequence). Order preservation makes the fast path BIT-EXACT to
//! the reference — a strictly stronger guarantee than the
//! within-epsilon equivalence the compositor pipeline uses
//! (SYNTHOS-061), and the proof obligation the silicon monomer's
//! accelerated paths (int8, GPU) will be reduced to.
//!
//! Fast paths provided:
//!   - transpose:            B^T for cache-friendly dot products
//!   - matmul_fast:          out = A × B^T via contiguous row dots
//!   - matmul_blocked:       2x2 tiled accumulation (partial tiles
//!                           handled on non-multiple dimensions)
//!   - matmul_add_relu:      fused epilogue out = relu(prev + A×B)
//!
//! Same safety contract as the reference operators: total
//! functions, shape mismatches rejected wholesale, all accesses
//! bounds-checked, nothing panics.

#[allow(unused_imports)]
use builtin::*;
#[allow(unused_imports)]
use builtin_macros::*;

use crate::tensor::Tensor2;
use crate::operators;

verus! {

/// out = a^T. Shapes: a is m×k, out is k×m.
pub fn transpose(a: &Tensor2, out: &mut Tensor2) -> (res: bool)
{
    if out.rows() != a.cols() || out.cols() != a.rows() {
        return false;
    }
    let mut i = 0usize;
    while i < a.rows()
        invariant i <= a.rows(),
    {
        let mut j = 0usize;
        while j < a.cols()
            invariant j <= a.cols(),
        {
            let av = a.get(i, j).unwrap_or(0.0);
            let _ = out.set(j, i, av);
            j += 1;
        }
        i += 1;
    }
    true
}

/// out = a × bᵗ where bᵗ is the TRANSPOSE of B (n×k).
/// Shapes: a is m×k, bᵗ is n×k, out is m×n.
///
/// Accumulation order over k is ascending — identical to the
/// reference matmul — so results are bit-exact.
pub fn matmul_fast(a: &Tensor2, b_t: &Tensor2, out: &mut Tensor2) -> (res: bool)
{
    if a.cols() != b_t.cols() || out.rows() != a.rows() || out.cols() != b_t.rows() {
        return false;
    }
    let mut i = 0usize;
    while i < a.rows()
        invariant i <= a.rows(),
    {
        let mut j = 0usize;
        while j < b_t.rows()
            invariant j <= b_t.rows(),
        {
            // Contiguous dot product: row i of a · row j of bᵗ
            let mut acc = 0.0f32;
            let mut k = 0usize;
            while k < a.cols()
                invariant k <= a.cols(),
            {
                let av = a.get(i, k).unwrap_or(0.0);
                let bv = b_t.get(j, k).unwrap_or(0.0);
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

/// Block size for matmul_blocked.
pub const BLOCK: usize = 2;

/// out = a × b, computed over 2x2 tiles. Dimensions that are not
/// multiples of the block size produce partial tiles (handled by
/// per-tile min bounds).
///
/// Each output element accumulates its k-products in ascending k
/// order (tile-by-tile, ascending within tiles) starting from an
/// explicit zero — the same order as the reference matmul — so
/// results are bit-exact.
pub fn matmul_blocked(a: &Tensor2, b: &Tensor2, out: &mut Tensor2) -> (res: bool)
{
    if a.cols() != b.rows() || out.rows() != a.rows() || out.cols() != b.cols() {
        return false;
    }
    // Explicit zero start (matches the reference's acc = 0.0)
    out.fill(0.0);

    let m = a.rows();
    let n = b.cols();
    let k_dim = a.cols();

    let mut ii = 0usize;
    while ii < m
        invariant ii <= m,
    {
        let i_hi = core::cmp::min(ii + BLOCK, m);
        let mut jj = 0usize;
        while jj < n
            invariant jj <= n,
        {
            let j_hi = core::cmp::min(jj + BLOCK, n);
            let mut kk = 0usize;
            while kk < k_dim
                invariant kk <= k_dim,
            {
                let k_hi = core::cmp::min(kk + BLOCK, k_dim);
                let mut i = ii;
                while i < i_hi
                    invariant i <= i_hi,
                {
                    let mut j = jj;
                    while j < j_hi
                        invariant j <= j_hi,
                    {
                        let mut k = kk;
                        while k < k_hi
                            invariant k <= k_hi,
                        {
                            let av = a.get(i, k).unwrap_or(0.0);
                            let bv = b.get(k, j).unwrap_or(0.0);
                            let cur = out.get(i, j).unwrap_or(0.0);
                            let _ = out.set(i, j, cur + av * bv);
                            k += 1;
                        }
                        j += 1;
                    }
                    i += 1;
                }
                kk += BLOCK;
            }
            jj += BLOCK;
        }
        ii += BLOCK;
    }
    true
}

/// Fused epilogue: out = relu(prev + a × b).
///
/// The reference computes this as three passes (matmul → add →
/// relu); the fused kernel keeps the identical value sequence per
/// element (acc from 0.0 ascending k, then prev + acc, then max
/// with 0.0), so it is bit-exact to the composition of the
/// reference operators.
pub fn matmul_add_relu(prev: &Tensor2, a: &Tensor2, b: &Tensor2, out: &mut Tensor2) -> (res: bool)
{
    if a.cols() != b.rows()
        || out.rows() != a.rows() || out.cols() != b.cols()
        || prev.rows() != a.rows() || prev.cols() != b.cols()
    {
        return false;
    }
    let mut i = 0usize;
    while i < a.rows()
        invariant i <= a.rows(),
    {
        let mut j = 0usize;
        while j < b.cols()
            invariant j <= b.cols(),
        {
            let mut acc = 0.0f32;
            let mut k = 0usize;
            while k < a.cols()
                invariant k <= a.cols(),
            {
                let av = a.get(i, k).unwrap_or(0.0);
                let bv = b.get(k, j).unwrap_or(0.0);
                acc += av * bv;
                k += 1;
            }
            let pv = prev.get(i, j).unwrap_or(0.0);
            // Same op sequence as reference add-then-relu
            let _ = out.set(i, j, (pv + acc).max(0.0));
            j += 1;
        }
        i += 1;
    }
    true
}

} // verus!

// ============================================================================
// Kani Verification Harnesses — dual-pipeline equivalence proofs
// ============================================================================

#[cfg(kani)]
mod verification {
    use super::*;
    use operators::matmul;

    fn any_small_int() -> f32 {
        let v: f32 = kani::any();
        kani::assume(v == v && v.abs() <= 64.0 && v.fract() == 0.0);
        v
    }

    fn set2(t: &mut Tensor2, r: usize, c: usize, v: f32) {
        assert!(t.set(r, c, v));
    }

    /// Dual-pipeline equivalence: matmul_fast(A, B^T) is bit-exact
    /// to the reference matmul(A, B)
    #[kani::proof]
    #[kani::unwind(10)]
    fn verify_fast_matmul_bit_exact() {
        let mut a = Tensor2::zeros(2, 3).unwrap();
        let mut b = Tensor2::zeros(3, 2).unwrap();
        for r in 0..2 {
            for c in 0..3 {
                set2(&mut a, r, c, any_small_int());
            }
        }
        for r in 0..3 {
            for c in 0..2 {
                set2(&mut b, r, c, any_small_int());
            }
        }
        // Reference: matmul(A, B)
        let mut ref_out = Tensor2::zeros(2, 2).unwrap();
        assert!(matmul(&a, &b, &mut ref_out));
        // Fast: transpose B, then row-dot products
        let mut b_t = Tensor2::zeros(2, 3).unwrap();
        assert!(transpose(&b, &mut b_t));
        let mut fast_out = Tensor2::zeros(2, 2).unwrap();
        assert!(matmul_fast(&a, &b_t, &mut fast_out));
        // Bit-exact equivalence
        for r in 0..2 {
            for c in 0..2 {
                assert_eq!(
                    fast_out.get(r, c).map(|x| x.to_bits()),
                    ref_out.get(r, c).map(|x| x.to_bits())
                );
            }
        }
    }

    /// Dual-pipeline equivalence: blocked matmul is bit-exact to the
    /// reference — on an ODD dimension (3), exercising partial tiles
    #[kani::proof]
    #[kani::unwind(6)]
    fn verify_blocked_matmul_bit_exact_odd_dims() {
        let mut a = Tensor2::zeros(3, 3).unwrap();
        let mut b = Tensor2::zeros(3, 3).unwrap();
        // Sparse symbolic values: enough to perturb every accumulation
        // path, small enough for the solver
        set2(&mut a, 0, 0, any_small_int());
        set2(&mut a, 0, 2, any_small_int());
        set2(&mut a, 1, 1, any_small_int());
        set2(&mut a, 2, 0, any_small_int());
        set2(&mut a, 2, 2, any_small_int());
        set2(&mut b, 0, 1, any_small_int());
        set2(&mut b, 1, 0, any_small_int());
        set2(&mut b, 1, 2, any_small_int());
        set2(&mut b, 2, 1, any_small_int());

        let mut ref_out = Tensor2::zeros(3, 3).unwrap();
        assert!(matmul(&a, &b, &mut ref_out));
        let mut blk_out = Tensor2::zeros(3, 3).unwrap();
        assert!(matmul_blocked(&a, &b, &mut blk_out));
        for r in 0..3 {
            for c in 0..3 {
                assert_eq!(
                    blk_out.get(r, c).map(|x| x.to_bits()),
                    ref_out.get(r, c).map(|x| x.to_bits())
                );
            }
        }
    }

    /// Dual-pipeline equivalence: fused epilogue (matmul + add +
    /// relu in one pass) is bit-exact to the three reference passes
    #[kani::proof]
    #[kani::unwind(10)]
    fn verify_fused_epilogue_bit_exact() {
        let mut prev = Tensor2::zeros(2, 2).unwrap();
        let mut a = Tensor2::zeros(2, 2).unwrap();
        let mut b = Tensor2::zeros(2, 2).unwrap();
        set2(&mut prev, 0, 0, any_small_int());
        set2(&mut prev, 1, 1, any_small_int());
        set2(&mut a, 0, 1, any_small_int());
        set2(&mut a, 1, 0, any_small_int());
        set2(&mut b, 0, 0, any_small_int());
        set2(&mut b, 1, 1, any_small_int());

        // Reference composition: matmul → add → relu
        let mut t = Tensor2::zeros(2, 2).unwrap();
        assert!(matmul(&a, &b, &mut t));
        let mut t2 = Tensor2::zeros(2, 2).unwrap();
        assert!(operators::add(&prev, &t, &mut t2));
        let mut ref_out = Tensor2::zeros(2, 2).unwrap();
        assert!(operators::relu(&t2, &mut ref_out));

        // Fused kernel
        let mut fused = Tensor2::zeros(2, 2).unwrap();
        assert!(matmul_add_relu(&prev, &a, &b, &mut fused));
        for r in 0..2 {
            for c in 0..2 {
                assert_eq!(
                    fused.get(r, c).map(|x| x.to_bits()),
                    ref_out.get(r, c).map(|x| x.to_bits())
                );
            }
        }
    }

    /// Property: transpose is an involution (bit-exact) and
    /// shape-checked
    #[kani::proof]
    #[kani::unwind(8)]
    fn verify_transpose_involution() {
        let mut a = Tensor2::zeros(2, 3).unwrap();
        set2(&mut a, 0, 0, any_small_int());
        set2(&mut a, 0, 2, any_small_int());
        set2(&mut a, 1, 1, any_small_int());
        let mut at = Tensor2::zeros(3, 2).unwrap();
        assert!(transpose(&a, &mut at));
        let mut att = Tensor2::zeros(2, 3).unwrap();
        assert!(transpose(&at, &mut att));
        for r in 0..2 {
            for c in 0..3 {
                assert_eq!(
                    att.get(r, c).map(|x| x.to_bits()),
                    a.get(r, c).map(|x| x.to_bits())
                );
            }
        }
        // Shape mismatch rejected
        let mut bad = Tensor2::zeros(2, 3).unwrap();
        assert!(!transpose(&a, &mut bad));
    }

    /// Property: fast paths are total functions (no panics) and
    /// reject mismatched shapes
    #[kani::proof]
    #[kani::unwind(8)]
    fn verify_fast_totality() {
        let mut a = Tensor2::zeros(2, 2).unwrap();
        let b = Tensor2::zeros(2, 2).unwrap();
        set2(&mut a, 0, 0, any_small_int());
        set2(&mut a, 1, 1, any_small_int());

        let mut out = Tensor2::zeros(2, 2).unwrap();

        // matmul_fast: valid invocation (b_t 2x2, k matches a.cols)
        assert!(matmul_fast(&a, &b, &mut out));
        // Shape mismatch: b_t 3x2 with out 2x2 (out.cols != b_t.rows)
        let b3 = Tensor2::zeros(3, 2).unwrap();
        assert!(!matmul_fast(&a, &b3, &mut out));
        // blocked: a.cols(2) != b3.rows(3)
        assert!(!matmul_blocked(&a, &b3, &mut out));
        // blocked: valid
        assert!(matmul_blocked(&a, &b, &mut out));
        // fused: prev shape mismatch
        let prev3 = Tensor2::zeros(3, 3).unwrap();
        assert!(!matmul_add_relu(&prev3, &a, &b, &mut out));
        // fused: valid
        assert!(matmul_add_relu(&a, &a, &b, &mut out));
        // transpose: a 2x2 requires out 2x2 — a 3x2 out is rejected
        let mut out32 = Tensor2::zeros(3, 2).unwrap();
        assert!(!transpose(&a, &mut out32));
        // transpose: valid
        let mut out22 = Tensor2::zeros(2, 2).unwrap();
        assert!(transpose(&a, &mut out22));
    }
}

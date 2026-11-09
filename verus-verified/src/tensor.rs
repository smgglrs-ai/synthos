//! Verus-verified tensor core — deductive, unbounded proofs
//! (SYNTHOS-076 slice E)
//!
//! Mirror of catalyst-verified/src/tensor.rs. Where Kani checks the
//! tensor core on bounded instances, Verus proves the core
//! memory-safety theorem for ALL shapes and strides:
//!
//!   THEOREM (access_bounds): for every well-formed tensor and
//!   every (row, col) with row < rows && col < cols, the linear
//!   index row*stride + col is strictly below MAX_TENSOR_ELEMS —
//!   so get always returns Some and set always writes.
//!
//! The spec is FIT-STRENGTHENED relative to the original
//! catalyst-verified draft: well_formed additionally requires the
//! last row's storage to fit:
//!     (rows - 1) * stride + cols <= MAX
//! Without it the theorem is FALSE for large strides (the exec
//! bounds checks in catalyst-verified are and remain the hard
//! barrier; the strengthened spec documents the real invariant
//! and makes it deductively provable).
//!
//! Float VALUES are opaque to Verus (no SMT float theory) — value
//! properties are Kani's job (bit-exactness harnesses). Verus
//! owns shape/bounds/totality, unbounded.
//!
//! Proof-engineering note: this Verus build's nonlinear_arith
//! proves polynomial identities but NOT order facts (x,y >= 0 ==>
//! x*y >= 0 fails), so monotone multiplication is proven by
//! induction with identity steps (lemma_mul_nonneg/_mono below).

use vstd::prelude::*;

verus! {

/// Maximum element capacity (16 KiB of f32 — one frame).
pub const MAX_TENSOR_ELEMS: usize = 4096;

// ============================================================================
// Types
// ============================================================================

/// Row-major rank-2 tensor with explicit stride.
#[derive(Clone, Copy)]
pub struct Tensor2 {
    pub rows: usize,
    pub cols: usize,
    pub stride: usize,
    pub data: [f32; MAX_TENSOR_ELEMS],
}

// ============================================================================
// Specifications
// ============================================================================

/// Linear storage offset of element (row, col).
pub open spec fn index_of(rows: usize, stride: usize, row: int, col: int) -> int
{
    row * stride + col
}

/// Shape/storage invariants — FIT-STRENGTHENED (see module doc).
pub open spec fn well_formed(t: &Tensor2) -> bool {
    &&& t.rows * t.cols <= MAX_TENSOR_ELEMS
    &&& t.stride >= t.cols
    &&& (t.rows == 0 <==> t.cols == 0)
    // The fit condition: the last row's tail must be in storage
    &&& (t.rows <= 1
        || (t.rows as int - 1) * t.stride as int + t.cols as int
            <= MAX_TENSOR_ELEMS as int)
}

// ============================================================================
// Arithmetic helper lemmas (see proof-engineering note)
// ============================================================================

/// Nonnegative multiplication, by induction on y.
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

/// Monotone multiplication: a <= c && 0 <= b ==> a*b <= c*b.
proof fn lemma_mul_mono(a: int, b: int, c: int)
    requires a <= c && 0 <= b
    ensures a * b <= c * b
{
    lemma_mul_nonneg(c - a, b);
    assert(c * b - a * b == (c - a) * b) by (nonlinear_arith);
}

// ============================================================================
// The core bounds theorem
// ============================================================================

/// For well-formed tensors, every in-shape access lands in storage.
proof fn lemma_access_bounds(t: &Tensor2, row: usize, col: usize)
    requires
        well_formed(t),
        row < t.rows,
        col < t.cols,
    ensures
        index_of(t.rows, t.stride, row as int, col as int) < MAX_TENSOR_ELEMS as int,
        0 <= index_of(t.rows, t.stride, row as int, col as int),
{
    // col < cols implies both dimensions positive (biconditional)
    assert(t.cols >= 1);
    assert(t.rows != 0);
    assert(t.rows >= 1);
    if t.rows <= 1 {
        // rows == 1, row == 0: index = col < cols <= rows*cols <= MAX
        assert(row == 0);
        assert(t.rows == 1);
        // cols <= 1*cols <= rows*cols (monotone mul)
        lemma_mul_mono(1, t.cols as int, t.rows as int);
        assert(1 * (t.cols as int) == t.cols as int) by (nonlinear_arith);
    } else {
        // rows >= 2: row <= rows - 1, monotone multiplication gives
        // row*stride <= (rows-1)*stride, and col < cols finishes;
        // the fit condition is the rows >= 2 disjunct of well_formed
        assert(row as int <= (t.rows as int - 1));
        lemma_mul_mono(row as int, t.stride as int, t.rows as int - 1);
        assert(0 <= col as int);
    }
}

// ============================================================================
// Construction
// ============================================================================

impl Tensor2 {
    /// Zeroed rows x cols tensor. None if the shape exceeds storage
    /// or is degenerate (exactly one of rows/cols zero).
    pub fn zeros(rows: usize, cols: usize) -> (res: Option<Tensor2>)
        ensures
            res.is_some() ==> ({
                let t = res.unwrap();
                well_formed(&t) && t.rows == rows && t.cols == cols && t.stride == cols
            }),
    {
        // checked_mul is opaque to Verus; explicit guards make the
        // product's magnitude (and thus non-overflow) provable:
        // rows, cols <= MAX implies rows*cols <= MAX*MAX < 2^64
        if rows > MAX_TENSOR_ELEMS || cols > MAX_TENSOR_ELEMS {
            return None;
        }
        proof {
            // rows*cols <= MAX*cols (mono in first arg)
            lemma_mul_mono(rows as int, cols as int, MAX_TENSOR_ELEMS as int);
            // cols*MAX <= MAX*MAX (mono in first arg, second = MAX)
            lemma_mul_mono(cols as int, MAX_TENSOR_ELEMS as int, MAX_TENSOR_ELEMS as int);
            // commutativity identity
            assert((MAX_TENSOR_ELEMS as int) * cols as int == cols as int * (MAX_TENSOR_ELEMS as int)) by (nonlinear_arith);
        }
        let elems = rows * cols;
        if elems <= MAX_TENSOR_ELEMS && (rows == 0) == (cols == 0) {
            proof {
                // stride == cols: fit == rows*cols (or rows <= 1)
                if rows >= 2 {
                    assert((rows as int - 1) * cols as int + cols as int
                        == rows as int * cols as int) by (nonlinear_arith);
                }
            }
            Some(Tensor2 {
                rows,
                cols,
                stride: cols,
                data: [0.0; MAX_TENSOR_ELEMS],
            })
        } else {
            None
        }
    }

    /// Zeroed with an explicit row stride (>= cols); the strided
    /// storage must fit: (rows-1)*stride + cols <= MAX.
    pub fn zeros_strided(rows: usize, cols: usize, stride: usize) -> (res: Option<Tensor2>)
        ensures
            res.is_some() ==> ({
                let t = res.unwrap();
                well_formed(&t) && t.rows == rows && t.cols == cols && t.stride == stride
            }),
    {
        if rows == 0 && cols == 0 {
            // Any stride is well-formed for 0x0 (stride >= 0); the
            // postcondition promises the caller's stride back.
            return Some(Tensor2 {
                rows: 0, cols: 0, stride,
                data: [0.0; MAX_TENSOR_ELEMS],
            });
        }
        if cols == 0 || rows == 0 || stride < cols {
            return None;
        }
        assert(rows >= 1);
        if rows == 1 {
            // Fit is the rows <= 1 disjunct of well_formed (trivial),
            // but rows*cols <= MAX still bounds cols. Verus caught
            // this hole in an earlier draft of this branch.
            if cols > MAX_TENSOR_ELEMS {
                return None;
            }
            return Some(Tensor2 {
                rows, cols, stride,
                data: [0.0; MAX_TENSOR_ELEMS],
            });
        }
        // rows >= 2: fit requires rows, cols, stride <= MAX (else
        // the last row alone overflows storage); the bounds make
        // every exec product overflow-free
        if rows > MAX_TENSOR_ELEMS || cols > MAX_TENSOR_ELEMS || stride > MAX_TENSOR_ELEMS {
            return None;
        }
        proof {
            lemma_mul_mono((rows - 1) as int, stride as int, MAX_TENSOR_ELEMS as int);
            lemma_mul_mono(stride as int, MAX_TENSOR_ELEMS as int, MAX_TENSOR_ELEMS as int);
            assert((MAX_TENSOR_ELEMS as int) * stride as int == stride as int * (MAX_TENSOR_ELEMS as int)) by (nonlinear_arith);
            // connect the exec product to the spec expression
            assert(((rows - 1) * stride) as int == (rows as int - 1) * stride as int) by (nonlinear_arith);
            assert((((rows - 1) * stride) + cols) as int == (rows as int - 1) * stride as int + cols as int);
        }
        proof {
            // fit implies rows*cols <= MAX (stride >= cols):
            // rows*cols == (rows-1)*cols + cols <= (rows-1)*stride + cols
            lemma_mul_mono(cols as int, (rows - 1) as int, stride as int);
            assert(cols as int * ((rows - 1) as int) == ((rows - 1) as int) * cols as int) by (nonlinear_arith);
            assert(stride as int * ((rows - 1) as int) == ((rows - 1) as int) * stride as int) by (nonlinear_arith);
            assert(rows as int * cols as int == ((rows - 1) as int) * cols as int + cols as int) by (nonlinear_arith);
        }
        let end = (rows - 1) * stride + cols;
        if end <= MAX_TENSOR_ELEMS {
            Some(Tensor2 {
                rows,
                cols,
                stride,
                data: [0.0; MAX_TENSOR_ELEMS],
            })
        } else {
            None
        }
    }

    pub fn rows(&self) -> (res: usize)
        ensures res == self.rows,
    {
        self.rows
    }

    pub fn cols(&self) -> (res: usize)
        ensures res == self.cols,
    {
        self.cols
    }

    pub fn stride(&self) -> (res: usize)
        ensures res == self.stride,
    {
        self.stride
    }

    /// Exec form of the spec (for parity with catalyst-verified).
    pub fn is_well_formed(&self) -> (res: bool)
        ensures res == well_formed(self),
    {
        // Verus-transparent form (no checked_mul). Zero dims make
        // every product 0; otherwise dimensions are positive and a
        // dimension above MAX forces the product above MAX.
        if self.rows == 0 || self.cols == 0 {
            if (self.rows == 0) != (self.cols == 0) {
                return false;
            }
            // 0x0: only the stride >= cols (0) conjunct matters
            return self.stride >= self.cols;
        }
        // both positive: a dimension above MAX forces rows*cols
        // above MAX (mono: rows <= 1*rows <= cols*rows, etc.)
        if self.rows > MAX_TENSOR_ELEMS || self.cols > MAX_TENSOR_ELEMS {
            proof {
                lemma_mul_mono(1, self.rows as int, self.cols as int);
                lemma_mul_mono(1, self.cols as int, self.rows as int);
                assert(1 * (self.rows as int) == self.rows as int) by (nonlinear_arith);
                assert(1 * (self.cols as int) == self.cols as int) by (nonlinear_arith);
                assert((self.cols as int) * (self.rows as int) == (self.rows as int) * (self.cols as int)) by (nonlinear_arith);
            }
            return false;
        }
        proof {
            lemma_mul_mono(self.rows as int, self.cols as int, MAX_TENSOR_ELEMS as int);
        }
        let elems = self.rows * self.cols;
        if elems > MAX_TENSOR_ELEMS {
            return false;
        }
        if self.stride < self.cols {
            return false;
        }
        if self.rows <= 1 {
            return true;
        }
        if self.stride > MAX_TENSOR_ELEMS {
            proof {
                // rows >= 2: (rows-1)*stride >= 1*stride = stride > MAX
                lemma_mul_mono(1, self.stride as int, (self.rows - 1) as int);
                assert(1 * (self.stride as int) == self.stride as int) by (nonlinear_arith);
            }
            return false;
        }
        proof {
            lemma_mul_mono((self.rows - 1) as int, self.stride as int, MAX_TENSOR_ELEMS as int);
        }
        proof {
            lemma_mul_mono(self.cols as int, (self.rows - 1) as int, self.stride as int);
            assert(self.cols as int * ((self.rows - 1) as int) == ((self.rows - 1) as int) * self.cols as int) by (nonlinear_arith);
            assert(self.stride as int * ((self.rows - 1) as int) == ((self.rows - 1) as int) * self.stride as int) by (nonlinear_arith);
            assert(self.rows as int * self.cols as int == ((self.rows - 1) as int) * self.cols as int + self.cols as int) by (nonlinear_arith);
        }
        proof {
            assert(((self.rows - 1) * self.stride) as int == (self.rows as int - 1) * self.stride as int) by (nonlinear_arith);
            assert((((self.rows - 1) * self.stride) + self.cols) as int
                == (self.rows as int - 1) * self.stride as int + self.cols as int);
        }
        let end = (self.rows - 1) * self.stride + self.cols;
        end <= MAX_TENSOR_ELEMS
    }

    /// Same logical shape?
    pub fn same_shape(&self, other: &Tensor2) -> (res: bool)
    {
        self.rows == other.rows && self.cols == other.cols
    }
}

// ============================================================================
// Element access — the verified total-function API
// ============================================================================

impl Tensor2 {
    /// Bounds-checked read. For well-formed tensors: Some exactly
    /// when (row, col) is in shape.
    pub fn get(&self, row: usize, col: usize) -> (res: Option<f32>)
        requires well_formed(self),
        ensures
            res.is_some() <==> (row < self.rows && col < self.cols),
    {
        if row < self.rows && col < self.cols {
            proof {
                lemma_access_bounds(self, row, col);
                assert((row as int) * (self.stride as int) + (col as int)
                    == index_of(self.rows, self.stride, row as int, col as int));
            }
            let idx = row * self.stride + col;
            Some(self.data[idx])
        } else {
            None
        }
    }

    /// Bounds-checked write. For well-formed tensors: true (and
    /// the write happens) exactly when in shape.
    pub fn set(&mut self, row: usize, col: usize, v: f32) -> (res: bool)
        requires well_formed(&*old(self)),
        ensures
            well_formed(&*final(self)),
            res == (row < old(self).rows && col < old(self).cols),
            res ==> final(self).data[index_of(final(self).rows, final(self).stride, row as int, col as int) as int] == v,
    {
        if row < self.rows && col < self.cols {
            proof {
                lemma_access_bounds(self, row, col);
                assert((row as int) * (self.stride as int) + (col as int)
                    == index_of(self.rows, self.stride, row as int, col as int));
            }
            let idx = row * self.stride + col;
            self.data[idx] = v;
            true
        } else {
            false
        }
    }

    /// Fill every element of the logical shape with v.
    ///
    /// Verus proves the SAFETY core here (no out-of-bounds write,
    /// well_formed preserved, termination); the VALUE property
    /// (every element becomes v) is Kani's domain — bit-level
    /// harnesses in catalyst-verified cover it on bounded shapes,
    /// and the value spec would need index-injectivity machinery
    /// that duplicates that work without adding safety.
    pub fn fill(&mut self, v: f32)
        requires well_formed(&*old(self)),
        ensures well_formed(&*final(self)),
    {
        let mut r = 0usize;
        while r < self.rows
            invariant
                r <= self.rows,
                well_formed(self),
                // shape fields are stable (only data is written)
                self.rows == old(self).rows,
                self.cols == old(self).cols,
                self.stride == old(self).stride,
            decreases self.rows - r
        {
            let mut c = 0usize;
            while c < self.cols
                invariant
                    c <= self.cols,
                    r < self.rows,
                    well_formed(self),
                    self.rows == old(self).rows,
                    self.cols == old(self).cols,
                    self.stride == old(self).stride,
                decreases self.cols - c
            {
                proof {
                    lemma_access_bounds(self, r, c);
                    assert((r as int) * (self.stride as int) + (c as int)
                        == index_of(self.rows, self.stride, r as int, c as int));
                }
                let idx = r * self.stride + c;
                self.data[idx] = v;
                c += 1;
            }
            r += 1;
        }
    }

    /// Shape-checked element copy. False (nothing written) on
    /// shape mismatch.
    /// Value semantics (elementwise copy) is Kani's domain; Verus
    /// proves shape rejection, no-OOB, and well_formed preservation.
    pub fn copy_from(&mut self, src: &Tensor2) -> (res: bool)
        requires
            well_formed(&*old(self)),
            well_formed(src),
        ensures
            res == (old(self).rows == src.rows && old(self).cols == src.cols),
            well_formed(&*final(self)),
    {
        assert(old(self).rows == self.rows && old(self).cols == self.cols);
        // Direct comparison (same_shape has no ensures for Verus)
        if self.rows != src.rows || self.cols != src.cols {
            return false;
        }
        let mut r = 0usize;
        while r < self.rows
            invariant
                r <= self.rows,
                well_formed(self),
                well_formed(src),
                self.rows == old(self).rows,
                self.cols == old(self).cols,
                self.stride == old(self).stride,
                src.rows == self.rows,
                src.cols == self.cols,
            decreases self.rows - r
        {
            let mut c = 0usize;
            while c < self.cols
                invariant
                    c <= self.cols,
                    r < self.rows,
                    well_formed(self),
                    well_formed(src),
                    self.rows == old(self).rows,
                    self.cols == old(self).cols,
                    self.stride == old(self).stride,
                    src.rows == self.rows,
                    src.cols == self.cols,
                decreases self.cols - c
            {
                proof {
                    lemma_access_bounds(self, r, c);
                    lemma_access_bounds(src, r, c);
                    assert((r as int) * (self.stride as int) + (c as int)
                        == index_of(self.rows, self.stride, r as int, c as int));
                    assert((r as int) * (src.stride as int) + (c as int)
                        == index_of(src.rows, src.stride, r as int, c as int));
                }
                let sidx = r * src.stride + c;
                let sv = src.data[sidx];
                let idx = r * self.stride + c;
                self.data[idx] = sv;
                c += 1;
            }
            r += 1;
        }
        proof {
            assert(self.rows == old(self).rows && self.cols == old(self).cols);
            assert(self.rows == src.rows && self.cols == src.cols);
        }
        true
    }
}

} // verus!

fn main() {}

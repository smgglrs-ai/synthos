+++
title = "Verus Deductive Verification"
weight = 25
+++

SynthOS uses [Verus](https://github.com/verus-lang/verus) for deductive verification of critical invariants. Where Kani proves properties for bounded instances (e.g., `MAX_SLOTS=8`), Verus proves them for **all possible values** using SMT-based theorem proving.

## Verification Hierarchy

SynthOS employs three complementary verification tools, each operating at a different level of assurance:

| Tool | Method | Scope | Strength |
|---|---|---|---|
| TLA+/TLC | Finite-state model checking | Protocol-level properties | Exhaustive within state space |
| Kani/CBMC | Bounded model checking | Implementation code | Actual Rust, bounded inputs |
| Verus/Z3 | Deductive verification | Implementation code | Actual Rust, **all inputs** |

The three tools form a verification pyramid: TLA+ captures system-level protocol invariants, Kani verifies bounded implementation correctness, and Verus provides unbounded proof of critical properties.

## What Verus Proves

### Layer 0: Frame Allocator Conservation

The page frame allocator's conservation law — `free_count + allocated_count = num_frames` — is proven for **any** number of frames (up to 65536) and **any** sequence of operations:

| Function | Property | Kani Bound | Verus Scope |
|---|---|---|---|
| `new` | Conservation: 0 + 0 = 0 | num_frames=4 | All frame counts |
| `alloc` | Conservation preserved, allocated + 1 | num_frames=4 | All frame counts |
| `free` | Conservation preserved, allocated - 1 | num_frames=4 | All frame counts |
| `mark_used` | Conservation preserved, allocated + 1 | num_frames=4 | All frame counts |
| `is_allocated` | Bitmap bit correspondence | num_frames=4 | All frame counts |

### Layer 1: Typed Pool Conservation (Noether's Theorem)

The typed pool allocator's central invariant — `free_count + allocated_count = capacity` — is proven to hold for **any** capacity, **any** slot size, and **any** sequence of operations:

| Function | Property | Kani Bound | Verus Scope |
|---|---|---|---|
| `new` | Conservation: 0 + 0 = 0 | MAX_SLOTS=8 | All slot sizes |
| `add_page` | Conservation preserved, capacity grows | MAX_SLOTS=8, unwind=10 | All capacities |
| `allocate` | Conservation preserved, allocated + 1 | MAX_SLOTS=8 | All capacities |
| `free` | Conservation preserved, allocated - 1 | MAX_SLOTS=8 | All capacities |
| `is_allocated` | Returns false for out-of-bounds handles | MAX_SLOTS=8 | All capacities |
| `slot_phys_addr` | Returns None for out-of-bounds or zero slot size | MAX_SLOTS=8 | All capacities |
| `claim` | Conservation preserved, allocated + 1 | MAX_SLOTS=8 | All capacities |
| `destroy` | Conservation: 0 + 0 = 0 | MAX_SLOTS=8, unwind=10 | All capacities |

### Layer 2: Page Table Permission Conversion

The `flags_to_permissions` function in `catalyst-verified/src/paging.rs` converts x86-64 page table flags to the kernel's permission model. This is security-critical: an error here could grant unauthorized memory access. Verus proves the following properties for **all possible flag combinations** (all 2^64 values of `u64`):

| Property | What It Proves |
|---|---|
| `lemma_flags_always_readable` | READ permission is always granted (x86-64 hardware constraint) |
| `lemma_writable_implies_write` | WRITABLE flag set implies WRITE permission |
| `lemma_no_writable_implies_no_write` | WRITABLE flag clear implies no WRITE permission |
| `lemma_no_nx_implies_execute` | NO_EXECUTE clear implies EXECUTE permission |
| `lemma_nx_implies_no_execute` | NO_EXECUTE set implies no EXECUTE permission |
| `lemma_minimal_flags_read_only` | No WRITABLE + NO_EXECUTE set yields READ-only |
| `lemma_max_flags_all_permissions` | WRITABLE + no NO_EXECUTE yields all permissions |
| `lemma_result_bounded` | Output is always a valid 3-bit permission value (0-7) |
| `lemma_user_flag_does_not_affect_permissions` | USER_ACCESSIBLE flag does not change permission output |
| `lemma_flags_deterministic` | Same flags always produce the same result |

These proofs use Verus bit-vector reasoning (`by (bit_vector)`) to exhaustively verify bitwise operations across all possible inputs. The Kani harnesses in the same file verify the same properties for bounded instances, providing defense in depth.

### Conservation Chain

Together, Layer 0 (frame allocator) and Layer 1 (typed pool) form a closed conservation chain: frames are the physical substrate; typed pool slots are the logical substrate. Both conserve their respective totals under all operations — the Noether invariant holds at both levels.

This upgrades the Noether analogy from a bounded model (finite phase space checked exhaustively) to a true universal statement (for all N, the symmetry between alloc and free implies conservation).

## Architecture

### Inline Verus (Primary Pattern)

Verus specifications are written inline alongside the implementation code in `catalyst-verified/`. The `verus!{}` macro wraps spec functions, proof functions, and verified exec code. During normal Rust builds, the macro erases all ghost code — zero runtime overhead. During Verus verification, the proofs are checked by Z3.

Modules using inline Verus: `typed_pool.rs`, `compartment.rs`, `paging.rs`.

### Separate Verus Crate (Legacy)

Some specifications live in the `verus-verified/` crate at the repository root. This is a **separate crate** from `catalyst-verified/` because:

1. Verus requires Rust stable 1.96.0; the kernel workspace uses nightly with `build-std`
2. The `verus!{}` macro syntax would break `cargo build` for developers without Verus
3. Following the pattern established by the [Asterinas OS](https://github.com/asterinas/vostd)

The `verus-verified/` crate re-declares types and functions from `catalyst-verified/` inside `verus!{}` blocks with formal specifications (`requires`, `ensures`, `invariant`). Verus erases all specification code before compilation — zero runtime overhead.

### Drift Detection

The `run-verus.sh` script includes structural comparisons that warn when function signatures in `catalyst-verified/src/typed_pool.rs` or `catalyst-verified/src/allocator.rs` differ from their Verus counterparts. The [contract registry](/docs/verification/correspondence/) tracks which properties have Verus proofs alongside their Kani and TLA+ counterparts.

## Running Verus

```bash
# Prerequisites: download Verus release to ~/.local/verus/
# https://github.com/verus-lang/verus/releases

# Run all Verus proofs
./scripts/run-verus.sh
```

## Cross-Disciplinary Framing

The conservation law `free + allocated = capacity` is inspired by Noether's theorem: the symmetry between allocation and deallocation (they are structural inverses) implies a conserved quantity. Kani can verify this for a finite number of instances — analogous to checking conservation in a finite phase space. Verus proves it universally — analogous to proving the symmetry itself implies conservation, for any system size.

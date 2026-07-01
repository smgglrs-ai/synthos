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

### Typed Pool Conservation (Noether's Theorem)

The typed pool allocator's central invariant — `free_count + allocated_count = capacity` — is proven to hold for **any** capacity, **any** slot size, and **any** sequence of operations:

| Function | Property | Kani Bound | Verus Scope |
|---|---|---|---|
| `new` | Conservation: 0 + 0 = 0 | MAX_SLOTS=8 | All slot sizes |
| `add_page` | Conservation preserved, capacity grows | MAX_SLOTS=8, unwind=10 | All capacities |
| `allocate` | Conservation preserved, allocated + 1 | MAX_SLOTS=8 | All capacities |
| `free` | Conservation preserved, allocated - 1 | MAX_SLOTS=8 | All capacities |
| `destroy` | Conservation: 0 + 0 = 0 | MAX_SLOTS=8, unwind=10 | All capacities |

This upgrades the Noether analogy from a bounded model (finite phase space checked exhaustively) to a true universal statement (for all N, the symmetry between alloc and free implies conservation).

### Memory Address Arithmetic

The foundational memory types (`PhysAddr`, `VirtAddr`, `PageFrame`, `Permissions`, `MemoryRegion`) have deductive specifications proving correctness for all possible addresses:

| Type | Function | Property |
|---|---|---|
| `PhysAddr` / `VirtAddr` | `align_down` | Result is page-aligned, result <= original |
| `PhysAddr` / `VirtAddr` | `align_up` | Result is page-aligned, result >= original |
| `PhysAddr` / `VirtAddr` | `is_page_aligned` | Equivalent to `addr % PAGE_SIZE == 0` |
| `PhysAddr` <-> `PageFrame` | Round-trip | `to_page_frame().to_phys_addr() == addr` (when aligned) |
| `Permissions` | `from_bits` | Bounded to 3 bits, round-trip preserves valid values |
| `Permissions` | `is_subset_of` | Reflexive, transitive, zero subset of all |
| `MemoryRegion` | `overlaps` | Symmetric, self-overlapping (non-empty), disjoint detection |
| `MemoryRegion` | `contains` | Equivalent to `base <= addr < base + size` |

Bitwise alignment operations (`& !(PAGE_SIZE - 1)`) are proven equivalent to modular arithmetic (`addr - addr % PAGE_SIZE`) using Verus `by(bit_vector)` assertions, then the modular properties are proven using `by(nonlinear_arith)`.

## Architecture

Verus specifications live in the `verus-verified/` crate at the repository root. This is a **separate crate** from `catalyst-verified/` because:

1. Verus requires Rust stable 1.96.0; the kernel workspace uses nightly with `build-std`
2. The `verus!{}` macro syntax would break `cargo build` for developers without Verus
3. Following the pattern established by the [Asterinas OS](https://github.com/asterinas/vostd)

The `verus-verified/` crate re-declares types and functions from `catalyst-verified/` inside `verus!{}` blocks with formal specifications (`requires`, `ensures`, `invariant`). Verus erases all specification code before compilation — zero runtime overhead.

### Drift Detection

The `run-verus.sh` script includes structural comparisons that warn when function signatures in `catalyst-verified/src/memory.rs` or `catalyst-verified/src/typed_pool.rs` differ from their Verus counterparts. The [contract registry](/docs/verification/correspondence/) tracks which properties have Verus proofs alongside their Kani and TLA+ counterparts.

## Running Verus

```bash
# Prerequisites: download Verus release to ~/.local/verus/
# https://github.com/verus-lang/verus/releases

# Run all Verus proofs
./scripts/run-verus.sh
```

### Bitmap Frame Allocator Conservation

The `PageFrameAllocator` bitmap allocator has Verus-proven conservation (`free_count + allocated_count = num_frames`) on the bounded variant inside `verus!{}`. The `DynamicPageFrameAllocator` uses the identical algorithm on a runtime-sized bitmap — same alloc/free logic, same bitmap encoding, same wrap-around search. Kani harnesses verify the dynamic variant for bounded instances (4-frame allocator with a stack-allocated bitmap), establishing algorithmic equivalence.

The `FrameMetadataTable` (per-frame owner/usage/refcount) is no longer instantiated in the kernel — provenance is tracked by the capability system. The Verus proofs in `frame_metadata.rs` are retained as a reference implementation for conservation-law metadata tracking.

## Cross-Disciplinary Framing

The conservation law `free + allocated = capacity` is inspired by Noether's theorem: the symmetry between allocation and deallocation (they are structural inverses) implies a conserved quantity. Kani can verify this for a finite number of instances — analogous to checking conservation in a finite phase space. Verus proves it universally — analogous to proving the symmetry itself implies conservation, for any system size.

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

### Layer 2: IRQ Forwarding Table

The IRQ forwarding table's well-formedness invariant — inactive entries have zero pending count — and the registration postcondition — successful registration implies the vector+PID pair is findable — are proven for **any** vector, **any** PID, and **any** sequence of operations:

| Function | Property | Kani Bound | Verus Scope |
|---|---|---|---|
| `new` | Well-formedness: all entries inactive | MAX_IRQ_FORWARDS=4 | All table sizes |
| `register` | Well-formedness preserved, entry registered | MAX_IRQ_FORWARDS=4 | All table sizes |
| `ack` | Well-formedness preserved | MAX_IRQ_FORWARDS=4 | All table sizes |
| `notify` | Well-formedness preserved | MAX_IRQ_FORWARDS=4 | All table sizes |
| `has_pending` | Returns registered entry if pending > 0 | MAX_IRQ_FORWARDS=4 | All table sizes |

### Layer 3: PID Allocator

The PID allocator's uniqueness invariant — `allocate` returns a previously-unused index and leaves all other slots unchanged — is proven for **any** allocation state:

| Function | Property | Kani Bound | Verus Scope |
|---|---|---|---|
| `new` | All slots free | MAX_PROCESSES=4 | All capacities |
| `allocate` | Returns fresh index, others unchanged | MAX_PROCESSES=4 | All capacities |
| `mark_used` | Marks exactly one slot, others unchanged | MAX_PROCESSES=4 | All capacities |
| `is_used` | Returns correct state for in-bounds, false for out-of-bounds | MAX_PROCESSES=4 | All capacities |
| `free` | Clears exactly one slot, others unchanged | MAX_PROCESSES=4 | All capacities |

### Layer 4: VMA Tracking

The VMA list's well-formedness invariant — active VMAs satisfy `start < end` — and the containment correctness — `find_index` returns an index whose VMA contains the address — are proven for **any** address range and **any** sequence of operations:

| Function | Property | Kani Bound | Verus Scope |
|---|---|---|---|
| `new` | Well-formedness, all slots inactive | MAX_VMAS=8 | All list sizes |
| `add` | Well-formedness preserved, VMA findable | MAX_VMAS=8 | All list sizes |
| `find_index` | Returns index with correct containment | MAX_VMAS=8 | All list sizes |
| `contains` | Matches spec `vma_contains_addr` | MAX_VMAS=8 | All list sizes |

### Conservation Chain

Together, Layer 0 (frame allocator) and Layer 1 (typed pool) form a closed conservation chain: frames are the physical substrate; typed pool slots are the logical substrate. Both conserve their respective totals under all operations — the Noether invariant holds at both levels.

Layers 2-4 extend the verified surface to interrupt forwarding, process lifecycle, and virtual memory tracking — ensuring that the kernel's core state machines maintain their invariants for all inputs.

This upgrades the Noether analogy from a bounded model (finite phase space checked exhaustively) to a true universal statement (for all N, the symmetry between alloc and free implies conservation).

## Architecture

Verus specifications use two complementary approaches:

**Inline specs** (primary pattern): Structs and `impl` blocks live inside `verus!{}` in `catalyst-verified/src/`. Verus erases all specification code before compilation — zero runtime overhead. Constants inside `verus!{}` shadow `cfg`-gated outer constants so that Verus verifies against production values while Kani uses smaller bounds. This pattern is used by `typed_pool.rs`, `irq_forward.rs`, `spawn.rs`, and `vma.rs`.

**Separate crate** (`verus-verified/`): For types that require Verus-incompatible derives or complex interactions. This crate re-declares types and functions from `catalyst-verified/` inside `verus!{}` blocks. Verus requires Rust stable 1.96.0, while the kernel workspace uses nightly with `build-std`.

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

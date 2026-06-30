+++
title = "Verus Deductive Verification"
weight = 25
+++

SynthOS uses [Verus](https://github.com/verus-lang/verus) for deductive verification of Rust code. Where Kani proves properties for bounded instances (e.g., `MAX_SLOTS=8`), Verus proves them for **all possible values** using SMT-based theorem proving (Z3).

## Verification Hierarchy

SynthOS employs three complementary verification tools on the **same source files**:

| Tool | Method | Scope | Strength |
|---|---|---|---|
| TLA+/TLC | Finite-state model checking | Protocol-level properties | Exhaustive within state space |
| Kani/CBMC | Bounded model checking | Implementation code | Actual Rust, bounded inputs |
| Verus/Z3 | Deductive verification | Implementation code | Actual Rust, **all inputs** |

## Inline Architecture

Verus specs live **directly in the source files** inside `verus!{}` blocks. Ghost code (`spec fn`, `proof fn`, `requires`, `ensures`) is erased at compile time by Verus's `builtin_macros` proc-macro — zero runtime overhead, no separate verification crate.

Three build modes operate on the same source:

```
cargo check          → builtin_macros erases specs → standard Rust compiled
cargo verus verify   → Verus checks specs (Z3)     → verified + compiled
cargo kani           → #[cfg(kani)] harnesses      → bounded model checked
```

### Source File Structure

```rust
use builtin::*;
use builtin_macros::*;

verus! {
    // Spec functions — define invariants (erased during normal build)
    pub open spec fn well_formed(pool: &TypedPool) -> bool { ... }

    // Proof functions — prove theorems (erased during normal build)
    proof fn lemma_conservation(pool: &TypedPool) ensures ... { }

    // Exec functions with contracts — the real implementation
    impl TypedPool {
        pub fn allocate(&mut self) -> (result: Option<SlotHandle>)
            requires well_formed(&*old(self)),
            ensures
                well_formed(&*final(self)),
                result.is_some() ==> final(self).allocated == old(self).allocated + 1,
        {
            // actual implementation code
        }
    }
}

// Functions too complex for Verus stay outside
impl TypedPool {
    pub fn drain(&mut self) -> DrainIterator<'_> { ... }
}

// Kani harnesses — unchanged
#[cfg(kani)]
mod verification { ... }
```

### Key Patterns

- **`&mut self` postconditions** use `old(self).field` (pre-state) and `final(self).field` (post-state)
- **Constants** inside `verus!{}` shadow `#[cfg(kani)]`-gated outer constants — Verus verifies against production values, Kani uses smaller bounds
- **Loops** use `while` with `decreases` clause (Verus doesn't support `for` loops or `+=`)
- **`assume()`** marks known Z3 limitations (e.g., `trailing_zeros < 64`, popcount-counter correspondence) — always documented
- **External types** from other modules use `#[verifier::external_type_specification]` or wrapper functions with `usize` parameters

## Coverage

25 of 26 modules in `catalyst-verified/` have inline Verus specs (96%). The only exception is `lib.rs` (module declarations only).

### Allocator Conservation Chain (Noether's Theorem)

| Layer | Module | Property |
|---|---|---|
| 0 | `allocator.rs` | `free_count + allocated_count = num_frames` |
| 0.5 | `size_class_allocator.rs` | Per-class and cross-class conservation |
| 1 | `typed_pool.rs` | `free_count + allocated_count = capacity` |
| 2 | `compartment.rs` | Cross-pool conservation (apoptotic cleanup) |

The conservation law is inspired by Noether's theorem: the symmetry between allocation and deallocation (they are structural inverses) implies a conserved quantity. Kani verifies this for finite instances; Verus proves it universally.

### Security Properties

| Module | Properties Proven |
|---|---|
| `capabilities.rs` | Permission subsumption, derivation monotonicity, no privilege escalation |
| `paging.rs` | `flags_to_permissions` correctness (bit-vector proofs) |
| `io_capabilities.rs` | Port range validity, ownership, grant failure is no-op |
| `shared_memory.rs` | Refcount conservation, handle uniqueness, no underflow |

### Kernel Infrastructure

| Module | Properties Proven |
|---|---|
| `unsafe_patterns.rs` | memcpy/memset postconditions, page alignment, binary parser bounds |
| `types.rs` | ProcessId round-trip, Message validity, Capability self-send |
| `interrupts.rs` | Vector validity, PIC non-overlap, IRQ mapping correctness |
| `irq_forward.rs` | Table well-formedness, registration postconditions |
| `spawn.rs` | PID freshness, slot isolation |
| `vma.rs` | Well-formedness, containment correctness |
| `ramfs.rs` | FD isolation, capacity bounds |
| `frame_metadata.rs` | Cross-validation conservation |
| `heap_allocator.rs` | Bump allocator bounds |

### Subsystems

| Module | Properties Proven |
|---|---|
| `console.rs` | Cursor bounds, scroll copy invariants, tab alignment |
| `framebuffer.rs` | Pixel offset bounds, clipping correctness |
| `compositor.rs` | Alpha blend bounds, z-order count, damage accumulation |
| `input_routing.rs` | Focus state, event queue well-formedness |
| `ctp_protocol.rs` | Handshake state machine, frame header validity |
| `service_registry.rs` | Registration well-formedness, capacity bound |
| `service_graph.rs` | Tier bounds, node construction |

## Running Verus

```bash
# Run all inline Verus proofs on catalyst-verified
./scripts/run-verus.sh

# Prerequisites:
#   Verus release in ~/.local/verus/
#   Verus source at ~/Code/github.com/verus-lang/verus/ (for builtin_macros)
```

The script temporarily moves the workspace `.cargo/config.toml` aside (same pattern as `run-kani.sh`) because `build-std` conflicts with Verus's stable toolchain.

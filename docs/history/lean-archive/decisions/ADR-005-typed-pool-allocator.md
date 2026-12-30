# ADR-005: Typed Pool Allocator

**Status:** Accepted
**Date:** 2026-06-05
**Items:** SYNTHOS-021 (Phase 21)

---

## Context

SynthOS needed a kernel memory allocator for fixed-size objects
(process table entries, IPC queues, capability tables, VMA entries,
file descriptor tables). The traditional approach is a buddy allocator
(splitting/merging power-of-two blocks) or slab allocator (per-size
caches with free lists).

The project's design principle is cross-disciplinary research first:
look to physics, biology, and mathematics before defaulting to
established CS patterns.

---

## Decisions

### D1: Typed pools, not buddy/slab

**Decision:** Each kernel data structure gets its own TypedPool with
fixed-size slots. No general-purpose allocator, no variable-size
allocation, no free lists.

**Rationale from thermodynamics:** Fragmentation is a form of entropy
increase — disordered free space that cannot be recombined. In a typed
pool, every slot is the same size and every slot is interchangeable.
Fragmentation is structurally impossible (phase-space restriction),
not merely minimized by coalescing heuristics.

**Rationale from biology:** The allocator mirrors cellular
compartmentalization. Each process gets a compartment containing its
pools. When a process exits, the entire compartment is destroyed
atomically — analogous to apoptosis (programmed cell death). No
individual free() calls, no use-after-free, no dangling references.

**Rationale from Noether's theorem:** The conservation law
(free + allocated = capacity) is enforced at the type level, not by
runtime assertions. The TypedPool struct maintains this invariant
structurally — there is no code path that can violate it.

### D2: Per-process compartments

**Decision:** Each process owns a Compartment that groups its pools
(FD table, VMA table, IPC capabilities, memory capabilities). Process
exit destroys the compartment atomically.

**Rationale:** This eliminates an entire class of resource leak bugs.
A process cannot leak kernel memory because all its allocations are
tracked in its compartment. Compartment destruction is O(1) — mark all
slots as free and return the backing pages to the frame allocator.

### D3: Global pools for shared tables

**Decision:** The scheduler process table and IPC system table use
global pools with PID-indexed `claim()`. A slot is claimed by PID,
used for the process's lifetime, and released when the process exits.

**Rationale:** These tables are shared across all processes and cannot
be compartmentalized. PID-indexed claiming provides deterministic slot
assignment (PID N always maps to slot N) and prevents double-allocation.

### D4: Delete buddy allocator

**Decision:** The buddy allocator (initially implemented, tested, and
verified) was deleted from the tree. SynthOS does not need variable-
size page-run allocation.

**Rationale:** The buddy allocator was a speculative implementation
based on Linux kernel patterns. After analysis, no kernel subsystem
needs variable-size contiguous page allocations. Every allocation is
a fixed-size object that fits in a typed pool. Keeping dead code
contradicts the minimalism principle.

---

## Consequences

### Positive

- **Fragmentation impossible by construction.** Not minimized, not
  managed — structurally impossible. Every slot is the same size.
- **Atomic process cleanup.** No resource leaks. Compartment
  destruction frees everything in one operation.
- **Verifiable.** 12 Kani proofs, 12 unit tests, TLA+ spec with
  13,089 states and 8 invariants verified.
- **Simple code.** Each pool is ~200 lines. No coalescing, no
  splitting, no buddy bitmaps, no slab coloring.

### Negative

- **No dynamic sizing.** If a future subsystem needs variable-size
  allocation, a new allocator type must be designed. The typed pool
  cannot be extended to variable sizes without breaking its invariants.
- **Capacity must be sized at compile time.** Each pool has a fixed
  maximum capacity. Over-provisioning wastes memory; under-provisioning
  causes allocation failures.

### Integration

All 6 kernel subsystems wired:
- `ramfs.rs` FdTable — per-process pool
- `vma.rs` VmaTable — per-process pool
- `ipc.rs` IoCapTable — per-process pool
- `ipc.rs` MemCapTable — per-process pool
- `ipc.rs` IpcSystem process table — global pool (PID-indexed)
- `scheduler.rs` Scheduler process table — global pool (PID-indexed)

### Verification

- `catalyst-verified/src/typed_pool.rs` — 12 Kani proofs, 12 unit tests
- `catalyst-verified/src/compartment.rs` — 6 Kani proofs
- `formal/tla/TypedPool.tla` — 8 invariants, 13,089 states
- `formal/refinement/typed-pool-refinement.md` — refinement mapping

### References

- Cross-disciplinary design principle: CLAUDE.md
- ADR-003 D5: Axiom of No Legacy superseded by Minimalism

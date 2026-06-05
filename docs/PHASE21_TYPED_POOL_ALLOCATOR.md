# Phase 21: Typed Pool Allocator — Cross-Disciplinary Kernel Memory Management

**Date:** June 5, 2026
**Status:** ✅ Complete — 6 subsystems converted, boot-tested, formally verified

## Executive Summary

Phase 21 replaces SynthOS's static kernel data structures with dynamically allocated typed pools. Rather than adopting Linux's buddy/slab design, the allocator was derived from cross-disciplinary principles — thermodynamics, biology, and Noether's theorem — yielding a design where fragmentation is structurally impossible, conservation is a type-level theorem, and process cleanup is atomic.

All 6 kernel subsystems that previously used static arrays now allocate through `TypedPool`. The existing `PageFrameAllocator` remains as the page-level allocator. A buddy allocator was designed, implemented, evaluated, and deliberately removed — SynthOS does not need variable-size page-run allocation.

**Key Results:**
- **18 Kani proof harnesses** added (12 for TypedPool, 6 for Compartment)
- **1 TLA+ specification** verified (TypedPool: 13,089 states, 8 invariants, 0 violations)
- **6 subsystems** converted from static arrays to pool-backed allocation
- **Per-process pool lifecycle** with apoptotic cleanup on process exit
- **Contract registry** documenting assume-guarantee chains across 4 layers
- **Boot test** passes with all 13 user programs (POOL_OK, FS_OK, SPAWN_OK)

## Research Methodology

### The Question

SynthOS needed to evolve from static arrays (`[ProcessEntry; 64]`, `[[FdEntry; 16]; 64]`) to dynamic allocation for kernel objects. The standard approach — buddy allocator → slab allocator, as in Linux — was evaluated and rejected as legacy-derived.

### Cross-Disciplinary Exploration

Ten domains outside computer science were investigated for structural principles (not metaphors) applicable to memory allocation:

| Domain | Principle | Verdict |
|--------|-----------|---------|
| Thermodynamics | Phase-space restriction | **Genuine** — design state space so fragmented states are unreachable |
| Biology (cells) | Compartmentalization + apoptosis | **Genuine** — typed organelles with selective membranes, atomic cleanup |
| Physics (Noether) | Symmetry → conservation law | **Genuine** — alloc/free symmetry implies frame conservation |
| Chemistry (stoichiometry) | Balanced reactions | Converges with Noether |
| Category theory | Functors, natural transformations | Converges with Rust generics |
| Biology (morphogenesis) | Self-organization | Metaphor — incompatible with deterministic verification |
| Biology (immune system) | Self/non-self recognition | Metaphor — capabilities already implement this |
| Physics (quantum) | Superposition / lazy observation | Metaphor — demand paging already captures this |
| Ecology | Carrying capacity feedback | Conflicts with formal verification of static bounds |
| Information theory | Entropy-optimal encoding | Irrelevant at SynthOS's scale |

Three principles survived:

1. **Thermodynamics — Phase-space restriction:** Traditional allocators allow exponential state space, then fight to keep the system in "good" states via coalescing or compaction. The thermodynamic alternative: make fragmented states structurally unreachable. Fixed-size slots within typed pools eliminate fragmentation by reducing the system's degrees of freedom — entropy has no room to exist.

2. **Biology — Compartmentalization with apoptosis:** Each process gets typed compartments (organelles) with selective access (membranes). On process exit, the compartment is destroyed atomically (apoptosis) — all backing pages return to the frame allocator in one operation. One proof obligation instead of N per-object cleanup paths.

3. **Noether's theorem — Conservation as structural theorem:** The symmetry of allocate/free being inverses implies conservation of slot count. Instead of writing invariants and proving them inductively, the type structure encodes the symmetry — `SlotHandle` can only be created by `allocate()` and consumed by `free()`, so conservation is a free theorem.

### Why Not a Buddy Allocator

A buddy allocator was fully designed, implemented (bitmap-per-order, O(log n) alloc/free, 8 Kani proof harnesses), and evaluated. It was removed because:

- SynthOS's kernel allocations are either **fixed-size objects** (ProcessEntry, FdEntry, Vma, IoCapability) or **fixed-count page requests** (1 or 4 pages). No allocation requires variable-size power-of-2 page runs.
- The buddy allocator's main proof obligation — coalescing correctness — is the hardest formal verification problem in the design. It vanishes entirely with typed pools.
- Adding a layer between the frame allocator and the slab allocator doubles the verification surface without serving any current need.

## Architecture

### Allocator Layering

```
Layer 0: PageFrameAllocator (bitmap, boot-time)     — 19 Kani proofs
    │
Layer 1: TypedPool (fixed-size slots, per-page)      — 12 Kani proofs, 8 TLA+ invariants
    │
Layer 2: Compartment (per-process pool group)        — 6 Kani proofs
    │
Layer 3: Kernel subsystems (FD, VMA, IPC, scheduler) — boot test regression
```

### Per-Process Pool Layout

Each process, on spawn, receives 4 typed pools (one backing page each):

```
Process [PID N]
  ├── FD pool         (slot_size = sizeof(FdEntry), ~240 slots/page)
  ├── VMA pool        (slot_size = sizeof(Vma), ~195 slots/page)
  ├── Memory cap pool (slot_size = sizeof(Option<MemCap>), varies)
  └── IO cap pool     (slot_size = sizeof(IoCapability), varies)
```

Global kernel pools (initialized at boot, one backing page each):

```
Kernel
  ├── IPC process table  (slot_size = 4096/MAX_PROCESSES, PID-indexed via claim())
  └── Scheduler process table (slot_size = 4096/MAX_PROCESSES, PID-indexed via claim())
```

### Lifecycle

```
Process spawn:
  process_pools::init(pid)
    → allocate_frame() × 4 → add_page() to each pool

Process runs:
  open()   → fd_pool.allocate() → SlotHandle
  close()  → fd_pool.free(handle)
  add_vma  → vma_pool.allocate() → SlotHandle
  ...

Process exit:
  process_pools::cleanup(pid)
    → pool.destroy() × 4 → all backing pages returned to frame allocator
```

## Implementation

### New Files

| File | Purpose | Proofs |
|------|---------|--------|
| `catalyst-verified/src/typed_pool.rs` | TypedPool data structure + algorithms | 12 Kani, 12 unit tests |
| `catalyst-verified/src/compartment.rs` | Per-process pool grouping | 6 Kani, 4 unit tests |
| `catalyst/src/process_pools.rs` | Consolidated init/cleanup entry point | — |
| `formal/tla/TypedPool.tla` | TLA+ specification | 8 invariants |
| `formal/tla/TypedPool.cfg` | TLC config (small model) | 109 states |
| `formal/tla/TypedPool-large.cfg` | TLC config (larger model) | 13,089 states |
| `formal/refinement/typed-pool-refinement.md` | TLA+ ↔ Rust correspondence | — |
| `formal/contracts/registry.yaml` | Assume-guarantee chain registry | 37 properties |

### Modified Files

| File | Change |
|------|--------|
| `catalyst-verified/src/lib.rs` | Added `typed_pool` and `compartment` modules |
| `catalyst/src/ramfs.rs` | FdTable rewritten with per-process TypedPool |
| `catalyst/src/vma.rs` | VmaTableInner rewritten with per-process TypedPool |
| `catalyst/src/ipc.rs` | MemCapTable, IoCapTable, IpcSystem process table — all pool-backed |
| `catalyst/src/scheduler.rs` | Scheduler process table pool-backed with `claim()` |
| `catalyst/src/main.rs` | Pool boot test, `process_pools::init()` in program load |
| `catalyst/src/syscall/handler.rs` | `process_pools::cleanup()` in `cleanup_process` |
| `catalyst/src/syscall/process_syscalls.rs` | `process_pools::init()` in SYS_SPAWN |

### Deleted Files

| File | Reason |
|------|--------|
| `catalyst-verified/src/buddy_allocator.rs` | SynthOS doesn't need variable-size page-run allocation |

## Formal Verification

### Kani Proof Harnesses (18 new)

**TypedPool (12):**
- `verify_conservation_after_alloc` — free + allocated = capacity after alloc
- `verify_conservation_after_free` — free + allocated = capacity after free
- `verify_conservation_after_growth` — conservation holds when pages added
- `verify_no_double_alloc` — two allocations return different slots
- `verify_exhaustion` — returns None when pool full
- `verify_free_enables_realloc` — freed slot becomes available
- `verify_handle_tracks_state` — is_allocated reflects alloc/free state
- `verify_double_free_is_noop` — double free is safe (defensive)
- `verify_slot_address_within_page` — slot address falls within backing page
- `verify_slot_addresses_non_overlapping` — different slots have non-overlapping addresses
- `verify_destroy_returns_all_pages` — destroy returns all backing page addresses
- `verify_drain_visits_all_allocated` — drain iterator visits exactly the live slots

**Compartment (6):**
- `verify_compartment_lifecycle` — activate → use → destroy works
- `verify_destroy_returns_all_pool_pages` — destroy returns pages from ALL pools
- `verify_conservation_across_pools` — conservation holds across multiple pools
- `verify_inactive_compartment_rejects_pools` — inactive rejects pool creation
- `verify_pool_capacity_limit` — pool count bounded by MAX_POOLS
- `verify_destroy_empty_compartment` — destroying empty compartment is safe

### TLA+ Specification

**TypedPool.tla** — 8 invariants verified across 13,089 distinct states:

| Invariant | Property |
|-----------|----------|
| `Conservation` | free_count + allocated_count = capacity |
| `AllocatedBounded` | |allocated| ≤ capacity |
| `PhaseSpace` | All allocated slots within [0, capacity) |
| `HandleValidity` | allocated ⊆ [0, capacity) |
| `CapacityConsistency` | capacity = numPages × SlotsPerPage |
| `PageOwnership` | Pool pages ∉ frame pool (mutual exclusion) |
| `FrameConservation` | |framePool| + numPages = |PageAddr| |
| `TypeOK` | All variables have correct types |

### Contract Registry

`formal/contracts/registry.yaml` documents 37 proven properties across 4 layers with explicit assume-guarantee chains. The composition theorem:

> If each layer satisfies its contract assuming the layer below satisfies its contract, and layer 0 is proven outright, then by induction the full system is correct.

## Verification Results

```
$ cargo build --workspace                          # Zero errors
$ ./scripts/test-catalyst-boot.sh --headless       # Exit code 33
  POOL_OK                                          # Kernel pool lifecycle test
  FS_OK                                            # FD table through TypedPool
  SPAWN_OK                                         # Dynamic process creation
  [ECHO-SRV] Got message, echoing back             # IPC through pool-managed process table
  All processes exited                             # 13/13 programs complete
  ✓ ALL TESTS PASSED

$ tlc TypedPool.tla                                # 109 states, 0 violations
$ tlc TypedPool.tla -config TypedPool-large.cfg    # 13,089 states, 0 violations
```

## Comparison to Existing Approaches

| | Linux (buddy+slab) | seL4 (untyped caps) | SynthOS Phase 21 |
|---|---|---|---|
| Fragmentation | Bounded by coalescing | None within typed objects | Impossible by construction |
| Conservation proof | Runtime assertion | Manual Isabelle/HOL | Type-level free theorem |
| Cleanup granularity | Per-object | Per-capability tree | Per-process atomic (apoptosis) |
| Type safety | Runtime slab cache name | Kernel-enforced type | Compile-time type parameter |
| Verification cost | Coalescing is hard | 10K lines Isabelle | Small Kani proofs per pool |
| Cross-disciplinary | No | No | Thermodynamics + biology + Noether |

## What This Enables

Phase 21 is the foundation for:

- **Dynamic resource limits** — per-process pools can grow by adding pages, removing hard-coded `MAX_FDS_PER_PROCESS` limits
- **`#[global_allocator]`** — a real kernel heap backed by TypedPool for common sizes and the frame allocator for pages
- **Compartment grouping** — the `Compartment` struct (verified, not yet wired) can consolidate per-process pools into a single lifecycle object
- **New kernel object types** — adding a new pooled type requires: define the struct, add a pool to `process_pools::init/cleanup`, done

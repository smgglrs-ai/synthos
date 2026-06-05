# ContiguousAllocator Refinement Mapping

## 1. Executive Summary

**Status: COMPLETE**

Maps `formal/tla/ContiguousAllocator.tla` to `catalyst-verified/src/allocator.rs` and `catalyst/src/memory.rs`. Extends the existing PageFrameAllocator refinement with contiguous allocation support.

## 2. State Correspondence

| TLA+ Variable | Type | Rust Equivalent | Location |
|---|---|---|---|
| `bitmap` | Set of Nat | `bitmap: [u64; MAX_FRAMES/64]` | `allocator.rs:14` |
| `num_frames` | Nat | `num_frames: usize` | `allocator.rs:16` |
| `next_free` | Nat | `next_free: usize` | `allocator.rs:18` |
| `last_contiguous` | Record \| Null | Return value of `alloc_contiguous()` | Transient (not stored) |

**Abstraction function:** TLA+ `bitmap` is a set of natural numbers; Rust `bitmap` is a bitfield array where bit `i` in word `i/64` at position `i%64` corresponds to set membership.

## 3. Action Mapping

| TLA+ Action | Rust Function | Status |
|---|---|---|
| `Alloc` | `alloc(&mut self) -> Option<PageFrame>` | Inherited from PageFrameAllocator |
| `Free` | `free(&mut self, frame: PageFrame)` | Inherited from PageFrameAllocator |
| `AllocContiguous` | `alloc_contiguous(&mut self, count: usize) -> Option<PageFrame>` | NEW - Phase 19A |
| `FreeContiguous` | `free_contiguous(&mut self, frame: PageFrame, count: usize)` | NEW - Phase 19A |
| `IsRangeFree` | `is_range_free(&self, start: usize, count: usize) -> bool` | NEW - Phase 19A |
| `FindContiguousFrom` | `find_contiguous_run(&self, from, limit, count) -> Option<usize>` | NEW - Phase 19A |
| `RangeSet` | Loop marking bits in `mark_range_allocated()` | NEW - Phase 19A |

## 4. Invariant Verification Strategy

| TLA+ Invariant | Property | Kani Harness | Status |
|---|---|---|---|
| `TypeOK` | Variable types correct | (Rust type system) | COMPLETE |
| `NoDuplicateAllocation` | No double allocation | `verify_alloc_contiguous_no_overlap` | COMPLETE |
| `AllocationBounds` | Frames within range | `verify_alloc_contiguous_marks_all_allocated` | COMPLETE |
| `BitmapSubset` | Bitmap valid | (Rust bounds checks) | COMPLETE |
| `NextFreeValid` | Hint in range | `verify_free_contiguous_updates_hint` | COMPLETE |
| `CapacityConstraint` | Count bounded | `verify_mixed_alloc_free_count_invariant` | COMPLETE |
| `FreeFrameAvailability` | Free implies available | `verify_alloc_contiguous_exhaustion` | COMPLETE |
| `ContiguousAllocationContiguous` | Range is consecutive | `verify_alloc_contiguous_returns_contiguous` | COMPLETE |
| `ContiguousBoundsValid` | Range within bounds | `verify_alloc_contiguous_marks_all_allocated` | COMPLETE |
| `MixedAllocationSafety` | All invariants under mixed ops | `verify_mixed_alloc_free_count_invariant` | COMPLETE |

## 5. Gap Analysis

No critical gaps. All safety properties have corresponding Kani harnesses.

**Minor:** Liveness property `ContiguousProgress` is commented out in TLA+ spec due to TLC StateConstraint limitations. This is consistent with the existing PageFrameAllocator spec approach.

## 6. Kernel Integration Layer

The `catalyst/src/memory.rs` wrappers add base address offset arithmetic:

| Wrapper | Underlying | Additional Logic |
|---|---|---|
| `allocate_contiguous_frames(count)` | `alloc_contiguous(count)` | `FRAME_BASE_ADDR + offset` |
| `free_contiguous_frames(addr, count)` | `free_contiguous(frame, count)` | `addr - FRAME_BASE_ADDR` |

Kani harnesses `verify_contiguous_address_calculation` and `verify_contiguous_free_address_recovery` verify the address arithmetic.

## 7. Success Criteria

- [x] All existing PageFrameAllocator invariants preserved
- [x] New contiguous invariants verified by TLC
- [x] 8 Kani harnesses covering all new methods
- [x] 2 Kani harnesses for kernel integration address arithmetic
- [x] All harnesses passing
- [x] Boot test passing with contiguous kernel stacks

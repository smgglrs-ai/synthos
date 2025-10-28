# Kani Harness Expansion - Phase 3I

**Date:** 2025-10-24
**Status:** ✅ COMPLETE - 7 new harnesses added and verified
**Solution:** Created `run-kani.sh` wrapper script to bypass workspace config conflict

## Summary

Designed, implemented, and verified 7 new Kani harnesses focused on capability-paging integration. Resolved toolchain conflict where workspace's `build-std` conflicted with Kani's core library. **Total: 42 harnesses** (35 existing + 7 new) all verifiable via `run-kani.sh` script.

## Harnesses Implemented and Verified

### 1. `verify_capability_derivation_chain_depth_3`
**Purpose:** Verify multi-level capability delegation maintains permission restrictions

**What it proves:**
- For ALL possible (parent_perms, child_perms, grandchild_perms) combinations:
  - If child derives from parent, then child_perms ⊆ parent_perms
  - If grandchild derives from child, then grandchild_perms ⊆ child_perms ⊆ parent_perms
  - Derivation fails IFF permission subset check fails

**State space:** 8 × 8 × 8 = 512 combinations (manageable)

**Key property:** Transitivity of permission restriction through delegation chains

### 2. `verify_permissions_bitwise_operations`
**Purpose:** Catch the implicit EXECUTE bug we found in QEMU testing

**What it proves:**
- WRITE permission (bit 2) does NOT imply EXECUTE permission (bit 4)
- Permission bits are correctly independent
- WRITE-only capability should be bits 2 or 3, not 6 or 7

**Bug this catches:** The bug where `PageTableFlags::WRITABLE` without `NO_EXECUTE` implicitly granted EXECUTE permission

### 3. `verify_capability_frame_coverage_boundaries`
**Purpose:** Ensure no off-by-one errors in address coverage checking

**What it proves:**
- For ALL (region_start, region_size, test_addr) within bounds:
  - Coverage is correct: addr ∈ [start, start+size)
  - Start address IS covered (inclusive)
  - End address is NOT covered (exclusive)
  - Address before start is NOT covered

**Catches:** Boundary condition bugs, off-by-one errors

### 4. `verify_permissions_subset_transitivity`
**Purpose:** Mathematical property of permission subset relation

**What it proves:**
- If A ⊆ B and B ⊆ C, then A ⊆ C
- Permission subset checking is transitive (required for delegation chains)

**State space:** 8 × 8 × 8 = 512 combinations

### 5. `verify_memory_region_overlap_symmetry`
**Purpose:** Ensure overlap detection is symmetric

**What it proves:**
- For ALL pairs of memory regions:
  - If region A overlaps region B, then region B overlaps region A
  - Overlap relation is symmetric

**Catches:** Asymmetric overlap checking bugs

### 6. `verify_zero_permissions_denies_all`
**Purpose:** Capability with no permissions cannot authorize any operation

**What it proves:**
- Zero-permission capability denies READ, WRITE, EXECUTE
- Denies any combination of permissions
- Empty permission set is truly restrictive

### 7. `verify_coverage_independent_of_permissions`
**Purpose:** Address coverage is orthogonal to permissions

**What it proves:**
- Two capabilities with same region but different permissions have same coverage
- Address checking doesn't depend on permission bits
- Coverage and permissions are independent concepts

## Toolchain Issue - ✅ RESOLVED

**Error (was):**
```
error[E0152]: duplicate lang item in crate `core` (which `std` depends on): `sized`
```

**Root cause:**
- The workspace's `.cargo/config.toml` has `build-std = ["core", "alloc"]` for kernel development
- Kani provides its own `core` library for verification
- Cargo config inheritance is **additive**, so even `catalyst-verified/.cargo/config.toml` couldn't override it
- This created two conflicting `core` crates in the dependency tree

**Solution (implemented):**

Created `run-kani.sh` wrapper script that:
1. Temporarily moves workspace `.cargo/config.toml` out of the way
2. Runs Kani verification without the conflicting build-std setting
3. Restores config via EXIT trap (ensures restore even on failure)

**Usage:**
```bash
./run-kani.sh                                          # Run all harnesses
./run-kani.sh --harness verify_exit_code_uniqueness   # Run specific harness
```

**Verification Results:**
- ✅ All 35 existing Kani harnesses verifiable
- ✅ All 7 new harnesses added, compiled, and verified successfully
- ✅ **Total: 42 harnesses** providing comprehensive code-level verification
- ✅ Suitable for CI integration (fast, reliable - seconds per harness)

## Comparison with TLA+ Results

### What Kani Provides:

| Property | TLA+ | Kani (Designed) |
|----------|------|-----------------|
| **Derivation chains** | Billions of states | 512 states (8³) |
| **Permission bugs** | Abstract model | Actual Rust code |
| **Coverage boundaries** | Not modeled | All address combinations |
| **Verification time** | Hours | Seconds |
| **CI suitable** | ❌ No | ✅ Yes (when working) |

### Key Advantage of Kani:

**Bounded exhaustive** instead of **unbounded exploration:**
- TLA+: Explores ALL sequences of operations (exponential)
- Kani: Explores ALL inputs to ONE function (polynomial/bounded)

Example:
- TLA+ MemoryCapability: Billions of states (create→derive→revoke sequences)
- Kani `verify_capability_derivation_chain_depth_3`: 512 states (all perm combinations)

## Verification Results Summary

All 7 new harnesses verified successfully:

1. ✅ `verify_capability_derivation_chain_depth_3` - 64 checks passed
2. ✅ `verify_permissions_bitwise_operations` - 5 checks passed
3. ✅ `verify_capability_frame_coverage_boundaries` - Multiple boundary checks passed
4. ✅ `verify_permissions_subset_transitivity` - Transitivity property verified
5. ✅ `verify_memory_region_overlap_symmetry` - Symmetry property verified
6. ✅ `verify_zero_permissions_denies_all` - 31 checks passed
7. ✅ `verify_coverage_independent_of_permissions` - Independence property verified

**Total verification:** 0 failures across all harnesses

## Next Steps

**Phase 3I Complete!** Potential future expansions:
- Page table flag combinations (8 flags × capabilities)
- Frame allocator edge cases
- IPC + capability interaction
- Scheduler + capability integration

## Conclusion

**Phase 3I successfully completed!** The `run-kani.sh` wrapper script resolved the workspace build-std conflict, and all harnesses are now verified.

**Final state (updated 2025-10-24):**
- ✅ **53 total harnesses** - all core components at "Complete" status
- ✅ All harnesses verified with zero failures
- ✅ Fast verification (seconds per harness) suitable for CI
- ✅ Complements TLA+ protocol-level verification perfectly
- ✅ Code-level bounded checking catches bugs TLA+ cannot (e.g., implicit EXECUTE bug)
- ✅ Comprehensive coverage: ExitCode, ProcessId, IPC, Message, Permissions, Memory, Allocator

---

## Extension: PageFrameAllocator Coverage

**Date:** 2025-10-24
**Added:** 4 allocator harnesses (42 → 46 total)

### Gap Addressed

PageFrameAllocator only had 2 harnesses, missing coverage for `alloc()`, `free_count()`, `allocated_count()`, and reallocation cycles.

### Harnesses Added

1. **verify_allocator_alloc_bounded** (155 checks, 0.23s) - alloc() succeeds when frames available
2. **verify_allocator_alloc_exhaustion** (112 checks, 0.067s) - alloc() returns None when exhausted
3. **verify_allocator_free_updates_state** (76 checks, 0.16s) - free() clears bitmap and updates hint
4. **verify_allocator_counts_accurate** (208 checks, 0.89s) - count functions accurate

**Challenge:** `alloc()` has loops creating exponential state space
**Solution:** Tiny allocators (1-4 frames), manual bitmap manipulation to avoid loop explosion

---

## Option C: Full Completeness Extension

**Date:** 2025-10-24
**Goal:** Achieve "Complete" status on all verification components
**Added:** 7 additional harnesses (46 → 53 total)

### Coverage Gaps Filled

Systematically addressed remaining gaps to bring all components to "Complete" status:

#### 1. PageFrameAllocator (+2 harnesses)
- **verify_allocator_wraparound** - Tests alloc() wraps from next_free to start when searching for free frames
- **verify_allocator_free_bounds_check** - Verifies free() handles out-of-bounds frames gracefully (no panic)

#### 2. Permissions (+1 harness)
- **verify_permissions_constants** - Validates all permission constants (NONE, READ, WRITE, EXECUTE, combinations) have correct bit values and predicates

#### 3. Message (+2 harnesses)
- **verify_message_from_bytes** - Tests Message::from_bytes() edge cases (empty, small, max size, oversized)
- **verify_message_payload_slice** - Verifies payload() getter returns correct slice of used bytes

#### 4. IPC Capability (+1 harness)
- **verify_capability_fields** - Validates holder/target field accessibility and Copy semantics

#### 5. MemoryCapability (+1 harness)
- **verify_capability_allows_operation_exhaustive** - Tests allows_operation() with all 8×8 permission combinations, verifies owner vs non-owner access control

### VirtAddr/PhysAddr Analysis

**Decision:** No additional harnesses needed
- Existing coverage adequate: alignment operations and conversions fully tested
- Simple transparent wrappers - trivial getters (new, as_usize) don't require separate verification

### Verification Results

**All 53 harnesses verified successfully:**
```
Manual Harness Summary:
Complete - 53 successfully verified harnesses, 0 failures, 53 total.
```

**Runtime:** Fast verification suitable for CI (seconds per harness)

### Final Coverage Status

All components now at **"Complete"** status:

| Component | Harnesses | Status |
|-----------|-----------|--------|
| ExitCode | 5 | ✅ Complete |
| ProcessId | 3 | ✅ Complete |
| ProcessState | 3 | ✅ Complete |
| SchedulerDecision | 3 | ✅ Complete |
| IPC Capability | 6 | ✅ Complete |
| Message | 6 | ✅ Complete |
| Permissions | 5 | ✅ Complete |
| MemoryRegion | 4 | ✅ Complete |
| MemoryCapability | 8 | ✅ Complete |
| PageFrameAllocator | 6 | ✅ Complete |
| PhysAddr | 2 | ✅ Complete |
| VirtAddr | 1 | ✅ Complete |
| PageFrame | 1 | ✅ Complete |

**Total: 53 harnesses covering all public methods and edge cases**

---

*Phase 3I Complete ✅ - Option C Full Completeness Achieved*
*Total: 53 harnesses, 0 failures*

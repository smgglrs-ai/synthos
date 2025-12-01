# TLA+ → Kani Naming Convention Guide

**Purpose:** Document how TLA+ property names map to Kani harness names for automated correspondence checking.

**Date:** 2025-11-30
**Status:** Active guideline for all new harnesses

---

## Naming Convention Rules

### Rule 1: Convert PascalCase to snake_case

**TLA+ convention:** `PascalCase` (e.g., `MutualExclusion`, `TypeOK`)
**Kani convention:** `snake_case` with `verify_` prefix

**Transformation:**
1. Add `verify_` prefix
2. Insert underscore before each capital letter (except first)
3. Convert all letters to lowercase

**Examples:**
```
TLA+: TypeOK                    → Kani: verify_type_ok
TLA+: MutualExclusion          → Kani: verify_mutual_exclusion
TLA+: ReadyQueueInvariant      → Kani: verify_ready_queue_invariant
TLA+: NoDuplicatesInQueue      → Kani: verify_no_duplicates_in_queue
TLA+: ProcessLocationInvariant → Kani: verify_process_location_invariant
```

### Rule 2: Abbreviation Handling

When TLA+ uses ALL_CAPS abbreviations (IDT, PIC, TLB, etc.):

**Keep abbreviations together:**
```
TLA+: TypeOK           → Kani: verify_type_ok (not verify_type_o_k)
TLA+: IDTInitialized   → Kani: verify_idt_initialized
TLA+: PICSConfigured   → Kani: verify_pics_configured
TLA+: TLBCoherence     → Kani: verify_tlb_coherence
```

**Note:** The automated checker currently generates `verify_i_d_t_initialized` (incorrect).
We should update the checker to recognize common abbreviations.

### Rule 3: Property Scope Prefixes

Some properties apply to specific subsystems. Use module-specific prefixes:

**Pattern:** `verify_{module}_{property}`

**Examples:**
```
TLA+ spec: Scheduler.tla
  Property: MutualExclusion → verify_scheduler_mutual_exclusion

TLA+ spec: IPCProtocol.tla
  Property: MessageDelivery → verify_ipc_message_delivery

TLA+ spec: PageTable.tla
  Property: MappedFramesAllocated → verify_paging_mapped_frames_allocated
```

**Rationale:** Prevents name collisions when multiple specs have same property name.

### Rule 4: Variant Suffixes

When multiple harnesses test the same property with different approaches:

**Pattern:** `verify_{property}_{variant}`

**Examples:**
```
verify_memset_correctness           # Original (symbolic loop)
verify_memset_size_0                # Split-harness variant (size 0)
verify_memset_size_1                # Split-harness variant (size 1)
verify_memset_size_4                # Split-harness variant (mid-range)
verify_memset_size_8                # Split-harness variant (max)
```

### Rule 5: Integration Test Naming

End-to-end workflows that span multiple properties:

**Pattern:** `verify_{workflow}_integration` or `verify_{feature}_end_to_end`

**Examples:**
```
verify_shared_memory_ipc_integration
verify_capability_derivation_chain_end_to_end
verify_process_lifecycle_integration
```

---

## Common Property Patterns

### Safety Properties (Invariants)

**TLA+ Pattern:** Descriptive noun phrases
**Kani Pattern:** `verify_` + snake_case

| TLA+ Property | Kani Harness | Module |
|--------------|--------------|--------|
| `TypeOK` | `verify_type_ok` | All specs |
| `Safety` | `verify_safety` | Multiple specs |
| `MutualExclusion` | `verify_mutual_exclusion` | Scheduler |
| `NoDuplicateAllocation` | `verify_no_duplicate_allocation` | PageFrameAllocator |
| `DerivationSafety` | `verify_derivation_safety` | MemoryCapability |
| `NoPermissionEscalation` | `verify_no_permission_escalation` | IPC_Memory_Safety |

### Liveness Properties

**TLA+ Pattern:** Often uses "Eventually" or "Always"
**Kani Pattern:** Same transformation, but note liveness is hard to verify with bounded model checking

| TLA+ Property | Kani Approach | Note |
|--------------|---------------|------|
| `StarvationFreedom` | `verify_starvation_freedom` | Bounded simulation |
| `Progress` | `verify_progress` | Show progress within N steps |
| `EventualExecution` | `verify_eventual_execution` | Bounded liveness check |
| `IDTEventuallyLoaded` | `verify_idt_eventually_loaded` | Phase-based verification |

**Important:** Kani cannot verify true liveness (infinite traces), so we verify bounded versions:
- "Eventually P" → "P holds within N steps"
- "Always Eventually P" → "P occurs at least once every N steps"

---

## Mapping Existing Harnesses to TLA+ Properties

### Pattern 1: Direct Correspondence

Many existing harnesses directly implement TLA+ properties:

**Example: Scheduler.tla**
```
TLA+ Invariant: MutualExclusion
Rust Harness:   catalyst/src/scheduler.rs::verify_mutual_exclusion (if exists)
Alternative:    catalyst/src/scheduler.rs::verify_scheduler_mutual_exclusion
```

### Pattern 2: Property Decomposition

One TLA+ property may be verified by multiple Kani harnesses:

**Example: IPC_Memory_Safety.tla → SharedMemoryRequiresCapability**

This property decomposes into:
- `verify_shared_memory_map_requires_capability`
- `verify_shared_memory_unmap_requires_capability`
- `verify_shared_memory_permission_enforcement`

**Mapping file entry:**
```yaml
TLA_Property: IPC_Memory_Safety.SharedMemoryRequiresCapability
Kani_Harnesses:
  - catalyst/src/memory.rs::verify_shared_memory_map_requires_capability
  - catalyst/src/memory.rs::verify_shared_memory_unmap_requires_capability
  - catalyst/src/ipc.rs::verify_shared_memory_permission_enforcement
Coverage: Complete (all aspects verified)
```

### Pattern 3: Property Aggregation

Multiple Kani harnesses may contribute to one high-level TLA+ property:

**Example: Scheduler.tla → ProcessLocationInvariant**

TLA+ says: "Process is either current, in queue, or blocked"

Verified by:
- `verify_running_process_is_current`
- `verify_runnable_process_in_queue`
- `verify_blocked_process_not_in_queue`
- `verify_process_state_consistency`

---

## Automated Checker Integration

### Current Behavior

`scripts/check-refinement-coverage.sh` uses simple pattern matching:
```bash
# Converts: MessageArrivalUnblocksReceiver
# To:       verify_message_arrival_unblocks_receiver
harness_pattern=$(echo "$property_name" | sed 's/\([A-Z]\)/_\L\1/g' | sed 's/^_/verify_/')
```

**Problem:** Doesn't handle abbreviations (IDT → i_d_t instead of idt)

### Recommended Improvements

1. **Add abbreviation dictionary:**
```bash
# Common OS abbreviations that should stay together
ABBREVIATIONS=("IDT" "GDT" "TSS" "PIC" "PICS" "TLB" "CPU" "IPC" "UART")

# Replace abbreviations with lowercase markers before conversion
for abbr in "${ABBREVIATIONS[@]}"; do
    property_name=$(echo "$property_name" | sed "s/$abbr/{$(echo $abbr | tr '[:upper:]' '[:lower:]')}/g")
done

# Then do normal conversion
harness_pattern=$(echo "$property_name" | sed 's/\([A-Z]\)/_\L\1/g' | sed 's/^_/verify_/' | sed 's/[{}]//g')
```

2. **Support mapping file:**
```bash
# Check explicit mapping file first
if [ -f "$PROJECT_ROOT/formal/refinement/harness-mapping.yaml" ]; then
    mapped_harness=$(grep "^$property_name:" formal/refinement/harness-mapping.yaml)
    if [ -n "$mapped_harness" ]; then
        # Use explicit mapping
        return
    fi
fi

# Fall back to naming convention
```

---

## Guidelines for New Harnesses

### When Writing New Kani Harnesses

1. **Check if TLA+ property exists** for this aspect
2. **Use naming convention** to name the harness
3. **Document correspondence** in harness comment:

```rust
/// Property: MutualExclusion (from Scheduler.tla)
///
/// Verifies that at most one process can be in the Running state at any time.
///
/// TLA+ Specification:
/// ```tla
/// MutualExclusion ==
///   \A p1, p2 \in Process :
///     (state[p1] = "running" /\ state[p2] = "running") => p1 = p2
/// ```
///
/// Refinement: This harness directly tests the TLA+ property using
/// symbolic execution over all possible process states.
#[kani::proof]
fn verify_scheduler_mutual_exclusion() {
    let mut scheduler = Scheduler::new();

    // Register two symbolic processes
    let p1 = ProcessId::new(kani::any());
    let p2 = ProcessId::new(kani::any());
    kani::assume(p1.0 > 0 && p1.0 <= MAX_PROCESSES as u64);
    kani::assume(p2.0 > 0 && p2.0 <= MAX_PROCESSES as u64);

    scheduler.register_process(p1);
    scheduler.register_process(p2);

    // Symbolically set states
    scheduler.set_state(p1, kani::any());
    scheduler.set_state(p2, kani::any());

    // Property: If both running, must be same process
    if scheduler.get_state(p1) == ProcessState::Running &&
       scheduler.get_state(p2) == ProcessState::Running {
        assert_eq!(p1, p2);
    }
}
```

### When Writing New TLA+ Properties

1. **Check if Kani harnesses exist** for this aspect
2. **Use naming convention** when choosing property name
3. **Document expected harness name** in .cfg file comment:

```tla
\* TLA+ Configuration for Scheduler.tla

INVARIANTS
    TypeOK                      \* Kani: verify_type_ok
    MutualExclusion             \* Kani: verify_scheduler_mutual_exclusion
    ReadyQueueInvariant         \* Kani: verify_ready_queue_invariant

PROPERTIES
    StarvationFreedom           \* Kani: verify_starvation_freedom (bounded)
```

---

## Special Cases

### TypeOK Properties

Almost every TLA+ spec has a `TypeOK` invariant. These are usually NOT directly verified in Kani because Rust's type system provides these guarantees.

**Instead:** Document type correspondence in refinement mapping:

```markdown
## TypeOK Correspondence

TLA+ TypeOK says:
- state \in [Process -> {"runnable", "running", "blocked"}]
- current \in Process \cup {Null}

Rust equivalent:
- `state: [ProcessState; MAX_PROCESSES]` where `ProcessState` is enum
- `current: Option<ProcessId>` where `Option::None` ≡ Null

**Verification:** Rust type system enforces these constraints statically.
No Kani harness needed (would be tautological).
```

### Safety Meta-Properties

Some specs have high-level `Safety` properties that combine multiple invariants.

**Approach:** Verify individual invariants, document that Safety = conjunction:

```yaml
TLA_Property: PageTable.Safety
Decomposition: |
  Safety == TypeOK /\ MappedFramesAllocated /\ NoInvalidFrames /\ ValidPageFlags
Kani_Harnesses:
  - verify_paging_type_ok (implicit via Rust types)
  - verify_mapped_frames_allocated
  - verify_no_invalid_frames
  - verify_valid_page_flags
Coverage: Complete (all conjuncts verified)
```

---

## Summary

**Core Principle:** TLA+ property names should predictably map to Kani harness names.

**Transformation:**
1. PascalCase → snake_case
2. Add `verify_` prefix
3. Handle abbreviations intelligently (IDT, not I_D_T)
4. Add module prefix for disambiguation
5. Document correspondence in comments

**Validation:**
- `scripts/check-refinement-coverage.sh` automates checking
- Mapping file (`formal/refinement/harness-mapping.yaml`) handles exceptions
- Both approaches ensure no TLA+ property is accidentally missed

---

**Next Steps:**
1. Update `check-refinement-coverage.sh` with abbreviation handling
2. Create `formal/refinement/harness-mapping.yaml` for existing 506 harnesses
3. Generate harness stubs for 112 TLA+ properties not yet explicitly mapped

**Compliance:**
- All new harnesses MUST follow this convention
- Existing harnesses will be gradually updated or mapped explicitly
- Mapping file tracks exceptions and complex correspondences

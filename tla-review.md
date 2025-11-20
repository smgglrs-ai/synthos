# TLA+ Specification Quality Review

**Date:** 2025-11-19
**Scope:** All TLA+ specifications in formal/tla/
**Review Pattern:** Issues identified in InterruptHandling.tla review

## Summary

Found **10 categories of issues** across 6 TLA+ specifications following the same patterns as InterruptHandling.tla:
- Properties defined but not verified (inconsistency between .tla and .cfg)
- Safety invariants misclassified as temporal properties
- Trivial properties with no verification value
- Non-standard use of primed variables in invariants

---

## 1. IPCProtocol.tla

### Issue 1.1: [MEDIUM] EventualDelivery defined but commented out in configuration

**Location:** IPCProtocol.tla:138, IPCProtocol.cfg:21-22

**Description:**
The liveness property `EventualDelivery` is defined in the .tla module but commented out in the .cfg file.

```tla
\* IPCProtocol.tla:138
EventualDelivery ==
    \A p \in Process:
        (Len(messageQueues[p]) > 0) ~> (Len(messageQueues[p]) = 0)
```

```cfg
\* IPCProtocol.cfg:21-22
\* PROPERTIES
\*     EventualDelivery
```

**Suggested fix:**
```tla
(* Property: Eventually all sent messages are received *)
(* EventualDelivery ==
    \A p \in Process:
        (Len(messageQueues[p]) > 0) ~> (Len(messageQueues[p]) = 0) *)
```

---

## 2. Scheduler.tla

### Issue 2.1: [MEDIUM] QuantumEnforcement misclassified as temporal property

**Location:** Scheduler.tla:178, Scheduler.cfg:27

**Description:**
`QuantumEnforcement` is defined as `[](P)` which is a **safety invariant**, not a liveness property. It should be in the INVARIANTS section, not PROPERTIES.

```tla
\* Scheduler.tla:178
QuantumEnforcement ==
    [](current # Null => quantum_remaining <= MaxTimeQuantum)
```

This is equivalent to the state invariant:
```tla
QuantumEnforcement == current # Null => quantum_remaining <= MaxTimeQuantum
```

**Suggested fix:**
Move to INVARIANTS section in Scheduler.cfg:
```cfg
INVARIANTS
    TypeOK
    MutualExclusion
    ReadyQueueInvariant
    CurrentInvariant
    NoDuplicatesInQueue
    ProcessLocationInvariant
    QuantumEnforcement

PROPERTIES
    StarvationFreedom
    Progress
    EventualExecution
```

---

## 3. MemoryCapability.tla

### Issue 3.1: [MEDIUM] NoCapabilityLeaks defined but not in configuration

**Location:** MemoryCapability.tla:280, MemoryCapability.cfg

**Description:**
The temporal property `NoCapabilityLeaks` is defined but not mentioned at all in the .cfg file (not even commented out).

```tla
\* MemoryCapability.tla:280
NoCapabilityLeaks ==
    \A cap \in capabilities :
        <>[](cap.capability_id \in revoked \/
             \E p \in Process, addr \in 0..MaxAddress :
                 CoversAddress(cap, addr))
```

**Suggested fix:**
Either verify it or comment it out consistently:
```cfg
\* PROPERTIES
\*     NoCapabilityLeaks       \* Complex liveness, causes state explosion
\*     CreationProgress
\*     BoundedDelegation
```

### Issue 3.2: [LOW] CreationProgress and BoundedDelegation inconsistency

**Location:** MemoryCapability.tla:290, 298, MemoryCapability.cfg:24-26

**Description:**
Properties are commented out in .cfg but not in .tla.

**Suggested fix:**
Comment out in .tla for consistency:
```tla
(*
 * Fairness: If a process can create a capability, it eventually will
 * (Ensures progress in capability creation)
 *)
(* CreationProgress ==
    \A p \in Process :
        []<>(Cardinality(capabilities) > 0) *)
```

---

## 4. PageTable.tla

### Issue 4.1: [MEDIUM] Liveness properties commented out in .cfg but not in .tla

**Location:** PageTable.tla:395, 403, 412, PageTable.cfg:23-26

**Description:**
Three liveness properties are commented out in configuration but defined in module.

```tla
\* PageTable.tla:395, 403, 412
TLBEventuallyConsistent == ...
FreedFramesReusable == ...
MappingProgress == ...
```

```cfg
\* PageTable.cfg:23-26
\* PROPERTIES
\*     TLBEventuallyConsistent
\*     FreedFramesReusable
\*     MappingProgress
```

**Suggested fix:**
Comment out in .tla with explanation:
```tla
(*
 * Property: TLB Eventually Consistent
 * After a page table update and TLB flush, TLB eventually reflects page table
 * NOTE: Disabled - requires fairness constraints for TLBLookup action
 *)
(* TLBEventuallyConsistent ==
    \A vpage \in 0..(MAX_VIRTUAL_PAGES-1) :
        [](tlb[vpage] = Null => <>(tlb[vpage] = page_table[vpage] \/ tlb[vpage] = Null)) *)
```

### Issue 4.2: [HIGH] Trivial properties with no verification value

**Location:** PageTable.tla:357, 367

**Description:**
Two properties are defined but simply return `TRUE`, providing no verification value.

```tla
\* PageTable.tla:357
MapWithCapabilityCorrect ==
    \* This would be verified by checking the MapPageWithCapability action
    \* preconditions, which TLC does automatically
    TRUE

\* PageTable.tla:367
CapabilityCoverage ==
    \A vpage \in 0..(MAX_VIRTUAL_PAGES-1) :
        page_table[vpage] # Null =>
            \* If mapped, there should exist a capability covering this frame
            \* (This might be violated by unsafe MapPage, which is intentional)
            TRUE  \* Relaxed for now since MapPage is unsafe
```

**Suggested fix:**
Remove entirely or implement properly:
```tla
\* REMOVE MapWithCapabilityCorrect - TLC checks action preconditions automatically

\* Either implement properly:
CapabilityCoverage ==
    \A vpage \in 0..(MAX_VIRTUAL_PAGES-1) :
        page_table[vpage] # Null =>
            \E cap \in capabilities :
                /\ CoversFrame(cap, page_table[vpage])
                /\ IsSubsetPerms(FlagsToPermissions(page_flags[vpage]), cap.permissions)

\* Or remove if unsafe MapPage makes this unverifiable
```

---

## 5. PageFrameAllocator.tla

### Issue 5.1: [MEDIUM] BoundedAllocation misclassified as temporal property

**Location:** PageFrameAllocator.tla:213, PageFrameAllocator.cfg:18

**Description:**
`BoundedAllocation` is defined as `[](P)` which is a **safety invariant**, not a liveness property. It's essentially identical to the `CapacityConstraint` invariant.

```tla
\* PageFrameAllocator.tla:213
BoundedAllocation ==
    [](Cardinality(bitmap) <= num_frames)

\* PageFrameAllocator.tla:164
CapacityConstraint ==
    Cardinality(bitmap) <= num_frames
```

**Suggested fix:**
Remove `BoundedAllocation` (duplicate of `CapacityConstraint`):
```cfg
\* PageFrameAllocator.cfg
PROPERTIES
    Safety
    \* BoundedAllocation removed - duplicate of CapacityConstraint invariant
```

### Issue 5.2: [MEDIUM] AllocationProgress and FreeCreatesAvailability not verified

**Location:** PageFrameAllocator.tla:197, 205, PageFrameAllocator.cfg

**Description:**
Two liveness properties are defined but not mentioned in the configuration file.

```tla
AllocationProgress ==
    (Cardinality(bitmap) < num_frames) ~>
        (Cardinality(bitmap) < num_frames \/ Cardinality(bitmap) = num_frames)

FreeCreatesAvailability ==
    \A f \in bitmap :
        [](f \in bitmap => <>(f \notin bitmap \/ f \in bitmap))
```

**Suggested fix:**
Either verify or comment out consistently:
```cfg
PROPERTIES
    Safety

\* Liveness properties disabled for performance
\* PROPERTIES
\*     AllocationProgress
\*     FreeCreatesAvailability
```

And comment in .tla:
```tla
(* AllocationProgress ==
    (Cardinality(bitmap) < num_frames) ~>
        (Cardinality(bitmap) < num_frames \/ Cardinality(bitmap) = num_frames) *)
```

---

## 6. Bootloader.tla

### Issue 6.1: [MEDIUM] EventuallyComplete commented out in .cfg but not in .tla

**Location:** Bootloader.tla:182, Bootloader.cfg:19-20

**Description:**
Liveness property commented out in configuration but defined in module.

```tla
\* Bootloader.tla:182
EventuallyComplete ==
    <>(bootPhase \in {"KernelRunning", "Error"})
```

```cfg
\* Bootloader.cfg:19-20
\* PROPERTIES
\*     EventuallyComplete
```

**Suggested fix:**
Comment out in .tla for consistency:
```tla
(*
 * Eventually either reach kernel or error
 *)
(* EventuallyComplete ==
    <>(bootPhase \in {"KernelRunning", "Error"}) *)
```

### Issue 6.2: [HIGH] Non-standard use of primed variables in invariants

**Location:** Bootloader.tla:162, 166, Bootloader.cfg:13-14

**Description:**
Two properties use primed variables (`'`) but are checked as INVARIANTS. This is non-standard - invariants should only reference current state. These are actually **action properties** that constrain state transitions.

```tla
\* Bootloader.tla:162
KernelRunningIsTerminal ==
    (bootPhase = "KernelRunning") => (bootPhase' = "KernelRunning")

\* Bootloader.tla:166
BootServicesExitIsFinal ==
    (~bootServicesActive) => (~bootServicesActive')
```

**Suggested fix:**
These should be part of the Next action definition or removed:

**Option 1:** Remove from invariants, ensure Next respects these constraints:
```tla
\* In Next action, add explicit check:
Stutter ==
    /\ bootPhase \in {"KernelRunning", "Error"}
    /\ UNCHANGED vars

\* This already enforces KernelRunningIsTerminal and BootServicesExitIsFinal
```

**Option 2:** Convert to proper temporal properties:
```cfg
PROPERTIES
    [](bootPhase = "KernelRunning" => []bootPhase = "KernelRunning")
    []((~bootServicesActive) => [](~bootServicesActive))
```

**Recommended:** Option 1 (remove from invariants, rely on Next definition)

---

## 7. InterruptHandling.tla (from original review.md)

Issues already identified:

### Issue 7.1: [MEDIUM] InterruptsEventuallyHandled defined but disabled
**Location:** InterruptHandling.tla:252, InterruptHandling.cfg

### Issue 7.2: [MEDIUM] TimerMonotonicity defined but not verified
**Location:** InterruptHandling.tla:209

### Issue 7.3: [MEDIUM] TimerRegularity malformed/meaningless
**Location:** InterruptHandling.tla:254

---

## Severity Definitions

- **HIGH:** Property provides no verification value or uses incorrect TLA+ semantics
- **MEDIUM:** Inconsistency between definition and verification, or misclassification
- **LOW:** Minor documentation inconsistency

---

## Recommended Actions

### Immediate (High Priority)
1. Remove trivial properties in PageTable.tla (MapWithCapabilityCorrect, CapabilityCoverage)
2. Fix non-standard invariants in Bootloader.tla (KernelRunningIsTerminal, BootServicesExitIsFinal)
3. Remove duplicate BoundedAllocation in PageFrameAllocator.tla

### Short Term (Medium Priority)
4. Reclassify QuantumEnforcement in Scheduler.tla as invariant
5. Add NoCapabilityLeaks to MemoryCapability.cfg (commented or verified)
6. Comment out all disabled liveness properties in .tla files for consistency
   - IPCProtocol.tla: EventualDelivery
   - PageTable.tla: TLBEventuallyConsistent, FreedFramesReusable, MappingProgress
   - PageFrameAllocator.tla: AllocationProgress, FreeCreatesAvailability
   - Bootloader.tla: EventuallyComplete
   - InterruptHandling.tla: InterruptsEventuallyHandled, TimerMonotonicity, TimerRegularity

### Long Term (Enhancement)
7. Implement fairness constraints to enable liveness property verification
8. Consider implementing proper CapabilityCoverage if MapPageWithCapability should be the only mapping method

---

## Verification Coverage Impact

**Current state:** 7 TLA+ specifications, 6 verified
**After fixes:** Same verification coverage, but improved specification clarity and consistency

These fixes improve **specification quality** without reducing verification coverage. Properties that are truly unverifiable (due to fairness requirements or state explosion) are properly documented as such.

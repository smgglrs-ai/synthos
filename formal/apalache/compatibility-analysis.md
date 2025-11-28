# Apalache Compatibility Analysis: IPC_Memory_Safety.tla

**Date:** 2025-11-21
**Specification:** `formal/tla/IPC_Memory_Safety.tla` (347 lines)
**Target:** Migrate to Apalache v0.52.1 symbolic model checker
**Goal:** Verify larger parameters (10 caps, 10 addresses) vs TLC baseline (2 caps, 4 addresses)

---

## TLC Baseline Parameters

```tla
Process = {p1, p2}
MaxAddress = 4
MaxCapabilityId = 3
MaxQueueSize = 1
MaxCapabilities = 2
```

**TLC Results:**
- States Generated: ~1.79B
- Distinct States: ~46.2M
- Time: 35 minutes 26 seconds
- All 5 invariants passed

---

## Compatibility Issues Identified

### Issue 1: Unbounded CHOOSE Operator ❌

**Location:** Line 100
**Code:**
```tla
FindCap(cap_id) ==
    CHOOSE cap \in memCapabilities : cap.capability_id = cap_id
```

**Problem:** Apalache cannot handle unbounded CHOOSE over a set that grows dynamically.

**Impact:** CRITICAL - This operator is used in multiple invariants:
- `NoPermissionEscalation` (line 193)
- `FlagsRespectCapabilities` (referenced concept)

**Fix:** Replace with bounded CHOOSE using explicit matches set:
```tla
(* @type: (Int, Set($capability)) => $capability; *)
FindCapById(cap_id, caps) ==
    LET matches == {cap \in caps : cap.capability_id = cap_id}
    IN IF matches = {}
       THEN [capability_id |-> 0, region_start |-> 0, region_size |-> 0,
             owner |-> "none", permissions |-> 0, parent_id |-> 0]
       ELSE CHOOSE cap \in matches : TRUE  \* Bounded CHOOSE (OK for Apalache)
```

**Rationale:** The CHOOSE is now bounded to the `matches` set (finite subset), and we provide a default value when no match exists.

---

### Issue 2: Missing Type Annotations ⚠️

**Problem:** Apalache requires explicit type annotations for all variables and complex operators.

**Required Additions:**

#### Type Aliases (Add to module header):
```tla
(*
 * @typeAlias: capability = {
 *   capability_id: Int,
 *   region_start: Int,
 *   region_size: Int,
 *   owner: Str,
 *   permissions: Int,
 *   parent_id: Int
 * };
 * @typeAlias: message = {
 *   type: Str,
 *   sender: Str,
 *   value: Int,
 *   cap_id: Int,
 *   permissions: Int
 * };
 *)
```

#### Variable Annotations:
```tla
(* @type: Set($capability); *)
VARIABLE memCapabilities

(* @type: Str -> Seq($message); *)
VARIABLE messageQueues

(* @type: Int; *)
VARIABLE next_cap_id

(* @type: Set(Int); *)
VARIABLE revoked
```

#### Operator Annotations:
```tla
(* @type: (Int, Int) => Bool; *)
IsSubsetPerms(p1, p2) == ...

(* @type: (Int, Set($capability)) => $capability; *)
FindCapById(cap_id, caps) == ...
```

**Impact:** HIGH - Apalache will fail type checking without these annotations.

---

### Issue 3: Sequence Length Bounds ⚠️

**Current:**
```tla
messageQueues \in [Process -> Seq(Message)]
```

**Problem:** Apalache needs explicit bounds on sequence lengths.

**Fix:** Add length constraint in TypeOK:
```tla
TypeOK ==
    /\ memCapabilities \subseteq CapabilityType
    /\ next_cap_id \in 1..(MaxCapabilityId+1)
    /\ revoked \subseteq 1..MaxCapabilityId
    /\ messageQueues \in [Process -> Seq(Message)]
    /\ \A p \in Process : Len(messageQueues[p]) <= MaxQueueSize  \* Add this!
    /\ ...
```

**Impact:** MEDIUM - Apalache may struggle with unbounded sequences.

---

### Issue 4: Bitwise Permission Operations ⚠️

**Current:**
```tla
IsSubsetPerms(p1, p2) ==
    LET and_result == (p1 % 2) * (p2 % 2) +
                      ((p1 \div 2) % 2) * ((p2 \div 2) % 2) * 2 +
                      ((p1 \div 4) % 2) * ((p2 \div 4) % 2) * 4
    IN and_result = p1
```

**Status:** ✅ SHOULD WORK - Uses only arithmetic operators (%, \div, *, +) which Apalache supports.

**Verification Needed:** Test with Apalache type checker to confirm SMT solver can handle this.

---

### Issue 5: StateConstraint for Bounded Verification ✅

**Current:**
```tla
StateConstraint ==
    /\ Cardinality(memCapabilities) <= 2
    /\ \A cap \in memCapabilities : cap.region_size <= 3
```

**Status:** ✅ OK - Apalache supports StateConstraint.

**Change for Larger Parameters:**
```tla
(* Apalache target: 5 capabilities vs TLC: 2 *)
StateConstraint ==
    /\ Cardinality(memCapabilities) <= 5
    /\ \A cap \in memCapabilities : cap.region_size <= 10
```

---

## Migration Strategy

### Phase 1: Create Apalache-Compatible Spec

1. **Copy base spec:**
   ```bash
   cp formal/tla/IPC_Memory_Safety.tla formal/apalache/IPC_Memory_Safety_Symbolic.tla
   ```

2. **Add type annotations** (header comments + variable annotations)

3. **Fix CHOOSE operator** (replace FindCap with FindCapById)

4. **Add sequence length bounds** (update TypeOK)

5. **Update StateConstraint** (larger parameters for Apalache)

### Phase 2: Type Check

```bash
cd formal/apalache
./apalache/bin/apalache-mc typecheck IPC_Memory_Safety_Symbolic.tla
```

**Expected Output:**
```
Type checker [OK]
> All expressions are typed
```

**If Errors:** Fix type annotations based on error messages.

### Phase 3: Verification Run

```bash
cd formal/apalache
time ./apalache/bin/apalache-mc check \
    --length=15 \
    --inv=TypeOK,SharedMemoryRequiresCapability,NoPermissionEscalation,MemoryIsolation,CapabilityOwnershipConsistency \
    IPC_Memory_Safety_Symbolic.tla
```

**Parameters:**
- `--length`: Trace depth (15 steps should match TLC depth)
- `--inv`: Invariants to check (same as TLC)

---

## Apalache Target Parameters

```tla
(* Symbolic constants - larger than TLC baseline *)
CONSTANTS
    Process = {p1, p2, p3, p4}      \* 4 processes (vs TLC: 2)
    MaxAddress = 10                  \* 10 addresses (vs TLC: 4)
    MaxCapabilityId = 10             \* 10 capability IDs (vs TLC: 3)
    MaxQueueSize = 3                 \* Queue depth 3 (vs TLC: 1)
    MaxCapabilities = 5              \* 5 capabilities (vs TLC: 2)
```

**Expected State Space:**
- TLC would enumerate: ~100B+ states (intractable)
- Apalache symbolic: Handles symbolically (estimated 10-30 min)

---

## Risk Assessment

### Low Risk ✅
- Type annotations (mechanical work)
- Sequence bounds (straightforward)
- StateConstraint (already using)

### Medium Risk ⚠️
- CHOOSE operator replacement (logic change, must preserve semantics)
- Bitwise operations (may need SMT solver tuning)

### High Risk ❌
- **None identified** - All issues have known fixes

---

## Success Criteria

**Minimum Success:**
- ✅ Type checking passes
- ✅ Apalache verifies 4 processes, 10 addresses in ≤ 35 min (TLC baseline time)

**Good Success:**
- ✅ Verifies in ≤ 20 minutes
- ✅ No new invariant violations

**Exceptional Success:**
- ✅ Finds new bugs with larger parameters
- ✅ Verifies 10+ processes, 20+ addresses in < 30 min

---

## Next Steps

1. ✅ Document compatibility issues (this file)
2. ⏳ Create `IPC_Memory_Safety_Symbolic.tla` with fixes
3. ⏳ Type check with Apalache
4. ⏳ Run verification with larger parameters
5. ⏳ Compare to TLC baseline
6. ⏳ Document results in `formal/proofs/apalache-evaluation.md`

---

## References

- **Apalache Documentation:** https://apalache.informal.systems/docs/apalache/
- **Type System (ADR-005):** https://apalache.informal.systems/docs/adr/005adr-types.html
- **CHOOSE Operator Handling:** https://apalache.informal.systems/docs/apalache/principles/choice.html
- **TLC Baseline:** `formal/proofs/ipc-memory-safety.md`
- **Migration Plan:** `formal/apalache/migration-plan.md`

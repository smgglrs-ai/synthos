# Apalache Migration Plan: IPC_Memory_Safety.tla

**Goal:** Verify IPC + Memory Safety with realistic parameters (10+ capabilities, 10+ addresses) using symbolic model checking

**Status:** Planning Phase
**Priority:** Immediate (Week 1 PoC)
**Assigned:** Automated Verification Agent

---

## Hypothesis

**Current TLC Limitations:**
- **Parameters:** 2 capabilities, 3-4 addresses, 2 processes
- **Time:** 35 minutes for 1.79B states, 46.2M distinct
- **Coverage:** Toy system (proves safety for N=2)

**Apalache Potential:**
- **Parameters:** 10+ capabilities, 10+ addresses, 4+ processes
- **Time:** 10-30 minutes (estimated, symbolic reasoning)
- **Coverage:** Realistic system (proves safety for all N)

**Test:** Can Apalache verify 5-10x larger parameters in same/less time?

---

## Phase 1: Baseline Measurement (Day 1)

### 1A. Document Current TLC Performance

**Specification:** `formal/tla/IPC_Memory_Safety.tla`
**Configuration:** `formal/tla/IPC_Memory_Safety.cfg`

**Current Parameters:**
```tla
Process = {p1, p2}
MaxAddress = 4
MaxCapabilityId = 3
MaxQueueSize = 1
MaxCapabilities = 2
```

**Measured Results:**
- States Generated: 1,787,996,995 (~1.79B)
- Distinct States: 46,191,577 (~46.2M)
- Verification Time: 35 minutes 26 seconds
- Invariants: 5 safety properties (all passed)

**State Constraint:**
```tla
StateConstraint ==
    /\ Cardinality(capabilities) <= 2
    /\ \A cap \in capabilities : cap.region_size <= 3
```

**Deliverable:** Baseline documented in `formal/proofs/apalache-evaluation.md`

---

### 1B. Identify Apalache Compatibility Issues

**Review IPC_Memory_Safety.tla for Apalache compatibility:**

#### Known Issues:

1. **CHOOSE Operator (Line 285):**
   ```tla
   FindCap(cap_id) ==
       CHOOSE cap \in memCapabilities : cap.capability_id = cap_id
   ```

   **Issue:** Apalache doesn't support unbounded CHOOSE

   **Fix:** Replace with explicit operator:
   ```tla
   FindCap(cap_id) ==
       LET matches == {cap \in memCapabilities : cap.capability_id = cap_id}
       IN IF matches = {}
          THEN [capability_id |-> 0, ...] \* Default value
          ELSE CHOOSE cap \in matches : TRUE  \* Bounded CHOOSE (OK)
   ```

2. **Set Comprehensions with Complex Predicates:**
   ```tla
   memory_regions[addr] # 0 =>
       \E cap \in memCapabilities : ...
   ```

   **Status:** Should work (Apalache supports existential quantification)

3. **Sequence Operations:**
   ```tla
   messageQueues \in [Process -> Seq(Message)]
   ```

   **Status:** Apalache supports sequences (may need length bounds)

#### Required Changes:

**Action Items:**
- [ ] Add type annotations (@typeAlias, @type)
- [ ] Replace unbounded CHOOSE with explicit operators
- [ ] Add symbolic constants for parameters
- [ ] Test with Apalache type checker

**Deliverable:** `formal/apalache/IPC_Memory_Safety_Symbolic.tla` (Apalache-compatible version)

---

## Phase 2: Apalache Migration (Days 2-3)

### 2A. Create Apalache-Compatible Specification

**File:** `formal/apalache/IPC_Memory_Safety_Symbolic.tla`

**Changes Required:**

#### 1. Add Type Annotations

```tla
(*
 * @typeAlias: capability = {
 *   region_start: Int,
 *   region_size: Int,
 *   owner: Str,
 *   permissions: Int,
 *   capability_id: Int,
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

(* @type: Set($capability); *)
VARIABLE memCapabilities

(* @type: Str -> Seq($message); *)
VARIABLE messageQueues
```

#### 2. Replace CHOOSE with Explicit Operators

**Before:**
```tla
FindCap(cap_id) ==
    CHOOSE cap \in memCapabilities : cap.capability_id = cap_id
```

**After:**
```tla
(* @type: (Int, Set($capability)) => $capability; *)
FindCapById(cap_id, caps) ==
    LET matches == {cap \in caps : cap.capability_id = cap_id}
    IN IF matches = {}
       THEN [capability_id |-> 0, region_start |-> 0, region_size |-> 0,
             owner |-> "none", permissions |-> 0, parent_id |-> 0]
       ELSE CHOOSE cap \in matches : TRUE
```

#### 3. Add Symbolic Parameter Bounds

**Before (TLC):**
```tla
CONSTANTS
    Process,
    MaxAddress,
    MaxCapabilityId
```

**After (Apalache):**
```tla
CONSTANTS
    Process,          \* @type: Set(Str);
    MaxAddress,       \* @type: Int;
    MaxCapabilityId,  \* @type: Int;
    MaxMessageQueue   \* @type: Int;

ASSUME MaxAddress > 0
ASSUME MaxCapabilityId > 0
ASSUME MaxMessageQueue > 0
ASSUME Cardinality(Process) > 0
```

#### 4. Bound Sequences Explicitly

**Before:**
```tla
messageQueues \in [Process -> Seq(Message)]
```

**After:**
```tla
messageQueues \in [Process -> Seq(Message)]
    /\ \A p \in Process : Len(messageQueues[p]) <= MaxMessageQueue
```

**Deliverable:** Apalache-compatible spec with type annotations

---

### 2B. Create Apalache Configuration

**File:** `formal/apalache/IPC_Memory_Safety_Symbolic.cfg`

```tla
# Apalache configuration for IPC_Memory_Safety

# Symbolic constants (larger than TLC baseline)
CONSTANTS
    Process = {p1, p2, p3, p4}      # 4 processes (vs TLC: 2)
    MaxAddress = 10                  # 10 addresses (vs TLC: 4)
    MaxCapabilityId = 10             # 10 capability IDs (vs TLC: 3)
    MaxMessageQueue = 3              # Queue depth 3 (vs TLC: 1)
    MaxCapabilities = 5              # 5 capabilities (vs TLC: 2)

# Invariants (same as TLC)
INVARIANTS
    TypeOK
    SharedMemoryRequiresCapability
    NoPermissionEscalation
    MemoryIsolation
    CapabilityOwnershipConsistency

# State constraint (more relaxed than TLC)
CONSTRAINT
    Cardinality(memCapabilities) <= MaxCapabilities
```

**Key Differences from TLC:**
- 2x more processes
- 2.5x more addresses
- 3x more capability IDs
- 2.5x more capabilities allowed

**Deliverable:** Apalache configuration with realistic parameters

---

### 2C. Type Check with Apalache

**Command:**
```bash
cd formal/apalache
apalache-mc typecheck IPC_Memory_Safety_Symbolic.tla
```

**Expected Output:**
```
Type checker [OK]
> All expressions are typed
```

**If Errors:**
- Fix type annotations
- Add missing @type comments
- Resolve CHOOSE operator issues

**Deliverable:** Type-checked Apalache spec

---

## Phase 3: Verification Comparison (Days 4-5)

### 3A. Run TLC Baseline

**Purpose:** Establish performance baseline with current parameters

**Command:**
```bash
cd formal/tla
time tlc -workers 4 IPC_Memory_Safety.tla -config IPC_Memory_Safety.cfg
```

**Record:**
- Verification time
- States generated/distinct
- Memory usage
- Invariant results

**Deliverable:** TLC baseline metrics

---

### 3B. Run Apalache with Larger Parameters

**Command:**
```bash
cd formal/apalache
time apalache-mc check \
    --length=15 \
    --inv=TypeOK,SharedMemoryRequiresCapability,NoPermissionEscalation,MemoryIsolation,CapabilityOwnershipConsistency \
    IPC_Memory_Safety_Symbolic.tla
```

**Parameters:**
- `--length`: Trace length (depth of state exploration)
- `--inv`: Invariants to check

**Expected Scenarios:**

**Scenario 1: Apalache Succeeds ✅**
```
Apalache: All invariants hold
Time: 10-30 minutes (estimated)
Parameters: 4 processes, 10 addresses, 10 capabilities
Coverage: Symbolic (proves for all valid params)
```

**Scenario 2: Apalache Finds Bug 🚨**
```
Apalache: Invariant violated
Counter-example: [trace with 10 capabilities]
Significance: Bug only appears with realistic parameters!
```

**Scenario 3: Apalache Too Slow ❌**
```
Apalache: Timeout after 2+ hours
Conclusion: TLC is better for this spec
```

**Deliverable:** Apalache verification results

---

### 3C. Performance Comparison

**Metrics to Compare:**

| Metric | TLC Baseline | Apalache Target | Winner |
|--------|--------------|-----------------|--------|
| Processes | 2 | 4 | Apalache |
| Addresses | 4 | 10 | Apalache |
| Capability IDs | 3 | 10 | Apalache |
| Capabilities | 2 | 5 | Apalache |
| Verification Time | 35 min | ??? | TBD |
| States Explored | 1.79B | Symbolic | Apalache (conceptually) |
| Bugs Found | 0 (known) | ??? | TBD |

**Decision Criteria:**

**Adopt Apalache if:**
- ✅ Verifies larger params in ≤ TLC time, OR
- ✅ Finds new bugs (critical), OR
- ✅ Proves scalability properties (e.g., "works for all N")

**Keep TLC if:**
- ❌ Apalache slower than TLC with larger params
- ❌ Apalache can't handle spec (type issues)
- ❌ No additional bugs found AND slower

**Deliverable:** `formal/proofs/apalache-evaluation.md` with recommendation

---

## Phase 4: Decision & Next Steps (Day 6-7)

### 4A. If Apalache Succeeds: Migration Plan

**Immediate (Week 2):**
1. Migrate Memory_Paging_Safety.tla (largest, 55.3M states)
2. Test with 10 processes, 20 pages, 20 frames
3. Compare to TLC baseline (2 hours, 2 processes, 4 pages)

**Short Term (Week 3):**
1. Verify liveness properties (currently skipped in TLC)
2. Add to CI pipeline:
   ```yaml
   apalache-verification:
     runs-on: ubuntu-latest
     timeout-minutes: 60
     steps:
       - name: IPC+Memory (Symbolic)
         run: apalache-mc check IPC_Memory_Safety_Symbolic.tla

       - name: Memory+Paging (Symbolic)
         run: apalache-mc check Memory_Paging_Safety_Symbolic.tla
   ```

**Long Term:**
1. Keep TLC for fast specs (Scheduler+Interrupt <1 sec)
2. Use Apalache for complex cross-subsystem specs
3. Hybrid approach: TLC for debugging, Apalache for comprehensive verification

---

### 4B. If Apalache Fails: TLC Optimization

**Alternative Strategies:**
1. Tighter TLC state constraints (reduce state space)
2. Incremental verification (verify properties separately)
3. Manual scalability arguments (prove "if works for N=2, works for all N")

---

### 4C. Documentation Updates

**Files to Update:**

1. **formal/STRATEGY.md:**
   - Update Pillar 2 with Apalache results
   - Adjust roadmap based on outcome

2. **formal/STRATEGY_REVIEW.md:**
   - Update Apalache assessment
   - Add experimental results

3. **docs/verification-improvement-plan.md:**
   - Update verification coverage estimates
   - Document scalability validation

4. **CLAUDE.md:**
   - Update build status with Apalache tooling
   - Add verification metrics

---

## Expected Timeline

**Week 1: Apalache Proof-of-Concept**

| Day | Task | Deliverable |
|-----|------|-------------|
| 1 | Baseline measurement + compatibility analysis | Baseline documented, issues identified |
| 2-3 | Apalache migration (type annotations, CHOOSE fixes) | IPC_Memory_Safety_Symbolic.tla |
| 4 | Type check + TLC baseline run | Type-checked spec, TLC metrics |
| 5 | Apalache verification run | Apalache results |
| 6 | Performance comparison | apalache-evaluation.md |
| 7 | Decision + documentation | Updated STRATEGY.md, next steps |

---

## Success Metrics

**Minimum Success (Adopt Apalache):**
- ✅ Apalache verifies 4 processes, 10 addresses in ≤ 35 minutes

**Good Success:**
- ✅ Apalache verifies 4 processes, 10 addresses in ≤ 20 minutes
- ✅ Can verify liveness properties (not possible with TLC constraints)

**Exceptional Success:**
- ✅ Apalache finds new bug with realistic parameters
- ✅ Verifies 10+ processes, 20+ addresses in < 30 minutes
- ✅ Proves scalability properties symbolically

**Failure (Keep TLC):**
- ❌ Apalache timeout after 2+ hours
- ❌ Cannot handle spec (type system limitations)
- ❌ Slower than TLC with no additional coverage

---

## Risk Mitigation

**Risk 1: Apalache Can't Handle Spec**
- **Mitigation:** Simplify spec progressively (remove features until it works)
- **Fallback:** Keep TLC, document Apalache limitations

**Risk 2: Apalache Too Slow**
- **Mitigation:** Reduce parameters incrementally (find sweet spot)
- **Fallback:** Use TLC, invest in hardware (more workers)

**Risk 3: Type Annotation Overhead**
- **Mitigation:** Only annotate critical specs (IPC+Memory, Memory+Paging)
- **Fallback:** Hybrid approach (TLC for some, Apalache for others)

**Risk 4: Integration Complexity**
- **Mitigation:** Keep both TLC and Apalache in CI (redundancy)
- **Fallback:** Apalache for weekly comprehensive only

---

## Resources

**Apalache Installation:**
```bash
cd formal/apalache
curl -L https://github.com/apalache-mc/apalache/releases/download/v0.52.1/apalache.tgz | tar xz
export PATH=$PATH:$(pwd)/apalache/bin
```

**Apalache Documentation:**
- User Manual: https://apalache.informal.systems/docs/apalache/
- Type System: https://apalache.informal.systems/docs/adr/005adr-types.html
- Examples: https://github.com/apalache-mc/apalache/tree/main/test/tla

**TLC Baseline:**
- Spec: `formal/tla/IPC_Memory_Safety.tla`
- Config: `formal/tla/IPC_Memory_Safety.cfg`
- Proof: `formal/proofs/ipc-memory-safety.md`

---

## Next Steps

**Immediate Actions (Day 1):**
1. [ ] Install Apalache toolchain
2. [ ] Run TLC baseline measurement
3. [ ] Analyze IPC_Memory_Safety.tla for compatibility issues
4. [ ] Create `formal/apalache/` directory structure

**Week 1 Deliverables:**
1. [ ] `formal/apalache/IPC_Memory_Safety_Symbolic.tla` (Apalache-compatible spec)
2. [ ] `formal/apalache/IPC_Memory_Safety_Symbolic.cfg` (larger parameters)
3. [ ] `formal/proofs/apalache-evaluation.md` (comparison results)
4. [ ] Updated `formal/STRATEGY_REVIEW.md` (revised Apalache priority)
5. [ ] Decision document (adopt or keep TLC)

---

## Conclusion

This is a **high-risk, high-reward** experiment. One week of work could:
- **Best case:** Unlock 10x larger verification (10 caps vs 2) in same/less time
- **Good case:** Prove Apalache works, plan gradual migration
- **Worst case:** Prove TLC is better for our specs (still valuable data)

The hypothesis that **we're only verifying toy systems** (2 caps, 2 frames) is concerning. Apalache could address this fundamental limitation.

**Recommendation:** Proceed with Week 1 PoC. The potential to verify realistic systems justifies the investment.

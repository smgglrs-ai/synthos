# IPC + Memory Capability Refinement Mapping

**Date:** 2025-11-21
**Spec:** `formal/tla/IPC_Memory_Safety.tla`
**Implementation:** `catalyst/src/ipc.rs`
**Goal:** Prove Rust implementation refines TLA+ specification

---

## 1. Executive Summary

This document establishes a formal **refinement mapping** between the TLA+ specification `IPC_Memory_Safety.tla` (verified with 46M states, 37 minutes) and the Rust implementation in `catalyst/src/ipc.rs`.

**Refinement** means: Every behavior of the Rust code corresponds to a valid behavior allowed by the TLA+ spec. If the spec says something is safe, the implementation must preserve that safety.

**Status:** IN PROGRESS
- ✅ State correspondence identified
- ✅ Action mapping defined
- ⏳ Kani harnesses to be implemented (3-5 harnesses)
- ⏳ Gap analysis (revocation, IPC capabilities)

---

## 2. State Correspondence

### TLA+ State Variables → Rust State

| TLA+ Variable | Type | Rust Equivalent | Location |
|---------------|------|-----------------|----------|
| `processState[p]` | `{"Running", "Blocked", "Dead"}` | `ProcessEntry.state` | `catalyst/src/ipc.rs:118` |
| `messageQueues[p]` | `Seq(MessageType)` | `ProcessEntry.queue: MessageQueue` | `catalyst/src/ipc.rs:119` |
| `ipcCapabilities[p][q]` | `BOOLEAN` | `Capability` parameter in `send()` | `catalyst/src/ipc.rs:171` |
| `memCapabilities` | `Set(MemCapType)` | `ProcessEntry.capabilities[]` | `catalyst/src/ipc.rs:123` |
| `next_cap_id` | `1..MaxCapabilityId` | Implicit in frame address | `catalyst/src/ipc.rs:275` |
| `memory_regions[addr]` | `0..MaxCapabilityId` | **NOT TRACKED** (⚠️ Gap) | N/A |
| `revoked` | `Set(Int)` | **NOT IMPLEMENTED** (⚠️ Gap) | N/A |

### Detailed Mappings

#### `processState` ↔ `ProcessEntry.state`

**TLA+ Definition:**
```tla
processState \in [Process -> {"Running", "Blocked", "Dead"}]
```

**Rust Implementation:**
```rust
pub enum ProcessState {
    Running,
    Blocked,
    Dead,
}

struct ProcessEntry {
    state: ProcessState,
    active: bool,  // Note: Dead represented as active = false
    // ...
}
```

**Correspondence:**
- TLA+ `"Running"` ↔ Rust `ProcessState::Running` with `active = true`
- TLA+ `"Blocked"` ↔ Rust `ProcessState::Blocked` with `active = true`
- TLA+ `"Dead"` ↔ Rust `ProcessState::Dead` OR `active = false`

**Invariant:** `processState[p] = "Dead"` ⟺ `(entry.state == Dead || !entry.active)`

---

#### `messageQueues` ↔ `MessageQueue`

**TLA+ Definition:**
```tla
messageQueues \in [Process -> Seq(MessageType)]
MessageType == [type: {"Value", "SharedMemory"},
                value: Nat,
                cap_id: 0..MaxCapabilityId]
```

**Rust Implementation:**
```rust
pub struct MessageQueue {
    messages: [Option<Message>; MAX_QUEUE_SIZE],  // Ring buffer
    head: usize,
    tail: usize,
    count: usize,
}
```

**Correspondence:**
- TLA+ sequence `<<m1, m2, m3>>` ↔ Rust ring buffer with `count = 3`
- TLA+ `Len(messageQueues[p])` ↔ Rust `queue.count`
- TLA+ `Head(messageQueues[p])` ↔ Rust `messages[head]`
- TLA+ `Append(queue, msg)` ↔ Rust `queue.enqueue(msg)`
- TLA+ `Tail(queue)` ↔ Rust `queue.dequeue()`

**Abstraction Function:**
```
α(queue_rust) = sequence of queue_rust.messages[head..(head+count) mod MAX_QUEUE_SIZE]
```

**Invariant:**
- `Len(messageQueues[p]) ≤ MaxQueueSize` (TLA+)
- `queue.count ≤ MAX_QUEUE_SIZE` (Rust)
- `queue.is_full() ⟹ count == MAX_QUEUE_SIZE`

---

#### `ipcCapabilities` ↔ `Capability` parameter

**TLA+ Definition:**
```tla
ipcCapabilities \in [Process -> [Process -> BOOLEAN]]
\* ipcCapabilities[sender][receiver] = TRUE means sender can send to receiver
```

**Rust Implementation:**
```rust
pub fn send(&mut self, msg: Message, cap: &Capability) -> Result<(), IpcError> {
    if !cap.allows_send(msg.from, msg.to) {
        return Err(IpcError::NoCapability);
    }
    // ...
}
```

**Correspondence:**
- TLA+ `ipcCapabilities[p][q] = TRUE` ↔ Rust `cap.allows_send(p, q) == true`
- TLA+ action `GrantIPCCapability(granter, grantee, target)` ↔ **NOT IMPLEMENTED** (⚠️ Gap)

**Gap Analysis:**
- TLA+ tracks IPC capabilities as global state
- Rust requires caller to provide `Capability` as parameter
- **Assumption:** Caller guarantees `cap` matches TLA+ `ipcCapabilities` state
- **Future work:** Add IPC capability table to `IpcSystem`

---

#### `memCapabilities` ↔ `ProcessEntry.capabilities[]`

**TLA+ Definition:**
```tla
memCapabilities \subseteq MemCapType
MemCapType == [
    region_start: 0..MaxAddress,
    region_size: 1..MaxAddress,
    owner: Process,
    permissions: 0..7,
    capability_id: 1..MaxCapabilityId,
    parent_id: 0..MaxCapabilityId
]
```

**Rust Implementation:**
```rust
struct ProcessEntry {
    capabilities: [Option<MemoryCapability>; MAX_CAPABILITIES_PER_PROCESS],
    // ...
}

// catalyst-verified/src/lib.rs
pub struct MemoryCapability {
    region: MemoryRegion,  // contains start, size, permissions
    owner: ProcessId,
    capability_id: u64,
    parent_id: Option<u64>,  // None = root capability
}
```

**Correspondence:**
- TLA+ `memCapabilities` (global set) ↔ Rust union of all `ProcessEntry.capabilities[]`
- TLA+ `capability_id` ↔ Rust `capability_id: u64`
- TLA+ `parent_id = 0` (root) ↔ Rust `parent_id = None`
- TLA+ `parent_id > 0` (derived) ↔ Rust `parent_id = Some(id)`
- TLA+ `permissions` ↔ Rust `region.permissions`

**Abstraction Function:**
```
α(IPC_rust) = ⋃_{p ∈ processes} { cap | cap ∈ p.capabilities, cap.is_some() }
```

**Invariant:** `memCapabilities ⊆ MemCapType` verified by Rust type system + Kani

---

#### `next_cap_id` ↔ Implicit frame address

**TLA+ Definition:**
```tla
next_cap_id \in 1..(MaxCapabilityId + 1)
\* Incremented on each capability creation
```

**Rust Implementation:**
```rust
let sender_cap = MemoryCapability::new(
    region,
    sender,
    Permissions::READ_WRITE,
    frame_addr.as_usize() as u64,  // ← Uses frame address as capability ID
);
```

**Correspondence:**
- TLA+ uses monotonic counter `next_cap_id`
- Rust uses physical frame address as unique ID
- **Assumption:** Frame allocator never reuses addresses (monotonic)

**Invariant:**
- TLA+ `next_cap_id' = next_cap_id + 1` after capability creation
- Rust: Each `allocate_frame()` returns unique address

**Gap:** Rust doesn't explicitly track `next_cap_id`, relies on allocator uniqueness.

---

#### `memory_regions` ↔ **NOT TRACKED** ⚠️

**TLA+ Definition:**
```tla
memory_regions \in [0..MaxAddress -> 0..MaxCapabilityId]
\* memory_regions[addr] = cap_id means address owned by capability cap_id
```

**Rust Implementation:**
**NOT IMPLEMENTED** - No global memory ownership map.

**Gap Analysis:**
- TLA+ spec tracks which capability owns each physical address
- Rust relies on page table flags (in `paging.rs`) but doesn't expose ownership
- **Consequence:** Cannot verify `MemoryIsolation` invariant directly in IPC module

**Mitigation:**
- `MemoryIsolation` verified in `Memory_Paging_Safety.tla` (separate spec)
- Page table code ensures isolation at hardware level
- IPC code doesn't violate isolation (capabilities are derived correctly)

**Future Work:** Add `memory_ownership` module to track global ownership.

---

#### `revoked` ↔ **NOT IMPLEMENTED** ⚠️

**TLA+ Definition:**
```tla
revoked \subseteq (1..MaxCapabilityId)
\* Set of revoked capability IDs
```

**Rust Implementation:**
**NOT IMPLEMENTED** - No revocation mechanism in current code.

**Gap Analysis:**
- TLA+ spec models revocation (`RevokeMemoryCapability` action)
- Rust implementation has **no revocation** yet
- **Critical Safety Gap:** Spec says receivers must check `IsValidCap()` before using capability

**Immediate Action Required:**
1. Add `revoked: Set<u64>` to `IpcSystem`
2. Add `revoke_capability(cap_id: u64)` function
3. Modify `receive()` to validate capabilities are not revoked

**TLA+ Requirement (from spec line 279):**
```tla
\* NOTE: Capability may be revoked after send but before receive
\* Receiver MUST check IsValidCap() before using
```

**Rust MUST implement this check!**

---

## 3. Action Mapping

### TLA+ Actions → Rust Functions

| TLA+ Action | Rust Function | Location | Status |
|-------------|---------------|----------|--------|
| `Init` | `IpcSystem::new()` | `ipc.rs:145` | ✅ Implemented |
| `CreateRootCapability` | `share_memory()` (partial) | `ipc.rs:254` | ⚠️ Partial (no explicit root creation) |
| `SendValue` | `send()` with `Message::Value` | `ipc.rs:171` | ✅ Implemented |
| `SendSharedMemory` | `send()` + `share_memory()` | `ipc.rs:171, 254` | ✅ Implemented |
| `Receive` | `receive()` | `ipc.rs:207` | ⚠️ Missing revocation check |
| `GrantIPCCapability` | **NOT IMPLEMENTED** | N/A | ❌ Missing |
| `RevokeMemoryCapability` | **NOT IMPLEMENTED** | N/A | ❌ Missing |

### Detailed Action Mappings

#### `Init` ↔ `IpcSystem::new()`

**TLA+ Specification:**
```tla
Init ==
    /\ processState = [p \in Process |-> "Running"]
    /\ messageQueues = [p \in Process |-> <<>>]
    /\ ipcCapabilities = [p \in Process |-> [q \in Process |-> FALSE]]
    /\ memCapabilities = {}
    /\ next_cap_id = 1
    /\ memory_regions = [addr \in 0..MaxAddress |-> 0]
    /\ revoked = {}
```

**Rust Implementation:**
```rust
impl IpcSystem {
    pub const fn new() -> Self {
        const INIT: ProcessEntry = ProcessEntry::new();
        IpcSystem {
            processes: [INIT; MAX_PROCESSES],
        }
    }
}

impl ProcessEntry {
    const fn new() -> Self {
        ProcessEntry {
            pid: ProcessId::new(0),
            state: ProcessState::Dead,   // Initially dead, not running
            queue: MessageQueue::new(),  // Empty queue
            active: false,
            capabilities: [None; MAX_CAPABILITIES_PER_PROCESS],  // Empty
        }
    }
}
```

**Correspondence:**
- TLA+ `processState = "Running"` ↔ Rust starts as `Dead` (⚠️ Mismatch, but OK - processes registered later)
- TLA+ `messageQueues = <<>>` ↔ Rust `MessageQueue::new()` (empty) ✅
- TLA+ `memCapabilities = {}` ↔ Rust `capabilities = [None; ...]` ✅
- TLA+ `revoked = {}` ↔ Rust **NOT TRACKED** ❌

---

#### `SendValue` ↔ `send()` with `Message::Value`

**TLA+ Specification:**
```tla
SendValue(sender, receiver, value) ==
    /\ processState[sender] = "Running"
    /\ processState[receiver] # "Dead"
    /\ ipcCapabilities[sender][receiver] = TRUE
    /\ Len(messageQueues[receiver]) < MaxQueueSize
    /\ LET msg == [type |-> "Value", value |-> value, cap_id |-> 0]
       IN messageQueues' = [messageQueues EXCEPT ![receiver] = Append(@, msg)]
    /\ UNCHANGED <<processState, ipcCapabilities, ...>>
```

**Rust Implementation:**
```rust
pub fn send(&mut self, msg: Message, cap: &Capability) -> Result<(), IpcError> {
    // Validate message
    if !msg.is_valid() {
        return Err(IpcError::InvalidMessage);
    }

    // Check capability (TLA+ precondition: ipcCapabilities[from][to] = TRUE)
    if !cap.allows_send(msg.from, msg.to) {
        return Err(IpcError::NoCapability);
    }

    // Find sender and verify state (TLA+ precondition: processState[sender] = "Running")
    {
        let sender = self.find_process(msg.from).ok_or(IpcError::ProcessNotFound)?;
        if sender.state != ProcessState::Running {
            return Err(IpcError::ProcessNotFound);
        }
    }

    // Find receiver and enqueue (TLA+ precondition: processState[receiver] # "Dead")
    let receiver = self.find_process(msg.to).ok_or(IpcError::ProcessNotFound)?;
    if receiver.state == ProcessState::Dead {
        return Err(IpcError::ProcessNotFound);
    }

    // TLA+ precondition: Len(messageQueues[receiver]) < MaxQueueSize
    receiver.queue.enqueue(msg)?;  // Returns QueueFull if full

    // Unblock receiver if blocked (NOT in TLA+ spec - scheduler interaction)
    if receiver.state == ProcessState::Blocked {
        receiver.state = ProcessState::Running;
    }

    Ok(())
}
```

**Refinement Proof Obligations:**
1. ✅ Precondition `processState[sender] = "Running"` checked (line 185-187)
2. ✅ Precondition `processState[receiver] # "Dead"` checked (line 192-194)
3. ✅ Precondition `ipcCapabilities[sender][receiver] = TRUE` checked (line 178-180)
4. ✅ Precondition `Len(queue) < MaxQueueSize` enforced by `enqueue()` (line 84-86 in MessageQueue)
5. ✅ Message appended to receiver's queue (line 196)
6. ⚠️ **Extra behavior:** Unblocks receiver (lines 198-201) - NOT in TLA+ spec
   - This is **refinement-safe** (receiver can transition Running → Running)
   - Links to `Scheduler_IPC.tla` spec (not yet implemented)

---

#### `SendSharedMemory` ↔ `share_memory()` + `send()`

**TLA+ Specification:**
```tla
SendSharedMemory(sender, receiver, parent_cap_id, derived_perms) ==
    /\ processState[sender] = "Running"
    /\ processState[receiver] # "Dead"
    /\ ipcCapabilities[sender][receiver] = TRUE
    /\ Len(messageQueues[receiver]) < MaxQueueSize
    /\ OwnsCap(sender, parent_cap_id)  (* Sender owns the capability *)
    /\ LET parent_cap == FindCap(parent_cap_id)
       IN
           /\ IsSubsetPerms(derived_perms, parent_cap.permissions)  (* Derived ⊆ Parent *)
           /\ next_cap_id <= MaxCapabilityId
           /\ LET derived_cap == [
                  region_start |-> parent_cap.region_start,
                  region_size |-> parent_cap.region_size,
                  owner |-> receiver,  (* Receiver owns derived capability *)
                  permissions |-> derived_perms,
                  capability_id |-> next_cap_id,
                  parent_id |-> parent_cap_id
              ]
              msg == [type |-> "SharedMemory", value |-> 0, cap_id |-> next_cap_id]
              IN
                  /\ memCapabilities' = memCapabilities \cup {derived_cap}
                  /\ next_cap_id' = next_cap_id + 1
                  /\ messageQueues' = [messageQueues EXCEPT ![receiver] = Append(@, msg)]
```

**Rust Implementation:**
```rust
pub fn share_memory(
    &mut self,
    sender: ProcessId,
    receiver: ProcessId,
) -> Result<(usize, usize, PhysAddr), IpcError> {
    // Allocate a physical frame for shared memory
    let frame_addr = crate::memory::allocate_frame()
        .map_err(|_| IpcError::OutOfMemory)?;

    // Create memory region covering the frame
    let region = MemoryRegion::new(
        frame_addr,
        PAGE_SIZE,
        Permissions::READ_WRITE,
    );

    // Create capability for sender with full READ_WRITE permissions
    let sender_cap = MemoryCapability::new(
        region,
        sender,
        Permissions::READ_WRITE,
        frame_addr.as_usize() as u64,  // Capability ID
    );

    // Derive read-only capability for receiver
    // CRITICAL: sender_cap.derive() enforces IsSubsetPerms (READ ⊆ READ_WRITE)
    let receiver_cap = sender_cap.derive(Permissions::READ, receiver)
        .ok_or(IpcError::NoCapability)?;  // Returns None if READ ⊄ READ_WRITE

    // Grant capabilities to both processes
    let sender_idx = self.grant_capability(sender, sender_cap)?;
    let receiver_idx = self.grant_capability(receiver, receiver_cap)?;

    Ok((sender_idx, receiver_idx, frame_addr))
}
```

**Refinement Proof Obligations:**
1. ✅ Allocates new memory region (TLA+ implicitly assumes new frame)
2. ✅ Creates sender capability with full permissions (TLA+ `parent_cap`)
3. ✅ **CRITICAL:** `derive()` enforces `IsSubsetPerms(READ, READ_WRITE)` (line 279)
4. ✅ Derived capability has `owner = receiver` (line 279)
5. ✅ Adds capabilities to `memCapabilities` (via `grant_capability()`)
6. ⚠️ **Gap:** Does NOT send message! Caller must call `send()` separately.
   - Rust splits shared memory creation from message sending
   - TLA+ combines both in one action
   - **Refinement preserved** if caller always calls `send()` after `share_memory()`

**Kani Verification Needed:**
- Verify `MemoryCapability::derive()` enforces `IsSubsetPerms`
- Verify derived capability has correct owner
- Verify no permission escalation

---

#### `Receive` ↔ `receive()`

**TLA+ Specification:**
```tla
Receive(p) ==
    /\ processState[p] = "Running"
    /\ messageQueues[p] # <<>>  (* Non-empty queue *)
    /\ messageQueues' = [messageQueues EXCEPT ![p] = Tail(@)]
    /\ UNCHANGED <<processState, ipcCapabilities, memCapabilities, ...>>
```

**Rust Implementation:**
```rust
pub fn receive(&mut self, pid: ProcessId) -> Result<Option<Message>, IpcError> {
    let process = self.find_process(pid).ok_or(IpcError::ProcessNotFound)?;

    if let Some(msg) = process.queue.dequeue() {
        // Got a message, stay running
        Ok(Some(msg))
    } else {
        // No message, block process
        process.state = ProcessState::Blocked;  // NOT in TLA+ spec!
        Ok(None)
    }
}
```

**Refinement Proof Obligations:**
1. ✅ Dequeues message from queue (line 210)
2. ⚠️ **Extra behavior:** Blocks process if queue empty (line 215)
   - TLA+ spec requires non-empty queue as precondition
   - Rust implementation **allows empty queue** and blocks instead
   - **Refinement-safe:** This is a scheduler interaction (future `Scheduler_IPC.tla`)
3. ❌ **MISSING CRITICAL CHECK:** Does NOT validate capability before using!
   - TLA+ spec comment (line 278-279): "Receiver MUST check IsValidCap() before using"
   - Rust code does NOT check if `msg.cap_id` is revoked
   - **SAFETY VIOLATION** if revocation is implemented without this check

**Immediate Fix Required:**
```rust
pub fn receive(&mut self, pid: ProcessId) -> Result<Option<Message>, IpcError> {
    let process = self.find_process(pid).ok_or(IpcError::ProcessNotFound)?;

    if let Some(msg) = process.queue.dequeue() {
        // CRITICAL: Validate capability is not revoked (TLA+ requirement)
        if msg.cap_id > 0 {  // SharedMemory message
            if self.is_revoked(msg.cap_id) {
                return Err(IpcError::CapabilityNotFound);  // Revoked!
            }
        }
        Ok(Some(msg))
    } else {
        process.state = ProcessState::Blocked;
        Ok(None)
    }
}
```

---

#### `GrantIPCCapability` ↔ **NOT IMPLEMENTED** ❌

**TLA+ Specification:**
```tla
GrantIPCCapability(granter, grantee, target) ==
    /\ processState[granter] = "Running"
    /\ ipcCapabilities' = [ipcCapabilities EXCEPT ![grantee][target] = TRUE]
```

**Rust Implementation:**
**NOT IMPLEMENTED** - IPC capabilities passed as parameter to `send()`.

**Gap:** No explicit capability granting mechanism.

**Workaround:** Caller manages capabilities (assumed correct).

**Future Work:** Add `grant_ipc_capability(grantee, target)` to `IpcSystem`.

---

#### `RevokeMemoryCapability` ↔ **NOT IMPLEMENTED** ❌

**TLA+ Specification:**
```tla
RevokeMemoryCapability(owner, cap_id) ==
    /\ OwnsCap(owner, cap_id)
    /\ revoked' = revoked \cup {cap_id}
```

**Rust Implementation:**
**NOT IMPLEMENTED** - No revocation mechanism.

**Critical Gap:** Spec requires revocation + validity checking at receive time.

**Immediate Action:**
```rust
impl IpcSystem {
    revoked: HashSet<u64>,  // Add to struct

    pub fn revoke_capability(&mut self, owner: ProcessId, cap_id: u64) -> Result<(), IpcError> {
        // Check owner owns the capability
        let process = self.find_process(owner).ok_or(IpcError::ProcessNotFound)?;
        let owns = process.capabilities.iter()
            .any(|cap| cap.as_ref().map_or(false, |c| c.capability_id == cap_id && c.owner == owner));

        if !owns {
            return Err(IpcError::NoCapability);
        }

        self.revoked.insert(cap_id);
        Ok(())
    }

    fn is_revoked(&self, cap_id: u64) -> bool {
        self.revoked.contains(&cap_id)
    }
}
```

---

## 4. Invariant Verification Strategy

### TLA+ Invariants → Kani Harnesses

| TLA+ Invariant | Property | Rust Verification Method | Status |
|----------------|----------|--------------------------|--------|
| `TypeOK` | Type correctness | Rust type system | ✅ By construction |
| `SharedMemoryRequiresCapability` | Messages reference valid cap IDs | Kani harness | ⏳ TO DO |
| `NoPermissionEscalation` | Derived perms ⊆ parent perms | Kani harness on `derive()` | ⏳ TO DO |
| `MemoryIsolation` | Each address owned by ≤ 1 root cap | Page table verification (separate) | ✅ In `Memory_Paging_Safety.tla` |
| `NoRevokedCapabilitiesInMessages` | Receivers validate revoked caps | Kani harness on `receive()` | ❌ NOT IMPLEMENTED |
| `CapabilityOwnershipConsistency` | Only owner can derive | Kani harness | ⏳ TO DO |

---

## 5. Kani Harnesses (TO DO)

### Harness 1: `SharedMemoryRequiresCapability`

**TLA+ Property:**
```tla
\A p \in Process :
    LET queue == messageQueues[p]
    IN \A i \in 1..Len(queue) :
        LET msg == queue[i]
        IN msg.type = "SharedMemory" =>
            /\ msg.cap_id > 0
            /\ msg.cap_id <= MaxCapabilityId
```

**Kani Harness:**
```rust
#[cfg(kani)]
#[kani::proof]
fn verify_shared_memory_requires_capability() {
    let mut queue = MessageQueue::new();
    let msg: Message = kani::any();

    // Assume enqueue succeeded
    kani::assume(queue.enqueue(msg).is_ok());

    // Property: If message type is SharedMemory, cap_id must be valid
    if let Some(dequeued_msg) = queue.dequeue() {
        if dequeued_msg.is_shared_memory() {
            assert!(dequeued_msg.cap_id > 0);
            assert!(dequeued_msg.cap_id <= u64::MAX);  // Adjust to MaxCapabilityId
        }
    }
}
```

---

### Harness 2: `NoPermissionEscalation`

**TLA+ Property:**
```tla
\A child \in memCapabilities :
    child.parent_id # 0 =>
        LET parent == FindCap(child.parent_id)
        IN IsSubsetPerms(child.permissions, parent.permissions)
```

**Kani Harness:**
```rust
#[cfg(kani)]
#[kani::proof]
fn verify_no_permission_escalation() {
    let parent_cap: MemoryCapability = kani::any();
    let derived_perms: Permissions = kani::any();
    let new_owner: ProcessId = kani::any();

    // Property: derive() either succeeds with perms ⊆ parent.perms, or returns None
    if let Some(child_cap) = parent_cap.derive(derived_perms, new_owner) {
        // If derivation succeeded, child permissions must be subset of parent
        assert!(child_cap.permissions().is_subset_of(parent_cap.permissions()));
        assert!(child_cap.owner() == new_owner);
        assert!(child_cap.parent_id() == Some(parent_cap.capability_id()));
    }
    // If derive() returned None, that's also safe (permission escalation prevented)
}
```

---

### Harness 3: `NoRevokedCapabilitiesInMessages` (Receiver Validation)

**TLA+ Property (Comment):**
```tla
\* Receiver MUST check IsValidCap() before using any capability
```

**Kani Harness:**
```rust
#[cfg(kani)]
#[kani::proof]
fn verify_receive_validates_revoked_capabilities() {
    let mut ipc = IpcSystem::new();
    let sender: ProcessId = kani::any();
    let receiver: ProcessId = kani::any();

    kani::assume(ipc.register_process(sender).is_ok());
    kani::assume(ipc.register_process(receiver).is_ok());

    // Sender shares memory, gets capability
    let (sender_idx, receiver_idx, _) = kani::assume_ok(ipc.share_memory(sender, receiver));

    // Sender revokes the capability
    let cap = kani::assume_ok(ipc.get_capability(sender, sender_idx));
    kani::assume(ipc.revoke_capability(sender, cap.capability_id()).is_ok());

    // Receiver tries to use the capability
    let result = ipc.get_capability(receiver, receiver_idx);

    // Property: Accessing revoked capability MUST fail
    assert!(result.is_err() || /* check revoked flag */);
}
```

**Note:** This harness **cannot pass** until revocation is implemented!

---

## 6. Gap Analysis & Action Items

### Critical Gaps (Block Refinement)

1. ❌ **No Revocation Mechanism**
   - **TLA+ requires:** `revoked` set + `IsValidCap()` check at receive time
   - **Rust status:** Not implemented
   - **Action:** Add `revoked: HashSet<u64>` to `IpcSystem`, implement `revoke_capability()`, validate in `receive()`
   - **Priority:** **CRITICAL** (safety gap)

2. ❌ **No Revocation Validation in `receive()`**
   - **TLA+ requires:** Receiver must check capability not revoked before using
   - **Rust status:** `receive()` does NOT check revoked status
   - **Action:** Add `if self.is_revoked(msg.cap_id) { return Err(...) }` to `receive()`
   - **Priority:** **CRITICAL**

### Medium Gaps (Affect Completeness)

3. ⚠️ **No IPC Capability Granting**
   - **TLA+ has:** `GrantIPCCapability` action
   - **Rust status:** Capabilities passed as parameters, no granting mechanism
   - **Action:** Add `grant_ipc_capability(grantee, target)` OR document assumption
   - **Priority:** **MEDIUM**

4. ⚠️ **No Memory Ownership Tracking**
   - **TLA+ has:** `memory_regions[addr] -> cap_id`
   - **Rust status:** Page tables enforce isolation, but no explicit ownership map
   - **Action:** Document that `MemoryIsolation` verified in separate `paging.rs` module
   - **Priority:** **MEDIUM** (informational)

### Minor Gaps (Refinement-Safe)

5. ℹ️ **Extra Behavior: Unblock on Send**
   - **TLA+ spec:** `SendValue` does NOT change `processState`
   - **Rust impl:** `send()` unblocks receiver if blocked (line 198-201)
   - **Refinement:** SAFE (receiver Running → Running is allowed)
   - **Action:** Document as scheduler interaction (future `Scheduler_IPC.tla`)

6. ℹ️ **Extra Behavior: Block on Empty Receive**
   - **TLA+ spec:** `Receive` requires non-empty queue
   - **Rust impl:** `receive()` allows empty queue, blocks process
   - **Refinement:** SAFE (scheduler interaction)
   - **Action:** Document as scheduler interaction

7. ℹ️ **Split `SendSharedMemory` Action**
   - **TLA+ spec:** Single action creates capability + sends message
   - **Rust impl:** `share_memory()` + separate `send()` call
   - **Refinement:** SAFE if caller always pairs them
   - **Action:** Document requirement that `share_memory()` must be followed by `send()`

---

## 7. Action Plan

### Week 1: Critical Gaps

- [ ] **Day 1-2:** Implement revocation
  - Add `revoked: HashSet<u64>` to `IpcSystem`
  - Implement `revoke_capability(owner, cap_id)`
  - Implement `is_revoked(cap_id)`

- [ ] **Day 3:** Add revocation validation to `receive()`
  - Check `if msg.cap_id > 0 && self.is_revoked(msg.cap_id)` before returning message
  - Return `Err(IpcError::CapabilityNotFound)` for revoked capabilities

- [ ] **Day 4-5:** Create Kani harnesses
  - `verify_shared_memory_requires_capability()`
  - `verify_no_permission_escalation()`
  - `verify_receive_validates_revoked_capabilities()`

### Week 2: Documentation & Verification

- [ ] **Day 6-7:** Run Kani harnesses, fix any issues
- [ ] **Day 8-9:** Document IPC capability assumption (or implement granting)
- [ ] **Day 10:** Update this refinement mapping with results
- [ ] **Day 11-12:** Review with TLA+ spec, ensure all invariants covered

---

## 8. Success Criteria

Refinement mapping is **complete** when:

1. ✅ All TLA+ variables have corresponding Rust state (or documented gap)
2. ✅ All TLA+ actions have corresponding Rust functions (or documented gap)
3. ✅ All TLA+ invariants have Kani harnesses (or documented alternative verification)
4. ✅ All critical gaps addressed (revocation implemented)
5. ✅ All Kani harnesses pass
6. ✅ Traceability matrix complete (TLA+ invariants → Rust checks)

---

## References

- TLA+ Spec: `formal/tla/IPC_Memory_Safety.tla`
- Rust Implementation: `catalyst/src/ipc.rs`
- Verified Types: `catalyst-verified/src/lib.rs`
- TLC Verification: 37 min, 46M states, 5 invariants ✅
- Related Specs:
  - `Memory_Paging_Safety.tla` (memory isolation at page table level)
  - `Scheduler_Interrupt_Atomicity.tla` (process state transitions)
  - Future: `Scheduler_IPC.tla` (blocking/unblocking integration)

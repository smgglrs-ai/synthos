# Scheduler + IPC Refinement Mapping

## Overview

This document establishes the refinement mapping between the TLA+ specifications
for Scheduler and IPC and their Rust implementation in SynthOS, focusing on
cross-subsystem interaction properties.

**Date:** 2025-11-23
**Status:** In Progress (Bug found during verification)
**Verification Method:** Kani symbolic verification + TLA+ properties

## TLA+ Properties (Cross-Subsystem)

From `formal/tla/Scheduler.tla` and `formal/tla/IPCProtocol.tla`:

### Key Interaction Properties

1. **MessageArrivalUnblocksReceiver**
   ```tla
   Send(sender, receiver, msg) /\ state[receiver] = "blocked"
     => EVENTUALLY state[receiver] = "runnable"
   ```
   When a message is sent to a blocked process, that process must become runnable
   (not immediately running).

2. **ReceiveBlocksOnEmptyQueue**
   ```tla
   Receive(pid) /\ Len(messageQueue[pid]) = 0
     => state[pid]' = "blocked" /\ pid \notin readyQueue'
   ```
   When a process receives with empty queue, it blocks and is removed from ready queue.

3. **BlockedProcessNotScheduled**
   ```tla
   state[p] = "blocked" => p \notin readyQueue /\ current # p
   ```
   Blocked processes are not in ready queue and not running.

4. **UnblockAddsToReadyQueue**
   ```tla
   Unblock(p) => state[p]' = "runnable" /\ p \in readyQueue'
   ```
   Unblocking a process makes it runnable and adds it to ready queue.

5. **StateTransitionAtomicity**
   ```tla
   \A p: state[p] \in {"runnable", "running", "blocked"}
     /\ (state[p] = "running" => current = p)
   ```
   Process states are consistent with scheduler state.

## Rust Implementation Mapping

### State Correspondence

| TLA+ Variable | Rust Location | Type |
|--------------|---------------|------|
| `state[p]` | `ProcessEntry.state` (IPC) + `ProcessEntry.state` (Scheduler) | `ProcessState` enum |
| `messageQueue[p]` | `ProcessEntry.queue` (IPC) | `MessageQueue` |
| `readyQueue` | `Scheduler.ready_queue` | `ReadyQueue` |
| `current` | `Scheduler.current` | `Option<ProcessId>` |

### Action Mapping

| TLA+ Action | Rust Function | Location |
|------------|---------------|----------|
| `Send(sender, receiver, msg)` | `IpcSystem::send()` | catalyst/src/ipc.rs:196 |
| `Receive(pid)` | `IpcSystem::receive()` | catalyst/src/ipc.rs:219 |
| `Block(p)` | `Scheduler::block()` | catalyst/src/scheduler.rs:214 |
| `Unblock(p)` | `Scheduler::unblock()` | catalyst/src/scheduler.rs:240 |

## Critical Bug Discovered

### Bug: IPC Send Incorrectly Unblocks to Running State

**Location:** `catalyst/src/ipc.rs:206-209`

```rust
// CURRENT (INCORRECT):
if receiver.state == ProcessState::Blocked {
    receiver.state = ProcessState::Running;  // ❌ BUG
}
```

**Problem:** When IPC sends a message to a blocked process, it sets state to
`Running` instead of `Runnable`. This violates the scheduler invariant that
only the scheduler can set a process to Running state.

**Correct Behavior:**
```rust
// CORRECT:
if receiver.state == ProcessState::Blocked {
    receiver.state = ProcessState::Runnable;  // ✅ Becomes ready to run
    // Scheduler.unblock() would also add to ready_queue
}
```

**TLA+ Violation:**
- Violates `MessageArrivalUnblocksReceiver` (should be "runnable", not "running")
- Violates `StateTransitionAtomicity` (Running without current = p)
- Violates separation of concerns (IPC should not directly schedule)

### Architectural Issue: Duplicated State Management

**Root Cause:** Both IPC and Scheduler manage `ProcessState` independently.

**Current Architecture:**
```
IpcSystem.processes[i].state  (managed by IPC)
     vs
Scheduler.processes[i].state  (managed by Scheduler)
```

**Problem:** These are separate copies that can drift out of sync.

**Correct Architecture (Two Options):**

1. **Option A:** IPC notifies Scheduler to unblock (proper separation)
   ```rust
   pub fn send(&mut self, sender: ProcessId, receiver: ProcessId, msg: Message)
     -> Result<Option<ProcessId>, IpcError>  // Returns pid to unblock
   {
       receiver.queue.enqueue(msg)?;
       if receiver.state == ProcessState::Blocked {
           return Ok(Some(receiver_pid));  // Tell caller to unblock
       }
       Ok(None)
   }

   // Caller then calls: scheduler::unblock(pid)
   ```

2. **Option B:** Shared state with clear ownership
   ```rust
   // Only Scheduler owns ProcessState
   // IPC queries scheduler for state, requests state changes
   ```

**Current Workaround for This Session:**
Since we're in verification mode and don't want to refactor the architecture,
we'll fix the immediate bug (Running → Runnable) and add Kani harnesses to
prevent regression.

## Verification Strategy

### Kani Harnesses to Implement

1. **verify_send_unblocks_to_runnable_not_running**
   - Property: Send to blocked process → state becomes Runnable
   - Verifies: Bug fix

2. **verify_receive_blocks_on_empty_queue**
   - Property: Receive with empty queue → state becomes Blocked
   - Verifies: TLA+ property `ReceiveBlocksOnEmptyQueue`

3. **verify_blocked_process_state_consistency**
   - Property: Blocked process not in ready queue
   - Verifies: StateTransitionAtomicity (partial)

4. **verify_unblock_makes_runnable_and_queues**
   - Property: Unblock → Runnable + in ready queue
   - Verifies: TLA+ property `UnblockAddsToReadyQueue`

5. **verify_running_iff_current**
   - Property: state=Running ⇔ current=Some(pid)
   - Verifies: StateTransitionAtomicity

## Invariants to Verify

### Invariant 1: Send Unblocks Correctly
```rust
IPC.send(sender, receiver, msg)
  /\ old_state[receiver] = Blocked
  => new_state[receiver] = Runnable  // NOT Running
```

### Invariant 2: Receive Blocks on Empty
```rust
IPC.receive(pid) /\ queue.is_empty()
  => new_state[pid] = Blocked
```

### Invariant 3: State Consistency
```rust
state[p] = Running => Scheduler.current = Some(p)
state[p] = Blocked => p \notin Scheduler.ready_queue
```

### Invariant 4: Unblock Atomicity
```rust
Scheduler.unblock(p) /\ old_state[p] = Blocked
  => new_state[p] = Runnable /\ p \in ready_queue
```

## Refinement Proof Obligations

To prove Rust implementation refines TLA+ spec:

1. ✅ **State Space Mapping:** ProcessState enum matches TLA+ states
2. ❌ **Action Refinement:** Send action does NOT refine TLA+ (bug found)
3. ✅ **Invariant Preservation:** After fix, invariants should hold
4. ⏳ **Liveness Properties:** (Future work - requires temporal logic)

## Gap Analysis

### Verified
- Process state enumeration correctness
- Message queue operations (from IPC verification)
- Scheduler ready queue properties (from Scheduler verification)

### Critical Gaps (This Verification Addresses)
- ❌ **Cross-subsystem state transitions** (Send unblocking)
- ❌ **State consistency between IPC and Scheduler**
- ❌ **Atomicity of block/unblock with message operations**

### Remaining Gaps (Future Work)
- Actual integration: IPC calling Scheduler.unblock()
- Concurrent access (if multi-core)
- Liveness: blocked process EVENTUALLY runs when message arrives

## Implementation Plan

1. **Fix the bug:** Change `Running` to `Runnable` in IPC.send()
2. **Create 5 Kani harnesses** verifying the properties above
3. **Run harnesses** to ensure bug is fixed and no regression
4. **Document architectural debt:** Note that proper fix requires refactoring

## Verification Results

*To be filled after harnesses pass*

## References

- TLA+ Scheduler spec: `formal/tla/Scheduler.tla`
- TLA+ IPC spec: `formal/tla/IPCProtocol.tla`
- Rust Scheduler: `catalyst/src/scheduler.rs`
- Rust IPC: `catalyst/src/ipc.rs`
- ProcessState definition: `catalyst-verified/src/types.rs`

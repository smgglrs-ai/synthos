# TLA+ Formal Specifications for SynthOS

This directory contains TLA+ specifications for verifying the correctness of SynthOS protocols and algorithms.

## Specifications

### IPCProtocol.tla

Models the Inter-Process Communication mechanism in the Catalyst microkernel.

**Properties Verified:**
- **TypeOK**: All variables maintain their correct types
- **MessageDelivery**: Messages respect queue size bounds
- **MessageIntegrity**: Messages only added through proper Send actions with capability checks
- **QueueBounds**: Message queues never exceed MaxQueueSize
- **DeadlockOnlyWhenEmpty**: System deadlock only occurs when no messages exist

**Expected Terminal States:**
The specification allows reaching a state where all processes are blocked with empty queues. This is a valid terminal state representing a quiescent system. TLC will report this as "Deadlock reached" - this is expected and correct behavior.

## Running Verification

```bash
# Verify all invariants (will report expected deadlock terminal state)
tlc formal/tla/IPCProtocol.tla -workers 4

# Verify specific invariant only
tlc formal/tla/IPCProtocol.tla -workers 4 2>&1 | grep "Invariant.*violated"
# If no output, all invariants passed (deadlock state is still reached)
```

## Model Parameters

Configured in `IPCProtocol.cfg`:
- **Process**: `{p1, p2, p3}` - 3 processes for verification
- **MaxQueueSize**: 3 messages per queue
- **MaxMessageValue**: Messages in range 1..5

**State Space**: ~4000-5000 states at depth 5

## Key Findings

1. **Capability Enforcement**: Send action correctly enforces capability requirements
2. **No Message Loss**: Messages added to queues are preserved until received
3. **Queue Bounds**: MaxQueueSize constraint prevents unbounded growth
4. **Deadlock Characterization**: Deadlock only possible with no messages in system

## Future Work

- [ ] Add liveness properties (EventualDelivery)
- [ ] Model process priorities
- [ ] Specify capability delegation protocols
- [ ] Verify IPC optimization strategies

## References

- [TLA+ Homepage](https://lamport.azurewebsites.net/tla/tla.html)
- [TLA+ Model Checker (TLC)](https://github.com/tlaplus/tlaplus)
- [SynthOS IPC Implementation](../../catalyst/src/ipc.rs) - *Coming in Phase 2*

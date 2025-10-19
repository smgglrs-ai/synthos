# Scheduler TLA+ Specification

This directory contains the formal TLA+ specification for SynthOS's round-robin process scheduler.

## Files

- `Scheduler.tla` - Main TLA+ specification
- `Scheduler.cfg` - TLC model configuration
- `SCHEDULER_README.md` - This file

## Specification Overview

The scheduler specification models a simple round-robin scheduler with time quantum enforcement. It includes:

### State Variables
- `state` - Process state mapping (runnable/running/blocked)
- `current` - Currently running process (or Null)
- `ready_queue` - FIFO queue of runnable processes
- `quantum_remaining` - Time remaining for current process

### Actions
- `Schedule` - Select next process from ready queue
- `Yield` - Current process yields when quantum expires
- `Tick` - Time progress (decrement quantum)
- `Block(p)` - Process blocks (e.g., waiting for IPC)
- `Unblock(p)` - Blocked process becomes runnable

### Verified Safety Properties

✅ **TypeOK** - All variables maintain correct types
✅ **MutualExclusion** - Only one process running at a time
✅ **ReadyQueueInvariant** - Queue contains only runnable processes
✅ **CurrentInvariant** - Current process is running
✅ **NoDuplicatesInQueue** - No duplicate processes in ready queue
✅ **ProcessLocationInvariant** - Process is in exactly one location

### Verified Liveness Properties

✅ **StarvationFreedom** - Every runnable process eventually executes
✅ **Progress** - System makes progress when processes are runnable
✅ **EventualExecution** - Runnable processes eventually run
✅ **QuantumEnforcement** - Running process respects time quantum

## Running Verification

### Prerequisites
```bash
# TLA+ tools must be installed (already done in Phase 1)
which tlc
# Should output: /home/fabiendupont/.local/bin/tlc
```

### Verify Safety and Liveness Properties
```bash
cd formal/tla
tlc -workers 4 Scheduler.tla -config Scheduler.cfg
```

### Expected Output
```
Model checking completed. No error has been found.
283 states generated, 106 distinct states found, 0 states left on queue.
The depth of the complete state graph search is 16.
```

### Configuration Parameters

Edit `Scheduler.cfg` to modify model parameters:

```
CONSTANTS
    Process = {p1, p2, p3}     # Number of processes to model
    MaxTimeQuantum = 5          # Time quantum size
```

**State Space Growth:**
- 3 processes, quantum 5: ~300 states (< 1 second)
- 4 processes, quantum 5: ~2,000 states (< 5 seconds)
- 5 processes, quantum 10: ~100,000 states (< 1 minute)

## Specification Details

### Fairness Assumptions

The specification uses **weak fairness** (WF) for key actions:

```tla
Fairness ==
    /\ WF_vars(Schedule)  \* Scheduling must eventually occur if enabled
    /\ WF_vars(Yield)     \* Yielding must eventually occur if enabled
    /\ WF_vars(Tick)      \* Time must eventually progress if enabled
```

**Weak Fairness Meaning:** If an action is continuously enabled, it will eventually occur.

This ensures:
- Scheduler doesn't skip checking the ready queue
- Time progresses when a process is running
- Processes yield when their quantum expires

### Integration with IPC

The `Block` and `Unblock` actions model IPC interactions:

- **Block(p)**: Process p blocks waiting for a message
  - Transition: `running` → `blocked`
  - Current process becomes Null (triggers scheduling)

- **Unblock(p)**: Process p receives a message
  - Transition: `blocked` → `runnable`
  - Added to end of ready queue

This models the IPC receive operation from `IPCProtocol.tla`.

## Research Contributions

This specification demonstrates:

1. **Hybrid Verification**: Protocol-level (TLA+) verification complementing code-level (Kani) verification
2. **Liveness Properties**: Verification of starvation-freedom in a microkernel scheduler
3. **Compositional Design**: Separation of scheduler mechanism from IPC semantics
4. **Deterministic Foundation**: Time quantum model supports deterministic execution (future work)

## Next Steps

### Phase 2A: Rust Implementation (In Progress)
- Implement scheduler types in `catalyst-verified/`
- Create Kani harnesses for scheduler invariants
- Implement scheduler in `catalyst/src/scheduler.rs`

### Phase 2B: IPC-Scheduler Integration
- Compose `IPCProtocol.tla` and `Scheduler.tla`
- Verify IPC blocking/unblocking interactions
- Prove end-to-end properties

### Phase 2C: Deterministic Scheduling
- Extend specification with logical time
- Replace wall-clock time with instruction counts
- Verify execution reproducibility

## References

See `/home/fabiendupont/Code/github.com/fabiendupont/synthos/docs/SCHEDULER_VERIFICATION_RESEARCH.md` for comprehensive research background.

Key papers:
- Lamport, L. "Specifying Systems" (2002) - Chapter 8: Liveness and Fairness
- Lyons, M. A., et al. "Scheduling-context capabilities" (EuroSys 2018)
- Andronick, J., et al. "Proof of OS scheduling behavior..." (ITP 2016)

---

**Specification Version:** 1.0
**Verification Status:** ✅ All properties verified (106 states, depth 16)
**Last Verified:** October 14, 2025

# SynthOS Claude Configuration

## Project Context
- **Type:** Research OS project with formal verification requirements
- **Language:** Rust (kernel development, unsafe code patterns)
- **Domain:** Operating systems, formal methods, AI optimization
- **Standards:** Academic research documentation, reproducible science

## AI-assisted Research Enhancement
- **Data freshness:** Learning cutoff requires internet research for current state
- **Information provability:** All claims need verifiable external references
- **Research grounding:** Connect to ArXiv, conferences, peer-reviewed sources
- **Innovation mandate:** Challenge legacy approaches, explore novel solutions

## SynthOS-Specific Commands
```bash
# Build & Test
cargo build --workspace                    # Build kernel (catalyst, interfaces, monomers)
./build-bootloader-runner.sh               # Build bootloader tool (host binary)
cargo test --workspace                     # Run tests
./bootloader-runner/target/release/bootloader-runner <kernel> --run  # Boot in QEMU

# Build System Notes
# - Workspace uses custom target (x86_64-synthos-catalyst.json) with build-std
# - bootloader-runner is excluded from workspace (needs host std library)
# - Build script copies bootloader-runner to /tmp to escape parent .cargo/config.toml

# Formal Verification
./run-kani.sh                                   # Run all Kani harnesses (53 total)
./run-kani.sh --harness verify_exit_code_uniqueness  # Run specific harness
# Note: Use run-kani.sh script (not direct cargo kani) to avoid build-std conflict
tlc -workers 4 formal/tla/IPCProtocol.tla -config formal/tla/IPCProtocol.cfg      # TLA+ IPC verification
tlc -workers 4 formal/tla/Scheduler.tla -config formal/tla/Scheduler.cfg          # TLA+ Scheduler verification

# Performance Analysis
cargo bench --workspace
perf stat qemu-system-x86_64 -kernel target/synthos.bin
rdmsr 0x38f  # PMU counters for deterministic measurement

# Documentation
cd docs && mdbook build && mdbook serve
```

## Project Architecture
- **Microkernel Pattern:** Catalyst (core) + Monomers (services) + Polymer (composition)
- **Naming Convention:** Polymer chemistry metaphors throughout codebase
- **Verification Separation:** Clear boundaries between verified/unverified code
- **Capability Model:** Document all interface capabilities and constraints

## Current Status
- **Phase:** Phase 2 Process Scheduler - **COMPLETE** ✅
- **Focus:** Round-robin scheduler ✅, TLA+ fairness verification ✅, multi-process testing ✅
- **Recent Progress:** Scheduler working! 4-process round-robin test passing in QEMU
- **Next Milestone:** Phase 3 - Memory management and IPC-scheduler integration
- **Key Decisions:** Post-quantum crypto, deterministic execution, custom binary format

## Build Status (as of 2025-10-19)
- **Rust Toolchain:** Nightly with custom target + build-std ✅
- **Dependencies:** All workspace dependencies resolved ✅
- **Core Modules:** Catalyst, catalyst-verified, interfaces, memory monomer ✅
- **Compilation:** Workspace builds successfully ✅
- **Bootloader:** bootloader-runner builds via script ✅
- **QEMU Boot:** Kernel boots and runs successfully ✅
- **Kani Verification:** 53 harnesses passing - all core components verified (ExitCode, ProcessId, Capability, Message, ProcessState, SchedulerDecision, Permissions, MemoryRegion, MemoryCapability, PageFrameAllocator, Address types) ✅
- **TLA+ Specs:** IPC protocol (5 invariants) ✅ + Scheduler (10 properties: 6 safety, 4 liveness) ✅
- **IPC Implementation:** Ping-pong test passing in kernel ✅
- **Scheduler Implementation:** Round-robin with time quantum enforcement ✅
- **Multi-Process Test:** 4 processes (P0, P1, P2, P3) scheduled fairly ✅
- **Next:** Memory management, IPC-scheduler integration, capability delegation

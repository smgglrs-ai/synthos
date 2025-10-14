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
cargo kani -p catalyst-verified                 # Run all Kani harnesses
cargo kani -p catalyst-verified --harness verify_exit_code_uniqueness  # Specific harness
tlc formal/tla/IPCProtocol.tla -workers 4      # TLA+ model checking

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
- **Phase:** Phase 1 Foundation (Epoch 1 - The Foundry) - **COMPLETE** ✅
- **Focus:** Build system ✅, VM testing ✅, formal verification framework ✅, IPC implementation ✅
- **Recent Progress:** End-to-end IPC working! Ping-pong test passing in QEMU
- **Next Milestone:** Phase 2 - Expand to multi-process architecture with scheduling
- **Key Decisions:** Post-quantum crypto, deterministic execution, custom binary format

## Build Status (as of 2025-10-14)
- **Rust Toolchain:** Nightly with custom target + build-std ✅
- **Dependencies:** All workspace dependencies resolved ✅
- **Core Modules:** Catalyst, catalyst-verified, interfaces, memory monomer ✅
- **Compilation:** Workspace builds successfully ✅
- **Bootloader:** bootloader-runner builds via script ✅
- **QEMU Boot:** Kernel boots and runs successfully ✅
- **Kani Verification:** 14 harnesses passing (ExitCode, ProcessId, Capability, Message) ✅
- **TLA+ Specs:** IPC protocol specification complete (5 invariants verified) ✅
- **IPC Implementation:** Ping-pong test passing in kernel ✅
- **Next:** Process scheduler and memory management

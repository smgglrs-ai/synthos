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
cargo build --target x86_64-unknown-none
cargo test --workspace
qemu-system-x86_64 -kernel target/synthos.bin

# Formal Verification
kani --harness verify_ipc_safety
tla+ check ipc_protocol.tla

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
- **Phase:** Phase 1 Foundation (Epoch 1 - The Foundry) - **IN PROGRESS**
- **Focus:** Build system ✅, VM testing 🚧, formal verification framework
- **Recent Progress:** Kernel builds successfully, all core modules compile
- **Next Milestone:** QEMU boot testing and bootloader integration
- **Key Decisions:** Post-quantum crypto, deterministic execution, custom binary format

## Build Status (as of 2025-09-20)
- **Rust Toolchain:** Nightly configured with x86_64-unknown-none target ✅
- **Dependencies:** All workspace dependencies resolved ✅
- **Core Modules:** Catalyst, interfaces, memory, IPC, capabilities, scheduler ✅
- **Compilation:** Clean build with warnings only ✅
- **Next:** Bootloader setup and QEMU integration

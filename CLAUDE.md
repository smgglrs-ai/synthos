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
- **Phase:** Phase 3 Memory & IPC Integration - **COMPLETE** ✅
- **Sub-phases:**
  - 3B: Verified Memory Allocator ✅
  - 3C: x86-64 Page Table Management ✅
  - 3D: TLA+ Verification for Page Tables ✅
  - 3E: Capability-Based Memory Protection ✅
  - 3F+3G: TLA+ specs for MemoryCapability and PageTable ✅
  - 3H: Compose IPC+Scheduler TLA+ specs (optional, skipped)
  - 3I: Kani verification expansion (53 harnesses) ✅
  - 3J: IPC-Memory Integration with shared memory ✅
- **Recent Progress:** Zero-copy shared memory IPC working with capability-based security!
- **Next Milestone:** Phase 4 - User processes (ELF loading, syscalls, user/kernel mode)
- **Key Decisions:** Post-quantum crypto, deterministic execution, custom binary format

## Build Status (as of 2025-10-28)
- **Rust Toolchain:** Nightly with custom target + build-std ✅
- **Dependencies:** All workspace dependencies resolved ✅
- **Core Modules:** Catalyst, catalyst-verified, interfaces, memory monomer ✅
- **Compilation:** Workspace builds successfully ✅
- **Bootloader:** bootloader-runner builds via script ✅
- **QEMU Boot:** Kernel boots and runs successfully ✅
- **Kani Verification:** 53 harnesses passing - all core components verified (ExitCode, ProcessId, Capability, Message, ProcessState, SchedulerDecision, Permissions, MemoryRegion, MemoryCapability, PageFrameAllocator, Address types) ✅
- **TLA+ Specs:** IPC protocol (5 invariants) ✅ + Scheduler (10 properties: 6 safety, 4 liveness) ✅ + MemoryCapability ✅ + PageTable ✅
- **Test Suite:** 6 tests passing (memory allocator, IPC ping-pong, scheduler round-robin, page table translation, capability paging, shared memory IPC) ✅
- **Shared Memory IPC:** Zero-copy data transfer with capability-based permission enforcement ✅
- **Next:** User processes with ELF loading and syscall interface

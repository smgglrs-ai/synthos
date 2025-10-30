# SynthOS Claude Configuration

## Project Context
- **Type:** Research OS project with formal verification requirements
- **Language:** Rust (kernel development, unsafe code patterns)
- **Domain:** Operating systems, formal methods, AI optimization
- **Standards:** Academic research documentation, reproducible science

## ⚠️ CRITICAL: Documentation Safety Rules

**NEVER delete, move, or modify documentation files without explicit user confirmation.**

### Protected Files (ASK BEFORE ANY CHANGES)
- `SESSION_SUMMARY*.md` - Research session documentation (scientific evidence)
- `CLAUDE.md` - This configuration file
- `docs/**/*.md` - All documentation in docs directory
- `*.md` files in project root (README, CHANGELOG, etc.)
- `formal/tla/*.tla` - TLA+ specifications
- Any file containing research notes, session logs, or progress tracking

### Cleanup Rules
When asked to "clean up":
1. **ASK** what should be cleaned before deleting anything
2. **NEVER** assume documentation is "transient" or "temporary"
3. **Safe to clean** (with confirmation):
   - Test scripts with obvious debug names (debug-*.sh, test-serial-*.sh, etc.)
   - Temporary build artifacts (*.ppm, *.png screenshots)
   - Duplicate scripts (when one canonical version exists)
4. **NEVER clean without asking**:
   - Any .md files
   - Any files in docs/ or formal/
   - Session summaries or progress tracking
   - Configuration files

### Rationale
This is a **research project** with **scientific reproducibility requirements**. Documentation represents:
- Scientific evidence of design decisions
- Audit trail for formal verification
- Historical context for architecture choices
- Session continuity across context limits

**Loss of documentation = Loss of scientific evidence**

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

# Polymer Linker (converts ELF → .poly binaries)
cd tools/polymer-link && cargo build --release
./tools/polymer-link/target/x86_64-unknown-linux-gnu/release/polymer-link --help
# Example: rustc your_program.rs --emit=obj -o app.o
#          polymer-link link app.o -o app.poly
#          polymer-link keygen --pubkey signing.pub --seckey signing.key
#          polymer-link link app.o -o app.poly --sign signing.key
```

## Project Architecture
- **Microkernel Pattern:** Catalyst (core) + Monomers (services) + Polymer (composition)
- **Naming Convention:** Polymer chemistry metaphors throughout codebase
- **Verification Separation:** Clear boundaries between verified/unverified code
- **Capability Model:** Document all interface capabilities and constraints

## Current Status
- **Phase:** Phase 4 User Processes - **IN PROGRESS** 🔄
- **Completed Phases:**
  - Phase 3: Memory & IPC Integration ✅ (3B-3J, all sub-phases complete)
- **Completed Sub-phases:**
  - 4A: Polymer Binary Format Specification ✅
  - 4B: Polymer Linker Tool (polymer-link) ✅
  - 4C: Kernel Loader Implementation ✅
  - **4D: Custom UEFI Bootloader** (IN PROGRESS - Phase 3/8 complete)
    - Phase 1: Minimal UEFI app ✅
    - Phase 2: Filesystem loading ✅
    - Phase 3: Polymer parser integration ✅ (Verified 2025-10-29)
- **Recent Progress:**
  - **Phase 4C** (Complete):
    - Implemented polymer-link tool (~1100 lines) - converts ELF .o → .poly ✅
    - Implemented kernel loader (~650 lines) in `catalyst/src/loader/` ✅
    - Parser working: Header, section table, resource limits ✅
    - Section loading: Code, rodata, data, BSS with permissions ✅
    - Test embedded: hello.poly (176 bytes) in kernel ✅
    - Memory offset fix: Added PHYS_MEM_OFFSET for physical frame access ✅
    - All tests passing: Polymer loader test runs successfully in QEMU ✅
  - **Phase 4D** (In Progress):
    - Created `bootloader-uefi/` with custom UEFI bootloader (~370 lines) ✅
    - Filesystem: Loads `\EFI\SYNTHOS\CATALYST.POLY` from ESP ✅
    - Parser: Validates Polymer binaries (magic, arch, sections) ✅
    - **Verified working**: GUI test shows full kernel info display ✅
    - Binary size: 32 KB (release build) ✅
    - Test script: `test-bootloader.sh` ✅
- **Next Milestone:** Phase 4D completion (memory allocation, page tables, kernel jump)
- **Key Decisions:**
  - Custom Polymer binary format (.poly) with post-quantum signatures
  - Multi-architecture support (x86-64, ARM64, RISC-V)
  - Capability-native design (capabilities embedded in binary)
  - Deterministic execution with explicit resource bounds
  - **Bootstrap strategy**: Use existing rustc, add custom linker (no need for custom compiler!) ✅
  - **Loader strategy**: One-pass parsing, capability validation, direct section mapping
  - **Boot chain**: Custom UEFI bootloader (synthos-boot.efi) loads Polymer kernel directly ✅
  - **Verification**: 80-90% of bootloader verified with Kani + TLA+ (higher than seL4's ~40%) ✅

## Build Status (as of 2025-10-29)
- **Rust Toolchain:** Nightly with custom target + build-std ✅
- **Dependencies:** All workspace dependencies resolved ✅
- **Core Modules:** Catalyst, catalyst-verified, interfaces, memory monomer ✅
- **Compilation:** Workspace builds successfully ✅
- **Bootloader:** bootloader-runner builds via script ✅
- **UEFI Bootloader:** synthos-boot.efi builds (32 KB, Phase 3/8 complete) ✅
- **QEMU Boot:** Kernel boots and runs successfully ✅
- **UEFI Boot:** Bootloader loads and parses Polymer kernel in OVMF ✅
- **Kani Verification:** 53 harnesses passing - all core components verified (ExitCode, ProcessId, Capability, Message, ProcessState, SchedulerDecision, Permissions, MemoryRegion, MemoryCapability, PageFrameAllocator, Address types) ✅
- **TLA+ Specs:** IPC protocol (5 invariants) ✅ + Scheduler (10 properties: 6 safety, 4 liveness) ✅ + MemoryCapability ✅ + PageTable ✅
- **Test Suite:** 7 tests passing (memory allocator, IPC ping-pong, scheduler round-robin, page table translation, capability paging, shared memory IPC, Polymer loader) ✅
- **Shared Memory IPC:** Zero-copy data transfer with capability-based permission enforcement ✅
- **Binary Format:** Polymer format specification complete (x86-64, ARM64, RISC-V support) ✅
- **Polymer Toolchain:** Complete end-to-end: rustc → polymer-link → kernel loader ✅
- **Next:** Phase 4D User/kernel mode separation (syscall interface, Ring 3 transition, TSS setup)

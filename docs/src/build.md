# Build System

> **Status:** ✅ **CURRENT** - This describes the working build system for Phase 1.

SynthOS uses Cargo workspace with custom targets for bare-metal kernel development.

## Prerequisites (Current)

**Required:**
- Rust nightly toolchain
- QEMU for testing and development

**Optional (Future phases):**
- TLA+ tools for protocol verification (Phase 5)
- Kani-verifier for code verification (Phase 5)
- MSR-tools for deterministic hardware configuration (Phase 5)

## Build Commands (Phase 1)

### ✅ Basic Build
```bash
# Build the kernel with custom target (requires nightly)
cargo +nightly build

# Build specific workspace member
cargo +nightly build -p catalyst
cargo +nightly build -p memory-monomer

# Run workspace tests (host environment)
cargo test --workspace --target x86_64-unknown-linux-gnu
```

### ✅ QEMU Testing
```bash
# Quick QEMU test
./run.sh

# Full bootloader test
./test-kernel.sh

# Alternative bootloader method
./run-bootloader-0.11.sh
```

### ⏳ Future: Verification (Phase 5)
```bash
# Formal verification with Kani (planned)
kani --harness verify_ipc_safety

# Protocol verification with TLA+ (planned)
tla+ check ipc_protocol.tla
```

### ⏳ Future: Performance Testing (Phase 3)
```bash
# Benchmark suite (planned)
cargo bench --workspace

# Performance profiling with QEMU (planned)
perf stat qemu-system-x86_64 -kernel target/x86_64-synthos-catalyst/debug/catalyst

# Read performance counters (planned)
rdmsr 0x38f
```

## Target Configuration

SynthOS uses a custom target specification for bare-metal x86_64 development:

**Current Target:** `x86_64-synthos-catalyst.json`
- Bare-metal x86_64 with no standard library
- Soft-float (no SSE/AVX) for deterministic execution
- Custom linker configuration for kernel development

**Location:** `x86_64-synthos-catalyst.json` in project root

## Helper Scripts

The project includes several helper scripts for development:

- **`run.sh`** - Quick QEMU test with serial output
- **`test-kernel.sh`** - Comprehensive kernel testing
- **`run-bootloader-0.11.sh`** - Bootloader integration test

## Continuous Integration (Future)

The build system is designed to support:
- ⏳ Automated testing on multiple architectures
- ⏳ Formal verification in CI pipeline (Phase 5)
- ⏳ Performance regression detection (Phase 3)
- ✅ Documentation generation and publishing
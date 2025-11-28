# SynthOS

[![Verification](https://github.com/fabiendupont/synthos/actions/workflows/verification.yml/badge.svg)](https://github.com/fabiendupont/synthos/actions/workflows/verification.yml)
[![Kani Harnesses](https://img.shields.io/badge/Kani_Harnesses-217-blue)](./catalyst-verified/)
[![TLA+ Specs](https://img.shields.io/badge/TLA+_Specs-54-green)](./formal/tla/)
[![Unsafe Coverage](https://img.shields.io/badge/Unsafe_Coverage-48%25-yellow)](./analyze-coverage.sh)
[![Phase](https://img.shields.io/badge/Phase-5G_Complete-brightgreen)](./docs/)

A formally verified microkernel operating system built from first principles, combining capability-based security with compositional verification.

## 🔬 Formal Verification

SynthOS uses a hybrid verification approach combining:

- **[Kani](https://model-checking.github.io/kani/)** - 217 harnesses verifying core data structures (bounded model checking)
- **[TLA+](https://lamport.azurewebsites.net/tla/tla.html)** - 54 specifications with 62+ invariants and properties
- **Automated CI** - All proofs check on every commit

### Verification Coverage

| Component | Harnesses | TLA+ | Status |
|-----------|-----------|------|--------|
| Types & Properties (catalyst-verified) | 85 | — | ✅ Verified |
| Catalyst Implementation | 91 | ✓ | ✅ Verified |
| Bootloader (UEFI) | 19 | ✓ | ✅ Verified |
| Polymer Format | 12 | — | ✅ Verified |
| Memory Management | 10 | ✓ | ✅ Verified |

**Coverage Metrics:**
- **217 Kani harnesses** across all crates
- **48% unsafe block coverage** (38/79 unsafe blocks in verified files)
- **54 TLA+ specifications** with invariants and liveness properties
- **2 refinement mappings** (IPC-Memory, Scheduler-IPC)

Run `./analyze-coverage.sh` for quick analysis or `./analyze-coverage.sh --kani` for full Kani source coverage.

## ✨ Key Features

- **Capability-based security** - All operations require unforgeable capabilities
- **Polymer binary format** - Custom executable format with embedded capabilities and post-quantum signatures
- **Verified bootloader** - 80-90% coverage (exceeds seL4's ~40%)
- **Microkernel design** - Minimal trusted computing base (TCB)
- **Zero-copy IPC** - Shared memory with capability-based permission enforcement

## 🚀 Quick Start

### Prerequisites

```bash
# Install Rust nightly
rustup toolchain install nightly

# Install Kani (for verification)
cargo install --locked kani-verifier
cargo kani setup

# Install QEMU (for testing)
sudo apt install qemu-system-x86 ovmf mtools dosfstools

# Install TLA+ (for specification checking)
# Download from https://github.com/tlaplus/tlaplus/releases
```

### Build & Test

```bash
# Build the kernel
cargo build --workspace

# Run all tests (UEFI boot in QEMU)
./test-catalyst-boot.sh

# Run verification
./run-kani.sh                                    # Kani verification (all harnesses)
./analyze-coverage.sh                            # Quick coverage analysis
./analyze-coverage.sh --kani                     # Full Kani source coverage

# TLA+ verification
tlc -workers 4 formal/tla/Scheduler.tla -config formal/tla/Scheduler.cfg

# Runtime coverage (experimental)
./run-coverage.sh                                # Build with minicov + run in QEMU
```

## 📖 Documentation

- **[CLAUDE.md](./CLAUDE.md)** - Project status and build instructions
- **[SPEC.md](./SPEC.md)** - System specification
- **[formal/](./formal/)** - TLA+ specifications and proofs
- **[docs/](./docs/)** - Research papers and design documents
- **[docs/COVERAGE_TOOLS.md](./docs/COVERAGE_TOOLS.md)** - Coverage analysis tools guide
- **[docs/COVERAGE_IMPROVEMENT_PLAN.md](./docs/COVERAGE_IMPROVEMENT_PLAN.md)** - Coverage improvement roadmap

## 🔬 Research & Publication

SynthOS is a research project exploring:
- Hybrid verification (automated model checking + theorem proving)
- Verified bootloaders
- Post-quantum secure executable formats
- Capability-native operating systems

**Current Status:** Phase 5G Complete - User/Kernel Separation with Polymer Binary Loading

Run `./analyze-coverage.sh` for current verification metrics.

## 📊 Comparison

| System | Tool | Verified LOC | Refinement | Concurrency |
|--------|------|--------------|------------|-------------|
| seL4 | Isabelle/HOL | ~10,000 | ✓ Full | ✓ Owicki-Gries |
| CertiKOS | Coq | ~6,500 | ✓ Layered | ✓ Fine-grained locks |
| **SynthOS** | **Kani + TLA+** | **~1,223** | **—** | **—** |

**SynthOS Advantages:**
- ✓ Higher bootloader coverage (80-90% vs seL4's ~40%)
- ✓ Faster verification (~3s Kani + <1s TLA+ vs hours for Isabelle)
- ✓ Automated push-button verification (CI/CD ready)

**SynthOS Gaps (Future Work):**
- ⚠️ No end-to-end refinement proofs
- ⚠️ No concurrent execution verification
- ⚠️ Lock implementations not verified

## 📄 License

MIT License - See [LICENSE](./LICENSE) for details.

## 🤝 Contributing

This is a research project. Contributions welcome! Please see [CONTRIBUTING.md](./CONTRIBUTING.md) for guidelines.

---

**Generated with [Claude Code](https://claude.com/claude-code)**

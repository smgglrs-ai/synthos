# SynthOS

[![Verification](https://github.com/smgglrs-ai/synthos/actions/workflows/verification.yml/badge.svg)](https://github.com/smgglrs-ai/synthos/actions/workflows/verification.yml)
[![Kani Harnesses](https://img.shields.io/badge/Kani_Harnesses-1,309-blue)](./docs/content/docs/verification/kani-proofs.md)
[![TLA+ Specs](https://img.shields.io/badge/TLA+_Specs-53-green)](./formal/tla/)
[![Verus Proofs](https://img.shields.io/badge/Verus_Proofs-317-purple)](./verus-verified/)

A formally verified microkernel operating system built from first principles, combining capability-based security with three-layer compositional verification (Verus, Kani, TLA+).

## Design Philosophy

SynthOS is governed by six axioms:

1. **Provability** — Correctness is proven with machine-checked proofs, not just tested.
2. **Minimalism** — The kernel (Catalyst) is the smallest possible trusted computing base; drivers and filesystems run in user space.
3. **Capabilities** — No process has ambient authority; all resource access requires explicit, unforgeable capability tokens.
4. **Intent** — Processes declare their allowed behavior in a manifest; the kernel enforces it.
5. **Structured Communication** — Native IPC uses strongly-typed structured data, not unstructured byte streams.
6. **Cross-disciplinary** — Research principles from biology, physics, and mathematics before defaulting to established CS patterns.

## What It Does

SynthOS boots to a graphical desktop with tiling/floating/fullscreen window management, mouse and keyboard input, login, shell, NVMe storage, igb networking, and 14 user-space servers — all capability-secured with post-quantum signatures (ML-DSA-44).

**Kernel (Catalyst):** 36K lines of Rust (36,334 in `catalyst/src` at HEAD). 36 syscalls covering process management, real-time scheduling, IPC, memory, capabilities, I/O, filesystem. Preemptive SMP scheduler. Demand paging. MSI-X interrupts.

**User space:** 14 monomers (GPU driver, compositor, desktop session, console, storage server, network driver, input router, shell, login, credential store, policy server, CTP server, keyboard driver, mouse driver). 6 user programs.

## Formal Verification

Three complementary verification methods with a compositional contract registry:

| Method | Tool | Coverage | What it proves |
|--------|------|----------|----------------|
| **Deductive** | [Verus](https://verus-lang.github.io/verus/) | 317 spec/proof functions (the debt-gate count: 216 inline in `catalyst-verified` + 101 in `verus-verified`) | Properties hold for ALL inputs (unbounded) |
| **Bounded** | [Kani](https://model-checking.github.io/kani/) | 1,309 proof harnesses (the debt-gate count; basis in [kani-proofs.md](./docs/content/docs/verification/kani-proofs.md)) | Corner cases up to bounded input sizes |
| **Protocol** | [TLA+](https://lamport.azurewebsites.net/tla/tla.html) | 53 specs, 65 configs | Concurrent protocols, state machines |

**Verified subsystems:** page frame allocator, typed pool allocator (thermodynamics-inspired), IPC, scheduler, paging, capabilities, sessions, IFC labels, compositor blend, CTP protocol, service graph, shared memory, interrupt forwarding, MSI-X, TLB shootdown, virtio-GPU, display protocol, preemption, sleep/wake.

**Contract registry** (`formal/contracts/registry.yaml`): assume-guarantee chains across 6 layers, from frame allocator to display pipeline.

### Build & Verify

```bash
# Clone with the Verus submodule (pinned at third_party/verus):
git clone --recurse-submodules <repo-url>
# ...or in an existing checkout:
git submodule update --init

# Build
cargo build --workspace
cd bootloader-uefi && cargo build --release && cd ..

# Test
./scripts/test-catalyst-boot.sh --headless    # QEMU boot test (expects exit 33)
./scripts/run-tests.sh                        # Unit tests

# Verify
./scripts/run-kani.sh                         # Kani (1,309 harnesses)
./scripts/run-verus.sh                        # Verus (317 spec/proof fns)
cd formal/tla && tlc -workers auto Scheduler_Interrupt_Atomicity.tla \
  -config Scheduler_Interrupt_Atomicity.cfg   # TLA+ (one spec)
```

### Prerequisites

```bash
# Rust nightly (pinned in rust-toolchain.toml)
rustup toolchain install nightly-2026-12-21

# QEMU + UEFI firmware
sudo apt install qemu-system-x86 ovmf mtools dosfstools

# Kani (bounded model checking)
cargo install --locked kani-verifier@0.67.0 && cargo kani setup

# Verus (deductive verification) — optional, see scripts/run-verus.sh
# TLA+ (protocol verification) — install tla2tools.jar
```

## Architecture

```
UEFI firmware → synthos-boot.efi → catalyst.poly → user programs (.poly)
```

| Component | Description |
|-----------|-------------|
| **Catalyst** | Microkernel: scheduler, IPC, paging, syscalls, interrupts (36K lines) |
| **catalyst-verified** | Pure safe Rust: verified algorithms with inline Verus specs (18K lines) |
| **Polymer format** | Custom binary format with ML-DSA-44 post-quantum signatures |
| **libsynthos** | User-space syscall wrapper library (4.6K lines) |
| **Monomers** | 14 user-space servers (11K lines) |
| **libdatapath** | Verified packet processing library (1.9K lines) |

## Documentation

The documentation site is built with [Zola](https://www.getzola.org/):

```bash
cd docs && zola build    # Build docs
cd docs && zola serve    # Local preview at http://127.0.0.1:1111
```

- [Architecture](./docs/content/docs/architecture/) — boot chain, components, design principles, sessions
- [Kernel](./docs/content/docs/kernel/) — scheduler, IPC, paging, capabilities
- [Security](./docs/content/docs/security/) — capability model, IFC labels, manifests
- [Verification](./docs/content/docs/verification/) — Kani, Verus, TLA+ coverage
- [Development](./docs/content/docs/development/) — building, testing, adding monomers

## License

MIT License — See [LICENSE](./LICENSE) for details.

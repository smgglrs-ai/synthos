+++
title = "Building"
weight = 10
+++

SynthOS builds from three separate workspaces: the kernel workspace (Catalyst and supporting crates), the UEFI bootloader, and the polymer-link host tool. Each has its own build configuration.

## Prerequisites

**Rust nightly toolchain.** The project pins its toolchain in `rust-toolchain.toml`:

```toml
[toolchain]
channel = "nightly-2026-12-21"
components = ["rust-src", "clippy", "rustfmt"]
targets = ["x86_64-unknown-none"]
```

The `rust-src` component is required because the kernel uses `build-std` to compile `core`, `alloc`, and `compiler_builtins` from source for the custom target.

**Refresh policy** (adopted SYNTHOS-090, 2026-12-22): the nightly pin is
bumped monthly or per-arc-boundary, whichever comes first. Each cycle:
bump, full validation ladder (builds, host tests, gauntlets, Verus,
Kani spot-check), re-baseline. Frequent small bumps keep the
churn-fallout debt from accumulating — the rationale and the
stable-feasibility analysis live in `docs/TOOLCHAIN_AUDIT.md`.
The Kani line item of the ladder runs at Tier 2 (the full parallel
sweep of the verification-tier policy — `docs/VERIFICATION_TIERS.md`,
`scripts/kani-tier2.sh`); at parallel wall it no longer dominates
the cycle's cost.

**System packages.** The boot test script requires:

- `qemu-system-x86_64` -- boot testing and development
- OVMF firmware (`/usr/share/edk2/ovmf/OVMF_CODE.fd` or equivalent)
- `mtools` -- FAT filesystem manipulation for ESP images
- `dosfstools` -- creating FAT32 partitions

On Fedora:

```bash
sudo dnf install qemu-system-x86-core edk2-ovmf mtools dosfstools
```

**`as` (binutils)** is also required by the commit gate's example-ELF
prebuild (`sudo dnf install binutils` on Fedora).

## The commit gate

Commits are gated by the tracked `.githooks/pre-commit` hook (the org's
tool-gating ruling) — set it up once per clone:

```bash
git config core.hooksPath .githooks
```

The gate mirrors the CI set: `./scripts/fmt-all.sh --check` on every
commit, and — when Rust sources or manifests are staged — the clippy
job's exact steps (polymer-link prebuild, example-ELF prebuild,
`cargo clippy --workspace --no-deps -- -D warnings` under build-std),
plus actionlint on staged workflow YAML. Everything runs under the
`rust-toolchain.toml` pins (the hook forces the rustup shims ahead of
any ambient cargo, which ignores the pins). The Kani/TLA+/boot
batteries stay CI-class — Kani never runs on the laptop. `--no-verify`
is forbidden; a missing tool fails the gate closed.

## Custom target

The kernel targets `x86_64-synthos-catalyst.json`, a bare-metal x86_64 specification in the project root. Key properties:

- No standard library (`"std": false`)
- Soft-float (SSE/AVX disabled) for deterministic execution
- Static relocation model (no PIC)
- Panic strategy: abort
- Linker: `rust-lld` with GNU-LLD flavor
- Stack probes: inline

The `.cargo/config.toml` configures this as the default target and enables `build-std`:

```toml
[build]
target = "x86_64-synthos-catalyst.json"

[unstable]
build-std = ["core", "compiler_builtins", "alloc"]
build-std-features = ["compiler-builtins-mem"]
json-target-spec = true
```

## Building the kernel workspace

The main workspace includes `catalyst` (the microkernel), `catalyst-verified` (pure safe Rust verified algorithms), `interfaces` (shared types), `polymer-verify`, and `libdatapath`.

```bash
cargo build --workspace
```

To build only the kernel binary:

```bash
cargo build -p catalyst
```

The output lands in `target/x86_64-synthos-catalyst/debug/catalyst`.

### Kernel log levels

Catalyst supports compile-time log levels with zero overhead when disabled:

```bash
# Default: Info + Error only
cargo build -p catalyst

# Debug: adds hardware setup details
cargo build -p catalyst --features debug-log

# Trace: adds per-event traces (context switches, etc.)
cargo build -p catalyst --features trace-log
```

The `trace-log` feature implies `debug-log`.

## Building the bootloader

The UEFI bootloader lives in `bootloader-uefi/` and is a separate Cargo workspace. Build it from its own directory:

```bash
cd bootloader-uefi && cargo build --release
```

The output is a PE/COFF UEFI application at:

```
bootloader-uefi/target/x86_64-unknown-uefi/release/synthos-boot.efi
```

## Building polymer-link

The polymer-link tool converts ELF binaries to the Polymer format (`.poly`). It is also a separate workspace:

```bash
cd tools/polymer-link && cargo build --release
```

The binary is at:

```
tools/polymer-link/target/x86_64-unknown-linux-gnu/release/polymer-link
```

See [Polymer format](@/docs/development/polymer-format.md) for usage.

## Release profile

The workspace `Cargo.toml` configures release builds with LTO and single codegen unit:

```toml
[profile.release]
panic = "abort"
lto = true
codegen-units = 1
```

Development builds also use `panic = "abort"` and optimize dependencies at level 2:

```toml
[profile.dev]
panic = "abort"

[profile.dev.package."*"]
opt-level = 2
```

## Full boot test

The `test-catalyst-boot.sh` script builds everything, assembles a UEFI-bootable ESP image, and boots it in QEMU:

```bash
./scripts/test-catalyst-boot.sh --headless
```

This builds polymer-link, the kernel, converts to `.poly`, builds the bootloader, creates an ESP image, and boots in QEMU. A successful boot exits with code 33 (via `isa-debug-exit`). See [Testing](@/docs/development/testing.md) for details.

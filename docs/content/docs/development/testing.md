+++
title = "Testing"
weight = 20
+++

SynthOS testing spans unit tests on the host, full-system boot tests in QEMU, and formal verification with Kani and Verus.

## Boot testing

The primary integration test boots the full system -- bootloader, kernel, and user programs -- in QEMU:

```bash
./scripts/test-catalyst-boot.sh --headless
```

### What the script does

1. Builds polymer-link, the kernel, and the bootloader (skip with `--no-build`)
2. Converts the kernel ELF to `catalyst.poly` (signed if `examples/test.key` exists)
3. Copies `.poly` user programs from `examples/` and `monomers/` into the ESP
4. Creates a FAT32 ESP image with `mtools`
5. Boots in QEMU with OVMF firmware and `isa-debug-exit` device

### Exit codes

QEMU uses the `isa-debug-exit` device (I/O port `0xf4`). The kernel writes a success value to this port, producing exit code **33**. The script checks for this:

- Exit code 33: test passed
- Any other code: test failed

### Script flags

| Flag | Effect |
|------|--------|
| `--headless` | Run without display (`-display none`) |
| `--no-build` | Skip all build steps, use existing binaries |
| `--inject-keys` | Inject keystrokes via QEMU monitor socket |

### ESP layout

The script assembles the ESP image with this structure:

```
EFI/
  BOOT/
    BOOTX64.EFI          # synthos-boot.efi (UEFI bootloader)
  SYNTHOS/
    CATALYST.POLY         # Signed kernel binary
    PROGRAMS/
      *.POLY              # User-space programs and monomers
```

## Kernel log levels

Catalyst has compile-time log levels. Each level includes the levels above it.

| Level | Feature flag | Content |
|-------|-------------|---------|
| Info + Error | (default) | Essential boot messages and errors |
| Debug | `--features debug-log` | Hardware setup details, memory map |
| Trace | `--features trace-log` | Per-event traces: context switches, IPC, faults |

These are compile-time features with zero overhead when disabled. The `trace-log` feature implies `debug-log`.

```bash
cargo build -p catalyst --features trace-log
```

## Runtime trace channel

The kernel supports a runtime trace channel controlled by boot flags, independent of the compile-time log level. The trace channel has zero overhead when off (mode 0).

| Mode | Content |
|------|---------|
| 0 | Off (default) |
| 1 | Metadata: timestamp, PID, syscall number, arg1, result, duration |
| 2 | Full: all 6 syscall register arguments plus metadata |

## Formal verification

SynthOS uses two complementary verification tools on the same source files in `catalyst-verified/`:

### Verus (deductive, unbounded)

Verus proves properties for **all possible inputs** using SMT-based theorem proving. Specs live inline in the source files inside `verus!{}` blocks — ghost code is erased at compile time.

```bash
./scripts/run-verus.sh
```

25 of 26 modules have Verus specs covering conservation laws, security properties (capability subsumption, permission mapping), memory safety (page alignment, bounds checking), and structural invariants. See [Verus Deductive Verification](/docs/verification/verus-proofs/) for the full coverage map.

When adding or modifying code in `catalyst-verified/`, follow the inline Verus patterns documented in `CLAUDE.md` — structs and impl blocks inside `verus!{}`, `spec fn` for invariants, `requires`/`ensures` on exec functions, `old(self)`/`final(self)` for mutable reference postconditions.

### Kani (bounded model checking)

Kani exhaustively checks all inputs within specified bounds using CBMC. Uses `./scripts/run-kani.sh` instead of `cargo kani` directly, because `build-std` in `.cargo/config.toml` conflicts with Kani's own build-std handling.

```bash
./scripts/run-kani.sh -p catalyst-verified --harness <harness_name>
```

Kani harnesses use `#[cfg(kani)]` sections with reduced constant bounds (e.g., `MAX_SLOTS=8` instead of 256). The harnesses coexist with Verus specs in the same source files.

#### Verification tiers (when to run what)

Verification depth is matched to the decision being made via three tiers — per-commit spot checks (`scripts/kani-tier0.sh`, minutes), per-merge targeted batches plus one cells gauntlet (`scripts/kani-tier1.sh`, minutes to a few hours depending on the crates touched), and the per-arc full parallel sweep plus the 2x cells bar (`scripts/kani-tier2.sh`, ~4 h — it fits a working day). Full-crate sweeps run in parallel mode (`KANI_JOBS`, operator-sanctioned; default 3 jobs at the 80G aggregate budget — the refreshed measured-safe pair for the 125G host class; `-j2/64G` on smaller hosts) under an aggregate memory watchdog. See [`docs/VERIFICATION_TIERS.md`](https://github.com/fabiendupont/synthos/blob/main/docs/VERIFICATION_TIERS.md) for the policy, the soundness argument for parallel verdicts, and the measured economics.

#### Kani version and unwind policy

The current Kani is **0.69.0**, built from source against the repo-pinned nightly (`rust-toolchain.toml`) and installed under `~/kani-src-root/` (host-local; `scripts/run-kani.sh` and `scripts/run-kani-catalyst.sh` pick it up automatically and fall back to the crates.io 0.67.0 install on hosts without it). Two 0.69 behaviors matter for sweeps:

- **No implicit default unwind bound.** 0.67 defaulted to 10; 0.69 defaults to unbounded, which makes CAS-loop harnesses (the `verify_pml4_share_count_protocol` precedent) diverge in symex. The scripts pin `--default-unwind 10` (overridable via `KANI_DEFAULT_UNWIND`); harnesses that must not rely on the default carry an explicit `#[kani::unwind(n)]`.
- **`--cfg kani` is passed to every crate** in the graph, so upstream dependencies' own `#[cfg(kani)]` proof modules compile during verification. The workspace `x86_64` dependency enables that crate's `step_trait` feature, and the transitive `x86_64 0.15.2` (via `pic8259`) is vendored under `vendor/x86_64-0.15.2` with its proof module stripped — see `vendor/README.md`. Neither change affects normal (non-Kani) builds.

### How they complement each other

| Aspect | Kani | Verus |
|---|---|---|
| Scope | Bounded (e.g., 8 slots) | Unbounded (all N) |
| Method | Exhaustive enumeration | SMT proof |
| Syntax | `#[kani::proof]` harnesses | `verus!{}` blocks with `requires`/`ensures` |
| Loops | `#[kani::unwind(N)]` | `decreases` clause |
| Strength | Catches bugs in implementation details | Proves algebraic properties universally |

## Unit tests

Host-environment unit tests run with the standard `cargo test`, targeting the host triple instead of the bare-metal target:

```bash
cargo test --workspace --target x86_64-unknown-linux-gnu
```

## Debugging tips

**Boot hangs silently.** Rebuild with `--features debug-log` and check serial output. The kernel writes to COM1 (`0x3F8`) directly -- serial output appears even when everything else is broken.

```bash
cargo build -p catalyst --features debug-log
./scripts/test-catalyst-boot.sh --headless
```

**Bootloader crashes.** The custom panic handler in the bootloader writes to COM1 (`0x3F8`). Check QEMU serial output for the panic message.

**MemoryMapOwned corruption.** The `BootInfo` setup code is inlined into `efi_main` rather than called as a separate function. Calling it as a function corrupts UEFI pool state due to an interaction with the `uefi` crate (version 0.37).

**Section layout mismatch.** Use `readelf -S` to verify the ELF section layout matches what polymer-link produces:

```bash
readelf -S target/x86_64-synthos-catalyst/debug/catalyst
```

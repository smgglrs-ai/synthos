+++
title = "Testing"
weight = 20
+++

SynthOS testing spans unit tests on the host, full-system boot tests in QEMU, and formal verification with Kani.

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

## Formal verification with Kani

Kani verification uses `./scripts/run-kani.sh` instead of `cargo kani` directly, because `build-std` in `.cargo/config.toml` conflicts with Kani's own build-std handling.

```bash
./scripts/run-kani.sh -p catalyst-verified --harness <harness_name>
```

The `catalyst-verified` crate contains pure safe Rust verified algorithms (allocator, typed pool, compartment, capabilities) with Kani harnesses.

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

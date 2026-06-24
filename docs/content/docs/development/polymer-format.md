+++
title = "Polymer format"
weight = 40
+++

Polymer is the binary format used by SynthOS for the kernel and all user-space programs. It replaces ELF with a format designed for static relocation, post-quantum signatures, and no legacy baggage.

## Why not ELF

ELF carries decades of complexity that SynthOS does not need:

- **No relocations.** Polymer uses a static relocation model. Binaries are linked at fixed addresses with no relocation entries and no dynamic linker.
- **Post-quantum signatures.** Polymer embeds ML-DSA-44 (FIPS 204) signatures directly in the binary format. ELF has no native signing mechanism.
- **Deterministic parsing.** The format is a finite state machine with no ambiguous layouts, making the loader formally verifiable.

## Format structure

A Polymer binary (`.poly`) consists of a fixed 64-byte header followed by sections:

| Component | Description |
|-----------|-------------|
| Header (64 bytes) | Magic (`POLYMER!`), version, architecture, entry point, section table offset |
| Code (`.text`) | Executable code with READ+EXECUTE permissions |
| RoData (`.rodata`) | Read-only data |
| Data (`.data`) | Read-write initialized data |
| BSS (`.bss`) | Zero-initialized data (size only, no file content) |
| Resources | Stack size, heap limit, memory limit |
| Capabilities | Security permissions (placeholder) |
| Signature | ML-DSA-44 post-quantum signature |

BSS addresses are not fixed -- they change with code changes. The Polymer format handles this via section headers rather than relocations.

## polymer-link

The `polymer-link` tool converts ELF object files to Polymer binaries. It is a host tool (runs on the build machine, not on SynthOS).

### Building

```bash
cd tools/polymer-link
cargo build --release
```

The binary is at `tools/polymer-link/target/x86_64-unknown-linux-gnu/release/polymer-link`.

### Basic conversion

Convert an ELF binary to Polymer format:

```bash
polymer-link link target/x86_64-synthos-catalyst/debug/catalyst -o catalyst.poly
```

### Signing with ML-DSA-44

SynthOS uses ML-DSA-44 (NIST FIPS 204, based on CRYSTALS-Dilithium) for post-quantum binary authentication. The bootloader requires signed kernel binaries.

Generate a signing keypair:

```bash
polymer-link keygen --pubkey signing.pub --seckey signing.key
```

Create a signed binary:

```bash
polymer-link link target/x86_64-synthos-catalyst/debug/catalyst \
    -o catalyst.poly \
    --sign signing.key
```

Unsigned binaries are approximately 176 bytes for a minimal program. Signed binaries add roughly 2,420 bytes for the Dilithium2 signature, bringing a minimal binary to about 3,900 bytes.

### Verify a signature

```bash
polymer-link verify catalyst.poly --pubkey signing.pub
```

### Manifest support

Polymer binaries can include a manifest that declares intents, resource bounds, and capabilities. Pass it with `--manifest`:

```bash
polymer-link link app -o app.poly --sign signing.key --manifest manifest.toml
```

Always pass `--manifest` when a `.toml` manifest file exists for the binary.

### Resource limits

Specify stack, heap, and memory limits at link time:

```bash
polymer-link link app.o -o app.poly \
    --stack-size 2097152 \
    --heap-max 33554432 \
    --memory-limit 67108864
```

## Verifying section layout

When debugging format issues, compare the ELF section layout with what polymer-link produces:

```bash
readelf -S target/x86_64-synthos-catalyst/debug/catalyst
```

## Boot chain

The Polymer format fits into the boot chain as follows:

```
UEFI firmware
  -> synthos-boot.efi (PE/COFF, loaded by UEFI)
    -> catalyst.poly (Polymer, loaded by bootloader)
      -> user programs (.poly, loaded by kernel)
```

The bootloader reads `.poly` files from the ESP partition (`EFI/SYNTHOS/CATALYST.POLY` for the kernel, `EFI/SYNTHOS/PROGRAMS/*.POLY` for user programs), verifies signatures, and maps them into memory.

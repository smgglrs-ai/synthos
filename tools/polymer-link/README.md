# Polymer Linker

Converts ELF object files to Polymer binary format (.poly) - SynthOS's custom executable format.

## Features

- **Multi-architecture support**: x86-64, ARM64, RISC-V (future)
- **Post-quantum signatures**: NIST FIPS 204 (CRYSTALS-Dilithium2)
- **Capability-native**: Embed security capabilities directly in binary
- **Resource bounds**: Declare stack, heap, memory limits for deterministic execution
- **Zero legacy**: Clean, modern format without historical cruft

## Installation

```bash
cd tools/polymer-link
cargo build --release
```

Binary will be at: `target/x86_64-unknown-linux-gnu/release/polymer-link`

## Usage

### 1. Compile Rust code to object file

```bash
rustc --target x86_64-unknown-linux-gnu \
      --crate-type bin \
      -C relocation-model=pic \
      -C panic=abort \
      --emit=obj \
      your_program.rs \
      -o your_program.o
```

### 2. Link to Polymer format

```bash
polymer-link link your_program.o -o your_program.poly
```

### 3. (Optional) Sign with post-quantum crypto

Generate keypair:
```bash
polymer-link keygen --pubkey signing.pub --seckey signing.key
```

Create signed binary:
```bash
polymer-link link your_program.o -o your_program.poly --sign signing.key
```

### 4. (Optional) Verify signature

```bash
polymer-link verify your_program.poly --pubkey signing.pub
```

## Example

See `examples/hello.rs` for a minimal no_std program:

```bash
# Compile
rustc --target x86_64-unknown-linux-gnu \
      --crate-type bin \
      -C relocation-model=pic \
      -C panic=abort \
      --emit=obj \
      examples/hello.rs \
      -o examples/hello.o

# Link (unsigned)
polymer-link link examples/hello.o -o examples/hello.poly

# Link (signed)
polymer-link keygen
polymer-link link examples/hello.o -o examples/hello-signed.poly --sign signing.key
```

Results:
- **Unsigned**: 176 bytes
- **Signed**: 3,908 bytes (includes 2420-byte Dilithium2 signature)

## Binary Format

See `formal/BINARY_FORMAT.md` for complete specification.

**Header** (64 bytes fixed):
- Magic number: `POLYMER!` (0x504F4C594D455221)
- Version, architecture, flags
- Entry point, section table offset

**Sections**:
- Code (.text) - executable with READ+EXECUTE
- RoData (.rodata) - read-only data
- Data (.data) - read-write data
- BSS (.bss) - zero-initialized data
- Resources - stack/heap limits
- Capabilities - security permissions
- Signature - Dilithium2 post-quantum signature

## Advanced Options

```bash
# Custom resource limits
polymer-link link app.o -o app.poly \
  --stack-size 2097152 \        # 2 MB stack
  --heap-max 33554432 \          # 32 MB heap
  --memory-limit 67108864        # 64 MB total
```

## Implementation Status

✅ **Working**:
- ELF object file parsing
- Polymer binary generation
- Dilithium2 key generation
- Dilithium2 signing
- Code, data, BSS sections
- Resource limits
- Entry point detection

🔄 **In Progress**:
- Signature verification
- Capability section (placeholder)
- Multi-architecture variants
- Compression

## Architecture

```
Source Code (.rs)
    ↓ rustc
Object File (.o)
    ↓ polymer-link
Polymer Binary (.poly)
    ↓ SynthOS loader (future)
Running Process
```

**Key insight**: We don't need a custom compiler! Just a smart linker that repackages standard object files.

## Files

- `src/format.rs` - Polymer format type definitions (300 lines)
- `src/elf_parser.rs` - Extract sections from ELF .o files (150 lines)
- `src/builder.rs` - Construct Polymer binaries (300 lines)
- `src/signing.rs` - Dilithium2 signatures (150 lines)
- `src/main.rs` - CLI (200 lines)

**Total**: ~1100 lines of Rust

## License

MIT OR Apache-2.0 (same as SynthOS)

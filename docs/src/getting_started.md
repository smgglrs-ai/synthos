# Getting Started

> **Quick start guide for building and running SynthOS Phase 1**

## Prerequisites

### Required Tools
```bash
# Rust nightly toolchain
rustup toolchain install nightly
rustup default nightly

# Add the bare-metal target
rustup target add x86_64-unknown-none

# QEMU for testing
# Ubuntu/Debian:
sudo apt install qemu-system-x86

# macOS:
brew install qemu

# Arch Linux:
sudo pacman -S qemu
```

### Optional Tools (for future development)
```bash
# Formal verification (Phase 5)
cargo install kani-verifier

# Documentation building
cargo install mdbook

# Performance analysis
sudo apt install linux-tools-generic  # for perf
```

## Quick Start

### 1. Clone and Build
```bash
git clone https://github.com/fabiendupont/synthos
cd synthos

# Build the kernel
cargo build --target x86_64-synthos-catalyst
```

### 2. Run in QEMU
```bash
# Basic QEMU test
./run.sh

# Full bootloader test
./test-kernel.sh

# Alternative bootloader method
./run-bootloader-0.11.sh
```

### 3. Expected Output
You should see:
```
SynthOS Catalyst v0.1.0
Booting...
[OK] Memory manager initialized
[OK] Interrupt handlers installed
[OK] Serial console ready
Catalyst: Ready for Phase 2 development
```

## Development Workflow

### Building Components
```bash
# Build specific workspace member
cargo build -p catalyst
cargo build -p interfaces

# Build with features
cargo build --target x86_64-synthos-catalyst --features verification

# Run tests (host environment only)
cargo test --workspace
```

### Debugging
```bash
# Run QEMU with GDB support
qemu-system-x86_64 -kernel target/x86_64-synthos-catalyst/debug/catalyst \
  -serial stdio -display none -s -S

# In another terminal:
gdb target/x86_64-synthos-catalyst/debug/catalyst
(gdb) target remote :1234
(gdb) continue
```

### Documentation
```bash
# Build and serve docs
cd docs
mdbook serve

# Open http://localhost:3000
```

## Project Structure

```
synthos/
├── catalyst/              # Microkernel implementation
│   ├── src/main.rs       # Kernel entry point
│   ├── src/boot.rs       # Boot sequence
│   ├── src/memory.rs     # Memory management
│   ├── src/interrupts.rs # Interrupt handling
│   └── src/*.rs          # Other kernel modules
├── interfaces/            # IPC definitions (minimal)
├── bootloader-runner/     # Boot infrastructure
├── docs/                  # Documentation (mdBook)
├── *.sh                   # Helper scripts
├── Cargo.toml            # Workspace configuration
└── x86_64-synthos-catalyst.json  # Custom target spec
```

## Common Issues

### Build Failures
```bash
# If you get linker errors:
rustup component add rust-src

# If QEMU fails to start:
chmod +x *.sh
./run.sh  # Check error output
```

### Target Issues
```bash
# Verify custom target is found:
ls x86_64-synthos-catalyst.json

# Check target installation:
rustup target list | grep x86_64-unknown-none
```

## What's Next?

1. **Explore the code:** Start with `catalyst/src/main.rs`
2. **Read the roadmap:** See [Architecture Roadmap](./roadmap.md)
3. **Understand the vision:** Read [Complete Specification](./spec.md)
4. **Contribute:** Check [RFCs](./rfcs/README.md) for ongoing discussions

## Development Status

Current implementation is **Phase 1** - a bootable foundation. See [Current Architecture](./current_architecture.md) for what's implemented and [Architecture Roadmap](./roadmap.md) for future plans.

> **Next steps:** Once you have the kernel booting, you're ready to contribute to Phase 2 development!
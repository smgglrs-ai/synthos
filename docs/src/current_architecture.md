# Current Architecture (Phase 1)

> **Status: ✅ IMPLEMENTED** - This page describes what is currently built and working.

SynthOS Phase 1 implements a minimal bootable microkernel foundation using Rust. This is the starting point for the larger vision described in the [Complete Specification](./spec.md).

## 🎯 Current Status: Epoch 1 - The Foundry

**What Works:**
- ✅ Bootable x86_64 kernel (`catalyst`)
- ✅ Basic memory management
- ✅ Serial console output
- ✅ Interrupt handling foundation
- ✅ Build system with QEMU testing
- ✅ Workspace structure for future modules

## Current Components

### Catalyst (Microkernel Core)
**Status: ✅ BASIC IMPLEMENTATION**

Located in `catalyst/src/`, the kernel provides:

- **Boot sequence** (`boot.rs`) - Bootloader integration
- **Memory management** (`memory.rs`) - Basic heap allocation
- **Interrupt handling** (`interrupts.rs`) - x86_64 interrupt setup
- **Serial I/O** (`serial.rs`) - UART output for debugging
- **Process foundations** (`process.rs`) - Stub for future process management
- **IPC foundations** (`ipc.rs`) - Placeholder for inter-process communication
- **Capability stubs** (`capabilities.rs`) - Security model foundation
- **Scheduler stub** (`scheduler.rs`) - Future task scheduling

### Interfaces Module
**Status: ⚠️ MINIMAL STUB**

Located in `interfaces/src/`, currently contains only basic type definitions for future IPC protocols.

### Build System
**Status: ✅ FUNCTIONAL**

- **Cargo workspace** - Multi-crate project structure
- **Custom target** - `x86_64-synthos-catalyst.json` for bare-metal
- **QEMU integration** - Scripts for testing: `run.sh`, `test-kernel.sh`
- **Bootloader support** - Using `bootloader-runner` crate

## Build Commands (Current)

```bash
# Build the kernel
cargo build --target x86_64-synthos-catalyst

# Run in QEMU (basic test)
./run.sh

# Test with bootloader
./test-kernel.sh

# Run with bootloader-runner
./run-bootloader-0.11.sh
```

## What's NOT Implemented Yet

The following are documented in the [Complete Specification](./spec.md) but not yet built:

- ❌ **Monomers** (system services) - Only stubs exist
- ❌ **Complex IPC** - Basic message passing not implemented
- ❌ **Capability system** - Security model placeholder only
- ❌ **File system** - No VFS or storage
- ❌ **Network stack** - No networking
- ❌ **Graphics** - No GUI support
- ❌ **User processes** - No userspace yet
- ❌ **Formal verification** - Framework planned but not active

## Next Steps (Phase 2)

See [Architecture Roadmap](./roadmap.md) for the planned progression from this foundation to the complete vision.

## Directory Structure

```
synthos/
├── catalyst/           # ✅ Microkernel implementation
│   ├── src/main.rs    # ✅ Kernel entry point
│   └── src/*.rs       # ✅ Core kernel modules
├── interfaces/         # ⚠️ IPC type definitions (minimal)
├── bootloader-runner/  # ✅ Boot infrastructure
├── docs/              # ✅ This documentation
└── target/            # Build artifacts (gitignored)
```

> **Next:** See [Build System](./build.md) for detailed build instructions, or [Architecture Roadmap](./roadmap.md) for the complete future vision.
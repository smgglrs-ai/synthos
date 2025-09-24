# Current Architecture (Phase 1)

> **Status: ✅ IMPLEMENTED** - This page describes what is currently built and working.

SynthOS Phase 1 implements a minimal bootable microkernel foundation using Rust. This is the starting point for the larger vision described in the [Complete Specification](./spec.md).

## 🎯 Current Status: Phase 2 - Core Services (IN PROGRESS)

**What Works:**
- ✅ Bootable x86_64 kernel (`catalyst`)
- ✅ Basic memory management
- ✅ Serial console output
- ✅ Interrupt handling foundation
- ✅ Build system with QEMU testing and custom target
- ✅ **Memory Monomer** - First working service with IPC
- ✅ **IPC Protocol** - Message passing infrastructure
- ✅ **Capability System Foundation** - Security model framework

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

### Memory Monomer (First Service)
**Status: ✅ IMPLEMENTED**

Located in `monomers/memory/src/`, the first working Monomer provides:

- **IPC-based allocation** - Memory requests via message passing
- **Capability-based security** - Allocation requires valid memory capabilities
- **Process ownership tracking** - Memory regions tagged with owner ProcessId
- **Serialization protocol** - Uses postcard for cross-process communication
- **FIFO message queues** - Reliable delivery with blocking/wakeup support
- **Test coverage** - Comprehensive unit tests for core functionality

### Interfaces Module
**Status: ✅ COMPREHENSIVE**

Located in `interfaces/src/`, contains complete type definitions for:

- **Message Protocol** - Request/Response patterns with capability transfer
- **Service Types** - All planned Monomer types (Memory, VFS, Process, etc.)
- **Memory Interface** - Allocation, deallocation, querying, and statistics
- **Error Handling** - Comprehensive error codes for all operations
- **Capability Model** - Rights, ObjectId, and capability tokens

### Build System
**Status: ✅ FUNCTIONAL**

- **Cargo workspace** - Multi-crate project structure
- **Custom target** - `x86_64-synthos-catalyst.json` for bare-metal
- **QEMU integration** - Scripts for testing: `run.sh`, `test-kernel.sh`
- **Bootloader support** - Using `bootloader-runner` crate

## Build Commands (Current)

```bash
# Build the kernel and monomers (requires nightly)
cargo +nightly build

# Build specific components
cargo +nightly build -p catalyst
cargo +nightly build -p memory-monomer

# Run tests (host target)
cargo test --workspace --target x86_64-unknown-linux-gnu

# Run in QEMU (basic test)
./run.sh

# Test with bootloader
./test-kernel.sh
```

## What's NOT Implemented Yet

The following are documented in the [Complete Specification](./spec.md) but not yet built:

- 🔄 **Process Monomer** - Process lifecycle management (next priority)
- 🔄 **VFS Monomer** - Virtual file system service (next priority)
- ❌ **Advanced IPC** - Inter-Monomer communication patterns
- ❌ **Complete Capability System** - Full security enforcement
- ❌ **File system** - No storage backend yet
- ❌ **Network stack** - No networking
- ❌ **Graphics** - No GUI support
- ❌ **User processes** - No userspace yet
- ❌ **Formal verification** - Framework planned but not active

## Next Steps (Phase 2 Continuation)

**Immediate priorities:**
1. **Process Monomer** - Lifecycle management via IPC
2. **VFS Monomer** - File system service foundation
3. **Inter-Monomer IPC** - Services communicating with each other
4. **Catalyst Integration** - Kernel delegating to Monomers

See [Architecture Roadmap](./roadmap.md) for the complete progression to the full vision.

## Directory Structure

```
synthos/
├── catalyst/              # ✅ Microkernel implementation
│   ├── src/main.rs       # ✅ Kernel entry point
│   └── src/*.rs          # ✅ Core kernel modules
├── monomers/             # ✅ Service ecosystem
│   └── memory/           # ✅ Memory Monomer (first service)
│       ├── src/lib.rs    # ✅ Library interface
│       ├── src/main.rs   # ✅ Binary implementation
│       └── Cargo.toml    # ✅ Dependencies and config
├── interfaces/           # ✅ Comprehensive IPC definitions
│   └── src/lib.rs        # ✅ All message types and protocols
├── bootloader-runner/    # ✅ Boot infrastructure
├── docs/                 # ✅ Updated documentation
├── .cargo/config.toml    # ✅ Custom target configuration
├── x86_64-synthos-catalyst.json  # ✅ Bare-metal target spec
└── target/               # Build artifacts (gitignored)
```

> **Next:** See [Build System](./build.md) for detailed build instructions, or [Architecture Roadmap](./roadmap.md) for the complete future vision.
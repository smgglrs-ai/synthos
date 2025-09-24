# Architecture Roadmap

> **This document outlines the planned evolution from the current minimal implementation to the complete SynthOS vision.**

## Implementation Phases

### ✅ Phase 1: The Foundry (COMPLETED)
**Goal:** Bootable microkernel foundation

- ✅ Basic Catalyst microkernel
- ✅ Memory management foundation
- ✅ Build system and QEMU testing
- ✅ Documentation structure
- ✅ Workspace architecture

**Current Status:** Kernel boots successfully, foundation established.

### 🚧 Phase 2: Core Services (IN PROGRESS - 40% Complete)
**Goal:** Essential system services (Monomers)

**Completed Components:**
- ✅ **Memory Monomer** - IPC-based memory allocation service
- ✅ **IPC Protocol** - Message passing infrastructure with capability transfer
- ✅ **Basic Capability System** - Security model foundation

**In Progress:**
- 🔄 **Process Monomer** - Process management and scheduling (next)
- 🔄 **VFS Monomer** - Virtual file system service (next)

**Target:** Q1 2026 ← **AHEAD OF SCHEDULE**

### 📋 Phase 3: System Expansion
**Goal:** Complete core OS functionality

**Planned Components:**
- ⏳ **Network Monomer** - TCP/IP stack
- ⏳ **Storage Monomer** - Disk and file system drivers
- ⏳ **Graphics Monomer** - Basic framebuffer support
- ⏳ **Audio Monomer** - Sound system
- ⏳ **Device Manager** - Hardware abstraction
- ⏳ **Advanced Capabilities** - Full security model

**Target:** Q3 2026

### 📋 Phase 4: User Environment
**Goal:** Userspace and development tools

**Planned Components:**
- ⏳ **Shell (Reactor)** - Command-line interface
- ⏳ **Core Utilities (Reagents)** - Basic Unix-like tools
- ⏳ **SDK (Formulary)** - Development libraries
- ⏳ **Process Isolation (Vessels)** - Container system
- ⏳ **Package Manager** - Software distribution

**Target:** Q1 2027

### 📋 Phase 5: Advanced Features
**Goal:** Research-grade capabilities

**Planned Components:**
- ⏳ **GUI (Laboratory)** - Graphical environment
- ⏳ **Formal Verification** - TLA+ and Kani integration
- ⏳ **Deterministic Execution** - Reproducible computing
- ⏳ **Post-Quantum Crypto** - Advanced security
- ⏳ **AI Optimization** - Self-tuning system

**Target:** Q3 2027

## Component Status Legend

| Symbol | Status | Description |
|--------|--------|-------------|
| ✅ | Implemented | Working and tested |
| 🚧 | In Progress | Currently being developed |
| 🔄 | Planned Next | Next priority for implementation |
| ⏳ | Future | Planned for later phases |
| ❌ | Blocked | Waiting on dependencies |

## Architecture Evolution

### Current: Minimal Microkernel
```
┌─────────────┐
│   Catalyst  │ ← Single kernel with basic services
│  (Minimal)  │
└─────────────┘
```

### Phase 2: Service Architecture (CURRENT)
```
┌─────────────┐    ┌──────────────┐    ┌──────────────┐
│   Catalyst  │◄──►│   Memory     │◄──►│     VFS      │
│ (Core IPC)  │    │   Monomer    │    │   Monomer    │
│     ✅      │    │      ✅      │    │     🔄       │
└─────────────┘    └──────────────┘    └──────────────┘
       ▲
       │ IPC Protocol ✅
       ▼
┌──────────────┐    ┌──────────────┐
│   Process    │    │ Capabilities │
│   Monomer    │    │   System     │
│     🔄       │    │      ✅      │
└──────────────┘    └──────────────┘
```

### Final: Complete Polymer
```
                    ┌─────────────┐
                    │   Catalyst  │ ← Minimal microkernel
                    │    (IPC)    │
                    └──────┬──────┘
                           │
        ┌──────────────────┼──────────────────┐
        │                  │                  │
   ┌────▼────┐       ┌─────▼─────┐      ┌────▼────┐
   │ System  │       │  User     │      │ Research│
   │Monomers │       │ Services  │      │Features │
   │         │       │           │      │         │
   │• Memory │       │• Reactor  │      │• Formal │
   │• VFS    │       │• Laboratory│      │• AI Opt │
   │• Network│       │• Reagents │      │• Crypto │
   └─────────┘       └───────────┘      └─────────┘
```

## Dependency Graph

```mermaid
graph TD
    A[Catalyst Core] --> B[IPC Protocol]
    B --> C[Memory Monomer]
    B --> D[Process Monomer]
    C --> E[VFS Monomer]
    D --> E
    E --> F[Network Monomer]
    E --> G[Graphics Monomer]
    F --> H[Complete System]
    G --> H
    D --> I[Capability System]
    I --> J[Security Model]
```

## Research Milestones

### Formal Verification Integration
- **TLA+ Protocol Verification** - Model IPC protocols formally
- **Kani Code Verification** - Prove memory safety of core components
- **Deterministic Testing** - Reproducible execution verification

### Performance Targets
- **Boot Time:** < 100ms to userspace
- **IPC Latency:** < 1µs for local messages
- **Memory Overhead:** < 16MB for base system
- **Verification Time:** < 1 hour for full system proof

## Migration Strategy

Each phase maintains backward compatibility:

1. **Phase 1 → 2:** Catalyst gains IPC, existing interfaces preserved
2. **Phase 2 → 3:** Services added incrementally, core unchanged
3. **Phase 3 → 4:** Userspace built on stable service API
4. **Phase 4 → 5:** Research features as optional extensions

## Contributing to Roadmap

See [RFCs](./rfcs/README.md) for proposing changes to this roadmap or [ADRs](./adrs/README.md) for architectural decisions.

> **Related:** [Complete Specification](./spec.md) for detailed component designs, [Current Architecture](./current_architecture.md) for implementation status.
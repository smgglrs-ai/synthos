+++
title = "Component Map"
description = "Overview of every major component in SynthOS and how they connect."
weight = 30
+++

SynthOS is organized into distinct crates and workspaces, each with a specific role. This page describes every major component, where it lives in the repository, and how it connects to the rest of the system.

## Catalyst — The Microkernel

**Location:** `catalyst/`

Catalyst is the kernel and the only component that runs in Ring 0 (supervisor mode). It is the Trusted Computing Base (TCB) -- the minimal set of code that must be correct for the entire system's security guarantees to hold. Following [Axiom 2 (Minimalism)](@/docs/architecture/design-principles.md), Catalyst contains only what cannot run in user space:

- **Scheduler** (`scheduler.rs`) -- preemptive round-robin scheduling with per-process state tracking. Manages the process table, run queue, and context switches. Supports SMP with per-CPU run queues and TLB shootdown.
- **IPC** (`ipc.rs`) -- inter-process communication with two modes: asynchronous queued messaging (16-message depth per process) and synchronous call/reply. Also manages the capability tables and service registry.
- **Paging** (`paging.rs`) -- page frame allocator and page table management. Each process gets its own CR3 (page table root), isolating kernel memory from user space.
- **Syscall handler** (`syscall/handler.rs`) -- the `syscall_dispatcher` function routes all syscalls by number. SynthOS has a compact syscall interface organized into functional groups (process, IPC, memory, capability, I/O, filesystem, debug).
- **Interrupt handling** (`interrupts.rs`) -- IDT setup, exception handlers, timer interrupts for preemption, and interrupt forwarding to user-space processes via atomic notifications.
- **Memory management** (`memory.rs`) -- physical frame allocation from the UEFI-provided memory map. Works with the typed pool allocator in `catalyst-verified` for structured allocation.
- **Process pools** (`process_pools.rs`) -- per-process resource initialization at spawn and atomic cleanup at exit. The cleanup model is inspired by biological apoptosis: when a process exits, all its resources (file descriptors, VMAs, capabilities, memory mappings) are destroyed in a single atomic operation, preventing resource leaks.

Catalyst uses a custom linker script (`catalyst/linker.ld`) with a base address at `0x200000`. It is built as a `no_std` Rust binary targeting a custom JSON target specification, using nightly Rust with `build-std`.

### Kernel Logging

Catalyst supports three compile-time log levels with zero overhead when disabled:

```bash
cargo build -p catalyst                       # Info + Error only (default)
cargo build -p catalyst --features debug-log  # + hardware setup details
cargo build -p catalyst --features trace-log  # + per-event traces
```

A separate runtime trace channel provides syscall-level observability, configurable via boot flags without recompilation.

## Catalyst-Verified — Verified Algorithms

**Location:** `catalyst-verified/`

This crate contains pure safe Rust implementations of core data structures and algorithms. The separation from Catalyst is deliberate: by keeping these algorithms free of `unsafe` code, they can be verified with Kani bounded model checking without interference from hardware-level operations.

Key modules:

- **Typed pool allocator** (`typed_pool.rs`) -- the primary allocation mechanism, designed from principles outside traditional OS literature. The allocator enforces conservation (every allocation is matched by exactly one deallocation, drawing from Noether's theorem on symmetry invariants), eliminates fragmentation by using fixed-size typed slots (inspired by thermodynamic free-energy minimization, where the system settles into the lowest-entropy configuration), and destroys per-process pools atomically at exit (modeled on biological apoptosis, where a cell's controlled self-destruction prevents resource leaks in the organism).
- **Capability types** (`capabilities.rs`) -- the type system for unforgeable capability tokens, including derivation rules that ensure a derived capability never exceeds its parent's authority.
- **Compartment logic** (`compartment.rs`) -- process isolation boundaries and their invariants.
- **Memory structures** (`memory.rs`, `paging.rs`) -- page table types and memory region descriptors used by the kernel.
- **Console protocol** (`console.rs`) -- typed IPC command definitions for the structured console, replacing VT100 escape sequences.
- **Size-class allocator** (`size_class_allocator.rs`) -- user-space heap allocation with real deallocation, organized by size classes.

This crate currently contains 116 Kani verification harnesses.

## Polymer Format

**Location:** `polymer-format/`

Polymer is the custom binary format used by SynthOS for both the kernel and user-space programs, replacing ELF. The `polymer-format` crate provides a `no_std` parser for reading Polymer binaries.

Key characteristics:

- **No relocations.** Polymer uses a static relocation model by design. Binaries are linked to their final addresses at build time. This simplifies both the loader and the verification story -- there is no dynamic linker to reason about.
- **Post-quantum signatures.** Each Polymer binary can carry an ML-DSA-44 (FIPS 204, also known as Dilithium2) signature, verified by the bootloader at load time.
- **Embedded manifests.** A Polymer binary can include a TOML manifest declaring the process's intended behavior ([Axiom 4: Intent](@/docs/architecture/design-principles.md)). The manifest is part of the signed content.
- **Section-based layout.** The format uses section headers to describe code, data, and BSS regions. BSS addresses are not fixed -- they change with code changes, which the section headers accommodate.

The crate has three modules: `types.rs` (format structures), `parser.rs` (binary parsing), and `verify.rs` (signature verification).

## Polymer-Link — The Linker Tool

**Location:** `tools/polymer-link/`

`polymer-link` is a host-side tool (runs on the development machine, not on SynthOS) that converts standard ELF binaries into Polymer format. It is built as a separate Cargo workspace.

Usage:

```bash
polymer-link link <elf> -o <output.poly>
polymer-link link <elf> -o <output.poly> --sign <key>
polymer-link link <elf> -o <output.poly> --sign <key> --manifest <manifest.toml>
polymer-link keygen --pubkey <pub> --seckey <key>
```

The tool handles:

- **ELF parsing** (`elf_parser.rs`) -- reads section layout, entry point, and segment information from the input ELF.
- **Polymer building** (`builder.rs`) -- constructs the Polymer binary with proper section headers.
- **Signing** (`signing.rs`) -- generates ML-DSA-44 key pairs and signs binaries.
- **Format output** (`format.rs`) -- writes the final `.poly` file.

## Bootloader-UEFI

**Location:** `bootloader-uefi/`

The UEFI bootloader is a standalone UEFI application built as a separate Cargo workspace. It loads Polymer binaries from the EFI System Partition, constructs page tables, exits UEFI boot services, and transfers control to the kernel via a naked assembly trampoline. See the [Boot Chain](@/docs/architecture/boot-chain.md) page for the full boot sequence.

Key modules:

- **Main** (`main.rs`) -- the `efi_main` entry point, boot services interaction, and the CR3 trampoline.
- **Paging** (`paging.rs`) -- initial page table construction before boot services exit.
- **Memory** (`memory.rs`) -- memory map processing from UEFI.
- **Filesystem** (`filesystem.rs`) -- reading `.poly` files from the ESP.
- **Verify** (`verify.rs`) -- Polymer signature verification at load time.
- **Serial** (`serial.rs`) -- COM1 output for boot diagnostics.

The bootloader has 31 Kani verification harnesses, achieving 80-90% coverage -- notably higher than seL4's approximately 40% bootloader coverage.

## Interfaces

**Location:** `interfaces/`

A small shared crate that defines types used by both the bootloader and the kernel:

- **BootInfo** (`boot_info.rs`) -- the structure passed from the bootloader to the kernel, containing the memory map, entry points, user program locations, ACPI RSDP address, and framebuffer information.
- **MemoryRegion** -- physical memory region descriptors from the UEFI memory map.

This crate exists to avoid a dependency cycle: the bootloader produces `BootInfo`, the kernel consumes it, and neither should depend on the other.

## Libsynthos — User-Space Library

**Location:** `libsynthos/`

The syscall wrapper library for user-space programs. Libsynthos provides safe Rust abstractions over the raw syscall interface, so user programs do not need to write inline assembly or manage register conventions directly.

The library covers the full syscall surface:

| Module | Syscalls |
|--------|----------|
| `process.rs` | `exit`, `yield_now`, `sleep`, `get_pid`, `spawn` |
| `ipc.rs` | `send`, `receive`, `call`, `reply` |
| `memory.rs` | `map`, `unmap`, `grant`, `revoke` |
| `shm.rs` | `shm_create` |
| `capabilities.rs` | `cap_derive`, `cap_grant`, `cap_revoke`, `cap_identify` |
| `io.rs` | `io_in`, `io_out` |
| `irq.rs` | `irq_register`, `irq_ack`, `irq_wait` |
| `fs.rs` | `open`, `read`, `write`, `close`, `stat` |
| `services.rs` | `register_service`, `lookup_service` |

Additional modules provide higher-level abstractions: `console.rs` (structured console commands), `policy.rs` (policy server interaction), `alloc.rs` (heap allocation), `dma.rs` (DMA buffer management), and hardware-specific wrappers for PCI, VirtIO, and MMIO.

## Monomers — User-Space Servers

**Location:** `monomers/`

Monomers are user-space services that run as regular processes with no special kernel privileges. They communicate with other processes and the kernel exclusively through IPC and capabilities. Each monomer is a separate crate under `monomers/`:

- **PolicyServer** (`monomers/policy-server/`) -- enforces manifest-based mandatory access control ([Axiom 4: Intent](@/docs/architecture/design-principles.md)). Registers itself with the kernel's service registry and receives spawn notifications. Can hold newly spawned processes in a `HeldForPolicy` state until their manifests are approved.
- **LoginService** (`monomers/login-service/`) -- manages user session creation and authentication. Works with the kernel's `session_id` on process entries to scope services to sessions.
- **CredentialStore** (`monomers/credential-store/`) -- secure storage for session credentials, isolated from other services.
- **Console server** (`monomers/console-server/`) -- provides structured console I/O using typed IPC commands. Maintains per-PID style isolation so one process cannot corrupt another's terminal state.
- **Storage server** (`monomers/storage-server/`) -- manages persistent storage access.
- **Block driver** (`monomers/blk-driver/`) -- block device driver running in user space.
- **Keyboard driver** (`monomers/kbd-driver/`) -- keyboard input driver using interrupt forwarding from the kernel.
- **Network driver** (`monomers/net-driver/`) -- network device driver.

Monomers discover each other through the kernel's service registry. A monomer registers itself with `register_service` (a subcommand of the `get_info` syscall), and other processes find it with `lookup_service`. There is no service manager or init system -- services are self-registering.

## How Components Connect

The dependency flow between components:

```
polymer-link (host) ──builds──→ .poly binaries ──loaded by──→ bootloader-uefi
                                                                    │
                                                              passes BootInfo
                                                                    │
                                                                    ▼
                                                                catalyst
                                                                    │
                                                         uses types from
                                                                    │
                                                    ┌───────────────┼───────────────┐
                                                    ▼               ▼               ▼
                                            catalyst-verified   interfaces    polymer-format
                                                                                    │
                                                                              also used by
                                                                                    │
                                                                                    ▼
                                                                            bootloader-uefi
```

User-space programs link against `libsynthos` and communicate with monomers (and the kernel) through the syscall interface:

```
user program ──links──→ libsynthos ──syscalls──→ catalyst ──IPC──→ monomers
```

Build-time dependencies:

- The kernel workspace (`Cargo.toml` at root) includes `catalyst`, `catalyst-verified`, `interfaces`, `polymer-format`, and `libsynthos`.
- The bootloader (`bootloader-uefi/`) is a separate workspace that depends on `interfaces` and `polymer-format`.
- The linker tool (`tools/polymer-link/`) is a separate workspace with no dependencies on kernel crates.
- Each monomer is a separate crate that depends on `libsynthos`.

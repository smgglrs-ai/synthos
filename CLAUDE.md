# SynthOS Claude Configuration

## Project Context
- **Type:** Research OS with formal verification
- **Language:** Rust (no_std kernel, unsafe hardware glue)
- **Toolchain:** Nightly Rust (pinned in rust-toolchain.toml), build-std, custom JSON target

## Build & Test
```bash
# Build kernel workspace
cargo build --workspace

# Build bootloader (separate workspace, builds from its own directory)
cd bootloader-uefi && cargo build --release

# Build polymer-link tool (separate workspace)
cd tools/polymer-link && cargo build --release

# Full boot test (builds everything, runs in QEMU, expects exit code 33)
./scripts/test-catalyst-boot.sh --headless

# Kernel log levels (compile-time, zero overhead when disabled)
cargo build -p catalyst                       # Info + Error only (default)
cargo build -p catalyst --features debug-log  # + hardware setup details
cargo build -p catalyst --features trace-log  # + per-event traces (context switches, etc.)

# Polymer linker
polymer-link link <elf> -o <output.poly>
polymer-link link <elf> -o <output.poly> --sign <key>
polymer-link keygen --pubkey <pub> --seckey <key>
```

## Architecture

### Components
- **Catalyst** — microkernel: scheduler, IPC, paging, syscalls, interrupt handling
- **Catalyst-verified** — pure safe Rust: verified algorithms (allocator, types, capabilities)
- **Polymer-format** — custom binary format spec (no_std parser)
- **Polymer-link** — host tool: ELF → .poly converter with Dilithium2 signing
- **Bootloader-uefi** — UEFI bootloader: loads .poly kernel + user programs, sets up page tables
- **Interfaces** — shared types (BootInfo, MemoryRegion)
- **Libsynthos** — user-space syscall wrapper library
- **Monomers/memory** — stub (not functional)

### Boot Chain
```
UEFI firmware → synthos-boot.efi → catalyst.poly → user programs (.poly)
```
The bootloader loads the Polymer kernel and user programs from the ESP, creates page tables,
exits boot services, switches CR3 via a naked asm trampoline, and jumps to the kernel.

### Key Design Decisions
- **Polymer binary format** instead of ELF for kernel+user binaries (no relocations, PQ signatures)
- **Static relocation model** — Polymer has no relocation support by design
- **All statics must be const-initialized** (`Mutex::new()` is const fn)
- **Post-quantum signatures** — Dilithium2 via patched pqcrypto crate
- **Capability-native** — 16 syscalls with capability-based access control
- **Direct serial I/O** — kernel uses port 0x3F8 directly (no UEFI ConOut after boot)

### Memory Layout
The kernel uses a custom linker script (`catalyst/linker.ld`) with base at 0x200000.
BSS addresses are NOT fixed — they change with code changes. The Polymer format handles this
via section headers (no relocations needed because of static relocation model).

## Syscall Interface (16 syscalls)
| Range | Syscalls |
|-------|----------|
| 0x00-0x03 | exit, yield, sleep, get_pid |
| 0x10-0x13 | send, receive, call, reply |
| 0x30-0x33 | map, unmap, grant, revoke |
| 0x50-0x53 | cap_derive, cap_grant, cap_revoke, cap_identify |
| 0xF0 | debug_print |

All 16 are routed through `syscall_dispatcher` in `catalyst/src/syscall/handler.rs`.

## What Works
- UEFI bootloader loads Polymer kernel + 2 user programs from ESP
- Kernel boots, initializes interrupts (APIC timer at 10 Hz), paging, IPC, scheduler
- Two user processes run with preemptive multitasking (timer-driven context switching)
- Processes exit via SYS_EXIT, scheduler switches to next, QEMU exits with code 33
- Boot test passes reliably: `./scripts/test-catalyst-boot.sh`

## What Doesn't Work / Known Issues
- **Signature verification** — bootloader skips verification for unsigned binaries (not enforced)
- **APIC timer address** — uses physical address directly as virtual (fragile UEFI mapping assumption)
- **Single syscall stack** — shared across all processes (not thread-safe, single-CPU only)
- **IPC syscalls** — implemented but not exercised by any user program yet
- **Memory/capability syscalls** — implemented but not tested end-to-end
- **Memory monomer** — stub code in workspace, not functional
- **Per-process page tables** — cloned but not fully isolated (Phase 8 work)

## Formal Verification
- **Kani harnesses** — ~627 real harnesses across workspace (some blocked by inline asm limitation)
- **TLA+ specs** — 11 specifications in `formal/tla/`
- **Refinement mappings** — 3 documented in `formal/refinement/`
- **Note:** Verification harness counts have not been re-validated after the 2026-06 toolchain update.
  The harnesses were written for an older Rust nightly and may need updates.

## Debugging
- Boot hangs silently? Check serial output with `--features debug-log`
- Bootloader crash? The custom panic handler writes to COM1 (0x3F8)
- Bootloader MemoryMapOwned bug: BootInfo setup is inlined into efi_main because
  calling it as a function corrupts UEFI pool state (uefi crate 0.37 interaction)
- Use `readelf -S` to check ELF section layout matches what polymer-link produces

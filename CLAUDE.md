# SynthOS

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

# Build a monomer (separate workspace, builds from its own directory)
cd monomers/compositor && cargo build --release
# Convert ELF to .poly (always pass --manifest when .toml exists)
polymer-link link target/x86_64-synthos-catalyst/release/compositor \
  -o compositor.poly --manifest compositor.toml

# Full boot test (builds kernel + bootloader, uses pre-built .poly files, expects exit code 33)
# Uses virtio-gpu-pci (no VGA), 1 GB RAM
./scripts/test-catalyst-boot.sh --headless

# Kernel log levels (compile-time, zero overhead when disabled)
cargo build -p catalyst                       # Info + Error only (default)
cargo build -p catalyst --features debug-log  # + hardware setup details
cargo build -p catalyst --features trace-log  # + per-event traces (context switches, etc.)

# Runtime trace channel (set via boot flags, zero overhead when off)
# Mode 0: Off (default)
# Mode 1: Metadata — timestamp, PID, syscall#, arg1, result, duration
# Mode 2: Full — all 6 syscall register arguments + metadata

# Polymer linker (check for .toml manifest — pass --manifest if found)
polymer-link link <elf> -o <output.poly>
polymer-link link <elf> -o <output.poly> --sign <key>
polymer-link link <elf> -o <output.poly> --sign <key> --manifest <manifest.toml>
polymer-link keygen --pubkey <pub> --seckey <key>

# Kani verification (NOT cargo kani — build-std conflicts)
./scripts/run-kani.sh -p catalyst-verified --harness <name>

# Verus deductive verification (inline specs in catalyst-verified)
# Proves properties for ALL inputs, not just bounded instances
./scripts/run-verus.sh                    # verify all Verus proofs
# Requires: Verus release in ~/.local/verus/ (see scripts/run-verus.sh)
# Requires: Verus source submodule — git submodule update --init (third_party/verus)
```

## The commit gate

The tool-gating ruling (org practice 22, `org@e8b7581`): the
fmt/clippy/actionlint set gates COMMITS via the tracked `.githooks/`
directory — the gate set mirrors `.github/workflows/ci.yml`'s fmt +
clippy jobs exactly, never invented, never weakened. Setup once per
clone:

    git config core.hooksPath .githooks

`.githooks/pre-commit`, scoped to the staged set (a docs-only commit
runs nothing heavy), everything under the `rust-toolchain.toml` pins —
the hook prepends the rustup shim dir to PATH because a plain-PATH
cargo (this laptop's `/usr/bin/cargo`) ignores the pins and reds the
examples prebuild E0463 (the org #9 ambient-build class):

- `./scripts/fmt-all.sh --check` — always (~6 s; the fmt job's own
  script over every manifest root)
- ci.yml clippy's exact three steps — when `*.rs`, `Cargo.toml`, or
  `Cargo.lock` is staged: polymer-link prebuild, example-ELF prebuild
  (needs `as`/binutils), then `cargo clippy --workspace --no-deps --
  -D warnings` (build-std custom target)
- actionlint — when `.github/workflows/*.yml` is staged

Kani (both `verification.yml` jobs — the catalyst arm is
fishtank-authoritative), TLA+, unit tests, Build&Boot, and the
verification-debt gate stay CI/fishtank-class — documented in the
hook, never mirrored, never run locally; Kani/cbmc is ABSOLUTELY
BANNED on the laptop (org law). `--no-verify` is forbidden for agent
commits; a missing tool fails the gate closed with its install
one-liner.

## Verus Inline Verification

Verus specs live **inline** in `catalyst-verified/src/` — directly on the real implementation code, not in a separate crate. Ghost code (`spec fn`, `proof fn`, `requires`, `ensures`) is erased at compile time by Verus's `builtin_macros` proc-macro.

### Writing Verus specs

When adding or modifying code in `catalyst-verified/`:

1. **Imports**: `use builtin::*; use builtin_macros::*;` at top (with `#[allow(unused_imports)]`)
2. **Structs and impl blocks** go inside `verus! { }` blocks
3. **Spec functions** define invariants: `pub open spec fn well_formed(...) -> bool`
4. **Proof functions** prove theorems: `proof fn lemma_conservation(...)`
5. **Ensures/requires** on exec functions: `pub fn alloc(&mut self) -> ... requires ... ensures ...`
6. **`&mut self` postconditions** use `old(self)`/`final(self)` — never bare `self` in ensures
7. **Loops** need `decreases` clause and use `while` (not `for`); use `x = x + 1` (not `+=`)
8. **Mode-specific constants** (a Kani model shrink) are a `#[cfg(not(kani))]`/`#[cfg(kani)]` pair INSIDE `verus!{}` — never `mod consts` + glob import outside (an exec const inside `verus!{}` shadows a glob import at module scope, so an outer `#[cfg(kani)]` shrink is dead code; #12)
9. **Functions too complex for Verus** (iterators, closures, if-let chains) stay outside `verus!{}`
10. **`assume()`** is acceptable for known Z3 limitations — always document why

### Three build modes on the same source

- `cargo check` — `builtin_macros` erases all specs, compiles normal Rust
- `cargo verus verify` — Verus checks all specs (run via `./scripts/run-verus.sh`)
- `cargo kani` — `#[cfg(kani)]` harnesses checked (run via `./scripts/run-kani.sh`)

## Architecture

### Components
- **Catalyst** — microkernel: scheduler, IPC, paging, syscalls, interrupt handling
- **Catalyst-verified** — pure safe Rust: verified algorithms with inline Verus specs and Kani harnesses
- **Polymer-format** — custom binary format spec (no_std parser)
- **Polymer-link** — host tool: ELF → .poly converter with ML-DSA-44 signing
- **Bootloader-uefi** — UEFI bootloader: loads .poly kernel + user programs, sets up page tables
- **Interfaces** — shared types (BootInfo, MemoryRegion)
- **Libsynthos** — user-space syscall wrapper library
- **Libdatapath** — verified packet dataplane (no_std): graph router with IPv4 forwarding, ARP, conntrack, NAT, ICMP errors; pure explicit-state design, Kani-proven; used by the net-driver monomer
- **Monomers** — user-space servers (compositor, gpu-driver, console-server, input-router, policy-server, etc.)

### Boot Chain
```
UEFI firmware → synthos-boot.efi → catalyst.poly → user programs (.poly)
```
The bootloader loads the Polymer kernel and user programs from the ESP, creates page tables,
exits boot services, switches CR3 via a naked asm trampoline, and jumps to the kernel.

### Key Design Decisions
- **Cross-disciplinary first** — research principles from biology, physics, mathematics before defaulting to established CS patterns (no buddy/slab, no uid/gid, no VT100)
- **Polymer binary format** instead of ELF for kernel+user binaries (no relocations, PQ signatures)
- **Static relocation model** — Polymer has no relocation support by design
- **All statics must be const-initialized** (`Mutex::new()` is const fn)
- **Post-quantum signatures** — ML-DSA-44 (FIPS 204) via ml-dsa crate
- **Capability-native** — 36 syscalls with capability-based access control
- **Direct serial I/O** — kernel uses port 0x3F8 directly (no UEFI ConOut after boot)
- **Typed pool allocator** — cross-disciplinary design (thermodynamics/biology/Noether), not buddy/slab from Linux legacy
- **Dynamic frame allocator** — runtime-sized bitmap (no compile-time RAM cap); Verus proves the algorithm on a bounded instance, same code runs on the dynamic variant with a caller-provided bitmap; provenance tracked by the capability system, not a per-frame metadata table
- **GPU-first display pipeline** — compositor writes to virtio-GPU DMA buffer via capability grant, GPU driver does TRANSFER+FLUSH; GOP framebuffer is a fallback, not the primary path; boot splash rendered through the GPU scanout
- **Virtqueue descriptor chaining** — virtio command+response submitted as a single descriptor chain (VRING_DESC_F_NEXT), not two independent submissions
- **Process pool lifecycle** — per-process pools initialized at spawn, destroyed atomically at exit (apoptosis)
- **Structured console protocol** — typed IPC commands, not VT100 escape sequences; per-PID style isolation
- **Console routing** — kernel console_pid inherited at spawn, dual output (serial always + console if set)
- **Capability-based sessions** — session_id on ProcessEntry, scoped services, no UNIX uid/gid
- **Service graph boot** — Primer reads `[service]` from Polymer manifests, builds dependency DAG, spawns in topological order; falls back to legacy hardcoded sequence for programs without manifests
- **Formal verification is mandatory** — every change to `catalyst-verified/` must maintain or extend verification coverage:
  - **Verus**: add or update `requires`/`ensures`/`spec fn`/`proof fn` inline in the same commit. New functions get specs. Changed functions get updated specs. No `assume()` without documenting why Z3 can't prove it.
  - **Kani**: add or update `#[kani::proof]` harnesses for bounded checking. New algorithms get harnesses.
  - **TLA+**: protocol-level changes (IPC, scheduling, paging, lifecycle) get a TLA+ spec in `formal/tla/`. Update existing specs when protocols change.
  - **Contract registry**: when adding Verus proofs or Kani harnesses for a layer in the allocator chain, update `formal/contracts/registry.yaml`.
- **CLAUDE.md in feature commits** — never commit CLAUDE.md separately; include in the feature commit
- **Documentation site** — when a commit changes architecture, syscalls, subsystems, security, verification, or development workflows, update the corresponding page(s) under `docs/content/docs/` in the same commit. Run `cd docs && zola build` to verify no broken links.

### Memory Layout
The kernel uses a custom linker script (`catalyst/linker.ld`) with base at 0x200000.
BSS addresses are NOT fixed — they change with code changes. The Polymer format handles this
via section headers (no relocations needed because of static relocation model).

## Syscall Interface
| Range | Syscalls |
|-------|----------|
| 0x00-0x05 | exit, yield, sleep, get_pid, spawn, spawn_data |
| 0x06-0x08 | rt_admit, rt_release, rt_utilization (SYNTHOS-082) |
| 0x10-0x13 | send, receive, call, reply |
| 0x30-0x34 | map, unmap, grant, revoke, shm_create |
| 0x50-0x53 | cap_derive, cap_grant, cap_revoke, cap_identify |
| 0x70-0x75 | io_in, io_out, irq_register, irq_ack, irq_wait, wait_events |
| 0x80-0x84 | open, read, write, close, stat |
| 0xF0-0xF2 | debug_print, get_time, get_info (subcommands: register_service, lookup_service, request_io_ports, program_manifest) |

All syscalls routed through `syscall_dispatcher` in `catalyst/src/syscall/handler.rs`.

## Debugging
- Boot hangs silently? Check serial output with `--features debug-log`
- Bootloader crash? The custom panic handler writes to COM1 (0x3F8)
- Bootloader MemoryMapOwned bug: BootInfo setup is inlined into efi_main because
  calling it as a function corrupts UEFI pool state (uefi crate 0.37 interaction)
- Use `readelf -S` to check ELF section layout matches what polymer-link produces

## Reference Documents
- `formal/tla/` — TLA+ specifications
- `formal/contracts/registry.yaml` — Assume-guarantee contract chains
- `formal/refinement/` — Refinement mappings

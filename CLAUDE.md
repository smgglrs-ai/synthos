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
- **Catalyst-verified** — pure safe Rust: verified algorithms (allocator, typed pool, compartment, types, capabilities)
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
- **Typed pool allocator** — cross-disciplinary design (thermodynamics/biology/Noether), not buddy/slab from Linux legacy
- **Process pool lifecycle** — per-process pools initialized at spawn, destroyed atomically at exit (apoptosis)

### Memory Layout
The kernel uses a custom linker script (`catalyst/linker.ld`) with base at 0x200000.
BSS addresses are NOT fixed — they change with code changes. The Polymer format handles this
via section headers (no relocations needed because of static relocation model).

## Syscall Interface
| Range | Syscalls |
|-------|----------|
| 0x00-0x04 | exit, yield, sleep, get_pid, spawn |
| 0x10-0x13 | send, receive, call, reply |
| 0x30-0x34 | map, unmap, grant, revoke, shm_create |
| 0x50-0x53 | cap_derive, cap_grant, cap_revoke, cap_identify |
| 0x70-0x74 | io_in, io_out, irq_register, irq_ack, irq_wait |
| 0x80-0x84 | open, read, write, close, stat |
| 0xF0-0xF2 | debug_print, get_time, get_info (subcommands: register_service, lookup_service, request_io_ports) |

All syscalls routed through `syscall_dispatcher` in `catalyst/src/syscall/handler.rs`.

## What Works
- UEFI bootloader loads signed Polymer kernel + 13 user programs from ESP
- **Secure Boot trust chain**: UEFI (RSA) → bootloader → Dilithium2 (PQ) → kernel
- Kernel boots, initializes interrupts (APIC timer at 10 Hz), paging, IPC, scheduler
- 13 user processes with preemptive multitasking (timer-driven context switching)
- IPC ping-pong: send "ping", yield, receive "pong" — full round-trip works
- Voluntary context switch (SYS_YIELD) with callee-saved register preservation
- Per-process page tables with kernel memory isolation (Phase 8)
- **Per-process kernel stacks** — dedicated SYSCALL/TSS stack per process (Phase 9)
- **Process cleanup on exit** — SYS_EXIT frees stack frames, kernel stack, and page tables (Phase 9)
- **Memory/capability syscalls tested end-to-end** — SYS_MAP/UNMAP, identify/derive/grant/revoke (Phase 9)
- **User-space size-class pool allocator** — 8 size classes (32B–4096B), bitmap-based slot tracking, real deallocation, zero fragmentation by construction (Phase 22)
- **Service registry** — register/lookup services by name via SYS_GET_INFO subcommands (Phase 11)
- **Echo server/client** — IPC service discovery + message exchange end-to-end (Phase 11)
- **User-space I/O port access** — capability-checked SYS_IO_IN/OUT for drivers (Phase 12)
- **User-space serial driver** — writes to COM1 via I/O port capabilities (Phase 12)
- **Interrupt forwarding** — timer ticks delivered to user-space via atomic notifications (Phase 13)
- **Dynamic process creation** — SYS_SPAWN creates processes from BootInfo program table (Phase 14)
- **ACPI CPU topology** — MADT parsing discovers CPU count and APIC IDs (Phase 18A)
- **Per-CPU data** — GS base MSR points to per-CPU state, BSP initialized (Phase 18B)
- **AP startup** — INIT-SIPI-SIPI wakes APs, 16→32→64-bit trampoline, per-CPU APIC init (Phase 18C)
- **Per-CPU GDT/TSS** — each CPU has own GDT+TSS with per-CPU RSP0/IST stacks, SYSCALL MSRs (Phase 18D)
- **SMP scheduling** — APs pick processes from shared ready queue, per-CPU current/quantum tracking (Phase 18E)
- **TLB shootdown** — IPI vector 0xFE flushes remote TLBs on process exit and page table changes (Phase 18F)
- **Demand paging** — VMA-tracked lazy stack growth, page fault handler allocates on first access (Phase 15)
- **Contiguous frame allocation** — alloc_contiguous(n)/free_contiguous for multi-page kernel structures (Phase 19)
- **64KB per-process kernel stacks** — 16 usable + 1 guard page, canary-checked on every syscall return and timer tick; supports Dilithium2 signature verification in SYS_SPAWN (Phase 19→24)
- **RAM filesystem** — in-kernel ramfs with create/open/read/write/close/stat syscalls (Phase 16)
- **File descriptors** — per-process FD table, O_RDONLY/O_WRONLY/O_RDWR/O_CREATE/O_TRUNC flags (Phase 16)
- **fs_test** — end-to-end test: create, write, close, re-open, read-back verify, stat, truncate (Phase 16)
- **Scaled resource limits** — 64 processes, 16-msg IPC queues, 16 capabilities/FDs/VMAs per process, 128 files (Phase 20)
- **Typed pool allocator** — conservation-by-construction (Noether), zero fragmentation (thermodynamics), apoptotic cleanup (biology) (Phase 21)
- **6 subsystems pool-backed** — FD table, VMA table, IO capabilities, memory capabilities, IPC process table, scheduler process table (Phase 21)
- **Per-process pool lifecycle** — `process_pools::init(pid)` / `process_pools::cleanup(pid)` on spawn/exit (Phase 21)
- **Contract registry** — formal assume-guarantee chains across allocator layers in `formal/contracts/registry.yaml` (Phase 21)
- **Shared memory** — user-space memory server with CREATE/ATTACH/DETACH/DESTROY protocol (Phase 23)
- **SYS_SHM_CREATE** — contiguous frame allocation + capability creation in one syscall (Phase 23)
- **Cross-process memory sharing** — writer creates region, reader attaches and reads same physical frames via capability derivation (Phase 23)
- **Capability syscalls fixed** — SYS_CAP_DERIVE/SYS_CAP_GRANT now properly derive and grant capabilities (Phase 23)
- **SYS_CALL blocking fixed** — synchronous IPC call properly blocks, context-switches, and resumes (Phase 23)
- **Dual-pool frame allocator** — PT frames from dedicated 512-frame pool, data frames from main pool; structural isolation prevents cross-contamination (Phase 24 prerequisite)
- **Kernel frame reservation** — bootloader marks kernel physical frames as allocated in the frame allocator (Phase 24 prerequisite)
- **Per-process stack PDPT** — fresh PDPT at PML4[223] per process prevents stack page table cross-contamination (Phase 24 prerequisite)
- **Program metadata syscalls** — INFO_PROGRAM_COUNT and INFO_PROGRAM_NAME expose boot program table to user space (Phase 24)
- **ProgramInfo name field** — 16-byte null-terminated name stored by bootloader from filesystem path (Phase 24)
- **Primer init process** — user-space init that discovers programs dynamically and spawns in dependency order (Phase 24, complete: spawns all 17 programs)
- **Universal Trace Channel** — runtime-switchable syscall tracing with per-CPU ring buffers (Phase 25)
- **Trace Mode 0/1** — atomic mode switch: 0 = off (zero overhead), 1 = metadata (timestamp, PID, syscall#, arg1, result, duration) (Phase 25)
- **Per-CPU trace ring buffers** — 256 entries per CPU, lock-free single-writer, structured serial drain on shutdown (Phase 25)
- **INFO_SET/GET_TRACE_MODE** — SYS_GET_INFO subcommands to enable/disable tracing at runtime (Phase 25)
- **Boot flag trace enable** — place `\EFI\SYNTHOS\TRACE` on ESP to enable tracing at boot; `boot_flags` field in BootInfo (Phase 25)
- Page fault handler: demand-pages within VMAs, kills process on invalid access
- Isolation test: attacker reading kernel memory → page fault → killed; victim continues
- Boot test passes: `./scripts/test-catalyst-boot.sh` (auto-signs kernel, Primer spawns 17 programs)
- Secure Boot test: `./scripts/secureboot/test-secureboot.sh` (full chain verification)

## What Doesn't Work / Known Issues
- ~~**Memory monomer**~~ — **REPLACED in Phase 23**: dead stub deleted, replaced by user-space shared memory server
- ~~**SYS_SPAWN kernel GPF after 5 calls**~~ — **FIXED**: USER_RSP global in syscall_entry was overwritten when preempted process's syscall slot was reused; user RSP now saved on per-process kernel stack
- ~~**SYS_SPAWN user-mode page fault after 5th spawn**~~ — **FIXED**: two root causes: (1) USER_* globals race — all user registers now saved on per-process kernel stack, eliminating shared-global preemption races; (2) kernel stack overflow — Dilithium2 signature verification during SYS_SPAWN exceeded 16KB stack, corrupting adjacent frames; per-process kernel stacks now 64KB (16 pages)
- **No persistent storage** — RAM filesystem is volatile (cleared on reboot), programs still loaded from ESP
- ~~**4KB kernel stack overflow**~~ — **RESOLVED in Phase 19**: per-process kernel stacks now 64KB (16 contiguous pages; increased from 16KB to support Dilithium2 verification in SYS_SPAWN)

## Formal Verification
- **Kani harnesses** — 206 verified in catalyst-verified + 3 in catalyst/memory (including 6 isolation proofs)
  - Phase 14.5 added 23 proofs: heap allocator (5), service registry (5), I/O capabilities (4), IRQ forwarding (5), spawn lifecycle (4)
  - Phase 15 added 3 proofs: VMA bounds, capacity, demand-page containment
  - Phase 18.5 added 35 proofs: per-CPU data (6), trampoline layout/GDT encoding (10), IPI encoding/synchronization (11), SMP scheduler isolation (8)
  - Phase 19 added 10 proofs: contiguous allocation (8 in allocator), address arithmetic (2 in memory.rs)
  - Phase 16 added 8 proofs: file capacity (1), duplicate names (1), FD isolation (1), read/write consistency (1), close invalidation (1), permissions (1), empty name (1), FD capacity (1)
  - Phase 21 added 18 proofs: typed pool conservation/phase-space/handles (12), compartment lifecycle/apoptosis (6)
  - Phase 22 added 11 proofs: size-class routing (1), per-class conservation (1), cross-class conservation (1), cross-class isolation (1), free-enables-realloc (1), alignment (2: small+large class), double-free (1), exhaustion (1), growth-bounded (1), large-alloc independence (1)
  - Phase 23 added 11 proofs: capability range (2: single+multi page), derived subset (1), handle uniqueness (1), refcount conservation (1), destroy safety (1), region preservation (1), packed return value (1), page count bounds (1), region capacity (1), invalid handle rejection (1)
  - Phase 24 prep added 3 proofs in catalyst/memory.rs: PT pool isolation (1), PT address round-trip (1), frame conservation with PT pool (1)
  - Phase 25 added 10 proofs: entry size/alignment (2), mode-zero guard (1), ring buffer wrap (1), CPU isolation (1), mode bounds (1), buffer capacity (1), drain ordering (1), TSC wrapping (1), zero entry (1)
- **TLA+ specs** — 25 specifications in `formal/tla/` (including PageTableIsolation)
  - Phase 14.5 added 3 specs: ServiceRegistry, IrqForwarding, SpawnLifecycle
  - Phase 18.5 added 2 specs: SMPStartup (AP boot protocol), TLBShootdown (IPI coherence)
  - Phase 19 added 1 spec: ContiguousAllocator (53,762 states, 11 invariants verified)
  - Phase 16 added 1 spec: RAMFilesystem (file ops, FD validity, capacity bounds)
  - Phase 21 added 1 spec: TypedPool (13,089 states, 8 invariants: Conservation, PhaseSpace, FrameConservation)
  - Phase 23 added 1 spec: SharedMemory (5,633,608 states, 7 invariants: RefcountNonNeg, DestroyRequiresZeroRefcount, OwnerRetainsPerms, AttachImpliesActive, RegionConservation, HandleMonotonicity, TypeOK)
  - Phase 24 prep added 1 spec: DualPoolAllocator (11,776 states, 9 invariants: PoolDisjointness, TypePreservation, PTConservation, DataConservation, TotalConservation, NoCrossContamination, ProcessIsolation, DeadProcessClean, TypeOK)
  - Phase 24 added 1 spec: SyscallRegisterSave (13,500 states with 3 procs, 3 invariants: ContextIntegrity, StackIsolation, TypeOK — proves per-process stack saves prevent preemption races on user registers)
  - Phase 25 added 1 spec: TraceChannel (5 invariants: TypeOK, BufferBounded, ModeZeroEmpty, NonInterference, OrderPreservation)
  - Phase 25.5 added 1 spec: SyncIPC (155,421 states, 7 invariants: CallReplyPtrSaved, CallTargetCleared, NoReplyWithoutRequest, QueueBounded, NoSelfCall, PendingRequestConsistency, TypeOK — proves synchronous CALL/REPLY round-trip preserves call state across preemption and spurious unblocks)
- **Refinement mappings** — 6 documented in `formal/refinement/`
- **Contract registry** — `formal/contracts/registry.yaml` (assume-guarantee chains across 5 layers, including size-class allocator at layer 0.5 and shared memory at layer 4)

## Planned Phases
- **Phase 24** — Primer init process (complete: all 17 programs spawned, stack overflow + register races fixed)
- **Phase 25** — Universal Trace Channel (complete: Mode 0/1 with per-CPU ring buffers, serial drain, 9 Kani proofs, TLA+ spec; Mode 2 full-payload deferred)
- **Phase 25.5** — SYS_CALL/SYS_REPLY TLA+ spec (complete: SyncIPC.tla, 155,421 states, 7 invariants verified)
- **Phase 26** — Intent enforcement: manifest-based MAC via PolicyServer monomer. See `docs/PLANNED_INTENT_ENFORCEMENT.md`

## Debugging
- Boot hangs silently? Check serial output with `--features debug-log`
- Bootloader crash? The custom panic handler writes to COM1 (0x3F8)
- Bootloader MemoryMapOwned bug: BootInfo setup is inlined into efi_main because
  calling it as a function corrupts UEFI pool state (uefi crate 0.37 interaction)
- Use `readelf -S` to check ELF section layout matches what polymer-link produces

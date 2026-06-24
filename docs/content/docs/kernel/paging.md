+++
title = "Paging and Memory"
weight = 40
+++

Catalyst manages virtual memory using the x86-64 four-level page table hierarchy. The
paging subsystem in `catalyst/src/paging.rs` handles address translation, frame
allocation, and capability-based access control on memory regions. Its formal
specification, `formal/tla/PageTable.tla`, verifies translation correctness, TLB
coherence, and capability coverage.

## Page table structure

x86-64 translates 48-bit virtual addresses through four levels of page tables:

| Level | Name | Entry covers |
|-------|------|--------------|
| 4 | PML4 (Page Map Level 4) | 512 GiB |
| 3 | PDPT (Page Directory Pointer) | 1 GiB |
| 2 | PD (Page Directory) | 2 MiB |
| 1 | PT (Page Table) | 4 KiB |

Each table contains 512 entries. A virtual address is split into four 9-bit indices
(one per level) plus a 12-bit page offset. The CR3 register holds the physical address
of the PML4 for the currently running process. On context switch, the scheduler loads
the new process's CR3 value, switching the entire address space.

Every process has its own PML4, providing full address space isolation. The kernel
occupies a fixed region mapped into every process's address space.

## Memory layout

The kernel is linked at virtual address `0x200000`, controlled by the linker script
`catalyst/linker.ld`. BSS addresses are not fixed -- they shift as code changes. The
Polymer binary format records section addresses in its headers, so no relocations are
needed (SynthOS uses a static relocation model by design).

The bootloader sets up initial page tables before transferring control to the kernel.
After boot, the kernel manages all page table modifications through its paging subsystem.

## Page frame allocator

The frame allocator tracks available physical memory. At boot, the bootloader passes a
memory map (via `BootInfo`) describing which physical regions are usable. The allocator
distributes 4 KiB frames to processes on demand (via the `map` syscall) and reclaims
them on process exit.

Each `ProcessEntry` tracks `allocated_frames` -- the number of physical frames allocated
to that process through `SYS_MAP` auto-allocation.

## Typed pool allocator

SynthOS does not use a buddy allocator or slab allocator. Instead, kernel-internal
data structures use a typed pool allocator designed from cross-disciplinary principles.

The typed pool draws on three research domains:

- **Thermodynamics (free energy)**: Slot reuse follows a minimum-energy principle. When a
  slot is freed, it enters a "free energy" state -- available for reuse with minimal
  overhead. The allocator preferentially reuses recently freed slots (temporal locality),
  analogous to a system minimizing free energy by reusing available states before
  allocating new ones.

- **Biology (apoptosis)**: Process pool cleanup follows programmed cell death. When a
  process exits, all its pool allocations are destroyed atomically in a single operation --
  per-process pools are initialized at spawn and destroyed as a unit at exit. There is no
  gradual deallocation or reference counting. This mirrors apoptosis: the cell dismantles
  itself completely, and its components are recycled by the system.

- **Noether's theorem (conservation)**: The total number of pool slots is conserved. Every
  allocation decrements the free count; every deallocation increments it. The invariant
  `free + allocated = total` holds at every point. This conservation law is verified by
  Kani proofs in `catalyst-verified`.

The typed pool is implemented in pure safe Rust in `catalyst-verified`, with formal
verification ensuring that the conservation invariant, bounds checks, and type safety
are maintained.

## Capability-gated memory operations

Memory syscalls (`0x30`--`0x34`) are gated by capabilities:

| Syscall | Number | Operation |
|---------|--------|-----------|
| `map` | `0x30` | Map a virtual page to a physical frame |
| `unmap` | `0x31` | Remove a mapping |
| `grant` | `0x32` | Transfer a memory capability to another process |
| `revoke` | `0x33` | Revoke a memory capability |
| `shm_create` | `0x34` | Create a shared memory region |

A process can only map pages within regions authorized by its memory capabilities. The
`grant` and `revoke` syscalls allow controlled sharing -- a server can grant a client
read-only access to a buffer, then revoke it after the operation completes.

Shared memory regions (`shm_create`) allocate a contiguous set of physical frames and
return a `MemoryCapability`. The creating process can then grant this capability to
other processes for zero-copy IPC.

## Formally verified properties

The `PageTable.tla` specification verifies:

- **Translation correctness** -- each virtual address maps to at most one physical frame
- **No spurious translations** -- unmapped addresses produce faults, not stale data
- **TLB coherence** -- a TLB flush guarantees that subsequent translations reflect the
  current page table state
- **Frame tracking** -- every allocated frame appears in exactly one process's mappings
- **Permission enforcement** -- page table flags match the capability's permission bits
- **Capability coverage** -- every mapping is authorized by a valid capability

+++
title = "Storage"
weight = 30
+++

## Overview

The SynthOS storage stack is an NVMe-backed, content-addressed filesystem
designed from first principles. It replaces the earlier virtio-blk driver with
a native NVMe driver and builds a filesystem that exploits NVMe hardware
commands for atomic operations, hardware-accelerated erasure, and block
management.

The full design rationale is documented in ADR-001 (`.lean/decisions/ADR-001-storage-stack.md`)
and the detailed architecture in `docs/STORAGE_DESIGN.md`.

## Design Decisions

### NVMe Only

SynthOS uses NVMe as its sole block device interface. The virtio-blk driver was
removed because:

- virtio-blk is a paravirtualization protocol that exists only in VMs. It has
  no real hardware path. NVMe is the universal storage standard on physical
  machines.
- NVMe provides hardware commands that simplify filesystem algorithms:
  **Write Zeroes** (hardware-accelerated block clearing), **TRIM** (informs the
  drive of freed blocks), and **Compare+Write** (atomic compare-and-swap on
  disk).
- SynthOS runs under QEMU TCG (software emulation), where virtio-blk's latency
  advantage over NVMe emulation is narrow.

The NVMe driver is designed against the NVMe command set, not the PCIe
transport, making it ready for future NVMe-over-Fabrics support.

### Content-Addressed Filesystem

Files are stored as immutable blobs identified by their BLAKE3 hash. This
provides three structural properties from a single mechanism:

- **Deduplication**: If two files have the same content, they share the same
  blob. The hash computed for addressing *is* the dedup check.
- **Integrity verification**: The hash is the integrity proof. No separate
  checksum is needed.
- **Crash consistency**: Immutable blobs simplify recovery. A blob is either
  fully written or it is an unreferenced orphan that GC will reclaim.

The filesystem uses B-trees (not LSM trees) for metadata because filesystem
workloads are read-heavy. A B-tree lookup reaches any file among 1 million
entries in 3 disk reads.

## Architecture

```
Application
    |  syscall (open / read / write / close / stat)
    v
Kernel VFS Dispatch (mount table)
    |                    |
    | /tmp (volatile)    | /data (persistent)
    v                    v
RamFS (kernel)      IPC to StorageServer
                         |
                         v
               StorageServer monomer
                +-- Catalog B-tree  (name -> metadata)
                +-- Blob B-tree     (hash -> disk LBA)
                +-- Metadata journal
                +-- Free bitmap
                         |  IPC
                         v
               NVMe driver monomer
```

### VFS Routing

The kernel maintains a mount table that dispatches filesystem syscalls based on
path prefix. The default mount table maps `/tmp` to the in-kernel RamFS
(volatile) and `/` to the StorageServer (persistent). Dispatch uses
longest-prefix matching.

### File Storage Strategies

| File Size | Strategy | Details |
|-----------|----------|---------|
| 0 -- 2 KB | Inline | Stored directly in catalog B-tree leaf nodes |
| 2 -- 4 KB | Packing block | Multiple small files share one 4 KB block |
| 4 -- 64 KB | Direct | One blob with a direct BLAKE3 hash |
| 64 KB+ | Merkle tree | 64 KB chunks with a hash tree |

The 2 KB inline threshold covers approximately 60--70% of small files with zero
block allocation overhead.

## NVMe Commands

The NVMe driver exploits advanced NVMe commands to reduce I/O and eliminate
software complexity:

| Command | Opcode | Use |
|---------|--------|-----|
| Read | `02h` | Blob and B-tree node reads |
| Write | `01h` | Blob writes, journal entries |
| Write Zeroes | `08h` | Secure block deallocation (no data transfer) |
| TRIM (Dataset Management) | `09h` | Inform drive of freed blocks (up to 256 ranges) |
| Compare+Write (fused) | `05h` + `01h` | Atomic B-tree node updates |

**Compare+Write** is particularly significant. It enables journal-free
single-node B-tree updates by atomically comparing the existing node content
and writing the updated version. This halves I/O for the common metadata update
case (2 disk I/Os instead of 4). The journal is only needed for multi-node
operations such as B-tree splits.

## MSI-X Interrupts

All PCI device interrupts use MSI-X (Message Signaled Interrupts - Extended).
MSI-X writes directly to the local APIC's message address region
(`0xFEE0xxxx`), bypassing the I/O APIC entirely. Each NVMe queue gets a
dedicated interrupt vector.

The legacy 8259 PIC is retained only for the kernel timer. MSI-X vectors are
allocated from the range 48--254 (207 available) via a bitmap allocator.

MSI-X is foundational infrastructure: beyond NVMe, it unlocks virtio modern
(1.0+), USB 3.0 (XHCI), and all future PCI devices.

## Boot-Configurable Limits

Two system limits are configurable at boot time rather than compile time:

| Parameter | Default | Purpose |
|-----------|---------|---------|
| `MAX_SHM_PAGES` | 256 (1 MB) | Maximum shared memory pages per allocation |
| `MAX_FRAMES_PER_PROCESS` | 1024 (4 MB) | Maximum frames per process |

These values are set in the `BootInfo` struct and read by the kernel at
startup. Previous hard-coded limits (16 pages / 128 frames) were too small for
storage workloads: NVMe DMA buffers need 16--64 pages, and the StorageServer's
B-tree cache benefits from 256 pages.

Kani verification uses small symbolic constants (4/8) via `cfg(kani)`, so
verification tractability is unaffected.

## Garbage Collection

The filesystem uses **mark-and-sweep** garbage collection with a 60-second
grace period, not reference counting. This decision was informed by btrfs's
experience with recursive refcount updates, which caused 100x write
amplification in some workloads.

The GC algorithm:

1. Build the root set from all content hashes in the catalog B-tree and active
   journal entries.
2. Sweep the blob B-tree: any blob not in the root set and older than 60
   seconds is reclaimed.
3. Optionally issue NVMe TRIM for reclaimed ranges.

The grace period prevents a race where GC could reclaim a blob that has been
written to disk but not yet committed to the journal.

## Crash Consistency

The write sequence ensures crash consistency:

1. Write data blocks to the data pool (crash-safe: unreferenced blobs are
   harmless).
2. Compute the BLAKE3 hash.
3. Append a journal entry (single block write, atomic on NVMe).
4. Background: apply journal entries to B-trees (idempotent replay on
   recovery).

The journal entry is the commit point. Recovery replays un-checkpointed journal
entries, re-applying B-tree updates. Replay is idempotent because
content-addressed insertion of the same hash is a no-op.

## Verification Strategy

The storage stack is verified at multiple layers:

| Layer | Tool | Scope |
|-------|------|-------|
| Crash consistency | TLA+ | Journal, checkpoint, recovery |
| B-tree operations | TLA+ | Atomicity, Compare+Write safety |
| GC correctness | TLA+ | No live blob reclaimed, eventual reclamation |
| Data structures | Kani | Memory safety, bounds, encode/decode |

## Implementation Status

The storage stack is designed but implementation is pending. It spans five plan
items:

- SYNTHOS-034: MSI-X infrastructure
- SYNTHOS-035: Boot-configurable limits
- SYNTHOS-036: NVMe driver
- SYNTHOS-037: StorageServer filesystem
- SYNTHOS-038: VFS routing

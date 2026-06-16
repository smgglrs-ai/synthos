# SynthOS Storage Stack Design

**Status:** Design Complete, Implementation Pending
**Date:** 2026-06-16
**Phases:** SYNTHOS-034 (MSI-X), SYNTHOS-035 (Boot Limits), SYNTHOS-036 (NVMe), SYNTHOS-037 (StorageServer), SYNTHOS-038 (VFS)
**ADR:** `.lean/decisions/ADR-001-storage-stack.md`

---

## Executive Summary

SynthOS's storage stack replaces the existing virtio-blk driver with NVMe and builds a content-addressed filesystem on top. The design prioritizes formal verifiability, no-legacy principles, and hardware-accelerated operations over compatibility with existing filesystem formats.

**Key Metrics:**

- Block driver: NVMe only (~800 lines), replaces virtio-blk (541 lines)
- Interrupt model: MSI-X (~200 lines), replaces legacy PIC for device interrupts
- Filesystem: Content-addressed blobs + B-tree metadata (~2,000-3,000 lines estimated)
- NVMe commands exploited: Write Zeroes, TRIM, Compare+Write (fused)
- Scaling: 100M+ files, multi-TB disks, 50-byte configs to 10 GB images
- Verification: TLA+ for crash consistency, Kani for data structures

---

## Table of Contents

1. [Architecture Overview](#architecture-overview)
2. [MSI-X Interrupt Infrastructure](#msi-x-interrupt-infrastructure)
3. [NVMe Driver](#nvme-driver)
4. [Filesystem Design](#filesystem-design)
5. [On-Disk Layout](#on-disk-layout)
6. [I/O Path Analysis](#io-path-analysis)
7. [Scaling Analysis](#scaling-analysis)
8. [Crash Consistency](#crash-consistency)
9. [Garbage Collection](#garbage-collection)
10. [Secure Erase and Defragmentation](#secure-erase-and-defragmentation)
11. [Multi-Device Support](#multi-device-support)
12. [VFS Routing](#vfs-routing)
13. [System Limit Changes](#system-limit-changes)
14. [Verification Strategy](#verification-strategy)
15. [Future: NVMe-over-Fabrics](#future-nvme-over-fabrics)
16. [References](#references)

---

## Architecture Overview

```
Application
    |
    | syscall (open / read / write / close / stat)
    v
Kernel VFS Dispatch (mount table lookup)
    |                          |
    | /tmp (volatile)          | /data (persistent)
    v                          v
RamFS (kernel)            IPC to StorageServer
                               |
                               v
                     StorageServer monomer
                      +-- Catalog B-tree    (name -> file metadata)
                      +-- Blob B-tree       (hash -> disk location)
                      +-- Metadata journal  (circular, bounded)
                      +-- Inline store      (small files in catalog)
                      +-- Chunk tree        (large files -> Merkle)
                      +-- Free bitmap       (block tracking)
                      +-- Block cache       (hot data in shm)
                               |
                               | IPC
                               v
                     NVMe driver monomer
                      +-- Admin queue pair (BAR0 MMIO)
                      +-- I/O queue(s) (MSI-X per queue)
                      +-- Commands: Read, Write, WriteZeroes,
                      |   TRIM, Compare+Write
                               |
                               | MMIO + MSI-X
                               v
                     NVMe device (QEMU or real hardware)
```

### Component Summary

| Component | Location | Lines (est.) | Purpose |
|-----------|----------|-------------|---------|
| MSI-X infrastructure | catalyst/src/ | ~200 | PCI MSI-X capability + vector allocator |
| Boot limit config | catalyst/src/, interfaces/ | ~20 | Runtime-configurable shm/frame limits |
| NVMe driver | monomers/nvme/ | ~800 | Block device with advanced commands |
| StorageServer | monomers/storage-server/ | ~2,500 | Content-addressed filesystem |
| VFS routing | catalyst/src/syscall/ | ~150 | Mount table + dispatch |

---

## MSI-X Interrupt Infrastructure

### Why MSI-X

The 8259 PIC (Programmable Interrupt Controller) provides 16 shared IRQ lines with edge-triggered interrupts. This is the most legacy component in SynthOS's interrupt path and blocks multi-queue NVMe, virtio modern, and all future PCI devices.

MSI-X (Message Signaled Interrupts - Extended) replaces wire-based interrupts with memory writes. Each device/queue gets a dedicated interrupt vector written directly to the local APIC.

### Architecture

```
PCI Device (e.g., NVMe)
    |
    | MSI-X: writes to 0xFEE0xxxx (local APIC address)
    v
Local APIC (already working in SynthOS)
    |
    | Delivers interrupt on allocated vector (48-254)
    v
IDT handler -> forward to user-space monomer
```

MSI-X bypasses the I/O APIC entirely. The I/O APIC is discovered via ACPI MADT but remains uninitialized.

### Implementation Components

| Component | Lines | Description |
|-----------|-------|-------------|
| PCI capability walker | ~50 | Walk capability list (offset 0x34), find MSI-X (ID 0x11) |
| MSI-X table access | ~40 | Read/write 16-byte entries in BAR memory |
| Vector allocator | ~30 | Bitmap for vectors 48-254 (207 available) |
| Enable/configure API | ~40 | Per-device MSI-X setup |
| User-space syscall | ~40 | Let monomers request MSI-X vectors |

### MSI-X Table Entry Format

```
Offset  Size  Field
0x00    4     Message Address Low  = 0xFEE00000 | (dest_apic_id << 12)
0x04    4     Message Address High = 0x00000000 (for < 4GB)
0x08    4     Message Data         = vector_number | (delivery_mode << 8)
0x0C    4     Vector Control       = bit 0: mask
```

### Vector Allocation

```
Vectors 0-31:   CPU exceptions (reserved)
Vectors 32-47:  Legacy PIC (kernel timer on 32, rest available)
Vectors 48-254: MSI-X device vectors (207 available)
Vector 255:     Spurious interrupt (reserved)
```

A 32-byte bitmap allocator manages the MSI-X vector pool.

---

## NVMe Driver

### Design Principle

The driver codes against the **NVMe command set**, not the PCIe transport. Data structures (submission/completion queues, PRP lists) are transport-agnostic. This prepares for NVMe-over-Fabrics (RDMA, TCP) without driver rewrites.

### NVMe Controller Initialization

```
1. PCI enumeration: find NVMe device (class 01h/08h/02h)
2. Map BAR0 MMIO region via request_mmio() syscall
3. Reset controller (CC.EN = 0, wait for CSTS.RDY = 0)
4. Configure Admin Queue:
   a. Allocate Admin Submission Queue (ASQ) via shm_create
   b. Allocate Admin Completion Queue (ACQ) via shm_create
   c. Write ASQ/ACQ base addresses to AQA register
5. Enable controller (CC.EN = 1, wait for CSTS.RDY = 1)
6. Identify Controller (Admin command)
7. Identify Namespace 1 (Admin command)
8. Create I/O Completion Queue (Admin command, MSI-X vector assigned)
9. Create I/O Submission Queue (Admin command, linked to CQ)
10. Register as "nvme0" IPC service
```

### Command Set

| Opcode | Command | Use in Filesystem |
|--------|---------|-------------------|
| 01h | Write | Blob writes, journal entries |
| 02h | Read | Blob reads, B-tree node reads |
| 05h | Compare | Part of fused Compare+Write |
| 08h | Write Zeroes | Secure block deallocation (no data transfer) |
| 09h | Dataset Management | TRIM: inform drive of freed blocks (256 ranges) |
| Fused | Compare+Write | Atomic B-tree node updates (journal-free) |

### Submission Queue Entry (64 bytes)

```
DWord  Field
0      Opcode (8b) | Fused (2b) | PSDT (2b) | CID (16b)
1      NSID (namespace ID)
2-3    Reserved
4-5    MPTR (metadata pointer)
6-7    PRP1 (data pointer 1)
8-9    PRP2 (data pointer 2 or PRP list pointer)
10     Starting LBA (low)
11     Starting LBA (high)
12     Number of LBAs (16b) | flags
13-15  Command-specific
```

### Completion Queue Entry (16 bytes)

```
DWord  Field
0      Command-specific
1      Reserved
2      SQ Head Pointer (16b) | SQ ID (16b)
3      Status (15b) | Phase (1b) | CID (16b)
```

### IPC Service Protocol

The NVMe monomer registers as `"nvme0"` and serves requests via IPC:

| Command | Request (64-byte IPC msg) | Response | Shared Memory |
|---------|--------------------------|----------|---------------|
| READ | cmd=1, lba (u64), count (u16) | status | Data written to caller's shm region |
| WRITE | cmd=2, lba (u64), count (u16) | status | Data read from caller's shm region |
| WRITE_ZEROES | cmd=3, lba (u64), count (u16) | status | None (hardware zeroes) |
| TRIM | cmd=4, lba (u64), count (u16) | status | None (hint to drive) |
| COMPARE_WRITE | cmd=5, lba (u64), count (u16) | status | Compare data + write data in shm |
| CAPACITY | cmd=6 | cap_lo, cap_hi | None |

### QEMU Configuration

```bash
-drive id=disk0,file=disk.raw,format=raw,if=none,aio=native,cache.direct=on \
-device nvme,serial=synthos0,drive=disk0,max_ioqpairs=4,msix_qsize=5,mdts=7
```

---

## Filesystem Design

### Design Principles

1. **Content-addressed immutable blobs** — identified by BLAKE3 hash. Dedup, integrity, and Merkle verification are structural properties, not added features.
2. **B-tree indexes** — read-optimized (3 disk reads for 1M files). Filesystem metadata is read-dominated; LSM trees optimize for the wrong axis.
3. **No reference counting** — mark-and-sweep GC with grace period. btrfs showed 100x write amplification from refcount cascades.
4. **Free-space bitmap, not log-structured data** — avoids LFS segment-cleaning WAF (20x at 90% utilization). Blobs freed in-place.
5. **Compare+Write for atomic metadata** — journal-free single-node B-tree updates (the common case).
6. **Flat namespace** — slash-delimited names, no inode indirection. Simpler to verify.

### Cross-Disciplinary Origins

Following the typed-pool precedent (thermodynamics, biology, Noether):

- **Content addressing** originates from cryptography (Merkle trees, 1979), not filesystem design. The hash function provides both identity and integrity — a single mechanism instead of separate filename + checksum.
- **Immutable objects with a mutable reference layer** mirrors append-only event logs from distributed systems theory (event sourcing).
- **Mark-and-sweep GC** is from programming language runtime design (McCarthy, 1960), not filesystem design. Applied here because filesystem blobs have the same lifecycle properties as heap objects: allocated, referenced, unreferenced, reclaimable.

### File Storage Strategies

| File Size | Strategy | Storage | Overhead |
|-----------|----------|---------|----------|
| 0 - 2 KB | Inline in catalog B-tree leaf | No blob allocation | ~1:1 (metadata only) |
| 2 - 4 KB | Packing block (multiple small files share one 4 KB block) | Shared blob | ~1.5:1 |
| 4 - 64 KB | Direct block allocation (1-16 blocks) | 1 blob, direct hash | < 2:1 |
| 64 KB+ | Merkle tree of 64 KB chunks | N blobs + hash tree | < 1.001:1 |

### Catalog B-tree Entry (Variable-Size)

```
Field              Size      Notes
name_hash          8 bytes   BLAKE3 truncated, for B-tree ordering
name_len           1 byte    0-255
name               0-255 B   UTF-8 filename (slash-delimited path)
flags              2 bytes   INLINE, PACKED, CHUNKED, SECURE_DELETE
size               8 bytes   File size in bytes
mtime              8 bytes   Modification timestamp (no atime, no ctime)
content_hash       32 bytes  BLAKE3 hash of content (or root of Merkle tree)
inline_data        0-2048 B  Present if INLINE flag set

Fixed overhead: ~59 bytes + name length
```

### Blob B-tree Entry

```
Field              Size      Notes
content_hash       32 bytes  BLAKE3 (key)
disk_lba           8 bytes   Logical block address
size               4 bytes   Size in bytes
flags              4 bytes   Reserved

Total: 48 bytes per entry
```

### Merkle Tree for Large Files

```
File (> 64 KB)
    |
    v
Root hash (in catalog entry)
    |
    +-- Indirect block (hashes of chunk groups)
    |       |
    |       +-- Chunk hash 0 -> 64 KB data block
    |       +-- Chunk hash 1 -> 64 KB data block
    |       +-- ...
    +-- (deeper levels for very large files)
```

| File Size | Chunks (64 KB) | Merkle Depth | Hash Overhead |
|-----------|----------------|--------------|---------------|
| 1 MB | 16 | 1 | 512 B (0.05%) |
| 64 MB | 1,024 | 1 | 32 KB (0.05%) |
| 1 GB | 16,384 | 2 | 640 KB (0.06%) |
| 10 GB | 163,840 | 2 | 6.4 MB (0.06%) |

Random write to a large file rewrites one 64 KB chunk + rehashes the path (depth levels). For a 1 GB file: ~424 us (1 chunk write + 2 hash recomputes + 1 metadata update).

---

## On-Disk Layout

```
Region             Size (1 GB disk)      Purpose
-------------------------------------------------------------
Superblock         4 KB (1 block)        Magic, version, region offsets, hash algo,
                                         mount count, checkpoint hash, ML-DSA-44 pubkey,
                                         chunk map (for multi-device)
Journal            4 MB (1024 blocks)    Circular append-only metadata log
Catalog B-tree     Dynamic               name -> file metadata (with inline data)
Blob B-tree        Dynamic               hash -> {disk_lba, size}
Free bitmap        1 bit per block       Reclaimable block tracking
Data pool          Remainder             64 KB-aligned content-addressed chunks
```

### Superblock (4 KB)

```
Offset  Size    Field
0x000   8       Magic: "SYNTHFS\0"
0x008   4       Version (major.minor)
0x00C   4       Block size (4096)
0x010   8       Total blocks
0x018   8       Journal start LBA
0x020   8       Journal size (blocks)
0x028   8       Catalog root LBA
0x030   8       Blob index root LBA
0x038   8       Free bitmap start LBA
0x040   8       Data pool start LBA
0x048   8       Journal head (oldest valid entry)
0x050   8       Journal tail (next write position)
0x058   4       Mount count
0x05C   4       Hash algorithm (1 = BLAKE3)
0x060   8       Last checkpoint timestamp
0x068   32      Last checkpoint hash
0x088   2420    ML-DSA-44 checkpoint signature
0x9DC   2       Chunk map entry count
0x9DE   ...     Chunk map entries (for multi-device, see section 11)
        ...     Padding to 4096
0xFFC   4       Superblock CRC32
```

### Journal Entry (variable, ~64-128 bytes)

```
Field              Size      Notes
sequence_number    8 bytes   Monotonic, for replay ordering
operation          1 byte    CREATE=1, WRITE=2, DELETE=3, RENAME=4
name_hash          8 bytes   Catalog key
content_hash       32 bytes  New blob hash (or zero for DELETE)
size               8 bytes   New file size
mtime              8 bytes   Timestamp
name_len           1 byte    Length of name
name               0-255 B   File name (for CREATE/RENAME)
entry_crc          4 bytes   CRC32 of this entry
```

Journal wraps circularly. When journal reaches 75% capacity, a background checkpoint flushes the catalog and blob B-trees to disk, then advances the journal head.

---

## I/O Path Analysis

### Performance Constants

| Component | Cost | Source |
|-----------|------|--------|
| IPC round-trip (SynthOS, 2 context switches) | ~1-3 us | Measured (seL4-class) |
| BLAKE3 hash (4 KB) | ~2 us | BLAKE3 paper, AVX2 |
| BLAKE3 hash (64 KB) | ~8 us | BLAKE3 paper, AVX2 |
| NVMe 4 KB read (QEMU emulated) | ~200 us | KVM wiki + emulation overhead |
| NVMe 4 KB write (QEMU emulated) | ~200 us | KVM wiki + emulation overhead |
| NVMe Write Zeroes (any range) | ~50 us | No data transfer, FTL metadata only |
| NVMe TRIM (up to 256 ranges) | ~50 us | Hint, immediate ACK |
| ML-DSA-44 sign | ~300 us avg, p99 ~2.1 ms | CIRCL benchmarks |
| ML-DSA-44 verify | ~150 us | CIRCL benchmarks |

### Read Path: read("hello.txt", buf, 4096)

| Step | Detail | Cost |
|------|--------|------|
| 1 | Syscall -> VFS -> IPC to StorageServer | ~2 us |
| 2 | Catalog B-tree lookup (1M files, root cached) | 2 reads x ~210 us = 420 us |
| 3 | Inline check: if file <= 2 KB, data is in step 2 | 0 us (done) |
| 4 | Blob B-tree lookup (if not inline) | 1 read x ~210 us |
| 5 | Read data block via NVMe | ~210 us |
| 6 | Optional BLAKE3 verify | ~2 us |
| 7 | Copy to app via shm | ~0.5 us |
| **Total (inline, <= 2 KB)** | | **~422 us** |
| **Total (4 KB file, 1M files)** | | **~843 us** |

### Write Path: write("hello.txt", data, 4096)

| Step | Detail | Cost |
|------|--------|------|
| 1 | Syscall -> VFS -> IPC to StorageServer | ~2 us |
| 2 | BLAKE3 hash data | ~2 us |
| 3 | Blob B-tree dedup check (in-memory or 1 read) | 0-210 us |
| 4 | Write data block via NVMe (if new) | ~210 us |
| 5 | Append journal entry (1 block write) | ~210 us |
| 6 | Background: apply journal to B-trees | amortized |
| **Total (new content)** | | **~424-634 us** |
| **Total (dedup hit)** | | **~214-424 us** |

### Write Path with Compare+Write (B-tree Update)

Without Compare+Write (journal required):

```
1. Read B-tree node           ~210 us
2. Modify in memory           ~0 us
3. Journal: "will update X"   ~210 us  <-- needed for crash safety
4. Write updated node         ~210 us
5. Mark journal entry done    ~210 us
Total: ~840 us, 4 disk I/Os
```

With NVMe Compare+Write (fused, journal-free):

```
1. Read B-tree node           ~210 us
2. Modify in memory           ~0 us
3. Compare+Write (atomic)     ~210 us  <-- if node changed, fails safely
Total: ~420 us, 2 disk I/Os
```

**2x fewer I/Os for every single-node metadata update.** The journal is only needed for multi-node operations (B-tree splits, which are rare).

---

## Scaling Analysis

### B-tree Parameters

| Parameter | Value |
|-----------|-------|
| Block/page size | 4 KB |
| Key size (catalog) | 16 bytes (8B name hash + 8B tiebreaker) |
| Fanout (catalog) | ~170 (4KB / (16B key + 8B ptr)) |
| Fanout (blob index) | ~80 (4KB / (32B hash + 8B ptr + 8B value)) |
| Inline threshold | 2 KB |

### File Count Scaling

| Files | Catalog B-tree Depth | Lookup Reads | Lookup Latency |
|-------|---------------------|-------------|----------------|
| 1,000 | 1 | 1 | ~210 us |
| 100,000 | 2 | 2 (root cached) | ~420 us |
| 1,000,000 | 3 | 2 (top 2 cached) | ~420 us |
| 10,000,000 | 3 | 2 (top 2 cached) | ~420 us |
| 100,000,000 | 4 | 3 (top 2 cached) | ~630 us |

With a 64 KB node cache (16 pages of shm), the top 2 B-tree levels stay in memory. This covers up to ~16M files with a single disk read per lookup.

With a 1 MB node cache (256 pages, the new MAX_SHM_PAGES default), caching extends further into the tree, and bulk I/O operations benefit from larger transfer buffers.

### Disk Size Scaling

| Disk Size | Blocks (4 KB) | Free Bitmap Size | Addressing |
|-----------|---------------|------------------|------------|
| 1 GB | 262,144 | 32 KB | u64 LBA |
| 64 GB | 16,777,216 | 2 MB | u64 LBA |
| 1 TB | 268,435,456 | 32 MB | u64 LBA |
| 64 ZB (max) | 2^64 | theoretical | u64 LBA |

Note: libsynthos blk client currently uses u32 sector addresses (2 TB max). The NVMe driver uses u64 natively. The libsynthos NVMe client API will use u64 from the start.

### Blob Index Scaling

| Unique Blobs | Blob B-tree Size | In-Memory Feasibility |
|-------------|-----------------|----------------------|
| 100,000 | 4.8 MB | Yes (within shm budget) |
| 1,000,000 | 48 MB | No — on-disk B-tree required |
| 10,000,000 | 480 MB | No — on-disk B-tree |

Above ~100K unique blobs, the blob index must be a B-tree on disk (same structure as the catalog, fanout ~80, cached top levels).

### I/O Summary at Scale

| Operation | 1K files | 1M files | 100M files |
|-----------|----------|----------|------------|
| Open (lookup) | 210 us | 420 us | 630 us |
| Read 4 KB | 420 us | 630 us | 840 us |
| Read 64 KB (cached meta) | 210 us | 420 us | 630 us |
| Write 4 KB (new file) | 630 us | 840 us | 1,050 us |
| Write 4 KB (dedup hit) | 420 us | 630 us | 840 us |
| Random write 1 byte in 1 GB file | 630 us | 840 us | 1,050 us |
| Delete | 420 us | 630 us | 840 us |

Each ~210 us unit = 1 batched NVMe I/O. Catalog and blob B-tree reads may overlap.

---

## Crash Consistency

### Write Sequence

```
1. Write data block(s) to data pool     (crash-safe: unreferenced blobs)
2. Compute BLAKE3 hash                  (pure computation, no I/O)
3. Append journal entry: {name, hash}   (single block write = atomic commit)
4. Background: apply journal to B-trees (idempotent replay on recovery)
```

### Invariants

- **Data blocks are immutable.** A content-addressed blob, once written, is never modified. If the system crashes during step 1, the blob is an unreferenced orphan — GC will reclaim it.
- **The journal entry is the commit point.** Step 3 is a single-block write, which NVMe guarantees atomic (AWUN >= 1 block on all compliant controllers). If the system crashes before step 3 completes, the operation never happened.
- **B-tree updates are derived from the journal.** If the system crashes during step 4, recovery replays the journal from head to tail, re-applying B-tree updates. Replay is idempotent because content addressing means re-inserting the same hash is a no-op.

### Recovery

```
On mount:
1. Read superblock, validate CRC
2. Read journal from head to tail
3. For each journal entry:
   a. Check if B-tree already reflects this entry
   b. If not, apply the B-tree update
4. Continue normal operation
```

Recovery cost = O(journal entries since last checkpoint). With journal checkpointing every 1024 entries, recovery replays at most 1024 entries.

### Compare+Write and Crash Safety

When a single B-tree node is updated via NVMe Compare+Write:

- If the compare succeeds and the write completes: the node is atomically updated.
- If the compare fails (node changed by concurrent operation): the operation fails safely, retry with fresh read.
- If the system crashes during the fused operation: the node contains either the old value (compare not yet done) or the new value (write completed). Never a partial update.

This eliminates the journal for single-node mutations. The journal is only needed for multi-node operations (B-tree splits require updating parent + new sibling + old node atomically).

### TLA+ Specification Scope

The TLA+ spec for crash consistency models:

- Journal append as a sequence of log entries with a crash oracle
- B-tree checkpoint as a derived state from the journal
- Recovery as replay of un-checkpointed journal entries
- Proof that the recovered state is equivalent to the pre-crash committed state

---

## Garbage Collection

### Strategy: Mark-and-Sweep with Grace Period

**No reference counting.** btrfs demonstrated catastrophic write amplification from recursive refcount updates: 40 MB of user data generated 5 GB+ of writes (100x WAF). Even btrfs plans to eliminate metadata refcounting in Extent Tree v2.

### Algorithm

```
GC cycle (runs in background when idle):

1. Build root set:
   - All content hashes referenced by catalog B-tree entries
   - All content hashes referenced by active journal entries

2. Sweep blob B-tree:
   - For each blob entry, check if its hash is in the root set
   - If not in root set AND blob age > grace_period (60s):
     mark as reclaimable in free bitmap

3. Optionally: issue NVMe TRIM for reclaimed ranges
```

### Why Grace Period

Without a grace period, a race condition exists:

```
Thread A: writes blob to data pool
         (blob exists on disk but no journal entry yet)
Thread B: GC runs, sees blob not in any catalog entry
         GC frees the blob
Thread A: appends journal entry pointing to now-freed blob
         CORRUPTION
```

The 60-second grace period ensures that any blob younger than 60 seconds is never reclaimed, giving writes ample time to commit their journal entries.

### GC Cost

| Unique Blobs | Blob B-tree Leaves to Scan | Scan Time |
|-------------|---------------------------|-----------|
| 10,000 | ~125 | ~26 ms |
| 100,000 | ~1,250 | ~260 ms |
| 1,000,000 | ~12,500 | ~2.6 s |

Scan time = leaves x ~210 us per read. For 1M blobs, a full GC cycle takes ~2.6 seconds. Acceptable as a background operation, especially if rate-limited to 10% of I/O bandwidth.

### Utilization Limits

The data pool uses a free-space bitmap, not a log-structured layout. LFS segment-cleaning write amplification does NOT apply. However, fragmentation increases with utilization:

| Utilization | Fragmentation Risk | Action |
|-------------|-------------------|--------|
| < 70% | Low | Normal operation |
| 70-80% | Moderate | Start background defrag |
| 80-85% | High | Aggressive GC + defrag |
| > 85% | Critical | Reject new writes until GC frees space |

---

## Secure Erase and Defragmentation

### Secure Erase: Hardware-Accelerated

NVMe Write Zeroes (opcode 08h) zeros an LBA range without the host transferring any data. The controller marks blocks as zero in its FTL metadata — orders of magnitude faster than a software write of zero-filled buffers.

| Method | Scope | Speed | Security |
|--------|-------|-------|----------|
| NVMe Write Zeroes | Per-range | ~50 us, no data transfer | Overwrites with zeros |
| NVMe Crypto Erase | Whole drive | Seconds | Rotates internal encryption key |
| NVMe Sanitize Overwrite | Whole drive | Minutes-hours | Writes pattern to all blocks |

**Per-file secure delete:** When a file with the SECURE_DELETE flag is deleted, the StorageServer issues NVMe Write Zeroes for all blocks belonging to that file's blobs before marking them free in the bitmap.

**Whole-drive wipe:** Exposed as an admin command. Crypto Erase is preferred (seconds, cryptographically unrecoverable).

### Background Defragmentation

Since the data pool uses free-space bitmap allocation, fragmentation accumulates over create/delete cycles. A background defrag process consolidates free space:

```
Defrag loop (runs when idle):

1. Scan free bitmap for fragmented regions
   (many small free gaps between live blobs)

2. Pick the most fragmented allocation group

3. For each live blob in the fragmented region:
   a. Read blob data via NVMe
   b. Write blob to contiguous free area
   c. Update blob B-tree (hash -> new LBA)
   d. TRIM old location (inform drive)
   e. If SECURE_DELETE: Write Zeroes on old location

4. Free old locations in bitmap
```

**Defrag cost per blob (64 KB):**

| Step | Cost |
|------|------|
| Read blob | ~210 us |
| Write blob (new location) | ~210 us |
| Update blob B-tree | ~210 us (Compare+Write) |
| TRIM old location | ~50 us |
| **Total** | **~680 us** |

At this rate, the defragmenter can relocate ~1,500 blobs per second. Rate-limited to 10% of I/O bandwidth, it processes ~150 blobs/sec with negligible impact on foreground I/O.

**NVMe TRIM enables two-layer defrag:**
- **Filesystem layer:** Consolidates logical layout (blob B-tree pointers)
- **Drive layer:** TRIM tells the FTL which blocks are free, enabling internal flash GC and wear leveling

---

## Multi-Device Support

### Logical Block Addressing

All pointers in the catalog and blob B-trees use **logical block addresses (LBAs)**. A chunk map in the superblock translates logical addresses to physical device + offset:

```
Logical Block Address (LBA)
    |
    v  chunk map lookup
Physical Device ID + Physical Block Address
```

### Chunk Map Entry

```
Field              Size      Notes
device_id          2 bytes   Index into device table
logical_start      8 bytes   First LBA in this chunk
physical_start     8 bytes   First block on physical device
length             8 bytes   Number of blocks in chunk
flags              2 bytes   STRIPE, MIRROR, DATA_ONLY, META_ONLY

Total: 28 bytes per entry
```

### Device Table (in Superblock)

```
Field              Size      Notes
device_count       2 bytes   Number of devices
device[0].uuid     16 bytes  Device unique identifier
device[0].capacity 8 bytes   Total blocks
...
```

### Redundancy Policies

| Policy | Write Pattern | Read Pattern | Use Case |
|--------|--------------|-------------|----------|
| STRIPE | Round-robin chunks across devices | Route by chunk map | Throughput |
| MIRROR | Write to N devices | Read from any 1 | Redundancy |
| STRIPE+MIRROR | Stripe across mirror pairs | Read from any mirror | Both |

### Monomer Architecture

```
StorageServer
    |  IPC
    v
PoolManager monomer (optional, for multi-device)
    |  IPC            |  IPC           |  IPC
    v                 v                v
nvme0 monomer     nvme1 monomer    nvme2 monomer
```

The PoolManager is stateless — stripe/mirror policy is in the superblock. If it crashes, restart and re-read policy.

### Minimum Viable: Single Device

For single-device operation (the initial implementation), the chunk map has exactly one entry covering the entire disk. No PoolManager monomer needed — StorageServer talks directly to nvme0.

---

## VFS Routing

### Mount Table

```rust
struct MountEntry {
    prefix: [u8; 64],     // e.g., "/data" or "/tmp"
    prefix_len: u8,
    backend: MountBackend, // RamFS or IPC service ID
}

enum MountBackend {
    RamFs,
    StorageServer { service_pid: u16 },
}
```

### Syscall Dispatch

```
sys_open(name_ptr, name_len, flags):
    1. Copy name from user space
    2. Longest-prefix match against mount table
    3. If RamFs: call existing ramfs::open()
    4. If StorageServer: IPC CALL to service with name + flags
    5. Return fd to user
```

### Default Mount Table

| Prefix | Backend | Purpose |
|--------|---------|---------|
| /tmp | RamFS | Volatile scratch space |
| / | StorageServer | Persistent storage (default) |

---

## System Limit Changes

### Boot-Configurable Parameters

| Parameter | Old Value | New Default | Kani Value | Location |
|-----------|-----------|-------------|------------|----------|
| MAX_SHM_PAGES | 16 (const) | 256 (boot param) | 4 | memory_syscalls.rs |
| MAX_FRAMES_PER_PROCESS | 128 (const) | 1024 (boot param) | 8 | memory_syscalls.rs |

### Implementation

Fields added to BootInfo struct in `interfaces/src/lib.rs`:

```rust
pub max_shm_pages: u32,
pub max_frames_per_process: u32,
```

Kernel reads at startup, stores in globals. Syscall handlers use the runtime values instead of compile-time constants.

### Impact Assessment

| Subsystem | Impact |
|-----------|--------|
| virtio-blk DMA | None (uses ~5 pages, well under any limit) |
| NVMe queues + PRP | Needs 16-64 pages (within 256 limit) |
| StorageServer cache | Can now cache 256 pages (1 MB) of B-tree nodes |
| Frame allocator | No architectural change (per-process accounting) |
| Kani verification | Uses cfg(kani) small constants (unchanged) |
| catalyst-verified | ShmRegion.num_pages is u8 (max 255), compatible |

---

## Verification Strategy

### Layered Approach

```
Layer 4: NVMe hardware interface        (assumed correct, ~5%)
Layer 3: NVMe driver command builders    (Kani: memory safety, ~15%)
Layer 2: B-tree + journal logic          (Kani: structural invariants, ~50%)
Layer 1: Crash consistency model         (TLA+: system properties, ~30%)
```

### TLA+ Specifications

| Spec | Scope | Properties |
|------|-------|------------|
| MetadataLog.tla | Journal append + checkpoint | Crash recovery correctness, idempotent replay |
| BTreeUpdate.tla | Single-node + split operations | Atomicity, Compare+Write safety |
| GarbageCollection.tla | Mark-and-sweep + grace period | No live blob reclaimed, eventual reclamation |

### Kani Harnesses

| Harness | Scope | Properties |
|---------|-------|------------|
| btree_insert_no_panic | B-tree insert | Memory safety, bounds |
| journal_entry_roundtrip | Journal serialization | Encode/decode correctness |
| blake3_hash_determinism | Hash computation | Same input -> same output |
| catalog_entry_inline | Inline data packing | Size bounds, no overflow |
| free_bitmap_consistency | Bitmap allocator | No double-free, no leak |

---

## Future: NVMe-over-Fabrics

The NVMe driver codes against the NVMe command set, not the PCIe transport. The data structures (submission/completion queues, PRP lists) are the same across transports:

| Transport | SynthOS Support | Changes Needed |
|-----------|----------------|----------------|
| PCIe (local) | Phase 31 (initial) | BAR0 MMIO, MSI-X |
| RDMA (iWARP/RoCE) | Future | Replace MMIO with RDMA verbs |
| TCP | Future | Replace MMIO with TCP socket I/O |
| FC (Fibre Channel) | Unlikely | Enterprise-only |

The NVMe command builders, completion handling, and IPC service protocol remain unchanged across transports. Only the queue submission/completion mechanism changes.

---

## References

### SynthOS Documents

- `.lean/decisions/ADR-001-storage-stack.md` — Decision record with rationale
- `docs/BOOTLOADER_DESIGN.md` — Boot chain design
- `docs/SYSCALL_DESIGN.md` — Syscall interface
- `docs/TYPED_POOL_RESEARCH.md` — Cross-disciplinary allocator design
- `formal/tla/` — Existing TLA+ specifications

### Filesystem Research

- Chen, H. et al. "Using Crash Hoare Logic for Certifying the FSCQ File System." SOSP 2015.
- Sigurbjarnarson, H. et al. "Push-Button Verification of File Systems via Crash Refinement." OSDI 2016. (Yggdrasil)
- Chajed, T. et al. "Verifying a Concurrent, Crash-Safe Journal." OSDI 2022. (DaisyNFS)
- Rosenblum, M. and Ousterhout, J. "The Design and Implementation of a Log-Structured File System." ACM TOCS, 1992.
- Bacik, J. "Btrfs Reference Counting." 2021. (Write amplification analysis)

### NVMe Specification

- NVM Express Base Specification, Revision 2.1
- NVM Command Set Specification, Revision 1.1
- QEMU NVMe Emulation Documentation: https://qemu-project.gitlab.io/qemu/system/devices/nvme.html

### Hashing and Cryptography

- O'Connor, J. et al. "BLAKE3: One function, fast everywhere." 2020.
- NIST FIPS 204: Module-Lattice-Based Digital Signature Standard (ML-DSA). 2024.

### Microkernel Filesystems

- Fuchsia Fxfs RFC-0136: https://fuchsia.dev/fuchsia-src/contribute/governance/rfcs/0136_fxfs
- Genode VFS: https://genodians.org/m-stein/2021-06-21-vfs-1
- Redox OS RedoxFS: https://github.com/redox-os/redoxfs

---

## Revision History

| Version | Date | Changes |
|---------|------|---------|
| 1.0 | 2026-06-16 | Initial design |

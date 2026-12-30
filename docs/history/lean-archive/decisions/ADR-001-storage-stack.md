# ADR-001: Storage Stack Architecture

**Status:** Accepted
**Date:** 2026-06-16
**Phases:** SYNTHOS-034 through SYNTHOS-038

---

## Context

SynthOS has two disconnected storage subsystems:

1. **RamFS** (kernel-space, volatile) — serves open/read/write/close/stat syscalls, allocates kernel frames directly, all data lost on reboot.
2. **virtio-blk monomer** (user-space) — full virtio-blk protocol driver with IPC-based sector read/write, connected to a QEMU disk image. No filesystem sits on top of it.

A persistent storage stack is needed to bridge these layers. This decision covers the entire stack: interrupt model, block device driver, filesystem design, and VFS routing.

---

## Decisions

### D1: NVMe only — drop virtio-blk

**Decision:** Implement an NVMe driver as the sole block device interface. Remove the virtio-blk monomer from the tree. Design against the NVMe command set (not PCIe transport) to be ready for NVMe-over-Fabrics.

**Rationale:**

- virtio-blk is a paravirtualization protocol that exists only in VMs. It has no real hardware path. NVMe is the universal storage standard on physical machines.
- NVMe provides hardware commands that simplify filesystem algorithms:
  - **Write Zeroes (08h):** Hardware-accelerated block clearing, no data transfer. Eliminates software secure-erase.
  - **Dataset Management / TRIM (09h):** Informs the drive that blocks are free (256 ranges per command). Enables drive-internal GC and improves flash endurance.
  - **Compare+Write (fused):** Atomic compare-and-swap on disk. Enables journal-free single-node B-tree updates, halving I/O for the common metadata update case (2 I/Os instead of 4).
- SynthOS runs under QEMU TCG (software emulation), not KVM. Under TCG, virtio-blk's latency advantage (fewer MMIO slow-path traps) is narrower than under KVM and does not justify maintaining a second driver with a weaker command set.
- QEMU fully supports NVMe emulation: `-device nvme,drive=disk0,serial=synthos0`. Write Zeroes, DSM/TRIM, and Compare are confirmed in QEMU's NVMe source.

**Rejected alternative:** Keep virtio-blk as a test accelerator behind a block device trait. Rejected because maintaining two drivers, a trait abstraction, and fallback paths (journal when Compare+Write unavailable) adds complexity for a marginal test-speed improvement.

### D2: MSI-X for all PCI device interrupts

**Decision:** Implement MSI-X (~200 lines) as the interrupt model for all PCI devices. Keep the 8259 PIC only for the kernel timer. Skip I/O APIC initialization.

**Rationale:**

- Legacy INTx through the 8259 PIC is limited to 16 shared IRQ lines. NVMe requires per-queue interrupts for multi-queue I/O.
- MSI-X writes directly to the local APIC's message address region (0xFEE0xxxx), bypassing I/O APIC entirely. SynthOS already has a working local APIC.
- MSI-X is foundational infrastructure: it unlocks NVMe, virtio modern (1.0+), USB 3.0 (XHCI), and all future PCI devices. At ~200 lines, it is cheaper than the virtio-blk driver it replaces (541 lines).
- Vector space: x86_64 has 256 vectors. Vectors 0-31 are CPU exceptions, 32-47 are legacy PIC. Vectors 48-254 (207 available) are allocated to MSI-X devices via a bitmap allocator.

**Rejected alternative:** Initialize I/O APIC and use it for interrupt routing. Rejected because MSI-X bypasses I/O APIC entirely, and I/O APIC adds complexity (redirection table programming, IRQ routing) with no benefit when all devices use MSI-X.

### D3: Boot-configurable system limits

**Decision:** Make MAX_SHM_PAGES and MAX_FRAMES_PER_PROCESS boot parameters (in BootInfo) instead of compile-time constants. Defaults: 256 pages (1 MB) / 1024 frames (4 MB).

**Rationale:**

- Current limits (16 pages / 128 frames) are blocking. A 256-page shm_create would exceed MAX_FRAMES_PER_PROCESS.
- Different workloads need different limits: storage B-tree cache (128-256 pages), NVMe DMA buffers (16-64 pages), future network ring buffers (64-256 pages), future video framebuffer (512+ pages).
- Hardcoded limits require recompilation to tune. Boot parameters follow the trace channel precedent: configure at boot, not at compile time.
- Kani verification continues with small symbolic constants (4/8), so verification tractability is unaffected.

**Rejected alternative:** Pick a fixed constant of 256. Rejected because any fixed constant will need revisiting. Boot parameters are ~20 lines of implementation and eliminate the problem permanently.

### D4: Content-addressed filesystem with log-structured metadata

**Decision:** Implement a user-space StorageServer monomer with:

- **Content-addressed immutable blobs** identified by BLAKE3 hash
- **B-tree catalog** (name to file metadata) and **B-tree blob index** (hash to disk location)
- **Circular metadata journal** checkpointed to B-trees (Fxfs-style logical journal)
- **Mark-and-sweep GC** with 60-second grace period (not reference counting)
- **Free-space-managed data pool** (not log-structured), avoiding LFS segment-cleaning write amplification
- **Inline data** (2 KB or less) in catalog B-tree leaves
- **Merkle tree** of 64 KB chunks for large files
- **Logical block addressing** with chunk map for future multi-device support
- **Flat namespace** with slash-delimited names (hierarchy is a naming convention)
- **ML-DSA-44 signatures** on metadata log checkpoints (amortized, not per-write)

**Rationale:**

- Content addressing gives free dedup, integrity verification, and immutability (simplifies formal reasoning). The hash computed for addressing IS the dedup check and the integrity proof.
- B-trees (not LSM trees) for metadata: filesystem workloads are read-heavy. B-trees optimize reads (3 disk reads for 1M files). LSM trees optimize writes at up to 200x read amplification worst case.
- Mark-and-sweep GC (not reference counting): btrfs demonstrated 100x write amplification from recursive refcount updates (40 MB user data caused 5 GB of writes). Mark-and-sweep has zero write amplification during normal operation. The grace period handles concurrent writes safely.
- Free-space bitmap (not log-structured data region): avoids the LFS write cost formula (WAF = 2/(1-u), which reaches 20x at 90% utilization). Deleted blobs are freed in-place. No segment cleaning, no data copying.
- Compare+Write for atomic B-tree node updates: eliminates the journal for single-node mutations (the common case). The journal is only needed for multi-node operations (B-tree splits). This halves I/O for metadata updates (2 disk I/Os instead of 4).
- 64 KB chunks: matches current shm limits, keeps Merkle trees shallow (depth 2 for 1 GB files), and provides good random write granularity (rewrite 64 KB, not 256 KB, for a 1-byte change).
- 2 KB inline threshold: validated by btrfs (2 KB default, covers approximately 60-70% of small files). Below this, files are stored directly in catalog B-tree leaves with zero block allocation.
- Flat namespace: simpler to verify than hierarchical directories. Hierarchy is enforced by naming convention (slash-separated paths), not by inode indirection.

**Rejected alternatives:**

- **FAT/ext2/inode-based:** Legacy patterns, complex on-disk structures, not designed for verification or content addressing.
- **Full log-structured (LFS-style):** Write amplification at high utilization is pathological. F2FS and LFS both show WAF exceeding 10x above 90% full.
- **Reference counting for GC:** btrfs's experience (100x WAF from recursive extent-tree refcount updates) is disqualifying. Even btrfs plans to eliminate metadata refcounting in Extent Tree v2.
- **LSM trees for metadata:** Wrong tradeoff. LSM optimizes writes at the cost of reads (up to 200x read amplification). Filesystem metadata is read-dominated.

### D5: VFS routing in kernel

**Decision:** Add a mount table to the kernel's syscall handler that dispatches open/read/write/close/stat to either RamFS (volatile) or StorageServer (persistent) via IPC, based on path prefix.

**Rationale:**

- Existing fs_test and RamFS code remain unchanged (backward compatible).
- Per-process capability-scoped namespaces (Fuchsia/Genode pattern) fit the capability model.
- Minimal kernel change: mount table lookup before dispatching to the existing ramfs code or to IPC.

---

## Consequences

### Positive

- Single block driver to maintain (NVMe), not two
- Filesystem algorithms simplified by NVMe commands (Compare+Write, Write Zeroes, TRIM)
- Content addressing provides dedup, integrity, and crash consistency without complex journal logic
- Boot-configurable limits eliminate recompilation for tuning
- MSI-X unlocks all modern PCI device classes

### Negative

- QEMU test cycles are slightly slower with NVMe emulation vs virtio-blk (narrower gap under TCG)
- NVMe driver is new code (~800 lines) vs the existing working virtio-blk driver
- MSI-X is a prerequisite for NVMe, adding a dependency to the critical path
- Content-addressed filesystem is more complex than a simple FAT implementation

### Risks

- QEMU's Compare+Write (fused operation) support is unconfirmed in docs — needs testing. Fallback: use journal for all B-tree updates (same as the baseline design).
- MAX_SHM_PAGES increase may expose bugs in frame accounting or capability management that were hidden by the small limit.

---

## Implementation Sequence

```
SYNTHOS-034: MSI-X infrastructure (~200 lines, no dependencies)
SYNTHOS-035: Boot-configurable limits (~20 lines, no dependencies)
      |              |
      v              v
SYNTHOS-036: NVMe driver (~800 lines, depends on 034 + 035)
      |
      v
SYNTHOS-037: StorageServer filesystem (depends on 036)
      |
      v
SYNTHOS-038: VFS routing (depends on 037)
```

---

## References

### Research Surveyed

- **Verified filesystems:** FSCQ (MIT, SOSP 2015), Yggdrasil (UW), DaisyNFS (OSDI 2022)
- **Microkernel FS architectures:** Fuchsia Fxfs, Genode VFS, Redox RedoxFS, seL4 ecosystem
- **Content-addressed systems:** IPFS UnixFS, Restic, Borg, Perkeep
- **GC strategies:** Git mark-and-sweep, btrfs refcounting (Josef Bacik's analysis), IPFS pin-based GC
- **Log-structured GC:** LFS (Rosenblum/Ousterhout), F2FS, Fxfs logical journal
- **NVMe specification:** NVM Command Set (opcodes 05h, 08h, 09h, fused operations)
- **QEMU NVMe emulation:** Write Zeroes, DSM/TRIM, Compare confirmed in hw/nvme/ctrl.c

### Related Documents

- `docs/STORAGE_DESIGN.md` — Full architecture with performance math
- `docs/BOOTLOADER_DESIGN.md` — Boot chain design
- `docs/SYSCALL_DESIGN.md` — Syscall interface
- `formal/tla/` — TLA+ specifications (metadata log spec planned for SYNTHOS-037)

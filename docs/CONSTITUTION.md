# The SynthOS Constitution

**Version:** 1.0
**Ratified:** 2026-06-10
**Status:** Founding Document

## Preamble

SynthOS is the implementation of a vision first articulated in a project called
**Axiom OS** (September 2025). Axiom OS defined five non-negotiable axioms for a
new kind of operating system — one whose correctness is proven, whose authority is
explicit, and whose communication is structured. It proposed a polymer-science
lexicon, an identity-based networking model, and a contract-first development
process. It was a specification without code.

SynthOS is the code.

Where Axiom OS asked *"what if an OS were built from first principles?"*, SynthOS
answers by building one — phase by phase, proof by proof — in Rust with machine-checked
verification at every layer. The Catalyst microkernel, the Polymer binary format,
the capability system, the typed pool allocator, the shared memory server: each is
a direct consequence of the axioms below.

This constitution enshrines those axioms as the governing principles of the project.
Every design decision, every syscall, every TLA+ specification traces back to one
or more of them. New work that cannot be justified by an axiom does not belong in
the kernel.

---

## The Axioms

### Axiom 1: Provability

Correctness shall be proven, not just tested. The system's most critical components
will be accompanied by machine-checked mathematical proofs of their logical
soundness, using a tiered approach (TLA+ for design, Kani/equivalent for
implementation).

### Axiom 2: Minimalism

The Trusted Computing Base (the kernel) shall be kept as small as possible to
facilitate formal verification. All non-essential services, including drivers and
filesystems, shall execute as isolated, unprivileged user-space servers.

### Axiom 3: Capabilities

No process shall have ambient authority. All access to resources shall be mediated
by explicit, unforgeable tokens of authority ("capabilities") passed via a secure
Inter-Process Communication (IPC) mechanism.

### Axiom 4: Intent

A process's allowed behavior shall be constrained by a developer-provided manifest.
The system shall enforce that a process never violates its stated intent, providing
a layer of Mandatory Access Control (MAC).

### Axiom 5: Structured Communication

The unstructured "stream of bytes" is a legacy abstraction. All native communication
shall be based on strongly-typed, structured data to eliminate parsing errors and
improve performance and observability.

### Axiom 6: AI-Native Safety

The operating system shall treat AI workloads as first-class citizens with
domain-specific isolation and integrity guarantees that go beyond what
general-purpose capability systems provide.

This axiom frames the next frontier for SynthOS. It is not yet implemented. The
following properties are its design targets:

- **GPU driver isolation via capabilities.** Accelerator access shall be mediated
  by the same capability system that governs all other resources. No process shall
  interact with GPU hardware without an explicit, revocable capability token. The
  unsafe code required for hardware interaction shall be confined to a minimal
  Hardware Abstraction Layer (the AcceleratorInterface), audited separately from
  the safe inference scheduler above it.

- **Model signing with Dilithium2.** SynthOS already establishes a post-quantum
  trust chain: UEFI (RSA) validates the bootloader, which validates the kernel and
  user programs via Dilithium2 signatures in the Polymer format. Model binaries
  shall extend this chain — a model that cannot be traced to a signed provenance
  record shall not be loaded for inference.

- **Per-model inference sandboxing.** Each model instance shall execute in its own
  capability compartment with a bounded resource envelope (memory ceiling, compute
  quota, IPC targets). A compromised or misbehaving model cannot escalate to
  affect other models, system services, or the kernel.

- **Tamper-evident data provenance.** The path from training data through inference
  input to output shall be auditable. The Universal Trace Channel (Axiom OS §6.2)
  provides the kernel-level mechanism; the AI runtime shall produce structured
  provenance records that flow through it.

---

## The Entanglement Protocol

Axiom OS proposed a native networking model called **Entanglement** that rejects
the TCP/IP stack for native communication:

- Communication is **identity-based**, not location-based. Processes connect to
  cryptographic service identities, not IP addresses.
- An **IdentityServer** manages and authenticates these identities.
- A **NetworkServer** creates **FlowCapabilities** — direct, secure, structured
  communication channels between two authenticated services, abstracting the
  physical network.
- All communication uses the same native structured data IPC as local
  communication, erasing the boundary between local and remote.

Entanglement is not yet implemented in SynthOS. It represents a future application
of Axiom 3 (Capabilities) and Axiom 5 (Structured Communication) to the network
layer.

---

## Phase Lineage

Each phase of SynthOS advances one or more axioms. This table records the mapping,
establishing that every piece of work traces back to a founding principle.

| Phase | Description | Axioms |
|-------|-------------|--------|
| 1 | Formal verification framework and IPC implementation | 1 (Provability), 5 (Structured Communication) |
| 2 | Verified round-robin process scheduler | 1 (Provability), 2 (Minimalism) |
| 3A-J | Memory allocator, page tables, capabilities, IPC-memory integration, TLA+ specs | 1 (Provability), 3 (Capabilities) |
| 4A-F | Polymer binary format, UEFI bootloader, IDT, exception handling | 2 (Minimalism), 5 (Structured Communication) |
| 5A-E | User/kernel separation, syscall infrastructure, privilege rings | 2 (Minimalism), 3 (Capabilities) |
| 6A-E | IPC syscalls, memory syscalls, capability syscalls, synchronous IPC | 3 (Capabilities), 5 (Structured Communication) |
| 7A-C | User-space library (libsynthos), context switching, preemptive multitasking | 2 (Minimalism) |
| 8 | Per-process page tables with kernel memory isolation | 3 (Capabilities) |
| 9 | Per-process kernel stacks, process cleanup, end-to-end syscall tests | 2 (Minimalism), 3 (Capabilities) |
| 10 | User-space heap allocator with kernel auto-allocation | 2 (Minimalism) |
| 11 | IPC service registry, echo server/client, blocking receive | 5 (Structured Communication) |
| 12 | User-space I/O port access with capability-checked syscalls, serial driver | 2 (Minimalism), 3 (Capabilities) |
| 13 | Interrupt forwarding to user-space via atomic notifications | 2 (Minimalism) |
| 14 | Dynamic process creation via SYS_SPAWN | 2 (Minimalism) |
| 14.5 | Verification catch-up: 23 Kani proofs for heap, services, I/O, IRQ, spawn | 1 (Provability) |
| 15 | Demand paging with VMA-tracked lazy stack growth | 2 (Minimalism) |
| 16 | RAM filesystem with per-process file descriptors | 2 (Minimalism) |
| 18A | ACPI MADT parsing for CPU topology discovery | 2 (Minimalism) |
| 18B | Per-CPU data structures with GS base MSR | 2 (Minimalism) |
| 18C-F | Full SMP: AP startup, per-CPU GDT/TSS, multi-core scheduling, TLB shootdown | 2 (Minimalism) |
| 18.5 | SMP verification: 35 Kani proofs, 2 TLA+ specs | 1 (Provability) |
| 19 | Contiguous frame allocation, 16KB kernel stacks | 2 (Minimalism) |
| 20 | Scaled resource limits (64 processes, 16 capabilities/FDs/VMAs per process) | 3 (Capabilities) |
| 21 | Typed pool allocator (Noether conservation, thermodynamic zero-fragmentation, biological apoptosis) | 1 (Provability), 2 (Minimalism) |
| 22 | User-space size-class pool allocator with real deallocation | 1 (Provability), 2 (Minimalism) |
| 23 | Shared memory: user-space server, SYS_SHM_CREATE, capability-based cross-process mapping | 3 (Capabilities), 5 (Structured Communication) |

---

## Adoption Priorities

SynthOS diverged from Axiom OS in several areas. This section records what is
worth adopting, what is deferred, and what has been superseded.

### Adopt

- **Intent enforcement (Axiom 4).** The biggest gap between the axioms and the
  implementation. SynthOS has capabilities but no manifest-based MAC. A
  PolicyServer monomer should gate capability distribution against process
  manifests. See [`docs/PLANNED_INTENT_ENFORCEMENT.md`](./PLANNED_INTENT_ENFORCEMENT.md).

- **Universal Trace Channel.** Structured IPC tracing in the syscall dispatcher
  with three modes (off / metadata / full). The kernel already touches every
  syscall — adding a metadata tap is minimal TCB growth. See
  [`docs/PLANNED_TRACE_CHANNEL.md`](./PLANNED_TRACE_CHANNEL.md).

- **SYS_CALL/SYS_REPLY TLA+ spec.** The synchronous IPC path (blocking,
  context-switch, resume) is implemented but has no formal specification.
  This is a verification gap, not a feature gap.

### Defer

- **Entanglement networking.** The identity-based model is sound but SynthOS has
  no networking. When it arrives, capabilities provide a natural foundation, but
  the IdentityServer/NetworkServer architecture is premature.

- **IDL-enforced contracts.** Axiom OS wanted formal schemas on every IPC channel.
  SynthOS gets most of this safety from Rust's type system. IDL becomes relevant
  when third-party monomers need stable interfaces.

### Superseded

- **Thread-level IPC.** Axiom OS modeled IPC at the thread level. SynthOS is
  process-level throughout — syscalls, scheduler, capability system. This is a
  deliberate simplification, not a gap.

- **Synchronous-only rendezvous IPC.** Axiom OS specified pure rendezvous. SynthOS
  chose a hybrid: asynchronous queued IPC (SYS_SEND/SYS_RECEIVE with 16-message
  queues) plus synchronous call/reply (SYS_CALL/SYS_REPLY). The queued model is
  more practical for a microkernel where servers handle multiple clients.

- **Axiom of No Legacy.** Subsumed by Minimalism (Axiom 2) and Structured
  Communication (Axiom 5). SynthOS honors the principle (UEFI-only, Polymer
  format, no POSIX) without elevating it to a separate axiom.

---

## Genesis

SynthOS descends from **Axiom OS**, a specification ratified on 2025-09-03. Axiom OS
defined the five original axioms (Provability, Minimalism, Capabilities, Intent,
Structured Communication), the polymer-science lexicon that gives SynthOS its name
and terminology (Catalyst, Monomers, Polymer), the Entanglement networking concept,
and the contract-first development philosophy.

Axiom OS also defined a sixth axiom — the **Axiom of No Legacy** — rejecting BIOS,
POSIX, and the OSI model in favor of first-principles alternatives. SynthOS honors
this principle through its UEFI-only boot chain, its custom Polymer binary format
(replacing ELF), and its capability-native syscall interface (replacing POSIX), but
does not elevate it to constitutional status because the principle is a consequence
of Minimalism (Axiom 2) and Structured Communication (Axiom 5) rather than an
independent axiom.

The AI-Native Safety axiom (Axiom 6) is original to this constitution. It extends
the Axiom OS vision — which named a "Silicon" AI framework as the central purpose
of the OS — into concrete, verifiable safety properties grounded in SynthOS's
existing capability and cryptographic infrastructure.

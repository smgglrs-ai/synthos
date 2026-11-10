+++
title = "Design Principles"
description = "The six axioms of the SynthOS Constitution and how they shape every design decision."
weight = 10
+++

SynthOS is governed by six axioms defined in its Constitution. Every design decision, syscall, and TLA+ specification traces back to one or more of these axioms. New work that cannot be justified by an axiom does not belong in the kernel.

The axioms descend from a precursor project called **Axiom OS** (September 2025), which defined the first five principles as a specification without code. SynthOS is the implementation of that specification, phase by phase, proof by proof.

## Axiom 1: Provability

> Correctness shall be proven, not just tested.

Testing can show the presence of bugs but never their absence. SynthOS requires machine-checked mathematical proofs for its most critical components, using a tiered verification approach:

- **TLA+** specifies system-level properties: scheduler fairness, IPC message ordering, capability monotonicity. There are currently 105 TLA+ properties across 14 specifications, covering invariants and liveness conditions.
- **Kani** (bounded model checking) verifies the Rust implementation against those specifications. There are currently 1057 Kani harnesses across all crates, with 100% correspondence between TLA+ properties and Kani harnesses.
- **Refinement mappings** connect the two layers, ensuring that the implementation preserves the properties proven at the specification level. Three refinement mappings are in place: IPC-Memory, Scheduler-IPC, and a complete TLA+→Kani semantic mapping.

All proofs run automatically in CI on every commit. Verification takes seconds (approximately 3 seconds for Kani, under 1 second for TLA+), making it practical to verify continuously rather than as a periodic audit.

**Design consequence:** The `catalyst-verified` crate exists specifically to hold pure safe Rust algorithms that can be verified without `unsafe` interference. The typed pool allocator, capability types, compartment logic, and memory structures all live here, separated from the hardware-touching kernel code.

## Axiom 2: Minimalism

> The Trusted Computing Base shall be kept as small as possible.

A smaller kernel means less code that must be trusted and verified. The Catalyst microkernel contains only what cannot run elsewhere: the scheduler, IPC mechanism, page frame allocator, interrupt dispatch, and syscall handler. Everything else runs as an isolated, unprivileged user-space server (a "monomer" in SynthOS terminology):

- Drivers (serial, keyboard, block, network) are monomers.
- The filesystem (RamFS) runs in user space.
- Policy enforcement runs as the PolicyServer monomer.
- Session management runs as the LoginService and CredentialStore monomers.

This is not just an architectural preference. It is a verification strategy: the smaller the TCB, the more feasible it is to prove correct under Axiom 1.

**Design consequence:** When the kernel needs a new capability, the first question is whether it can be implemented as a monomer instead. The kernel grew I/O port syscalls (`io_in`, `io_out`) and interrupt forwarding (`irq_register`, `irq_ack`, `irq_wait`) specifically so that hardware drivers could move to user space without sacrificing performance.

## Axiom 3: Capabilities

> No process shall have ambient authority.

In traditional operating systems, a process inherits broad permissions from its user identity (UID/GID). SynthOS has no user identities at the kernel level. Instead, all access to resources is mediated by **capabilities**: explicit, unforgeable tokens of authority passed via IPC.

A capability grants a specific right to a specific resource. To send an IPC message, a process needs a send capability for the target. To map memory, it needs a memory capability for the region. To access an I/O port, it needs an I/O capability for that port range. Capabilities can be derived (creating a less-privileged child), granted to other processes, and revoked.

The syscall interface reflects this directly. Four syscalls manage capabilities:

| Syscall | Purpose |
|---------|---------|
| `cap_derive` | Create a restricted child capability |
| `cap_grant` | Transfer a capability to another process |
| `cap_revoke` | Remove a previously granted capability |
| `cap_identify` | Inspect a capability's type and permissions |

**Design consequence:** SynthOS has no `setuid`, no `root`, no privilege rings beyond Ring 0 (kernel) and Ring 3 (everything else). Session identity (`session_id` on each process entry) is used for service scoping, but it carries no implicit authority. Authority flows only through capabilities.

## Axiom 4: Intent

> A process's allowed behavior shall be constrained by a developer-provided manifest.

Capabilities answer the question "does this process hold the right token?" Intent answers a different question: "is this process even supposed to do this?" Every Polymer binary can embed a **manifest** that declares the process's intended behavior: which services it will call, which capabilities it may hold, which resources it needs.

The **PolicyServer** monomer enforces manifests as mandatory access control (MAC). When a new process is spawned, the PolicyServer can hold it in a `HeldForPolicy` state, inspect its manifest, and either approve or reject it before the process begins execution. The kernel caches manifest data and checks it on IPC send and capability operations.

This is the gap between having a key (capability) and being allowed to use it. A process might hold a valid capability to a sensitive service, but if its manifest does not declare that service as an intended communication target, the PolicyServer will block the interaction.

**Design consequence:** The `polymer-link` tool accepts a `--manifest` flag to embed a TOML manifest into the Polymer binary at link time. The manifest becomes part of the signed binary, so it cannot be modified after signing without invalidating the post-quantum signature.

## Axiom 5: Structured Communication

> All native communication shall be based on strongly-typed, structured data.

The byte stream is a legacy abstraction that pushes parsing complexity and error handling onto every consumer. SynthOS replaces it with structured IPC: messages are typed data, not raw byte buffers. The console protocol uses typed IPC commands rather than VT100 escape sequences. Each process gets per-PID style isolation, so one process cannot corrupt another's terminal state by sending malformed escape codes.

The IPC subsystem supports two communication patterns:

- **Asynchronous queued IPC** (`send`/`receive`): messages are placed in per-process queues (16-message depth). A server can handle multiple clients without blocking on each one.
- **Synchronous call/reply** (`call`/`reply`): a client blocks until the server processes its request and sends a response. This provides RPC-style semantics for request/response interactions.

**Design consequence:** SynthOS does not implement POSIX `read`/`write` over file descriptors in the traditional sense. The `open`/`read`/`write`/`close`/`stat` syscalls (range `0x80-0x84`) exist for the RAM filesystem, but inter-process communication always uses the typed IPC mechanism. There are no pipes, no signals, and no sockets.

## Axiom 6: AI-Native Safety

> The operating system shall treat AI workloads as first-class citizens with domain-specific isolation and integrity guarantees.

This axiom extends the capability system to the specific threat model of AI workloads: untrusted model code running on accelerator hardware with access to sensitive data. It is not yet implemented, but the Constitution defines four concrete design targets:

- **GPU driver isolation via capabilities.** Accelerator access is mediated by the same capability system that governs all other resources. A minimal Hardware Abstraction Layer (AcceleratorInterface) confines the unsafe code required for hardware interaction, audited separately from the safe inference scheduler above it.
- **Model signing with ML-DSA-44.** SynthOS already has a post-quantum trust chain: UEFI validates the bootloader, which validates the kernel and user programs via ML-DSA-44 (Dilithium2) signatures in the Polymer format. Model binaries will extend this chain. A model without a valid signed provenance record cannot be loaded.
- **Per-model inference sandboxing.** Each model instance executes in its own capability compartment with a bounded resource envelope: memory ceiling, compute quota, and restricted IPC targets. A compromised model cannot escalate to affect other models, services, or the kernel.
- **Tamper-evident data provenance.** The path from training data through inference input to output is auditable via structured provenance records flowing through the kernel's trace channel.

**Design consequence:** Axiom 6 is the reason SynthOS exists as a research OS rather than a library or runtime. General-purpose capability systems can sandbox processes, but they lack the domain-specific semantics to enforce AI safety invariants (model provenance, compute quotas, inference isolation) at the kernel level.

## How the Axioms Interact

The axioms are not independent. They form a reinforcing system:

- **Minimalism (2) enables Provability (1):** a smaller kernel is easier to verify.
- **Capabilities (3) enforce Intent (4):** manifests constrain which capabilities a process may use.
- **Structured Communication (5) supports Provability (1):** typed messages can be formally specified; byte streams cannot.
- **AI-Native Safety (6) builds on Capabilities (3) and Structured Communication (5):** GPU isolation, model signing, and provenance tracking are applications of capability-mediated access and typed data.

Every phase of SynthOS development maps to one or more axioms. The Constitution's Phase Lineage table records this mapping, ensuring that no work enters the project without a clear connection to a founding principle.

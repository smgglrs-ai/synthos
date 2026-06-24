+++
title = "Manifest Enforcement"
description = "Polymer manifests, post-quantum signatures, and kernel-enforced intent declarations."
weight = 20
+++

Every SynthOS process declares its intent in a **manifest** --- a structured declaration of what the process is allowed to do. Manifests are embedded in Polymer binaries, signed with post-quantum cryptography, and enforced by the kernel at every IPC send and capability operation.

## What manifests declare

A Polymer manifest specifies:

- **Allowed IPC targets**: Which processes (by service name) this process can send messages to.
- **Allowed capability types**: Which capability operations the process can perform.
- **I/O port access**: Which hardware ports the process may read or write.
- **Session scope**: Whether the process is a global system daemon (`session: none`) or a session-scoped process.

The manifest is the process's declared intent. The kernel enforces it: any operation not listed in the manifest is denied, even if the process holds the capability for it.

## Embedding in Polymer binaries

Manifests are embedded in `.poly` binaries at link time using the `polymer-link` tool:

```
polymer-link link <elf> -o <output.poly> --sign <key> --manifest <manifest.toml>
```

The manifest is stored as a section in the Polymer binary format. The `polymer-link` tool reads a TOML manifest file and serializes it into the binary alongside the code and data sections.

## ML-DSA-44 post-quantum signatures

Polymer binaries are signed with **ML-DSA-44** (CRYSTALS-Dilithium, NIST FIPS 204), a lattice-based digital signature scheme resistant to quantum computer attacks. This is the signature algorithm standardized by NIST in 2024.

The signing process:

1. `polymer-link keygen` generates an ML-DSA-44 key pair.
2. `polymer-link link --sign <key>` signs the binary, covering both code and manifest.
3. The bootloader or kernel verifies the signature before loading the binary.

Because the signature covers the manifest, tampering with the manifest invalidates the binary. A process cannot alter its own declared intent after signing.

Key properties of ML-DSA-44:

| Property | Value |
|----------|-------|
| Security level | NIST Level 2 (~128-bit post-quantum) |
| Public key size | 1312 bytes |
| Signature size | 2420 bytes |
| Standard | NIST FIPS 204 |
| Resistance | Shor's algorithm (quantum), classical attacks |

## Kernel enforcement at runtime

When a process is loaded, the kernel parses its manifest and caches the allowed target set. On every IPC operation, the kernel checks the cached manifest before allowing the message to proceed.

The enforcement logic follows this sequence:

```
Process A calls SYS_SEND(target=B)
  1. Is A privileged? If yes, bypass manifest check.
  2. Is B in A's manifest target set? If no, deny.
  3. [Capability check and IFC label check also apply]
  4. All checks pass: deliver message.
```

The same check applies to `SYS_CALL` (synchronous IPC) and `cap_derive` (capability delegation). Replies (`SYS_REPLY`) are always unrestricted --- if a process was allowed to receive a message, it can always reply.

### Privileged processes

System daemons such as the PolicyServer run with a privileged flag that bypasses manifest checks. This is necessary because the PolicyServer must communicate with all processes to enforce spawn policy. The privileged flag is set by the bootloader for processes loaded at boot, not by the process itself.

## Formal verification (TLA+ ManifestEnforcement spec)

The TLA+ ManifestEnforcement specification models kernel-cached manifest enforcement with three processes:

- **p1**: Privileged, can reach any target (bypasses checks).
- **p2**: Manifest allows IPC to p3 only.
- **p3**: Manifest allows IPC to nobody (empty manifest).

The specification models five operations: `Send`, `Call`, `Reply`, `Receive`, and `DeriveCap`. It verifies three invariants:

**SendersAllowed**: Every message in any queue was sent by a process whose manifest authorizes that target (or the sender is privileged).

**CapTargetsAllowed**: Capability delegation only occurs to manifest-authorized targets. A process cannot derive a capability for a target it cannot reach via IPC.

**QueueBounded**: Message queues remain bounded, preventing resource exhaustion.

These invariants are checked by TLC model checking across all reachable states, providing assurance that the enforcement logic correctly restricts IPC and capability operations to manifest-declared targets.

## Manifest and the three-layer security model

Manifests are the second layer in the three-layer IPC security check:

| Layer | Question | Enforcement |
|-------|----------|-------------|
| Capability | Does the sender hold an IPC capability for the target? | `Capability::allows_send()` |
| Manifest | Does the sender's manifest authorize this target? | `manifest::check_ipc_target()` |
| IFC label | Is the sender's label a subset of the receiver's? | `scheduler::check_ifc()` |

Each layer is independent. A process must pass all three to send a message. This defense-in-depth means that even if a capability is leaked (e.g., through a bug in delegation), the manifest and IFC label still constrain what the process can do.

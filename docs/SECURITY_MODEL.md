# SynthOS Security Model

**Status:** Implemented (label enforcement), PolicyServer integration planned
**Date:** 2026-06-17

---

## Overview

SynthOS enforces mandatory information flow control (IFC) at the IPC layer. Every process has a security label — a 64-bit bitfield of security categories. The kernel checks labels on every IPC send: a process cannot send data to a process with fewer security categories. This is Bell-LaPadula "no write-down" enforced by hardware isolation (MMU) and kernel-mediated IPC.

This is not a bolt-on security module. It is a structural property of the architecture: processes are isolated by default (separate page tables), can only communicate through IPC (kernel-mediated), and the IPC path checks both capability and label constraints.

---

## Architecture

```
Process A (label: 0b0011 = Secret+Internal)
    |
    | SYS_SEND / SYS_CALL
    v
Kernel IPC check:
    1. Capability: does A have an IPC cap for B?
    2. Manifest: does A's manifest allow IPC to B?
    3. IFC label: (A.label & ~B.label) == 0?
       → A's categories must be a subset of B's
    |
    | All three pass
    v
Process B (label: 0b0111 = Secret+Internal+Compliance)
    ✓ Allowed: B has all of A's categories plus more
```

```
Process A (label: 0b0011 = Secret+Internal)
    |
    | SYS_SEND
    v
Kernel IFC check:
    (0b0011 & ~0b0001) = (0b0011 & 0b1110) = 0b0010 ≠ 0
    ✗ DENIED: A has "Internal" category, C does not
    |
Process C (label: 0b0001 = Public)
```

### Label Semantics

| Bit | Category | Example |
|-----|----------|---------|
| 0 | Public | User-facing services |
| 1 | Internal | System services, drivers |
| 2 | Secret | Credential storage, key material |
| 3 | Compliance | Audit logs, regulatory data |
| 4-63 | Application-defined | Per-deployment categories |

A label of `0` means "unclassified" — can send to anyone, can receive from anyone. This is the default for all processes. A label of `0b0011` means "has access to Public + Internal data" — can only send to processes that also have both bits set.

### Enforcement Points

| Check | Location | Mechanism |
|-------|----------|-----------|
| Memory isolation | CPU MMU | Separate CR3 per process |
| IPC capability | `ipc.rs:send()` | `Capability::allows_send()` |
| Intent manifest | `ipc_syscalls.rs` | `manifest::check_ipc_target()` |
| IFC label | `ipc_syscalls.rs` | `scheduler::check_ifc()` |
| Service discovery | `services::lookup()` | Returns PID (manifest check on first IPC) |

The IFC check is lock-free: labels are stored in a separate `SECURITY_LABELS` array read via `read_volatile`. Two bitwise operations per IPC send — nanosecond overhead.

---

## Comparison with Other Systems

### Linux: SELinux / AppArmor

**SELinux** (NSA, 2000) implements Type Enforcement via the Linux Security Module (LSM) framework. Every kernel object (file, socket, process) has a security context (user:role:type:level). A policy matrix defines which types can interact. The MAC policy is evaluated by hook functions scattered across ~200 points in the kernel.

**AppArmor** (Canonical) is path-based: profiles define which files a program can access. Simpler than SELinux but less expressive.

| Aspect | SELinux/AppArmor | SynthOS |
|--------|-----------------|---------|
| Architecture | Hooks bolted onto monolithic kernel | Structural property of microkernel IPC |
| Policy language | Complex (SELinux: 100K+ lines typical) | 64-bit label assignment per process |
| Enforcement points | ~200 LSM hooks in kernel | 1 check in IPC send (the only cross-process path) |
| Bypass risk | Kernel bugs bypass MAC (same address space) | Kernel is ~10K lines, processes are isolated by MMU |
| Performance | Measurable overhead on every syscall | Two bitwise ops on IPC send only |
| Granularity | Per-file, per-socket, per-operation | Per-process (IPC is the only channel) |
| Default | Permissive (must opt-in to confinement) | Deny-all (processes isolated by default) |

**Key insight:** Linux needs SELinux because the kernel is a single address space where any kernel module or driver can access any data structure. MAC is compensating for lack of architectural isolation. SynthOS doesn't need hooks because processes can only interact through IPC, and IPC already has a single enforcement point.

### Windows: Mandatory Integrity Control (MIC)

Windows Vista introduced Mandatory Integrity Control with four levels: Untrusted, Low, Medium, High. Objects have integrity labels. A process at Medium cannot write to High-integrity objects ("no write-up"). The Internet Explorer Protected Mode runs at Low integrity.

| Aspect | Windows MIC | SynthOS |
|--------|------------|---------|
| Levels | 4 fixed integrity levels | 64-bit category bitfield (combinatorial) |
| Direction | No write-up (Biba model) | No write-down (Bell-LaPadula model) |
| Enforcement | Kernel object manager | IPC send check |
| Granularity | Per-object ACL | Per-process label |
| Flexibility | Fixed 4-level hierarchy | Arbitrary category lattice |

SynthOS uses Bell-LaPadula (confidentiality) rather than Biba (integrity). Both can coexist: use low bits for confidentiality categories and high bits for integrity levels. The `check_ifc` function enforces subset relationships regardless of which bits represent what.

### macOS: Sandbox / TCC / Gatekeeper

macOS uses a layered approach:
- **Sandbox** (Seatbelt): process-level confinement via Mach IPC filtering
- **TCC** (Transparency, Consent, Control): per-resource user consent (camera, microphone, files)
- **Gatekeeper**: code signing verification at launch
- **System Integrity Protection (SIP)**: kernel-enforced read-only system volume

| Aspect | macOS | SynthOS |
|--------|-------|---------|
| IPC filtering | Mach IPC filters (sandbox profiles) | Capability + manifest + label |
| Code signing | Gatekeeper + notarization | ML-DSA-44 Polymer signatures |
| Consent model | User prompts (TCC) | PolicyServer approval at spawn |
| System integrity | SIP (read-only boot volume) | Content-addressed storage (immutable by design) |

macOS's approach is pragmatic for desktop use but complex. SynthOS's advantage: the microkernel architecture means the IPC path is the only enforcement point. macOS has to filter Mach messages, XPC connections, BSD syscalls, and IOKit calls separately.

### Plan 9: Per-Process Namespace

Plan 9 from Bell Labs introduced per-process namespaces: each process assembles its own view of the filesystem by binding servers to paths. There is no global filesystem — each process has its own.

| Aspect | Plan 9 | SynthOS |
|--------|--------|---------|
| Namespace | Per-process, assembled by `bind`/`mount` | Per-process `fs::mount()` table |
| Access control | Factotum (auth agent) + file permissions | Capabilities + IFC labels |
| User identity | Per-connection authentication | Per-process label (no user concept) |
| Isolation | Namespace isolation (no hardware enforcement) | MMU page table isolation |

SynthOS borrows Plan 9's per-process namespace but adds hardware-enforced isolation and mandatory IFC. Plan 9 trusts the kernel; SynthOS minimizes the kernel to ~10K lines and pushes everything to user space.

### seL4: Capability-Based

seL4 is the most formally verified microkernel. All access control is via capabilities — unforgeable tokens that grant specific rights to kernel objects. There are no labels or MAC — capabilities ARE the access control.

| Aspect | seL4 | SynthOS |
|--------|------|---------|
| Access control | Pure capability model | Capability + manifest + IFC label |
| MAC/IFC | Not built-in (can be built on top) | Kernel-enforced label check on IPC |
| Formal verification | Full functional correctness proof | TLA+ model checking + Kani |
| Information flow | Proved via capability analysis (CAmkES) | Structural: label subset check |

seL4 can implement IFC by carefully constructing capability graphs, but it requires external analysis tools (CAmkES intransitivity) to verify. SynthOS builds IFC into the kernel — the check is trivially correct (two bitwise operations) and doesn't require external analysis.

### Fuchsia: Zircon Kernel

Fuchsia uses capabilities (handles) for all kernel objects. Job policy restricts which syscalls a process can invoke. There is no MAC or IFC in the kernel — it's expected to be built in user space.

| Aspect | Fuchsia | SynthOS |
|--------|---------|---------|
| Capabilities | Handle-based (per kernel object) | Memory + IPC capabilities |
| MAC | User-space (component framework) | Kernel IFC label check |
| Namespaces | Per-component namespace | Per-process mount table |
| Sandbox | Component runner enforces | Capability + manifest + label |

Fuchsia's component framework provides sandboxing similar to SynthOS's manifest system. The difference: Fuchsia's sandbox is enforced by a user-space runner, while SynthOS enforces at the kernel IPC layer.

---

## Implementation Details

### Label Storage

```rust
// catalyst/src/scheduler.rs
static mut SECURITY_LABELS: [u64; MAX_PROCESSES] = [0; MAX_PROCESSES];
```

Lock-free read via `read_volatile`. Labels are set at spawn time by the PolicyServer and are immutable during process lifetime (taint propagation may change this).

### IFC Check (Bell-LaPadula No-Write-Down)

```rust
pub fn check_ifc(sender: ProcessId, receiver: ProcessId) -> bool {
    let s_label = read_volatile(&SECURITY_LABELS[s_idx]);
    let r_label = read_volatile(&SECURITY_LABELS[r_idx]);
    (s_label & !r_label) == 0
}
```

Called in `sys_send`, `sys_call`, and `sys_reply` — the three IPC send paths. The check ensures that every bit set in the sender's label is also set in the receiver's label (sender's categories ⊆ receiver's categories).

### Default Behavior

All processes start with label `0` (unclassified). The IFC check is `(0 & !0) == 0` → always allowed. Existing programs work unchanged. Labels only restrict when explicitly set by the PolicyServer.

### Future: Taint Propagation

When a process receives data from a labeled source, its own label could be updated: `receiver.label |= sender.label`. This implements automatic taint tracking — a process that reads secret data becomes secret. This is the HiStar/Flume model. Not yet implemented.

### Future: Content-Hash Labels

The StorageServer stores files with content hashes. A label could be associated with each content hash in the catalog. When a process reads a file, the file's label taints the process. This gives per-file IFC without any developer annotation.

---

## Security Properties

1. **No write-down** (Bell-LaPadula): A process with label `L` can only send IPC to processes with label `L' ⊇ L`. Enforced in the kernel on every IPC send.

2. **Default isolation**: Processes cannot communicate without explicit IPC capabilities. The absence of a capability is the default deny.

3. **Mandatory**: Labels are set by the PolicyServer, not by the process itself. A process cannot lower its own label.

4. **Lock-free enforcement**: The IFC check is two bitwise operations with no locks. Zero contention on multi-core.

5. **Minimal TCB**: The IFC enforcement is in the microkernel (~10K lines). Bugs in user-space services cannot bypass it.

6. **Formally verifiable**: The `check_ifc` function is a pure function of two integers. Its correctness can be verified with Kani: for all `s_label, r_label`, the subset property holds.

---

## References

- Bell, D.E. and LaPadula, L.J. "Secure Computer Systems: Mathematical Foundations." MITRE, 1973.
- Biba, K.J. "Integrity Considerations for Secure Computer Systems." MITRE, 1977.
- Zeldovich, N. et al. "Making Information Flow Explicit in HiStar." OSDI, 2006.
- Krohn, M. et al. "Information Flow Control for Standard OS Abstractions." SOSP, 2007. (Flume)
- Klein, G. et al. "seL4: Formal Verification of an OS Kernel." SOSP, 2009.
- Pike, R. et al. "The Use of Name Spaces in Plan 9." Operating Systems Review, 1993.
- Spencer, R. et al. "The Flask Security Architecture." USENIX Security, 1999. (SELinux foundation)

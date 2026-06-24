+++
title = "Information Flow Control"
description = "Security labels, Bell-LaPadula enforcement, and the label lattice."
weight = 30
+++

SynthOS enforces mandatory information flow control (IFC) at the IPC layer. Every process carries a 64-bit security label --- a bitfield of security categories. The kernel checks labels on every IPC send: a process cannot send data to a process with fewer security categories. This is the Bell-LaPadula "no write-down" rule enforced by the microkernel architecture.

## Security labels

A security label is a 64-bit integer stored in a per-process array:

```rust
static mut SECURITY_LABELS: [u64; MAX_PROCESSES] = [0; MAX_PROCESSES];
```

Each bit represents a security category. The first four bits have predefined meanings:

| Bit | Category | Example use |
|-----|----------|-------------|
| 0 | Public | User-facing services |
| 1 | Internal | System services, drivers |
| 2 | Secret | Credential storage, key material |
| 3 | Compliance | Audit logs, regulatory data |
| 4--63 | Application-defined | Per-deployment categories |

A label of `0` means "unclassified" --- the default for all processes. A label of `0b0011` means "has access to Public and Internal data."

## The label lattice

The 64-bit label space forms a lattice under the subset relation. For two labels `L1` and `L2`:

- `L1 <= L2` (L1 flows to L2) when every bit set in L1 is also set in L2: `(L1 & ~L2) == 0`
- The join (least upper bound) is `L1 | L2`
- The meet (greatest lower bound) is `L1 & L2`
- The bottom element is `0` (no categories)
- The top element is `0xFFFFFFFFFFFFFFFF` (all categories)

This lattice structure means the IFC check is a mathematical subset operation, not a policy lookup. It composes correctly by construction.

## Bell-LaPadula enforcement

The kernel enforces the "no write-down" rule: a process with label `L` can only send IPC to processes with label `L'` where `L` is a subset of `L'`. In code:

```rust
pub fn check_ifc(sender: ProcessId, receiver: ProcessId) -> bool {
    let s_label = read_volatile(&SECURITY_LABELS[s_idx]);
    let r_label = read_volatile(&SECURITY_LABELS[r_idx]);
    (s_label & !r_label) == 0
}
```

This check is called in `sys_send`, `sys_call`, and `sys_reply` --- the three IPC send paths.

### Example: allowed send

```
Process A: label = 0b0011 (Secret + Internal)
Process B: label = 0b0111 (Secret + Internal + Compliance)

Check: (0b0011 & ~0b0111) = (0b0011 & 0b...1000) = 0
Result: ALLOWED — B has all of A's categories plus more.
```

### Example: denied send

```
Process A: label = 0b0011 (Secret + Internal)
Process C: label = 0b0001 (Public only)

Check: (0b0011 & ~0b0001) = (0b0011 & 0b...1110) = 0b0010 != 0
Result: DENIED — A has "Internal" (bit 1), C does not.
```

## Why IFC is structural, not bolted-on

In a monolithic kernel like Linux, MAC (SELinux, AppArmor) must be checked at hundreds of hook points scattered across the kernel. Any kernel bug can bypass MAC because all code runs in the same address space.

In SynthOS, processes are isolated by separate page tables (hardware MMU). The only way to communicate is through kernel-mediated IPC. This means the IFC check has exactly one enforcement point --- the IPC send path --- and it cannot be bypassed by kernel bugs in unrelated subsystems.

| Aspect | Linux SELinux | SynthOS IFC |
|--------|--------------|-------------|
| Enforcement points | ~200 LSM hooks | 1 (IPC send) |
| Bypass risk | Any kernel bug | Only IPC code bugs (~10 lines) |
| Policy complexity | 100K+ lines of policy | 64-bit label per process |
| Performance | Overhead on every syscall | Two bitwise ops on IPC send |
| Default posture | Permissive (opt-in) | Deny-all (processes isolated by default) |

## Label assignment and immutability

Labels are set at spawn time by the PolicyServer and are immutable during process lifetime. A process cannot modify its own label. This is enforced by the kernel: labels are stored in a kernel-side array (`SECURITY_LABELS`), not in process-accessible memory.

The label for a new process is determined by the user's credential profile, loaded by the CredentialStore at login and applied by the PolicyServer when creating the session.

## Lock-free enforcement

The IFC check reads labels via `read_volatile` --- no locks, no atomic operations, no contention. This is safe because labels are immutable after spawn. The check is two bitwise operations: AND and comparison. On modern hardware, this adds nanosecond overhead to IPC sends.

## Interaction with capabilities

IFC labels and capabilities are independent checks. A process must pass both to send a message:

1. **Capability**: Does the sender hold an IPC capability for the target?
2. **Manifest**: Does the sender's manifest authorize this target?
3. **IFC label**: Is the sender's label a subset of the receiver's?

The independence matters. A leaked capability (through a delegation bug) is still constrained by the sender's IFC label. A process with a high-security label cannot send data down to a low-security process, even if it somehow obtains a capability for that process.

## Future: taint propagation

The current model assigns labels at spawn and holds them fixed. A planned extension is automatic taint propagation: when a process receives data from a labeled source, its own label is updated by OR-ing in the sender's label:

```
receiver.label |= sender.label
```

This implements the HiStar/Flume model of automatic taint tracking. A process that reads secret data becomes secret, preventing it from later leaking that data to a lower-security process. This is not yet implemented.

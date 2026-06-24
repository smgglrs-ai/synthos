+++
title = "Capability Model"
description = "Unforgeable tokens, capability syscalls, derivation, and formal verification."
weight = 10
+++

SynthOS uses capability-based access control. Every resource --- memory regions, IPC endpoints, I/O ports --- is accessed through an unforgeable token called a **capability**. There is no ambient authority: a process that does not hold a capability for a resource cannot access it, regardless of its identity or session.

## What capabilities are

A capability is a kernel-managed record that binds four things together:

```rust
pub struct MemoryCapability {
    pub region: MemoryRegion,       // what memory this grants access to
    pub owner: ProcessId,           // which process holds this capability
    pub permissions: Permissions,   // read, write, execute (bitfield)
    pub capability_id: u64,         // tracks delegation chains
}
```

Capabilities are unforgeable because they exist only in kernel memory. User-space code refers to capabilities by index into a per-process capability table. The kernel resolves the index to the actual capability record on every operation.

## The four capability syscalls

SynthOS provides four syscalls for capability management, at syscall numbers `0x50`--`0x53`:

| Syscall | Number | Purpose |
|---------|--------|---------|
| `cap_derive` | `0x50` | Create a new capability with equal or reduced permissions |
| `cap_grant` | `0x51` | Transfer a capability to another process |
| `cap_revoke` | `0x52` | Revoke a previously granted capability |
| `cap_identify` | `0x53` | Query the permissions and region of a capability |

All four are routed through `syscall_dispatcher` in `catalyst/src/syscall/handler.rs`.

### cap_derive (0x50)

Creates a restricted copy of an existing capability. The derived capability can have fewer permissions than the original but never more. This is the only way to create new capabilities from existing ones.

```rust
pub const fn derive(&self, new_perms: Permissions, new_owner: ProcessId) -> Option<Self> {
    // Cannot grant more permissions than we have
    if (new_perms.bits() & self.permissions.bits()) != new_perms.bits() {
        return None;
    }
    Some(MemoryCapability {
        region: self.region,
        owner: new_owner,
        permissions: new_perms,
        capability_id: self.capability_id,
    })
}
```

The `capability_id` is preserved across derivation, maintaining the delegation chain back to the original grant.

### cap_grant (0x51)

Transfers a capability to another process. The granting process must hold a valid capability, and the target must be reachable according to the granter's manifest. After granting, both processes hold a capability to the same resource (the granter retains its copy).

### cap_revoke (0x52)

Revokes a previously granted capability. The kernel tracks delegation chains through `capability_id`, so revoking a capability also invalidates all capabilities derived from it.

### cap_identify (0x53)

Returns the permissions, region, and delegation chain of a capability. This allows a process to inspect what rights it holds before attempting an operation.

## How capabilities gate resource access

Every resource access in SynthOS requires a capability check:

```rust
pub const fn allows_operation(&self, process: ProcessId, required_perms: Permissions) -> bool {
    if self.owner.as_u64() != process.as_u64() {
        return false;
    }
    (self.permissions.bits() & required_perms.bits()) == required_perms.bits()
}
```

Two conditions must hold:

1. **Ownership**: The calling process must be the capability's owner.
2. **Permission subset**: The required permissions must be a subset of the capability's granted permissions.

Memory access checks additionally verify that the target address falls within the capability's region via `covers_address`.

## Capability propagation through spawn

When a process spawns a child via `sys_spawn` (syscall `0x04`), the kernel creates the child with an initially empty capability set. The parent must explicitly derive and grant capabilities to the child. The child's manifest (embedded in its Polymer binary) constrains which capability types it can receive.

This is zero-ambient-authority: a new process starts with nothing and must be given everything it needs by its creator.

## Interaction with manifests and IFC

Capabilities are one of three checks on the IPC path:

1. **Capability check**: Does the sender hold an IPC capability for the target?
2. **Manifest check**: Does the sender's manifest authorize IPC to this target?
3. **IFC label check**: Is the sender's security label a subset of the receiver's?

All three must pass for an IPC send to succeed. See [Manifest Enforcement](../manifests/) and [Information Flow Control](../ifc-labels/) for the other two checks.

## Formal verification

The capability model is verified at two levels:

**TLA+ (MemoryCapability spec)** models the system-level properties:

- Capability derivation never grants escalated permissions
- Only the capability owner can use a capability
- Derived capabilities maintain delegation chain integrity
- Memory regions are properly isolated between processes

**Kani verification harnesses** in `catalyst-verified/src/capabilities.rs` prove implementation-level properties on the Rust code. For example, the `derive` function is verified to never produce a capability with permissions not present in the original --- for all possible inputs.

The combination of TLA+ for protocol-level reasoning and Kani for implementation correctness provides layered assurance that the capability model enforces its invariants.

+++
title = "Capabilities and Syscalls"
weight = 30
+++

SynthOS is capability-native. Every resource access is mediated by capabilities, and the
kernel exposes exactly 16 syscall families organized into functional ranges. There is no
ambient authority -- a process can only perform operations for which it holds an explicit
capability, granted through its intent manifest at spawn time.

## Syscall table

All syscalls are dispatched through `syscall_dispatcher` in `catalyst/src/syscall/handler.rs`.

### Process management (0x00--0x04)

| Number | Name | Description |
|--------|------|-------------|
| `0x00` | `exit` | Terminate the calling process |
| `0x01` | `yield` | Voluntarily relinquish the remaining time quantum |
| `0x02` | `sleep` | Block for a specified number of ticks |
| `0x03` | `get_pid` | Return the caller's process ID |
| `0x04` | `spawn` | Create a new process from a `.poly` binary |

### IPC (0x10--0x13)

| Number | Name | Description |
|--------|------|-------------|
| `0x10` | `send` | Enqueue a message to a target process |
| `0x11` | `receive` | Dequeue a message (blocks if queue is empty) |
| `0x12` | `call` | Send a message and block until the target replies |
| `0x13` | `reply` | Reply to a `call`, unblocking the caller |

### Memory management (0x30--0x34)

| Number | Name | Description |
|--------|------|-------------|
| `0x30` | `map` | Map a virtual page to a physical frame |
| `0x31` | `unmap` | Remove a virtual-to-physical mapping |
| `0x32` | `grant` | Transfer a memory capability to another process |
| `0x33` | `revoke` | Revoke a previously granted memory capability |
| `0x34` | `shm_create` | Create a shared memory region |

### Capability operations (0x50--0x53)

| Number | Name | Description |
|--------|------|-------------|
| `0x50` | `cap_derive` | Create a derived capability with reduced permissions |
| `0x51` | `cap_grant` | Grant a capability to another process |
| `0x52` | `cap_revoke` | Revoke a capability from another process |
| `0x53` | `cap_identify` | Inspect a capability's type and permissions |

### I/O and interrupts (0x70--0x74)

| Number | Name | Description |
|--------|------|-------------|
| `0x70` | `io_in` | Read from an I/O port |
| `0x71` | `io_out` | Write to an I/O port |
| `0x72` | `irq_register` | Register a handler for a hardware interrupt |
| `0x73` | `irq_ack` | Acknowledge a handled interrupt |
| `0x74` | `irq_wait` | Block until a registered interrupt fires |

### File operations (0x80--0x84)

| Number | Name | Description |
|--------|------|-------------|
| `0x80` | `open` | Open a file or resource |
| `0x81` | `read` | Read from an open file descriptor |
| `0x82` | `write` | Write to an open file descriptor |
| `0x83` | `close` | Close a file descriptor |
| `0x84` | `stat` | Query file metadata |

### System services (0xF0--0xF2)

| Number | Name | Description |
|--------|------|-------------|
| `0xF0` | `debug_print` | Write a string to serial output (and console if set) |
| `0xF1` | `get_time` | Read the current system tick count |
| `0xF2` | `get_info` | System information and service management |

`get_info` accepts subcommands: `register_service`, `lookup_service`,
`request_io_ports`, and the unprivileged read-only
`INFO_GET_POLICY_SERVER_PID` (`0x38`). The last returns the PID of the
kernel-registered PolicyServer, or `0` when none is registered. It is how
a service authenticates the system's policy authority: the value is set
only by the privileged `register_policy_server` syscall and cleared on
policy-server exit, so it cannot be squatted the way a first-come service
name can. The net-driver uses it to accept router configuration only from
the policy server.

## Capability model

A capability is a kernel-managed token that authorizes a specific operation on a specific
resource. Capabilities are unforgeable -- user-space code cannot fabricate them. The kernel
tracks all capabilities and validates them on every syscall.

### Intent manifests

Each `.poly` binary carries a `ProcessManifest` that declares what capabilities the process
requires. At spawn time, the kernel (and optionally the PolicyServer via the spawn-hold
protocol) evaluates the manifest against the system's security policy. If approved, the
process receives exactly the capabilities it declared -- nothing more.

### Capability operations

The four capability syscalls (`0x50`--`0x53`) support dynamic capability management:

- **`cap_derive`** creates a new capability with equal or reduced permissions from an
  existing one. You can narrow a read-write memory capability to read-only, but you
  cannot escalate.

- **`cap_grant`** transfers a capability to another process. The granting process retains
  its own copy unless it explicitly revokes it from itself.

- **`cap_revoke`** removes a capability from a target process. Only the original grantor
  (or a process with administrative capabilities) can revoke.

- **`cap_identify`** inspects a capability, returning its type and permission flags. This
  allows a server to verify that a client holds the appropriate authorization before
  performing an operation.

### Security labels

In addition to capabilities, every process carries a mandatory security label -- a 64-bit
bitfield of security categories. IPC enforcement follows Bell-LaPadula: a sender's
categories must be a subset of the receiver's categories. This prevents information
flowing from high-security to low-security processes, even if both hold IPC capabilities
to each other.

## Design rationale

SynthOS does not use UNIX-style uid/gid or discretionary access control. The capability
model provides finer granularity: instead of checking "does this user own this file,"
the kernel checks "does this process hold a capability for this specific operation on
this specific resource." Combined with mandatory security labels, this eliminates entire
classes of privilege-escalation vulnerabilities.

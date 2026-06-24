+++
title = "Drivers"
weight = 40
+++

## Overview

In SynthOS, device drivers run as user-space monomers, not as kernel modules.
The microkernel provides three mechanisms that enable this:

1. **I/O port capabilities** -- syscalls for reading and writing hardware I/O
   ports.
2. **IRQ forwarding** -- a kernel mechanism that routes hardware interrupts to
   user-space processes.
3. **IPC services** -- drivers register named services and other programs
   communicate with them through typed IPC messages.

This design follows the microkernel principle of minimizing kernel code. The
kernel handles interrupt dispatch and port access control; the driver logic
itself runs in an isolated user-space process with its own address space.

## I/O Port Capabilities

Drivers access hardware through the `io_in` and `io_out` syscalls, which read
from and write to x86 I/O ports:

| Syscall | Number | Description |
|---------|--------|-------------|
| `io_in` | `0x70` | Read a value from an I/O port |
| `io_out` | `0x71` | Write a value to an I/O port |

Before a monomer can use these syscalls, it must request access to a port range
through the `get_info` syscall with the `request_io_ports` subcommand. The
kernel checks the process's capabilities before granting access. This prevents
unauthorized programs from accessing arbitrary hardware.

Port access is controlled by the capability system. A driver monomer's Polymer
manifest declares which I/O ports it needs, and the kernel grants access only
to those ports at load time.

## IRQ Forwarding

Hardware interrupts arrive at the kernel's IDT (Interrupt Descriptor Table).
For device interrupts, the kernel forwards them to the user-space process that
registered for that interrupt vector. Three syscalls manage this:

| Syscall | Number | Description |
|---------|--------|-------------|
| `irq_register` | `0x72` | Register to receive interrupts for a vector |
| `irq_ack` | `0x73` | Acknowledge a pending interrupt |
| `irq_wait` | `0x74` | Block until an interrupt is pending |

### Registration

A driver calls `irq_register` with the interrupt vector it wants to handle.
The kernel records the mapping from vector to process ID. Only one process can
register for a given vector -- attempting to register an already-claimed vector
fails.

### Notification

When a hardware interrupt fires on a registered vector, the kernel increments a
pending count for that vector. The driver process detects pending interrupts
either by calling `irq_wait` (which blocks until the count is non-zero) or by
polling.

### Acknowledgment

After handling an interrupt, the driver calls `irq_ack` to decrement the
pending count. Only the registered process can acknowledge interrupts for its
vector.

### Verified Properties

The TLA+ `IrqForwarding` specification verifies the following safety
properties:

- **PendingNonNegative**: The pending interrupt count for every vector is
  always non-negative.
- **NoPendingWithoutForwarding**: Only vectors with a registered process can
  have pending interrupts. Unregistered vectors always have a pending count of
  zero.
- **NotifyVisibility**: If a vector has pending interrupts, it must have a
  registered process. Interrupts on unregistered vectors are not accumulated.

These properties ensure that no interrupts are silently lost and that the
forwarding state is always consistent.

## Driver Architecture

A typical driver monomer follows this pattern:

1. **Initialization**: Request I/O port access and register for interrupt
   vectors via the kernel syscalls.
2. **Hardware setup**: Configure the device by writing to its I/O ports or
   MMIO-mapped BAR regions.
3. **Service registration**: Register a named IPC service (e.g., `"nvme0"`,
   `"kbd0"`) via the `get_info` syscall with the `register_service`
   subcommand.
4. **Event loop**: Enter a loop that receives IPC requests from clients and
   handles hardware interrupts.

### Example: Keyboard Driver

The keyboard driver (`kbd0`) registers for the keyboard IRQ vector, reads
scancodes from I/O port `0x60`, translates them to key events, and responds to
IPC requests from the console server.

### Example: NVMe Driver

The NVMe driver (planned) will use MSI-X interrupts instead of legacy IRQ
lines. It maps the NVMe controller's BAR0 MMIO region, configures admin and
I/O queue pairs, and serves block read/write requests via IPC. Each I/O queue
gets a dedicated MSI-X interrupt vector.

## IPC Service Protocol

Drivers expose their functionality through IPC services. Client programs
discover services by name using `get_info` with the `lookup_service`
subcommand, then communicate using the `call`/`reply` IPC pattern.

The 64-byte IPC message format is defined per driver. For example, the NVMe
driver's protocol uses a command byte followed by parameters (LBA, block count)
and returns a status code. Data transfer uses shared memory regions created
with `shm_create`.

## Existing Drivers

| Driver | Service Name | Type | Status |
|--------|-------------|------|--------|
| Console server | `"console"` | Display + keyboard aggregation | Implemented |
| Keyboard | `"kbd0"` | PS/2 keyboard scancodes | Implemented |
| Shared memory server | `"shm"` | Shared memory management | Implemented |
| NVMe | `"nvme0"` | Block device (NVMe) | Planned |

## Implementation

Driver-related kernel code:

- `catalyst/src/syscall/handler.rs` -- `io_in`, `io_out`, `irq_register`,
  `irq_ack`, `irq_wait` syscall dispatch
- `catalyst/src/interrupts.rs` -- IDT setup and IRQ forwarding logic

Driver monomers live under `monomers/` in the source tree.

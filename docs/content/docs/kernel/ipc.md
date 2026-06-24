+++
title = "Inter-Process Communication"
weight = 20
+++

All communication in SynthOS is synchronous message passing. The IPC subsystem in
`catalyst/src/ipc.rs` implements four operations -- send, receive, call, and reply --
that form the basis of every service interaction. Two TLA+ specifications verify the
protocol: `IPCProtocol.tla` for the foundational message passing model, and `SyncIPC.tla`
for the synchronous RPC round-trip.

## Message format

Messages are fixed-size values defined in `catalyst-verified`. Each message carries a
sender PID, allowing the receiver to identify the origin and verify capabilities before
processing.

## Syscalls

| Syscall | Number | Behavior |
|---------|--------|----------|
| `send` | `0x10` | Enqueue a message to the target's queue; does not block the sender |
| `receive` | `0x11` | Dequeue a message from the caller's queue; blocks if empty |
| `call` | `0x12` | Send a message and block until the target replies (RPC round-trip) |
| `reply` | `0x13` | Send a reply to a process that used `call`; unblocks the caller |

## Message queues

Each process has a per-process message queue implemented as a ring buffer:

```
MessageQueue {
    messages: [Option<Message>; MAX_QUEUE_SIZE],
    head: usize,   // next to dequeue
    tail: usize,   // next to enqueue
    count: usize,
}
```

`MAX_QUEUE_SIZE` is 16 in production. If a queue is full, the sender receives an
`IpcError::QueueFull` error. The TLA+ specifications verify that queue bounds are
never exceeded (`QueueBounded` invariant).

## Blocking semantics

**`receive`**: If the caller's queue is empty, the process transitions to `Blocked`.
The scheduler selects another process. When a message is later enqueued (by `send` or
`reply`), the blocked receiver transitions to `Runnable` and is placed back in the
ready queue.

**`call`**: This is the synchronous RPC primitive. The caller sends a message to the
target, then blocks waiting for a reply. Internally, `call` sets the `reply_from` field
on the caller's `ProcessEntry` to the target PID. When the caller is later rescheduled,
`receive` only dequeues messages from the expected sender, re-queuing messages from other
sources.

The `SyncIPC.tla` specification describes the mechanism in detail: the caller's saved
context is rewritten (RIP decremented by 2, RAX set to `SYS_RECEIVE`, RDI set to the
reply pointer) so that when rescheduled, the process re-enters the syscall path as a
receive, collecting the reply from its own queue.

**`reply`**: The server dequeues a request via `receive`, processes it, and calls `reply`
to send the result back. `reply` enqueues the response into the caller's queue and
transitions the caller from `Blocked` to `Runnable`.

## Service registry

Processes locate each other by name through the service registry, a kernel-side table
of name-to-PID mappings. Three operations manage it (via `get_info` subcommands):

- `register_service` -- bind a name (up to 32 bytes) to the caller's PID
- `lookup_service` -- resolve a name to a PID
- `unregister_services_for_pid` -- remove all entries for a PID (called on process exit)

The registry holds up to 32 entries. Names must be unique -- registering a duplicate
returns an error.

Session-scoped service lookup (planned) adds a `session_id` field to `ServiceEntry`.
Lookups first search for a match within the caller's session, then fall back to global
services (session_id 0). This allows multiple sessions to register services with the
same name without collision.

## Capability checks

Before delivering a message, the IPC subsystem verifies that the sender holds a
capability to communicate with the target. The `IPCProtocol.tla` specification models
this as a `capabilities` relation: `capabilities[sender][receiver] = TRUE` if the
sender is authorized. Without a matching capability, send returns
`IpcError::NoCapability`.

Mandatory security labels provide a second check: the sender's label categories must
be a subset of the receiver's categories (no write-down), enforcing Bell-LaPadula
information flow constraints.

## Shared memory IPC

For bulk data transfer, SynthOS supports shared memory regions created via `shm_create`
(syscall `0x34`). A process creates a shared memory region and receives a
`MemoryCapability`. It can then grant access to another process via capability transfer.
Both processes map the shared region into their address spaces for zero-copy
communication.

## Formally verified properties

**IPCProtocol.tla** verifies:

- **TypeOK** -- process states, queues, and capabilities maintain correct types
- **QueueBounded** -- no queue exceeds `MaxQueueSize`
- Capability-gated delivery -- messages only delivered when capability exists

**SyncIPC.tla** verifies:

- **CallReplyPtrSaved** -- the reply pointer is preserved across the block/unblock cycle
- **CallTargetCleared** -- `reply_from` is cleared after reply delivery
- **NoReplyWithoutRequest** -- a reply is only sent in response to a prior `call`
- **NoSelfCall** -- a process cannot `call` itself
- **PendingRequestConsistency** -- blocked callers always have a matching pending request

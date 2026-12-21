+++
title = "Scheduler"
weight = 10
+++

Catalyst uses a round-robin scheduler with time quantum enforcement and aging-based
starvation prevention. Every process receives equal priority -- there are no priority
levels. The scheduler implementation lives in `catalyst/src/scheduler.rs` and its
formal specification in `formal/tla/Scheduler.tla`.

## Process states

Every process is in exactly one of four states, defined in `catalyst-verified/src/types.rs`
as `ProcessState`:

| State | Meaning |
|-------|---------|
| `Runnable` | Ready to execute, waiting in the ready queue |
| `Running` | Currently executing on a CPU |
| `Blocked` | Waiting for an event (IPC reply, sleep timer, IRQ) |
| `Dead` | Terminated, slot pending cleanup |

State predicates (`is_runnable()`, `is_running()`, etc.) are const functions, verified by
Kani to be mutually exclusive.

## Ready queue

The ready queue is a ring buffer of `ProcessId` values, sized to the compile-time
hard cap `MAX_PROCESSES` (256 in production, 4 under Kani). It matches the
`ready_queue` variable in the TLA+ spec:

```
ReadyQueue {
    processes: [Option<ProcessId>; MAX_PROCESSES],
    head: usize,   // next to dequeue
    tail: usize,   // next to enqueue
    count: usize,
}
```

When the scheduler selects the next process, it dequeues from the head. When a process
becomes runnable (after unblocking, yielding, or quantum expiration), it is enqueued at
the tail.

## Time quantum and preemption

Each process receives a time quantum of `DEFAULT_QUANTUM` (10 ticks). The timer interrupt
handler decrements the remaining quantum on each tick. When the quantum expires:

1. The current process transitions from `Running` to `Runnable`.
2. It is enqueued at the tail of the ready queue.
3. The scheduler dequeues the next process from the head.
4. That process transitions to `Running` and receives a fresh quantum.

This is preemptive scheduling -- a process does not need to cooperate. The timer interrupt
fires regardless of what the process is doing.

## Yield and sleep

A process can voluntarily give up its remaining quantum by calling `sys_yield` (syscall
`0x01`). The effect is the same as quantum expiration: the process moves to the back of
the ready queue.

`sys_sleep` (syscall `0x02`) transitions the process to `Blocked` and records a wakeup
tick count. The timer interrupt checks sleeping processes on each tick and moves them
back to `Runnable` when their sleep duration expires.

## Starvation prevention

The scheduler tracks `ticks_waiting` on each `ProcessEntry`. Every tick, processes in
the ready queue that are not running accumulate wait ticks. This aging mechanism ensures
that no runnable process waits indefinitely -- the TLA+ spec verifies the
`StarvationFreedom` property: every runnable process eventually executes.

## Scheduler interaction with IPC

When a process blocks on IPC (waiting for a message or a reply), the scheduler moves it
to `Blocked` and selects the next runnable process. When a message arrives or a reply is
sent, the target process transitions to `Runnable` and is enqueued. This tight integration
between the scheduler and IPC subsystem is modeled in the `SyncIPC.tla` specification.

## Process table

The process table is a fixed-size array of `ProcessEntry` structs, indexed by PID. Each
entry contains:

- CPU context (`ProcessContext`) -- registers saved/restored on context switch
- Page table root (`cr3`) -- physical address of the process's PML4
- Kernel stack pointers -- per-process kernel stack for syscall handling
- Intent manifest -- capabilities and permissions from the `.poly` binary
- Security label -- mandatory access control bitfield
- Console PID -- output routing for `debug_print`
- Session ID -- session membership for isolation

## Process limit

The static tables are sized by a compile-time hard cap of 256 processes, but the
*effective* limit is a boot-time decision (SYNTHOS-080): the kernel derives it
from managed RAM — 64 for <= 1 GB, then 64 + 32 per additional GB, capped at
256 — or takes an explicit `max_processes` value from BootInfo (0 = derive).
The limit is enforced at PID allocation (`scheduler::allocate_pid`) and process
registration; a small-memory boot (including the 1 GB QEMU CI) behaves exactly
like the historical compile-time-64 kernel.

## SMP: per-cell AP scheduling

Each CPU schedules **its own cell's** `Scheduler` instance — the
BSP (cell 0) schedules cell 0's processes, and each AP runs
`ap_schedule_loop` against its cell's instance
(`cells::current()` routing; `smp::enable_scheduling()` opens the
gate from `kernel_main` after the boot gauntlet). Processes reach a
non-authority cell only via the SYNTHOS-086 migration machinery —
at boot the kernel autonomously migrates the ESP `migrant` program
into cell 1 as scheduling evidence (`MIGRANT.POLY`, pid 0 =
kernel-side load). The lock-order audit backing this is
`docs/AP_SCHEDULING_AUDIT.md` (SYNTHOS-087): on the one-CPU-per-cell
topology every cell-lock instance has exactly one possible holder
CPU, and the only locks two CPUs share are leaf globals.

## Formally verified properties

The TLA+ `Scheduler.tla` specification verifies:

- **MutualExclusion** -- only one process runs at a time
- **StarvationFreedom** -- every runnable process eventually executes
- **QuantumEnforcement** -- no process exceeds its time quantum

These properties are checked by TLC model checking over a bounded state space of three
processes.

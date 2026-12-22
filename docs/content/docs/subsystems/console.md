+++
title = "Console"
weight = 10
+++

## Overview

SynthOS uses a **structured console protocol** built on typed IPC commands. The
console server is a user-space monomer that maintains a character grid with
cursor state. Client programs interact with it through `call`/`reply` IPC
messages, not VT100 escape sequences.

This design makes the console protocol formally verifiable. Two TLA+
specifications model its behavior: `ConsoleProtocol.tla` (the IPC dispatch loop
and grid operations) and `ConsoleRouting.tla` (output routing from processes to
console instances).

## Structured IPC Protocol

Client programs send typed commands to the console server through the
synchronous IPC `call` syscall. The server processes one command at a time and
always sends a `reply`. The command set includes:

| Command | Description |
|---------|-------------|
| WRITE | Write bytes at the cursor position, advancing the cursor |
| CURSOR_TO | Move the cursor to an absolute (column, row) position |
| CURSOR_REL | Move the cursor one step in a direction (up, down, left, right) |
| SAVE_CURSOR | Save the current cursor position |
| RESTORE_CURSOR | Restore a previously saved cursor position |
| ERASE | Clear the screen or the current line |
| SCROLL | Scroll the grid content |
| STYLE | Set foreground color, background color, and text attributes |
| READ_KEY | Read a keyboard event (forwarded from `kbd0`) |
| GET_SIZE | Query the grid dimensions (columns, rows) |

The client-side API is provided by `libsynthos::console::ConsoleClient`, which
wraps each command in the appropriate IPC message format. Programs never
construct raw escape sequences.

### Per-PID Style Isolation

Each `STYLE` command applies to the calling process only. The console server
tracks style state per client PID, so one program setting bold green text does
not affect another program's output. This eliminates the class of bugs where
one program's forgotten reset sequence corrupts another program's display.

### Grid Invariants

The TLA+ `ConsoleProtocol` specification verifies the following properties:

- **CursorInBounds**: The cursor column and row are always within the grid
  dimensions after any command.
- **SavedCursorInBounds**: The saved cursor position is always within bounds.
- **ReplyBalance**: Every command receives exactly one reply. No messages are
  lost.
- **AtMostOneBlocked**: The server processes one client at a time. At most one
  client is in a blocked state at any moment.
- **BlockedMeansProcessing**: A blocked client always has a pending command
  being processed by the server.

The grid dimensions (typically 80x25) are invariant after initialization.

## Console Routing

SynthOS supports multiple console instances. Each process has a `console_pid`
field in its process entry, which determines where its `debug_print` output is
delivered. A `console_pid` of 0 means serial-only output.

### Dual Output

Every `debug_print` call produces output on **two channels**:

1. **Serial** (port `0x3F8`) -- always receives the output, regardless of
   `console_pid`. This provides an "earlycon" guarantee: serial captures
   everything, even if the console server has not started or has crashed.
2. **Console server** -- receives the output only if `console_pid` is set to a
   valid console server PID and the caller is not the console server itself (no
   self-routing).

### Inheritance at Spawn

When a process spawns a child, the child inherits the parent's `console_pid`.
This means that if a shell is attached to a console and runs a program, that
program's output goes to the same console without explicit configuration.

The `SET_CONSOLE` command allows a process to change its console assignment
after spawn. Console servers themselves always have `console_pid = 0` to
prevent self-routing loops.

## Line-Atomic Serial (the 089 gap fix)

The kernel's serial writer (`catalyst/src/serial.rs`) buffers bytes into
per-CPU, per-context **line slots** and flushes each complete line to COM1 as
one contiguous write under a single **claim** word. Concurrent writers — cells,
the BSP, user heartbeats, the health monitor inside the timer ISR — interleave
at **line granularity only, never byte-mid-line**.

* **Task context** slots are keyed by the CPU's current pid (GS-maintained at
  `perform_context_switch`): a line composed across many print calls survives
  preemption and completes when its process next runs.
* **ISR context** (timer tick, page fault) uses a separate per-CPU slot, so a
  monitor line never concatenates into an interrupted task's buffered partial.
* The **claim** lives in the inter-image shared region (coordination page,
  offset `0x80`), so the rotation's old and new kernel images exclude each
  other too.
* The flush runs with interrupts masked and holds the claim for one
  straight-line out-loop only — no locks, no `hlt`, no protocol polling. A
  cell that goes interrupt-dark holds no claim (its "load engaged" print
  returns before the dark loop begins), so no writer — including the health
  monitor's ISR prints — can block unboundedly: every wait is bounded by one
  line-flush, with a bounded-spin fallback to a raw write if a holder ever
  halts mid-flush (degraded atomicity, never deadlock).
* Every raw byte write polls the 16550 LSR THR-empty bit with a bounded loop,
  so a busy UART under console traffic **delays** kernel lines instead of
  dropping them (the 088 A/B fix).

The gauntlets assert the contract directly: any line naming `MIGRANT`, a
health transition, a probe worker report, or a process exit must be one of the
known complete lines — an interleave seam fails the run.

### Routing Properties

The TLA+ `ConsoleRouting` specification verifies:

- **SerialReceivesAll**: The serial log length equals the total `debug_print`
  count. Serial never misses output.
- **NoCrossConsoleLeak**: Console C only receives output from processes whose
  `console_pid` is C. Output never leaks to the wrong console.
- **NoSelfRoute**: Console servers never have their own `console_pid` set.
- **InheritanceCorrect**: A spawned child's `console_pid` matches its parent's
  `console_pid` at spawn time.

## Implementation

The console server implementation lives in `monomers/console-server/`. The
relevant source files are:

- `monomers/console-server/src/main.rs` -- IPC dispatch loop
- `monomers/console-server/src/grid.rs` -- cursor and grid operations
- `libsynthos/src/console.rs` -- client-side API (`ConsoleClient`)
- `catalyst/src/scheduler.rs` -- `console_pid` field on process entries
- `catalyst/src/syscall/handler.rs` -- `sys_debug_print` routing logic
- `catalyst/src/syscall/process_syscalls.rs` -- `console_pid` inheritance at
  spawn

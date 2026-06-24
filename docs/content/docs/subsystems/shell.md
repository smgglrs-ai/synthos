+++
title = "Shell"
weight = 20
+++

## Overview

The SynthOS shell is an interactive command interpreter that runs as a
user-space program. It connects to the console server for I/O using the
structured IPC protocol and provides built-in commands for filesystem
navigation, process management, and system information.

The shell is session-aware: it reads its session ID at startup, displays it in
the banner, and provides commands (`whoami`, `logout`) that operate within the
session model.

## Startup Sequence

When the shell starts, it performs the following steps:

1. Mount the volatile filesystem at `/tmp/` (RamFS) and persistent storage at
   `/data/`.
2. Set the working directory to `/`.
3. Attempt to connect to the console server via `ConsoleClient::connect()`,
   retrying up to 5000 times with `yield` between attempts.
4. Call `process::set_console()` to route its output to the connected console.
5. Read the current session ID via `process::get_session()`.
6. Clear the screen, draw the startup banner (showing the session ID), and
   enter the input loop.

If the console server is not available after all retries, the shell prints a
failure message to serial and exits.

## Built-in Commands

| Command | Description |
|---------|-------------|
| `help` | List all built-in commands |
| `clear` | Clear the screen |
| `echo <text>` | Print text to the console |
| `pwd` | Print the current working directory |
| `cd <path>` | Change directory (supports absolute and relative paths) |
| `ls [path]` | List directory contents |
| `cat <file>` | Display file contents |
| `stat <file>` | Show file size |
| `run <prog>` | Load and execute a program from `/data/programs/` |
| `whoami` | Display PID and session ID |
| `logout` | End the current session |
| `ps` | List running processes |
| `info` | Show system information (PID, console dimensions) |
| `exit` | Detach the shell process |

### Filesystem Commands

The shell maintains a current working directory and supports both absolute
paths (starting with `/`) and relative paths. The `ls` command uses `readdir`
with a prefix match to enumerate entries. The `cat` command reads files through
the standard `open`/`read`/`close` syscall sequence.

The `run` command loads a program from the `/data/programs/` directory. It
allocates shared memory, reads the program binary into it, and spawns a new
process via `process::spawn_data()`. The spawned process inherits the shell's
console routing.

## Session Awareness

The shell integrates with SynthOS's capability-based session model. Sessions
are identified by a numeric `session_id` stored on each process entry -- there
are no UNIX-style UIDs or GIDs.

### `whoami`

Displays the shell's PID and its current session ID. If the session ID is 0,
it reports "none (system)" to indicate the process is not in a user session.

### `logout`

Ends the current session by:

1. Checking that the shell is in a session (session ID > 0). If not, it prints
   an error and returns.
2. Looking up the `login` service via `services::lookup(b"login")`.
3. Sending a logout signal (`0xFE`) to the login service via IPC.
4. Calling `process::exit(0)` to terminate the shell process.

The login service handles the session teardown. The shell does not directly
destroy the session -- it requests termination through the login service, which
owns the session lifecycle.

### `exit` vs. `logout`

These two commands serve different purposes:

- **`exit`** detaches the shell process without ending the session. The session
  remains active, and another shell could attach to it.
- **`logout`** terminates the session through the login service. The session is
  destroyed and all processes within it are cleaned up.

## Input Handling

The shell reads keyboard events one at a time via `ConsoleClient::read_key()`.
It supports:

- **Line editing**: backspace, delete, cursor movement (left, right, home, end)
- **Command history**: up/down arrow keys navigate previous commands
- **Ctrl+C**: cancels the current input line
- **Ctrl+L**: clears the screen and redraws the prompt

All input handling uses the structured console protocol. Cursor movement is
done through `cursor_rel` IPC commands, and line redrawing uses `erase` and
`write` commands. No escape sequences are involved.

## Implementation

The shell source is at `programs/shell/src/`:

- `main.rs` -- startup, input loop, command dispatch
- `commands.rs` -- built-in command implementations
- `line.rs` -- line buffer and command history

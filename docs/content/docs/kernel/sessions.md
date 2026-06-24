+++
title = "Sessions"
weight = 50
+++

SynthOS uses capability-based sessions for user isolation. There is no uid/gid and no
UNIX session model. A session is an emergent property of existing mechanisms -- a
capability bundle assigned at login:

```
session = manifest + security_label + console_pid + session_id
```

The kernel adds one field: `session_id: u64` on `ProcessEntry`. Everything else --
authentication, policy, resource limits -- stays in user space. The formal specification
`formal/tla/SessionLifecycle.tla` verifies session isolation, complete termination,
and global service preservation.

## Design rationale

SynthOS already has capabilities, intent manifests, and mandatory security labels. Adding
UNIX-style uid/gid would be a regression -- a coarser mechanism layered on top of finer
ones. Five capability-based OS designs (seL4, Fuchsia, Genode, Plan 9, EROS/KeyKOS)
converge on the same pattern: **session = capability-scoped subtree, logout = recursive
destruction.** SynthOS follows this convergence.

## Kernel representation

The kernel tracks sessions with two fields:

- `session_id: u64` on `ProcessEntry` -- set at spawn, inherited from the parent, immutable
- `session_id: u64` on `ServiceEntry` -- tags services as session-local or global

Session ID is not a capability. It is a kernel-managed field like `security_label`. Making
it a capability would allow a compromised process to hand its session token to an attacker.

System daemons (PolicyServer, drivers, LoginService) run with `session_id = 0`. They are
never killed by session termination.

## Kernel changes

The session model adds approximately 70 lines of kernel code:

| Change | Location | Impact |
|--------|----------|--------|
| `session_id` field | `ProcessEntry` | +8 bytes per process |
| `session_id` field | `ServiceEntry` | +8 bytes per service |
| Session-aware `lookup_service` | `ipc.rs` | Filters by caller's session |
| Session inheritance at spawn | `process_syscalls.rs` | Child inherits parent's session_id |
| `terminate_session()` | `scheduler.rs` | Kills all processes with a given session_id |
| `TERMINATE_SESSION` subcommand | `handler.rs` | Syscall entry point for session kill |

## Session-scoped service registry

The service registry gains session awareness. Lookup semantics:

1. Search for `(name, caller_session_id)` -- session-local match
2. Fall back to `(name, 0)` -- global match
3. The same name can exist in different sessions without collision

This means two users can each run a `clipboard` service without interference. Global
services (drivers, filesystem) remain accessible to all sessions.

```
Service name    PID    session_id    Meaning
----------------------------------------------
"blk0"           3         0        Global: NVMe driver
"console"        7         0        Global: framebuffer console
"clipboard"     14         3        Session 3 only
"clipboard"     18         4        Session 4 only
```

## Login flow

The login flow involves three user-space components coordinating through IPC:

1. **LoginService** displays a login prompt on the console.
2. The user provides credentials.
3. LoginService forwards credentials to **CredentialStore**, which verifies them against
   per-user profiles stored in the filesystem (`/data/users/<name>.manifest` and
   `/data/users/<name>.key`).
4. On success, LoginService asks **PolicyServer** to create a session. PolicyServer
   allocates a monotonic `session_id`, sets the manifest and security label from the user
   profile, and records the `console_pid`.
5. PolicyServer spawns a shell with the session envelope. The shell and all its children
   inherit `session_id`.

All three services run with `session_id = 0` (global). CredentialStore's manifest
restricts IPC to LoginService only. Its security label is set to maximum so that nothing
can read down to it (Bell-LaPadula enforcement).

## Sessions are not bound to the shell

The session is the unit of isolation, not the shell. The shell is a UI client that
attaches to a session. Consequences:

- Background processes spawned by the shell belong to the session, not to the shell.
- If the shell exits, background processes keep running -- the session persists.
- A new shell can reattach to an existing session (similar to tmux/screen).
- **Logout is explicit**: the user requests session termination, which kills all session
  processes. Exiting the shell merely detaches.

The session lifecycle:

```
LoginService creates session
  -> shell attaches
    -> user spawns background processes
  -> shell detaches (exit or crash)
    -> background processes still running
  -> new shell attaches (reattach)
  -> user types "logout"
    -> LoginService requests TERMINATE_SESSION
    -> all session processes killed
    -> login prompt redisplayed
```

## Elevated sessions replace sudo

There is no sudo. Privilege elevation means creating a new session with a broader
manifest, attached to the same console:

```
/ > elevate
password: ******
Elevated session 5 (admin)

/# > ...
/# > exit
Returning to session 3

/ > _
```

The elevated session has its own `session_id` and its own manifest (more IPC targets,
higher security label) but shares the same `console_pid`. When the elevated session ends,
the original shell resumes. PolicyServer controls which users can request elevation.

## Multi-session isolation

When two users are logged in on different consoles, their sessions are fully isolated:

| Property | Session A (serial) | Session B (framebuffer) |
|----------|-------------------|------------------------|
| `session_id` | 3 | 4 |
| `console_pid` | 0 (serial) | 7 (fb-console) |
| `security_label` | 0x01 | 0x02 |
| Services visible | global + session 3 | global + session 4 |

**Invariants:**

- Session A cannot discover session B's services (lookup is filtered by session_id).
- Session A's processes cannot send IPC to session B's processes unless both the manifest
  and IFC labels explicitly allow it.
- Session A's output never appears on session B's console (console_pid isolation).
- Terminating session A does not affect session B or system daemons.

Bulk termination is kernel-side (not PolicyServer IPC) for atomicity -- partial session
teardown would be a security hole.

## User-space components

| Component | Role | Status |
|-----------|------|--------|
| **PolicyServer** | Session manager, spawn policy, resource limits | Extended |
| **CredentialStore** | Credential verification (Plan 9 factotum-inspired) | New |
| **LoginService** | Login prompt per console, session lifecycle | New |
| **Shell** | `whoami`, `logout`, `ps` with session filtering | Extended |

## Formally verified properties

The `SessionLifecycle.tla` specification verifies:

- **SessionIsolation** -- no cross-session service discovery
- **CompleteTermination** -- logout kills all session members
- **GlobalServicesPreserved** -- session termination never kills `session_id = 0` processes
- **SerialAlwaysWorks** -- `debug_print` always reaches serial output regardless of
  session state

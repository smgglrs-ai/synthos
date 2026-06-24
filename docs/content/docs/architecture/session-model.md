+++
title = "Session Model"
description = "Capability-based sessions, login flow, session-scoped services, and multi-user isolation."
weight = 35
+++

## Problem

SynthOS has a shell, console routing, and program spawning. But there's no
concept of *who* is at the console. Every process runs with the same identity.
When we add a second console (serial, SSH, second framebuffer), processes from
different users could see each other's services, access each other's files,
and interfere with each other.

Traditional UNIX solves this with uid/gid — a numeric user identity checked
at every syscall. SynthOS already has finer-grained isolation (capabilities,
manifests, IFC labels). Adding uid/gid would be a regression.

## Design Principle

A **session** is not a new kernel object. It is an emergent property of
existing mechanisms — a capability bundle assigned at login:

    session = manifest + security_label + console_pid + session_id

The kernel adds exactly one field: `session_id: u64` on ProcessEntry.
Everything else — authentication, policy, resource limits — stays in
user space, enforced by the PolicyServer and a new CredentialService.

## Prior Art

Five capability-based OS designs converge on the same pattern:
**session = capability-scoped subtree, logout = recursive destruction.**

### seL4

Pure capability model. No built-in user concept. CAmkES and Microkit are
static — capability distributions generated at build time. The 2024 Summit
noted they are "unsuitable for dynamic systems that depend on runtime
behaviour." Multi-user sessions inherently need dynamic capability delegation.

*Lesson:* The kernel should stay policy-free. Session management is entirely
user-space. SynthOS needs a dynamic model from the start — not static
configuration.

### Fuchsia (Zircon)

Sessions defined by RFC-0092. `session_manager` launches a session as the
root of the product experience subtree. Every process starts with ZERO
capabilities — the creator explicitly passes handles. Handles carry rights
attached to the handle itself, not the process.

Session lifecycle via `fuchsia.session.Lifecycle` FIDL protocol: Start, Stop,
Restart. When stopped, the **entire component subtree is torn down** and all
persistent state removed. New instances get fresh identity.

*Lesson:* Tearing down the subtree IS logout. Zero-ambient-authority (empty
process, creator provides all capabilities) is the right foundation.

### Genode / Sculpt OS

Session routing through the component tree. When a client requests a service,
the request travels up/down the tree. Each `init` node can impose policy,
deny, delegate, or redirect. Sessions carry a **label** — a string assembled
by concatenating component names along the route.

Parents control what services children can see. A parent can virtualize ALL
services, giving total control over the child's execution environment.

*Lesson:* Session labels accumulated along routing paths replace ACLs.
Recursive init model means "user isolation" is just "subtree isolation."

### Plan 9

Kept user IDs (strings, not numbers) despite having per-process namespaces.
Factotum: a per-user file server that holds keys and negotiates authentication
protocols. Applications read/write to factotum — they never see crypto.
Factotum can speak multiple auth protocols without applications knowing.

User identity change via caphash — factotum creates a capability, hashes it,
writes to /dev/caphash. Kernel converts to internal user ID change.

*Lesson:* Separate "who you are" (identity/authentication) from "what you can
do" (capabilities/namespaces). You might want an identity concept even with
capabilities, but it's a user-space label, not a kernel primitive. Factotum's
protocol-agnostic design is the model for CredentialService.

### EROS / KeyKOS / CapROS / Coyotos

Pure capability systems with NO kernel user concept. The key abstraction is
the **constructor** (EROS) / **factory** (KeyKOS) — a capability-protected
object that creates new instances of a subsystem with a controlled set of
capabilities.

A "login" is invoking a constructor that yields a confined process tree.
There's no login protocol — present the right capability to the constructor,
get a confined subsystem. "Logout" is destroying the constructed subsystem.
The constructor can enforce **confinement** — a provable guarantee that the
created subsystem cannot leak information except through authorized
capabilities.

Neither EROS nor KeyKOS has ever been successfully penetrated.

*Lesson:* The constructor/factory pattern is the purest capability-based
session model. Confinement verification is something SynthOS could formalize
in TLA+.

### Convergence

| System    | Session =              | Identity         | Logout =                |
|-----------|------------------------|------------------|-------------------------|
| seL4      | N/A (too low-level)    | None             | N/A                     |
| Fuchsia   | Component subtree      | None (handles)   | Subtree destruction     |
| Genode    | Routed session + label | Tree position    | Close session, reclaim  |
| Plan 9    | Per-process namespace  | String + factotum| Namespace teardown      |
| EROS      | Constructor yield      | None (caps only) | Destroy subsystem       |

All five converge: **no kernel user concept, session is a subtree of
processes, logout is recursive destruction.**

## Architecture

### Boot Sequence

```
UEFI → bootloader → kernel → primer (PID 1)
  primer spawns:
    PolicyServer     (session_id=0, global)
    blk-driver       (session_id=0, global)
    net-driver       (session_id=0, global)
    StorageServer    (session_id=0, global)
    kbd-driver       (session_id=0, global)
    console-server   (session_id=0, global)
    LoginService     (session_id=0, global)    ← NEW
```

System daemons run with `session_id=0`. They are never killed by session
termination. Their manifests declare `session: none`.

### Login Flow

```
                 ┌────────────────┐
                 │  LoginService  │
                 │ (session_id=0) │
                 └───────┬────────┘
                         │ 1. Displays login prompt on console
                         │
         User types      │
         username/pass   │
                         │ 2. Sends credentials to CredentialStore
                         ▼
                 ┌────────────────┐
                 │CredentialStore │
                 │ (session_id=0) │
                 │ reads /data/   │
                 │ users/<name>   │
                 └───────┬────────┘
                         │ 3. Returns: valid/invalid + user manifest
                         ▼
                 ┌────────────────┐
                 │  PolicyServer  │
                 │ (session_id=0) │
                 └───────┬────────┘
                         │ 4. Creates session:
                         │    - Allocates session_id (monotonic counter)
                         │    - Sets manifest from user profile
                         │    - Sets security_label
                         │    - Sets console_pid for this console
                         │ 5. Spawns shell with session envelope
                         ▼
                 ┌────────────────┐
                 │     Shell      │
                 │ (session_id=N) │
                 │ console_pid=C  │
                 └───────┬────────┘
                         │ 6. All children inherit session_id=N
                         ▼
                 ┌────────────────┐
                 │  ping, ls, ... │
                 │ (session_id=N) │
                 └────────────────┘
```

### What the User Sees

**Boot → Login prompt:**
```
┌──────────────────────────────────────────────────┐
│                                                  │
│  SynthOS v0.1                                    │
│                                                  │
│  login: _                                        │
│                                                  │
└──────────────────────────────────────────────────┘
```

**After successful login:**
```
┌──────────────────────────────────────────────────┐
│  SynthOS v0.1                                    │
│  Type 'help' for commands                        │
│                                                  │
│  / > whoami                                      │
│  alice (session 3, label 0x03)                   │
│  / > run ping.poly                               │
│  Started PID 12                                  │
│  PING 10.0.2.2 from 10.0.2.15                   │
│    reply from 10.0.2.2 seq=1                     │
│  / > _                                           │
└──────────────────────────────────────────────────┘
```

**After failed login:**
```
┌──────────────────────────────────────────────────┐
│  SynthOS v0.1                                    │
│                                                  │
│  login: alice                                    │
│  password: ******                                │
│  Authentication failed.                          │
│                                                  │
│  login: _                                        │
└──────────────────────────────────────────────────┘
```

**After logout (shell exits):**
```
┌──────────────────────────────────────────────────┐
│                                                  │
│  Session 3 ended (5 processes terminated)        │
│                                                  │
│  SynthOS v0.1                                    │
│                                                  │
│  login: _                                        │
└──────────────────────────────────────────────────┘
```

### Multi-Session Isolation

Serial console has user A, framebuffer has user B:

| Property           | Session A (serial) | Session B (framebuffer) |
|--------------------|--------------------|-------------------------|
| session_id         | 3                  | 4                       |
| console_pid        | 0 (serial)         | 7 (fb-console)          |
| security_label     | 0x01               | 0x02                    |
| Services visible   | global + session 3 | global + session 4      |
| Processes visible  | own + system       | own + system            |
| File access        | per manifest       | per manifest            |

**Invariants:**
- Session A cannot discover session B's services (lookup filtered)
- Session A's processes cannot send IPC to session B's processes
  (unless manifest + IFC labels both allow it)
- Session A's output never appears on session B's console
  (console_pid isolation — already implemented)
- Terminating session A does not affect session B or system daemons

### Session-Scoped Service Registry

The service registry gains a `session_id` field:

```
Service name    PID    session_id    Meaning
────────────────────────────────────────────────
"blk0"           3         0        Global: NVMe driver
"net0"           4         0        Global: network driver
"fs"             5         0        Global: StorageServer
"console"        7         0        Global: framebuffer console
"kbd0"           8         0        Global: keyboard driver
"clipboard"     14         3        Session 3 only
"clipboard"     18         4        Session 4 only
```

Lookup semantics:
1. Search for `(name, caller_session_id)` — session-local match
2. Fall back to `(name, 0)` — global match
3. Same name can exist in different sessions without collision

### Credential Storage

Per-user profiles stored in SynthFS:

```
/data/users/
  alice.manifest    ← serialized ProcessManifest
  alice.key         ← hashed password or public key
  guest.manifest
  guest.key
```

CredentialStore monomer reads these files. Its manifest restricts IPC to
LoginService only. Security label set to maximum so nothing can read
down to it (Bell-LaPadula).

User manifest files define the session envelope:
- IPC targets the user's processes can reach
- Capability types they can request
- Security label (clearance level)
- Resource hints (max processes, used by PolicyServer)

Design inspired by Plan 9's factotum: authentication as a service,
protocol-agnostic, never exposes crypto details to clients.

### Session Failure Recovery

**Console server crashes:**
- All processes with that `console_pid` lose output — `debug_print`
  falls back to serial (already the case, earlycon guarantee)
- LoginService detects console death via failed IPC
- Supervisor (primer/PID 1) restarts console-server + LoginService
- Serial console remains functional throughout

### Remote Sessions (Future)

A **network-console-server** monomer acts as a session endpoint:
- Authenticates via network (key exchange, not password over wire)
- Obtains session capability from PolicyServer
- Spawns shell with that capability
- Translates network packets ↔ console IPC protocol

The shell doesn't know or care whether its console is framebuffer,
serial, or network — same 14 structured commands.

## Kernel Changes

| Change                         | Location              | Impact            |
|--------------------------------|-----------------------|-------------------|
| `session_id: u64` field        | ProcessEntry          | +8 bytes/process  |
| `session_id: u64` field        | ServiceEntry          | +8 bytes/service  |
| Session-aware `lookup_service` | ipc.rs                | ~10 lines         |
| Session inheritance at spawn   | process_syscalls.rs   | ~5 lines          |
| `terminate_session()`          | scheduler.rs          | ~30 lines         |
| `TERMINATE_SESSION` subcommand | handler.rs            | ~15 lines         |

**Total: ~70 lines of kernel code. Two new 8-byte fields.**

Session ID is NOT a capability — it's a kernel-managed field like
`security_label`. Set at spawn, immutable, not transferable. Making it
a capability would let a compromised process hand its session token
to an attacker.

Bulk termination is kernel-side (not PolicyServer IPC) for atomicity —
partial session teardown is a security hole.

Resource limits (max processes, max memory per session) are enforced
by PolicyServer at spawn time (existing spawn-hold protocol), not
in the kernel. The kernel provides the session_id grouping;
PolicyServer provides the policy.

## User-Space Components

| Component       | Role                          | Status   |
|-----------------|-------------------------------|----------|
| PolicyServer    | Session manager, spawn policy | Extended |
| CredentialStore | Credential verification       | New      |
| LoginService    | Login prompt per console      | New      |
| Shell           | `whoami`, `logout`, `ps` filter| Extended |

## Formal Verification Plan

**Kani proofs:**
- Session ID inheritance at spawn
- Session-scoped service lookup: session N never finds session M service
- Bulk termination: all matching session_id processes killed
- No session_id=0 process killed by session termination

**TLA+ SessionLifecycle spec:**
- Model: login, spawn tree, service registration, logout
- Invariants:
  - SessionIsolation: no cross-session service discovery
  - CompleteTermination: logout kills all session members
  - GlobalServicesPreserved: termination never kills session_id=0
  - NoOrphanProcesses: no process outlives its session
  - ConfinementProperty (inspired by EROS): a session's processes
    cannot leak information except through explicitly authorized
    capabilities

## Design Decisions

### Sessions are not bound to the shell

The session is the unit of isolation. The shell is just a UI client
that **attaches** to a session. This separation has consequences:

- LoginService creates the session (PolicyServer allocates session_id,
  manifest, label, console_pid)
- LoginService spawns the initial shell attached to the session
- Background processes spawned by the shell belong to the session,
  not to the shell
- The shell can **detach** without killing the session — background
  processes keep running
- A new shell can **attach** to an existing session (like tmux/screen)
- **Logout** is explicit: the user requests session termination, which
  kills all session processes. Merely exiting the shell does not kill
  the session — it detaches.

This means the session lifecycle is:

```
LoginService creates session
  → shell attaches
    → user spawns background processes
  → shell detaches (exit or crash)
    → background processes still running
  → new shell attaches (reattach)
  → user types "logout"
    → LoginService requests TERMINATE_SESSION
    → all session processes killed
    → login prompt redisplayed
```

**Attach/detach mechanism:** A shell attaches to a session by receiving
the session_id from LoginService (via IPC after spawn) and calling
`set_console()`. Detaching is just exiting — the session persists.
Reattaching requires LoginService to authenticate again (or a session
token stored in the CredentialStore).

**Process tree at steady state:**
```
PID 1:  primer (session_id=0)
PID 3:  PolicyServer (session_id=0)
PID 5:  console-server (session_id=0)
PID 7:  LoginService (session_id=0, monitors sessions)
PID 9:  shell (session_id=3, attached to console 5)
PID 10: ping (session_id=3, background, running)
PID 11: editor (session_id=3, background, blocked on IPC)
```

If PID 9 (shell) exits, PIDs 10 and 11 keep running. LoginService
detects the shell exit and offers reattach or new login.

### Elevated sessions replace sudo

There is no sudo. "Elevating privileges" means creating a **new
session** with a broader manifest, attached to the same console:

```
/ > elevate
password: ******
Elevated session 5 (admin)

/# > ...             ← different prompt, different session_id
/# > exit
Returning to session 3

/ > _
```

The elevated session has its own session_id, its own manifest (more
IPC targets, higher security label), but shares the same console_pid.
When the elevated session ends, the original shell resumes — it was
blocked waiting for the elevated session to complete.

This is just two sessions attached to the same console sequentially.
No nesting, no hierarchy, no special kernel mechanism. The PolicyServer
controls which users can request elevation based on their credential
profile.

### Session migration

A session can move between consoles by updating console_pid for all
session members. This enables:

- **Detach from framebuffer, reattach on serial** (for remote debugging)
- **Move to a network console** (future SSH-like access)

Implementation: PolicyServer iterates all processes with the session_id
and calls `set_console_pid()` for each. This requires a new
`MIGRATE_SESSION` subcommand on PolicyServer's IPC interface. The
kernel provides `set_console_pid()` per-process (already exists);
PolicyServer provides the bulk operation.

### Process visibility

`ps` shows only the caller's session processes by default. System
processes (session_id=0) are visible to all but marked as `[system]`.
`ps -a` shows all processes (if manifest allows it — privileged users
only).

Implemented via kernel filtering: the ps info syscall checks
`caller.session_id` against each process's `session_id`. Returns only
matches + session_id=0 entries.

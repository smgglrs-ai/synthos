+++
title = "Session Security"
description = "Session isolation, elevation without sudo, confinement, and bulk termination."
weight = 40
+++

A SynthOS session is not a kernel object. It is an emergent property of existing mechanisms --- a capability bundle assigned at login:

```
session = manifest + security_label + console_pid + session_id
```

The kernel adds exactly one field: `session_id: u64` on `ProcessEntry`. Everything else --- authentication, policy, resource limits --- is enforced by user-space services (PolicyServer, CredentialStore, LoginService).

## Session isolation guarantees

Each session is identified by a unique, monotonically increasing `session_id`. The kernel uses this ID to enforce four isolation properties:

### Service discovery scoping

The service registry includes a `session_id` field on every registration. When a process looks up a service by name, the kernel returns:

1. A match in the caller's session (same `session_id`), or
2. A global service (`session_id=0`), as fallback.

A process in session 3 can never discover a service registered by session 4. The same service name can exist in different sessions without collision:

```
Service name    PID    session_id    Visibility
────────────────────────────────────────────────
"clipboard"     14         3        Session 3 only
"clipboard"     18         4        Session 4 only
"fs"             5         0        Global (all sessions)
```

### IPC isolation

Cross-session IPC is blocked by the combination of three checks: capability ownership (capabilities are per-process, not transferable across sessions), manifest authorization (session-scoped processes declare their IPC targets), and IFC labels (different sessions receive different labels from the PolicyServer).

Session A's processes cannot send IPC to session B's processes unless the manifest, capabilities, and IFC labels all explicitly allow it.

### Console isolation

Each session is bound to a console via `console_pid`. Output from session A never appears on session B's console. This is enforced by the kernel's console routing: `debug_print` delivers output to the process's `console_pid`, which is inherited at spawn and scoped to the session.

### Process visibility

The `ps` info syscall filters by `session_id`. A process sees only its own session's processes plus system daemons (`session_id=0`, marked as `[system]`). Privileged users with the appropriate manifest can use `ps -a` to see all processes.

## Elevation model: new session, not sudo

There is no sudo in SynthOS. Privilege elevation means creating a **new session** with a broader manifest, attached to the same console:

```
/ > elevate
password: ******
Elevated session 5 (admin)

/# > ...             (different prompt, different session_id)
/# > exit
Returning to session 3

/ > _
```

The elevated session has its own `session_id`, its own manifest (more IPC targets, higher security label), but shares the same `console_pid`. When the elevated session ends, the original shell resumes.

This design avoids the security problems of sudo:

- No process ever changes its privilege level. The original session's processes keep their original capabilities.
- The elevated session is fully isolated --- it has its own process tree, its own service registrations, its own IFC label.
- PolicyServer controls which credential profiles can request elevation, based on the user's CredentialStore entry.

## Confinement (EROS-inspired)

The session model draws from EROS/KeyKOS constructor semantics. A "login" is invoking a constructor that yields a confined process tree. The constructor (LoginService + PolicyServer) creates a subtree of processes with a controlled set of capabilities.

**Confinement guarantee**: a session's processes cannot leak information except through explicitly authorized capabilities. This follows from three properties:

1. Processes start with zero capabilities (zero-ambient-authority).
2. The creator (PolicyServer) provides exactly the capabilities declared in the manifest.
3. IFC labels prevent data flow to less-privileged processes.

The SessionLifecycle TLA+ specification includes a `ConfinementProperty` inspired by EROS: it verifies that session processes cannot communicate outside their authorized scope.

## Bulk termination atomicity

Session termination (logout) kills all processes with a matching `session_id` atomically. This is a kernel-side operation, not a PolicyServer IPC loop, because partial session teardown is a security hole --- a half-terminated session could leave processes running with capabilities that should have been revoked.

The kernel's `terminate_session` function:

```
TerminateSession(sid):
  for each process p:
    if alive[p] and sessionId[p] == sid:
      kill p
      clear services[p]
      reset sessionId[p] to 0
```

System daemons (`session_id=0`) are never affected by session termination. This is verified by the TLA+ `GlobalServicesPreserved` invariant: process 1 (primer) remains alive with `session_id=0` across all reachable states.

After termination, LoginService detects the session end and redisplays the login prompt on the freed console.

## Session lifecycle

Sessions are not bound to the shell. The shell is a UI client that attaches to a session. This separation enables:

- **Detach without kill**: The shell can exit without terminating the session. Background processes keep running.
- **Reattach**: A new shell can attach to an existing session (similar to tmux/screen), after re-authentication.
- **Explicit logout**: The user requests session termination, which triggers bulk process kill.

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

## Formal verification (TLA+ SessionLifecycle spec)

The SessionLifecycle TLA+ specification models login, spawn trees, service registration, and session termination. It verifies four invariants:

**SessionIsolation**: No cross-session service discovery. A process in session A cannot see services registered by session B (where both A and B are non-zero).

**CompleteTermination**: After `TerminateSession(sid)`, no alive process has that `session_id`. The termination is atomic --- there is no intermediate state where some session processes are alive and others are dead.

**GlobalServicesPreserved**: System daemons (`session_id=0`) survive session termination. The primer (PID 1) is always alive with `session_id=0`.

**SerialAlwaysWorks**: Every `debug_print` call reaches serial output, regardless of console state. If a console server crashes, serial remains functional.

These properties are checked by TLC model checking across all reachable states of the system, providing assurance that the session model maintains isolation and safe termination under all possible interleavings.

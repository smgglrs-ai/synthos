# ADR-003: Axiom OS Divergence

**Status:** Accepted
**Date:** 2026-06-10
**Items:** Constitution, Phase 18–26

---

## Context

SynthOS descends from the Axiom OS specification (ratified 2025-09-03).
As SynthOS evolved through implementation, several Axiom OS design
decisions proved to be architectural mismatches rather than gaps to fill.
This ADR documents what was adopted, deferred, and superseded, so that
future work does not treat the Axiom OS spec as a gap list.

---

## Decisions

### D1: Adopt intent enforcement (Axiom 4)

**Decision:** Implement manifest-based mandatory access control. Each
process declares its intended IPC targets, capability types, and
services in a Polymer manifest section. The kernel enforces these
declarations inline at syscall time.

**Rationale:** Capabilities alone (Axiom 3) don't constrain processes
to their declared behavior. A process with a capability token can use
it freely. Manifests close the gap between what a process *can* do and
what it *should* do.

**Implementation:** Kernel-cached manifests (see ADR-004) rather than
the spec's PolicyServer IPC round-trip approach.

### D2: Adopt universal trace channel

**Decision:** Implement structured IPC tracing with three compile-time
modes: off (zero overhead), metadata (timestamp, PID, syscall#, args,
result, duration), and full (all 6 register arguments + metadata).

**Rationale:** The Axiom OS trace spec provides observability without
the overhead of traditional logging. Structured traces are machine-
parseable and can feed into formal verification tools.

### D3: Adopt synchronous IPC TLA+ verification

**Decision:** Write TLA+ specs for the SYS_CALL/SYS_REPLY path and
verify against the Axiom OS IPC invariants.

**Rationale:** The synchronous IPC path is the most critical code in
the kernel. TLA+ verification caught the SelectEvent bug (reading
stored waitSources instead of the parameter).

### D4: Defer entanglement networking and IDL contracts

**Decision:** Do not implement entanglement networking or IDL-based
interface contracts at this time.

**Rationale:** Entanglement networking requires a functional network
stack, which is still maturing (igb driver, basic IP/ICMP). IDL
contracts add complexity that Rust's type system already handles for
same-crate interfaces. Both can be layered on later without
architectural changes.

### D5: Supersede thread-level IPC

**Decision:** SynthOS uses process-level IPC exclusively. There are
no threads, only processes with shared-nothing address spaces.

**Rationale:** The Axiom OS TLA+ spec models thread-level IPC with
per-thread message queues. SynthOS's process model makes this
architecturally impossible — each process has exactly one message
queue. Thread-level IPC would require adding threads, which
contradicts the microkernel's shared-nothing design.

### D6: Supersede pure rendezvous IPC

**Decision:** SynthOS uses hybrid IPC: queued send/receive for async
messages, call/reply for synchronous request-response.

**Rationale:** Pure rendezvous (both parties must be ready
simultaneously) creates ordering constraints that make parallel
service startup difficult. The hybrid model allows services to
process messages at their own pace while still supporting
synchronous RPC via SYS_CALL.

### D7: Supersede Axiom of No Legacy

**Decision:** The Axiom of No Legacy is subsumed by SynthOS's
Minimalism and Structured Communication principles.

**Rationale:** "No Legacy" is too broad — it says what to avoid but
not what to build toward. Minimalism (16 syscalls, no unnecessary
abstractions) and Structured Communication (typed IPC, no VT100)
are more actionable and produce the same outcome.

---

## Consequences

### Positive

- SynthOS has a clear architectural identity separate from Axiom OS.
  Future design decisions reference SynthOS principles, not Axiom
  axioms.
- Superseded features (threads, rendezvous) are documented as
  deliberate architectural choices, not omissions.
- Deferred features have clear prerequisites (network stack for
  entanglement, cross-crate interfaces for IDL).

### Negative

- Axiom OS verification artifacts (TLA+ specs for thread-level IPC)
  cannot be directly reused. SynthOS must maintain its own specs.

### References

- Axiom OS SPEC.md (2025-09-03)
- SynthOS Constitution: docs/CONSTITUTION.md
- Intent enforcement: ADR-004

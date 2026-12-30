# ADR-004: Intent Enforcement via Kernel-Cached Manifests

**Status:** Accepted
**Date:** 2026-06-11
**Items:** SYNTHOS-026 (Phase 26)

---

## Context

Axiom 4 (Intent) requires that processes declare their intended
behavior and that the system enforces those declarations. The original
design (PLANNED_INTENT_ENFORCEMENT.md) proposed a PolicyServer IPC
round-trip on every capability operation: the kernel would call the
PolicyServer before granting or using a capability, and the
PolicyServer would check the process's manifest.

This design has two problems:

1. **Bootstrapping:** The PolicyServer itself needs capabilities to
   run. If the kernel checks with PolicyServer before granting
   PolicyServer its own capabilities, the system deadlocks.

2. **Performance:** An IPC round-trip on every send, call, cap_derive,
   and cap_grant adds measurable latency to the hot path. Every syscall
   that touches capabilities would require two context switches.

---

## Decisions

### D1: Cache manifests in the kernel

**Decision:** The kernel extracts the manifest from the Polymer binary
at load_binary() time and stores it in ProcessEntry. Enforcement checks
run inline in the syscall handler — no IPC required.

**Rationale:** Manifests are static (embedded in the signed Polymer
binary). There is no need to query an external service for immutable
data. Caching avoids both the bootstrapping and performance problems.

### D2: Enforcement hooks in four syscalls

**Decision:** Manifest checks run in sys_send, sys_call, sys_cap_derive,
and sys_cap_grant. sys_reply has no manifest check — replies are always
allowed.

**Rationale:** These four syscalls are the only points where a process
can initiate an action toward another process or create new capabilities.
Replies are constrained by the call/reply protocol itself (you can only
reply to a pending caller), so manifest enforcement is redundant.

### D3: No manifest = unrestricted

**Decision:** If a process has no manifest (legacy binary, or the
manifest section is absent), all operations are permitted.

**Rationale:** This solves bootstrapping and backward compatibility.
Primer (PID 1) loads before any manifests exist. Existing test programs
work without modification. Security-critical processes get manifests;
everything else runs unrestricted until the ecosystem matures.

### D4: MANIFEST_FLAG_PRIVILEGED bypasses all checks

**Decision:** A dedicated flag in the manifest skips enforcement
entirely. Used only by Primer (PID 1).

**Rationale:** Primer must spawn all services, register all initial
capabilities, and orchestrate the boot sequence. Its manifest would
need to list every service and capability type in the system, which
defeats the purpose. A privileged flag is honest — it says "this
process is trusted" rather than listing a manifest that permits
everything.

### D5: Manifest is a Polymer section (type 0x21), signed

**Decision:** The manifest is embedded as section type 0x21 in the
Polymer binary, covered by the binary's ML-DSA-44 signature.

**Rationale:** The manifest must be tamper-proof. Embedding it in the
signed binary means any modification invalidates the signature. No
separate manifest file to manage, no TOCTOU between reading the
manifest and loading the binary.

---

## Consequences

### Positive

- **Zero-overhead enforcement.** Manifest checks are branch predictions
  in the syscall handler, not IPC round-trips. Unmeasurable overhead.
- **No bootstrapping problem.** Primer runs privileged, PolicyServer
  gets a manifest, everything else chains from there.
- **Tamper-proof.** Manifests are signed with the binary. An attacker
  cannot modify a manifest without re-signing the entire binary.

### Negative

- **Static policy.** Manifests cannot be updated at runtime without
  replacing the binary. Dynamic policy (e.g., "grant network access
  to this process for the next 5 minutes") requires the PolicyServer
  layer, which is not yet implemented.
- **Kernel complexity.** The kernel now parses manifest data and makes
  policy decisions. This blurs the microkernel's "mechanism not policy"
  principle. Mitigated by keeping the checks simple (array membership
  tests) and deferring complex policy to PolicyServer.

### Verification

- `catalyst/src/manifest.rs` — 10 Kani proofs
- `formal/tla/ManifestEnforcement.tla` — 4 invariants
- ERR_MANIFEST_DENIED = 0xFFFF_FFFF_FFFF_FFFA

### References

- Axiom OS Axiom 4 (Intent)
- ADR-003 D1: Axiom OS adoption of intent enforcement
- Polymer format: polymer-format/src/types.rs (SectionType::Manifest)

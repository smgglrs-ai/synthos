# Intent Enforcement (Planned)

**Axiom:** 4 (Intent)
**Status:** Not started
**Origin:** Axiom OS §1.4 (Axiom of Intent), §4.4 (PolicyServer)

## Problem

SynthOS has capabilities (Axiom 3) but no intent enforcement (Axiom 4). A process
that holds a capability can use it for any purpose. There is no mechanism to
constrain a process to its *declared* behavior — only to its *authorized* resources.

Example: a serial driver holds an I/O capability for COM1. Nothing prevents it from
also using IPC capabilities to exfiltrate data to another process, as long as it
holds the right tokens. Intent enforcement would declare "this process only talks
to COM1 and the service registry" and reject any other IPC attempt.

## Design

### Manifest

Each `.poly` binary includes (or is accompanied by) a manifest declaring:

- **IPC targets:** which services it may contact by name
- **Capabilities:** which capability types it may hold (memory, I/O, IRQ)
- **Resource limits:** maximum memory, file descriptors, child processes

The manifest format is TBD. Axiom OS called it `Axiom.toml`; SynthOS's SPEC.md
calls it `Synth.toml`. The Polymer format already has a header that could carry
this metadata, or it could be a separate section in the `.poly` file.

### PolicyServer Monomer

A user-space service (not a kernel component) that:

1. Reads manifests at process spawn time
2. Answers capability-gating queries from the kernel or other monomers:
   "Can process P derive a capability of type T targeting resource R?"
3. Enforces the manifest as mandatory access control — the process cannot
   override it even if it holds the raw capability

### Kernel Integration

The kernel's capability derive/grant syscalls (`SYS_CAP_DERIVE`, `SYS_CAP_GRANT`)
already exist. Intent enforcement adds a policy check before these syscalls
succeed:

1. Process calls `SYS_CAP_DERIVE`
2. Kernel sends a synchronous IPC query to the PolicyServer:
   "Process P wants to derive capability type T for resource R"
3. PolicyServer checks the manifest and replies allow/deny
4. Kernel completes or rejects the syscall

This keeps policy logic out of the kernel (Axiom 2: Minimalism) while making
enforcement mandatory.

### Verification Targets

- **TLA+ spec:** Model the policy check as a guard on capability operations.
  Prove that no process can acquire a capability outside its manifest.
- **Kani harnesses:** Verify that the manifest parser rejects malformed input
  and that policy decisions are deterministic.

## Axiom-OS Divergence

Axiom OS assumed all IPC would go through formal IDL contracts, making intent
enforcement a natural fit — the contract *is* the intent declaration. SynthOS
uses raw typed IPC messages without IDL, so the manifest must explicitly list
allowed IPC targets rather than deriving them from contract bindings.

## Dependencies

- Polymer format changes (manifest section) or separate manifest file format
- PolicyServer implementation as a user-space monomer
- Kernel capability syscall modification to add policy check hook

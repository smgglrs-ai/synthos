# Universal Trace Channel

**Axiom:** 1 (Provability), 5 (Structured Communication)
**Status:** Phase 25 complete (Mode 0/1 implemented; Mode 2 deferred)
**Origin:** Axiom OS §6.2 (Universal Trace Channel)

## Problem

SynthOS has compile-time log levels (`debug-log`, `trace-log`) that produce
unstructured serial output via `serial_println!`. This is useful for debugging
but inadequate for two purposes:

1. **Performance analysis.** There is no way to measure IPC latency, syscall
   frequency, or scheduling decisions without adding ad-hoc timing code.
2. **Security auditing.** There is no way to observe what messages a process
   sends/receives without modifying the kernel, and no structured record for
   post-hoc analysis.

## Design

### Three Modes

The trace channel operates in one of three modes, selectable at boot or runtime:

| Mode | What is logged | Overhead | Use case |
|------|---------------|----------|----------|
| 0 (Off) | Nothing | Zero | Production |
| 1 (Performance) | IPC metadata: sender PID, receiver PID, syscall number, timestamp, latency | Minimal (one cache line write per syscall) | Performance profiling |
| 2 (Security) | Full IPC content: metadata + message payload | Proportional to message size | Security audit, debugging |

### Integration Point

The trace tap goes in the syscall dispatcher (`catalyst/src/syscall/handler.rs`),
which already touches every syscall. The implementation is a conditional write
to a per-CPU ring buffer:

```
// Pseudocode in syscall_dispatcher
if trace_mode > 0 {
    let entry = TraceEntry {
        timestamp: read_tsc(),
        cpu: current_cpu(),
        pid: current_pid(),
        syscall: syscall_number,
        // Mode 2 only:
        payload: if trace_mode == 2 { Some(message_bytes) } else { None },
    };
    per_cpu_trace_buffer.push(entry);
}
```

### Structured Output

Trace entries are structured records (Axiom 5), not text lines. A user-space
trace consumer monomer reads the ring buffer and can:

- Write to serial for live observation
- Aggregate for latency histograms
- Filter by PID or syscall type
- Export for off-system analysis

### Zero-Overhead When Off

Mode 0 must have zero runtime cost. Two approaches:

1. **Compile-time:** Feature flag like existing `trace-log`. Zero overhead but
   requires rebuild to enable.
2. **Runtime:** Branch on a static atomic. One branch prediction per syscall
   (~0 overhead when correctly predicted). Allows enabling without reboot.

The runtime approach is preferred since it enables tracing on a running system,
which is essential for diagnosing issues that disappear on rebuild.

### Verification Targets

- **Kani harnesses:** Verify that Mode 0 produces no trace entries. Verify that
  ring buffer push/pop preserves entry ordering and never drops silently.
- **TLA+ spec:** Model the trace channel as an observer that does not affect
  system behavior — prove that enabling tracing does not change scheduling
  decisions, IPC delivery, or capability checks (non-interference).

## Axiom-OS Divergence

Axiom OS specified this as a kernel-level mechanism with three modes, which is
what SynthOS should implement. No significant divergence — this is a clean
adoption. The only adaptation is using per-CPU ring buffers (SynthOS has SMP)
rather than a single system-wide buffer.

## Dependencies

- Per-CPU ring buffer allocation (contiguous frame allocator from Phase 19)
- Trace consumer monomer (user-space, reads ring buffer via mapped memory)
- Boot parameter or runtime syscall to set trace mode

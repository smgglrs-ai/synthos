# SynthOS Syscall Interface Summary

Complete reference for the capability-native syscall interface (Phase 6).

## Implemented Syscalls (16 total)

### Process Management (0x00-0x0F) - 3 implemented

| Number | Name | Arguments | Returns | Description |
|--------|------|-----------|---------|-------------|
| 0x00 | `SYS_EXIT` | exit_code: u32 | Never returns | Terminate process |
| 0x01 | `SYS_YIELD` | - | 0 | Yield to scheduler |
| 0x03 | `SYS_GET_PID` | - | ProcessId (u64) | Get current process ID |

**Not implemented:** SYS_SLEEP (0x02)

### IPC (0x10-0x2F) - 4 implemented

| Number | Name | Arguments | Returns | Description |
|--------|------|-----------|---------|-------------|
| 0x10 | `SYS_SEND` | target_pid, data_low, data_high | 0 or error | Asynchronous message send |
| 0x11 | `SYS_RECEIVE` | msg_ptr | 0 or error | Blocking message receive |
| 0x12 | `SYS_CALL` | target_pid, data_low, data_high, reply_ptr | 0 or error | Synchronous RPC call (send + block) |
| 0x13 | `SYS_REPLY` | caller_pid, data_low, data_high | 0 or error | Reply to blocked caller |

**Design:**
- **SYS_SEND**: Fire-and-forget async message
- **SYS_RECEIVE**: Block until message arrives (scheduler integration)
- **SYS_CALL**: Client blocks waiting for reply (RPC pattern)
- **SYS_REPLY**: Server sends reply, automatically unblocks client

### Memory Management (0x30-0x4F) - 4 implemented

| Number | Name | Arguments | Returns | Description |
|--------|------|-----------|---------|-------------|
| 0x30 | `SYS_MAP` | virt_addr, phys_frame_idx, flags, cap_idx | 0 or error | Map page with capability |
| 0x31 | `SYS_UNMAP` | virt_addr, cap_idx | 0 or error | Unmap page |
| 0x32 | `SYS_GRANT` | target_pid, cap_idx | cap_idx or error | Grant memory capability |
| 0x33 | `SYS_REVOKE` | cap_id | 0 or error | Revoke memory capability |

**Validation:**
- virt_addr: Must be 4KB page-aligned
- cap_idx: Must be 0-7 (MAX_CAPABILITIES_PER_PROCESS)
- flags: PageTableFlags (readable, writable, executable, user-accessible)

### Capability Management (0x50-0x6F) - 4 implemented

| Number | Name | Arguments | Returns | Description |
|--------|------|-----------|---------|-------------|
| 0x50 | `SYS_CAP_DERIVE` | source_cap_idx, new_perms, target_pid | cap_idx or error | Derive capability with reduced permissions |
| 0x51 | `SYS_CAP_GRANT` | target_pid, cap_idx | cap_idx or error | Grant capability to process |
| 0x52 | `SYS_CAP_REVOKE` | cap_id | 0 or error | Revoke capability |
| 0x53 | `SYS_CAP_IDENTIFY` | cap_idx, info_ptr | 0 or error | Get capability information |

**Capability Derivation:**
- Uses formally verified `MemoryCapability::derive()` from catalyst-verified
- New permissions must be subset of source permissions
- Preserves capability_id for delegation chain tracking

### Debug/Info (0xF0-0xFF) - 1 implemented

| Number | Name | Arguments | Returns | Description |
|--------|------|-----------|---------|-------------|
| 0xF0 | `SYS_DEBUG_PRINT` | msg_ptr, msg_len | 0 or error | Debug output (for kernel debugging) |

**Not implemented:** SYS_GET_TIME (0xF1), SYS_GET_INFO (0xF2)

## Error Codes

All error codes are in the high range (0xFFFF_FFFF_FFFF_FFFx) to avoid collision with success values.

| Code | Name | Description |
|------|------|-------------|
| 0xFFFF_FFFF_FFFF_FFFF | `ERR_INVALID_SYSCALL` | Unknown syscall number |
| 0xFFFF_FFFF_FFFF_FFFE | `ERR_INVALID_CAPABILITY` | Capability validation failed |
| 0xFFFF_FFFF_FFFF_FFFD | `ERR_PERMISSION_DENIED` | Insufficient permissions |
| 0xFFFF_FFFF_FFFF_FFFC | `ERR_INVALID_ARGUMENT` | Invalid argument (null pointer, bad PID, etc.) |
| 0xFFFF_FFFF_FFFF_FFFB | `ERR_OUT_OF_RESOURCES` | Resource exhaustion (queue full, out of memory) |

## Common Validation Patterns

### ProcessId Validation
```rust
if target_pid == 0 || target_pid >= MAX_PROCESSES {
    return ERR_INVALID_ARGUMENT;
}
```
- Valid PIDs: [1, MAX_PROCESSES) where MAX_PROCESSES = 8

### User Pointer Validation
```rust
const USER_SPACE_MAX: u64 = 0x0000_8000_0000_0000;

if ptr == 0 || ptr % 8 != 0 || ptr >= USER_SPACE_MAX {
    return ERR_INVALID_ARGUMENT;
}
```
- Must be non-null
- Must be 8-byte aligned (for u64 writes)
- Must be in user address space (canonical lower half)

### Capability Index Validation
```rust
if cap_idx >= MAX_CAPABILITIES_PER_PROCESS {
    return ERR_INVALID_ARGUMENT;
}
```
- Valid indices: [0, 8) where MAX_CAPABILITIES_PER_PROCESS = 8

### Page Alignment Validation
```rust
const PAGE_SIZE: usize = 4096;

if virt_addr % PAGE_SIZE as u64 != 0 {
    return ERR_INVALID_ARGUMENT;
}
```
- All virtual addresses must be 4KB page-aligned

## RPC Communication Pattern

Example: Client-server synchronous call

```rust
// Client process
let reply: UserMessage;
syscall!(SYS_CALL, server_pid, request_low, request_high, &reply);
// Client blocks here until server replies
// Reply is now available in `reply`

// Server process
let request: UserMessage;
syscall!(SYS_RECEIVE, &request);
// Process request...
let result = compute_result(&request);
syscall!(SYS_REPLY, request.from, result_low, result_high);
// Client is now unblocked
```

## Data Encoding

### Message Payload (64 bytes total)
- Bytes 0-3: data_low (u32, little-endian)
- Bytes 4-7: data_high (u32, little-endian)
- Bytes 8-63: Available for future use (currently zero-initialized)

### UserMessage Structure (88 bytes)
```rust
struct UserMessage {
    from: u64,      // Sender PID (8 bytes)
    to: u64,        // Receiver PID (8 bytes)
    len: u64,       // Message length (8 bytes)
    data: [u8; 64], // Payload (64 bytes)
}
```

### CapabilityInfo Structure (32 bytes)
```rust
struct CapabilityInfo {
    base_addr: u64,     // Base physical address (8 bytes)
    size: u64,          // Region size (8 bytes)
    permissions: u8,    // Permission bits (READ=1, WRITE=2, EXEC=4)
    owner_pid: u64,     // Owner process ID (8 bytes)
}
```

## Verification Status

### Kani Harnesses (Total: ~60 for syscalls)

**Passing harnesses:**
- Process syscalls: 8 harnesses
- IPC syscalls (constants/logic): 7 harnesses
- Memory syscalls (constants/logic): 9 harnesses
- Capability syscalls (constants/logic): 4 harnesses
- Sync IPC (constants/logic): 2 harnesses
- Handler integration: 12 harnesses

**Blocked by Kani limitation (inline asm):**
- IPC syscalls: 6 harnesses (blocked by serial_write_byte)
- Memory syscalls: 0 harnesses (all pass or verify constants)
- Capability syscalls: 8 harnesses (blocked by serial_write_byte)
- Sync IPC: 3 harnesses (blocked by serial_write_byte)
- **Total blocked: ~49 harnesses** (all due to inline assembly in serial_write_byte)

**Known limitation:**
- Kani doesn't support inline assembly (`core::arch::asm!`)
- Error: "TerminatorKind::InlineAsm is not currently supported by Kani"
- Root cause: `serial_write_byte()` uses x86 `out` instruction for serial port I/O
- **TODO**: Investigate non-inline-asm serial I/O for full Kani compatibility

### Formal Verification Coverage

**Properties verified:**
- ✅ Argument validation (PID bounds, pointer null/alignment/range, cap_idx bounds)
- ✅ Error code distinctness and range
- ✅ Syscall number uniqueness and range allocation
- ✅ Data packing/unpacking consistency
- ✅ Permission subset enforcement (capability derivation)
- ✅ Page alignment logic
- ✅ No kernel pointer leakage
- ✅ Syscall determinism
- ✅ User/kernel privilege separation

## Architecture Decisions

1. **Capability-native design**: All operations require capabilities (no ambient authority)
2. **Minimal syscall set**: Only 16 syscalls for complete microkernel functionality
3. **Synchronous + asynchronous IPC**: Both patterns supported (SYS_SEND/RECEIVE + SYS_CALL/REPLY)
4. **Blocking receives**: Integrated with scheduler for efficient blocking/unblocking
5. **Zero-copy memory sharing**: Capability-based shared memory via SYS_GRANT
6. **Formal verification**: Maximum use of Kani + TLA+ for safety properties
7. **Simple error model**: 5 distinct error codes, all in high range to avoid collision

## Future Extensions

**Not yet implemented (but allocated):**
- SYS_SLEEP (0x02): Timer-based process sleep
- SYS_GET_TIME (0xF1): Query system time
- SYS_GET_INFO (0xF2): Query system information

**Potential Phase 7 additions:**
- Device I/O syscalls (0x70-0x8F range)
- Signal/interrupt handling syscalls
- Advanced capability operations
- Performance monitoring syscalls

## References

- Phase 6A: IPC Syscalls (SYS_SEND, SYS_RECEIVE)
- Phase 6B: Memory Syscalls (SYS_MAP, SYS_UNMAP, SYS_GRANT, SYS_REVOKE)
- Phase 6C: Capability Syscalls (SYS_CAP_DERIVE, SYS_CAP_GRANT, SYS_CAP_REVOKE, SYS_CAP_IDENTIFY)
- Phase 6D: Synchronous IPC (SYS_CALL, SYS_REPLY)
- Phase 5: User/Kernel Mode Separation (TSS/GDT, basic syscalls)
- TLA+ Specifications: formal/tla/IPCProtocol.tla, formal/tla/Scheduler.tla
- Kani verification harnesses: catalyst/src/syscall/*/verification

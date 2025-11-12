# SynthOS Syscall Interface Design

## Overview

SynthOS uses a capability-based syscall interface built on x86-64 SYSCALL/SYSRET instructions. All syscalls require appropriate capabilities and are subject to formal verification.

## Design Goals

1. **Capability-native**: Every syscall validates capabilities before execution
2. **Verifiable**: All syscall handlers must be Kani-verified
3. **Efficient**: Minimize syscall overhead using SYSCALL/SYSRET
4. **Type-safe**: Strongly-typed syscall arguments via verified types
5. **Deterministic**: Resource bounds enforced at syscall boundary

## x86-64 Syscall Mechanism

### Registers

Following System V AMD64 ABI convention with SynthOS extensions:

**Arguments** (user → kernel):
- `rax`: Syscall number
- `rdi`: Argument 1 (often capability handle)
- `rsi`: Argument 2
- `rdx`: Argument 3
- `r10`: Argument 4 (not rcx, as rcx is used by SYSCALL)
- `r8`: Argument 5
- `r9`: Argument 6

**Return** (kernel → user):
- `rax`: Return value or error code
- `rdx`: Secondary return value (for syscalls that return two values)

**Preserved by SYSCALL instruction**:
- `rcx`: User RIP (return address)
- `r11`: User RFLAGS

### MSR Configuration

```rust
// IA32_STAR (0xC0000081)
// [63:48] Kernel CS (+8 for SS)
// [47:32] User CS (+8 for SS, +16 for CS) when SYSRET

// IA32_LSTAR (0xC0000082)
// 64-bit kernel entry point address

// IA32_FMASK (0xC0000084)
// RFLAGS bits to clear on SYSCALL
// Clear: IF (interrupts), DF (direction), TF (trap)

// IA32_EFER (0xC0000080)
// Bit 0 (SCE): Enable SYSCALL/SYSRET
```

## Syscall Numbers

Organized by functionality:

### Process Management (0x00-0x0F)
```rust
pub const SYS_EXIT: u64 = 0x00;           // Terminate process
pub const SYS_YIELD: u64 = 0x01;          // Yield to scheduler
pub const SYS_SLEEP: u64 = 0x02;          // Sleep for duration
pub const SYS_GET_PID: u64 = 0x03;        // Get process ID
```

### IPC (0x10-0x2F)
```rust
pub const SYS_SEND: u64 = 0x10;           // Send message (requires Send capability)
pub const SYS_RECEIVE: u64 = 0x11;        // Receive message (requires Receive capability)
pub const SYS_CALL: u64 = 0x12;           // Synchronous call (Send + Receive)
pub const SYS_REPLY: u64 = 0x13;          // Reply to caller
```

### Memory Management (0x30-0x4F)
```rust
pub const SYS_MAP: u64 = 0x30;            // Map memory (requires Memory capability)
pub const SYS_UNMAP: u64 = 0x31;          // Unmap memory
pub const SYS_GRANT: u64 = 0x32;          // Grant memory capability
pub const SYS_REVOKE: u64 = 0x33;         // Revoke memory capability
```

### Capability Management (0x50-0x6F)
```rust
pub const SYS_CAP_DERIVE: u64 = 0x50;     // Derive new capability
pub const SYS_CAP_GRANT: u64 = 0x51;      // Grant capability to process
pub const SYS_CAP_REVOKE: u64 = 0x52;     // Revoke capability
pub const SYS_CAP_IDENTIFY: u64 = 0x53;   // Get capability info
```

### Debug/Info (0xF0-0xFF)
```rust
pub const SYS_DEBUG_PRINT: u64 = 0xF0;    // Debug output (removed in release)
pub const SYS_GET_TIME: u64 = 0xF1;       // Get system time
pub const SYS_GET_INFO: u64 = 0xF2;       // Get system info
```

## Syscall Flow

### User Space
```rust
// Example: sys_exit(exit_code)
unsafe fn syscall_exit(code: u32) -> ! {
    asm!(
        "syscall",
        in("rax") SYS_EXIT,
        in("rdi") code,
        options(noreturn)
    )
}
```

### Kernel Entry
```rust
#[naked]
unsafe extern "C" fn syscall_handler() {
    asm!(
        // Save user stack pointer
        "swapgs",                    // Swap GS to kernel GS base
        "mov gs:[0], rsp",          // Save user RSP
        "mov rsp, gs:[8]",          // Load kernel RSP

        // Save user context
        "push rcx",                  // User RIP
        "push r11",                  // User RFLAGS
        "push rdi",                  // Args
        "push rsi",
        "push rdx",
        "push r10",
        "push r8",
        "push r9",

        // Call high-level handler
        "call handle_syscall",

        // Restore and return
        "pop r9",
        "pop r8",
        "pop r10",
        "pop rdx",
        "pop rsi",
        "pop rdi",
        "pop r11",
        "pop rcx",
        "mov rsp, gs:[0]",          // Restore user RSP
        "swapgs",
        "sysretq",
        options(noreturn)
    )
}
```

### High-Level Handler
```rust
extern "C" fn handle_syscall(
    syscall_num: u64,
    arg1: u64,
    arg2: u64,
    arg3: u64,
    arg4: u64,
    arg5: u64,
    arg6: u64,
) -> u64 {
    match syscall_num {
        SYS_EXIT => sys_exit(arg1 as u32),
        SYS_SEND => sys_send(arg1, arg2, arg3),
        SYS_RECEIVE => sys_receive(arg1, arg2),
        // ...
        _ => ERR_INVALID_SYSCALL,
    }
}
```

## Error Codes

```rust
pub const ERR_INVALID_SYSCALL: u64 = 0xFFFF_FFFF_FFFF_FFFF;
pub const ERR_INVALID_CAPABILITY: u64 = 0xFFFF_FFFF_FFFF_FFFE;
pub const ERR_PERMISSION_DENIED: u64 = 0xFFFF_FFFF_FFFF_FFFD;
pub const ERR_INVALID_ARGUMENT: u64 = 0xFFFF_FFFF_FFFF_FFFC;
pub const ERR_OUT_OF_RESOURCES: u64 = 0xFFFF_FFFF_FFFF_FFFB;
```

## TSS (Task State Segment)

Required for privilege level transitions:

```rust
#[repr(C, packed)]
struct TaskStateSegment {
    reserved1: u32,
    rsp0: u64,      // Kernel stack pointer for Ring 0
    rsp1: u64,      // Stack pointer for Ring 1 (unused)
    rsp2: u64,      // Stack pointer for Ring 2 (unused)
    reserved2: u64,
    ist1: u64,      // Interrupt Stack Table entry 1
    ist2: u64,      // ...
    ist3: u64,
    ist4: u64,
    ist5: u64,
    ist6: u64,
    ist7: u64,
    reserved3: u64,
    reserved4: u16,
    iomap_base: u16,
}
```

## Capability Validation

Every syscall validates capabilities:

```rust
fn sys_send(cap_handle: u64, msg_ptr: u64, msg_len: u64) -> u64 {
    // 1. Validate capability handle
    let cap = match get_capability(cap_handle) {
        Some(c) => c,
        None => return ERR_INVALID_CAPABILITY,
    };

    // 2. Check capability type
    if !cap.can_send() {
        return ERR_PERMISSION_DENIED;
    }

    // 3. Validate memory access
    if !validate_user_buffer(msg_ptr, msg_len) {
        return ERR_INVALID_ARGUMENT;
    }

    // 4. Perform operation
    ipc::send(cap, msg_ptr, msg_len)
}
```

## Verification Strategy

### Kani Harnesses

```rust
#[kani::proof]
fn verify_syscall_arg_bounds() {
    let syscall_num: u64 = kani::any();
    let args: [u64; 6] = kani::any();

    // Syscall handler must not panic
    let result = handle_syscall(
        syscall_num, args[0], args[1],
        args[2], args[3], args[4], args[5]
    );

    // Result is either success or valid error code
    assert!(result == 0 || result >= ERR_OUT_OF_RESOURCES);
}
```

### TLA+ Specification

Model syscall state transitions and invariants:
- User cannot access kernel memory
- Capabilities validated before use
- Stack switching is atomic
- No privilege escalation

## User Mode Transition

To run user code:

```rust
unsafe fn jump_to_usermode(entry: u64, user_stack: u64) -> ! {
    asm!(
        "mov rcx, {entry}",         // User RIP
        "mov r11, 0x202",           // User RFLAGS (IF=1)
        "mov rsp, {stack}",         // User RSP
        "sysretq",                   // Return to user mode
        entry = in(reg) entry,
        stack = in(reg) user_stack,
        options(noreturn)
    )
}
```

## Security Considerations

1. **Stack Switching**: Kernel stack separate from user stack
2. **SWAPGS Protection**: Always paired correctly
3. **RFLAGS Masking**: Prevent user from enabling interrupts during syscall
4. **Capability Checks**: All syscalls validate capabilities first
5. **Memory Validation**: User pointers bounds-checked before dereference

## Performance

- SYSCALL/SYSRET: ~60-100 cycles (much faster than INT 0x80)
- Capability lookup: O(1) with handle table
- No TLB flush required (PCID support)
- Minimal register spilling

## References

- Intel SDM Vol 3, Chapter 5: Privilege Levels
- AMD64 Programmer's Manual Vol 2: System Programming
- System V AMD64 ABI
- seL4 syscall interface design

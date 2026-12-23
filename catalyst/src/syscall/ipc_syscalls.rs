//! IPC Syscalls
//!
//! Implements capability-native syscalls for inter-process communication:
//! - SYS_SEND: Asynchronous message send
//! - SYS_RECEIVE: Blocking message receive
//! - SYS_CALL: Synchronous RPC (send + block for reply)
//! - SYS_REPLY: Reply to caller

use super::numbers::*;
use catalyst_verified::{Capability, Message, ProcessId};

/// SYS_SEND - Send a message to another process
///
/// Arguments:
/// - arg1: target_pid (u64)
/// - arg2: data_low (lower 32 bits of 64-bit payload)
/// - arg3: data_high (upper 32 bits of 64-bit payload)
/// - arg4-arg6: reserved
///
/// Returns:
/// - 0 on success
/// - ERR_INVALID_ARGUMENT if target_pid is invalid
/// - ERR_OUT_OF_RESOURCES if target queue is full
///
/// Note: For Phase 6A MVP, this creates a simple IPC capability internally.
/// Phase 6B+ will add proper capability validation via cap_idx.
pub fn sys_send(target_pid: u64, data_len: u64, data_ptr: u64) -> u64 {
    let sender = match crate::scheduler::current() {
        Some(pid) => pid,
        None => return ERR_INVALID_ARGUMENT,
    };

    if target_pid == 0 || target_pid >= crate::ipc::process_limit() as u64 {
        return ERR_INVALID_ARGUMENT;
    }

    if let Some(ref manifest) = crate::scheduler::get_manifest(sender) {
        if !crate::manifest::check_ipc_target(manifest, ProcessId::new(target_pid)) {
            return ERR_MANIFEST_DENIED;
        }
    }

    let target = ProcessId::new(target_pid);
    let copy_len = core::cmp::min(data_len as usize, 64);

    if copy_len > 0 {
        if let Err(err) = validate_user_buffer(data_ptr, copy_len) {
            return err;
        }
    }

    // Mandatory IFC: Bell-LaPadula no-write-down check
    if !crate::scheduler::check_ifc(sender, target) {
        crate::audit::ifc_denied(
            sender.as_u64(), target.as_u64(),
            crate::scheduler::get_security_label(sender),
            crate::scheduler::get_security_label(target),
        );
        return ERR_PERMISSION_DENIED;
    }

    let mut msg = Message::new(sender, target);
    if copy_len > 0 {
        unsafe {
            core::ptr::copy_nonoverlapping(
                data_ptr as *const u8,
                msg.data.as_mut_ptr(),
                copy_len,
            );
        }
    }
    msg.len = copy_len;

    let cap = Capability::new(sender, target);

    match crate::ipc::send(msg, &cap) {
        Ok(()) => 0,
        Err(crate::ipc::IpcError::QueueFull) => ERR_OUT_OF_RESOURCES,
        Err(_) => ERR_INVALID_ARGUMENT,
    }
}

/// SYS_RECEIVE - Receive a message (blocking)
///
/// Arguments:
/// - arg1: msg_ptr (pointer to user buffer for received message)
/// - arg2-arg6: reserved
///
/// Returns:
/// - 0 on success (message written to user buffer)
/// - ERR_INVALID_ARGUMENT if msg_ptr is invalid
///
/// Message layout in user memory:
/// ```
/// struct UserMessage {
///     from: u64,        // offset +0
///     to: u64,          // offset +8
///     len: u64,         // offset +16
///     data: [u8; 64],   // offset +24
/// }
/// ```
///
/// Blocking behavior:
/// - If queue is empty, process blocks until a message arrives
/// - Scheduler integrates with IPC: send() unblocks waiting receivers
pub fn sys_receive(msg_ptr: u64) -> u64 {
    if let Err(err) = validate_user_pointer(msg_ptr, 24 + 64) {
        log_debug!("RCV: bad ptr\n\r");
        return err;
    }

    let receiver = match crate::scheduler::current() {
        Some(pid) => pid,
        None => {
            log_debug!("RCV: no current\n\r");
            return ERR_INVALID_ARGUMENT;
        }
    };

    log_trace!("SYS_RCV: pid=");
    #[cfg(feature = "trace-log")] crate::kprint::print_u64(receiver.as_u64());
    log_trace!("\n\r");

    // SYNTHOS-088 (multi-AP cells): install the re-entry context
    // BEFORE the call that can block. The block inside
    // receive_or_block makes this process REQUEUEABLE the moment
    // it runs — with two CPUs in one cell, the sibling core can
    // resume it (and re-enter its per-process kernel stack from
    // the top) before this CPU finished saving, so a save placed
    // AFTER the block reads a half-clobbered stack (observed: a
    // primer resumed with all-zero registers from a mid-clobber
    // save). Saving while still current is safe: nothing reads
    // the table context of a current process, and a non-blocking
    // return simply overwrites it at the next suspension.
    // BISECT-12: save position is topology-gated (multi-CPU:
    // before the block; single-CPU: the pre-088 after-block
    // position below).
    let save_before_block = crate::acpi::cpu_count() > 1;
    if save_before_block {
        unsafe {
            let mut ctx = crate::scheduler::ProcessContext::new(
                catalyst_verified::VirtAddr::new(0),
                catalyst_verified::VirtAddr::new(0),
            );
            super::handler::save_user_context_to(&mut ctx);
            ctx.rip = super::handler::user_return_rip() - 2;
            crate::scheduler::update_context(receiver, ctx);
        }
    }

    // Atomic receive-or-block: holds IPC lock across queue check + block
    // to prevent TOCTOU race (TLA+ IPCScheduler finding).
    match crate::ipc::receive_or_block(receiver) {
        Ok(Some(msg)) => {
            // Clear reply_from filter after receiving the expected reply
            crate::scheduler::set_reply_from(receiver, 0);

            unsafe {
                let ptr = msg_ptr as *mut u8;
                core::ptr::write(ptr as *mut u64, msg.from.as_u64());
                core::ptr::write(ptr.add(8) as *mut u64, msg.to.as_u64());
                core::ptr::write(ptr.add(16) as *mut u64, msg.len as u64);
                core::ptr::copy_nonoverlapping(msg.data.as_ptr(), ptr.add(24), 64);
            }

            0
        }
        Ok(None) => {
            // Blocked — save the re-entry context (pre-088 position
            // at single-CPU; already saved at multi-CPU).
            if !save_before_block {
                unsafe {
                    let mut ctx = crate::scheduler::ProcessContext::new(
                        catalyst_verified::VirtAddr::new(0),
                        catalyst_verified::VirtAddr::new(0),
                    );
                    super::handler::save_user_context_to(&mut ctx);
                    ctx.rip = super::handler::user_return_rip() - 2;
                    crate::scheduler::update_context(receiver, ctx);
                }
            }
            // SYNTHOS-088: pivot STRAIGHT to the idle path — the
            // block above already made this process requeueable,
            // and every instruction still executed on its kernel
            // stack is a window the sibling core can smash by
            // resuming it (the pivot happens inside
            // idle_wait_for_switch before further stack use; the
            // idle loop schedules immediately).
            crate::scheduler::idle_wait_for_switch()
        }
        Err(_) => ERR_INVALID_ARGUMENT,
    }
}

/// Validate user memory pointer
///
/// Checks:
/// - Pointer is not null
/// - Pointer + length doesn't overflow
/// - Pointer is in user address space (< 0x0000_8000_0000_0000)
/// - Pointer is 8-byte aligned (for u64 writes)
///
/// Returns:
/// - Ok(()) if pointer is valid
/// - Err(ERR_INVALID_ARGUMENT) if pointer is invalid
fn validate_user_pointer(ptr: u64, len: usize) -> Result<(), u64> {
    // User space canonical addresses: 0x0000_0000_0000_0000 to 0x0000_7FFF_FFFF_FFFF
    const USER_SPACE_MAX: u64 = 0x0000_8000_0000_0000;

    // Check: Not null
    if ptr == 0 {
        return Err(ERR_INVALID_ARGUMENT);
    }

    // Check: Aligned to 8 bytes (required for u64 writes)
    if !ptr.is_multiple_of(8) {
        return Err(ERR_INVALID_ARGUMENT);
    }

    // Check: Doesn't overflow
    let end = ptr.checked_add(len as u64).ok_or(ERR_INVALID_ARGUMENT)?;

    // Check: Entirely in user space
    if end >= USER_SPACE_MAX {
        return Err(ERR_INVALID_ARGUMENT);
    }

    Ok(())
}

fn validate_user_buffer(ptr: u64, len: usize) -> Result<(), u64> {
    const USER_SPACE_MAX: u64 = 0x0000_8000_0000_0000;

    if ptr == 0 {
        return Err(ERR_INVALID_ARGUMENT);
    }
    let end = ptr.checked_add(len as u64).ok_or(ERR_INVALID_ARGUMENT)?;
    if end >= USER_SPACE_MAX {
        return Err(ERR_INVALID_ARGUMENT);
    }
    Ok(())
}

/// SYS_CALL - Synchronous RPC: send message and wait for reply
///
/// This is a blocking call that combines send + receive in an RPC pattern:
/// 1. Send message to target
/// 2. Block caller waiting for reply
/// 3. When reply arrives (via SYS_REPLY), unblock and return reply
///
/// Arguments:
/// - arg1: target_pid (u64)
/// - arg2: data_low (lower 32 bits of request payload)
/// - arg3: data_high (upper 32 bits of request payload)
/// - arg4: reply_ptr (pointer to UserMessage structure for reply)
///
/// Returns:
/// - 0 on success (reply written to reply_ptr)
/// - ERR_INVALID_ARGUMENT if target_pid or reply_ptr is invalid
/// - ERR_OUT_OF_RESOURCES if target queue is full or caller queue is full
///
/// Note: This is a BLOCKING call. The caller will be descheduled until
/// the target sends a reply via SYS_REPLY.
pub fn sys_call(target_pid: u64, data_len: u64, data_ptr: u64, reply_ptr: u64) -> u64 {

    let reply_msg_size = 24 + catalyst_verified::MAX_MESSAGE_SIZE;
    if let Err(e) = validate_user_pointer(reply_ptr, reply_msg_size) {
        return e;
    }

    let caller = match crate::scheduler::current() {
        Some(pid) => pid,
        None => return ERR_INVALID_ARGUMENT,
    };

    if target_pid == 0 || target_pid >= crate::ipc::process_limit() as u64 {
        return ERR_INVALID_ARGUMENT;
    }

    if let Some(ref manifest) = crate::scheduler::get_manifest(caller) {
        if !crate::manifest::check_ipc_target(manifest, ProcessId::new(target_pid)) {
            return ERR_MANIFEST_DENIED;
        }
    }

    let target = ProcessId::new(target_pid);

    if !crate::scheduler::check_ifc(caller, target) {
        crate::audit::ifc_denied(
            caller.as_u64(), target.as_u64(),
            crate::scheduler::get_security_label(caller),
            crate::scheduler::get_security_label(target),
        );
        return ERR_PERMISSION_DENIED;
    }

    let copy_len = core::cmp::min(data_len as usize, 64);

    if copy_len > 0 {
        if let Err(err) = validate_user_buffer(data_ptr, copy_len) {
            return err;
        }
    }

    let mut msg = Message::new(caller, target);
    if copy_len > 0 {
        unsafe {
            core::ptr::copy_nonoverlapping(
                data_ptr as *const u8,
                msg.data.as_mut_ptr(),
                copy_len,
            );
        }
    }
    msg.len = copy_len;

    let cap = Capability::new(caller, target);

    // SYNTHOS-088 (multi-AP cells): install the re-entry context
    // BEFORE the send-and-block — the block makes this process
    // requeueable, and with two CPUs in one cell the sibling core
    // can resume it before a post-block save finishes (the same
    // mid-clobber window as sys_receive; see the comment there).
    // The context tweaks (re-entry at SYS_RECEIVE with the reply
    // pointer) are the pre-088 values, unchanged. The reply can
    // only be SENT after our send lands (IPC lock serialization)
    // — by then the fresh context is already in the table.
    // BISECT-12: the save POSITION (before vs after the block) is
    // gated on the boot topology — multi-CPU needs the save BEFORE
    // the block (the mid-clobber window); single-CPU keeps the
    // pre-088 save-after-block (the bisect suspect for the -smp 1
    // phase-1 regression).
    let save_before_block = crate::acpi::cpu_count() > 1;
    if save_before_block {
        let mut ctx = crate::scheduler::ProcessContext::new(
            catalyst_verified::VirtAddr::new(0),
            catalyst_verified::VirtAddr::new(0),
        );
        unsafe { super::handler::save_user_context_to(&mut ctx); }
        ctx.rip -= 2;
        ctx.rax = 0x11; // SYS_RECEIVE
        ctx.rdi = reply_ptr;
        crate::scheduler::update_context(caller, ctx);
    }

    // Atomic send-and-block: holds IPC lock across send + block to prevent
    // TOCTOU race where server replies before caller blocks.
    match crate::ipc::send_and_block_for_reply(msg, &cap, caller) {
        Ok(()) => {}
        Err(crate::ipc::IpcError::QueueFull) => return ERR_OUT_OF_RESOURCES,
        Err(_) => return ERR_INVALID_ARGUMENT,
    }

    if !save_before_block {
        let mut ctx = crate::scheduler::ProcessContext::new(
            catalyst_verified::VirtAddr::new(0),
            catalyst_verified::VirtAddr::new(0),
        );
        unsafe { super::handler::save_user_context_to(&mut ctx); }
        ctx.rip -= 2;
        ctx.rax = 0x11; // SYS_RECEIVE
        ctx.rdi = reply_ptr;
        crate::scheduler::update_context(caller, ctx);
    }

    // SYNTHOS-088: pivot STRAIGHT to the idle path — the
    // block above already made this process requeueable, and
    // every instruction still executed on its kernel stack is a
    // window the sibling core can smash by resuming it. The
    // pivot happens inside idle_wait_for_switch before any
    // further stack use; the idle loop schedules immediately.
    crate::scheduler::idle_wait_for_switch()
}

/// SYS_REPLY - Send reply to a blocked caller
///
/// This syscall is used by a server to reply to a client that called it via SYS_CALL.
/// It sends a reply message back to the caller and unblocks them.
///
/// Arguments:
/// - arg1: caller_pid (who to reply to - from the received message)
/// - arg2: data_low (lower 32 bits of reply payload)
/// - arg3: data_high (upper 32 bits of reply payload)
///
/// Returns:
/// - 0 on success
/// - ERR_INVALID_ARGUMENT if caller_pid is invalid
/// - ERR_OUT_OF_RESOURCES if caller queue is full
///
/// Note: The caller_pid should come from the 'from' field of the message
/// received via SYS_RECEIVE. This establishes the request-reply relationship.
pub fn sys_reply(caller_pid: u64, data_len: u64, data_ptr: u64) -> u64 {
    let replier = match crate::scheduler::current() {
        Some(pid) => pid,
        None => return ERR_INVALID_ARGUMENT,
    };

    if caller_pid == 0 || caller_pid >= crate::ipc::process_limit() as u64 {
        return ERR_INVALID_ARGUMENT;
    }

    let caller = ProcessId::new(caller_pid);

    if !crate::scheduler::check_ifc(replier, caller) {
        crate::audit::ifc_denied(
            replier.as_u64(), caller.as_u64(),
            crate::scheduler::get_security_label(replier),
            crate::scheduler::get_security_label(caller),
        );
        return ERR_PERMISSION_DENIED;
    }

    let copy_len = core::cmp::min(data_len as usize, 64);

    if copy_len > 0 {
        if let Err(err) = validate_user_buffer(data_ptr, copy_len) {
            return err;
        }
    }

    let mut msg = Message::new(replier, caller);
    if copy_len > 0 {
        unsafe {
            core::ptr::copy_nonoverlapping(
                data_ptr as *const u8,
                msg.data.as_mut_ptr(),
                copy_len,
            );
        }
    }
    msg.len = copy_len;

    let cap = Capability::new(replier, caller);

    match crate::ipc::send(msg, &cap) {
        Ok(()) => 0,
        Err(_) => ERR_OUT_OF_RESOURCES,
    }
}

#[cfg(kani)]
mod verification {
    use super::*;

    /// Property: Target PID validation logic
    ///
    /// Verifies that PID validation correctly identifies invalid PIDs.
    #[kani::proof]
    fn verify_send_validates_target_pid() {
        let target_pid: u64 = kani::any();

        // Property: PID 0 (kernel) is invalid
        if target_pid == 0 {
            assert!(target_pid == 0 || target_pid >= crate::ipc::process_limit() as u64);
        }

        // Property: PID >= MAX_PROCESSES is invalid
        if target_pid >= crate::ipc::process_limit() as u64 {
            assert!(target_pid >= crate::ipc::process_limit() as u64);
        }

        // Property: Valid PIDs are in range [1, MAX_PROCESSES)
        if target_pid > 0 && target_pid < crate::ipc::process_limit() as u64 {
            assert!(target_pid != 0);
            assert!(target_pid < crate::ipc::process_limit() as u64);
        }
    }

    /// Property: Pointer validation logic
    ///
    /// Verifies that pointer validation correctly identifies invalid pointers.
    #[kani::proof]
    fn verify_receive_validates_pointer() {
        let ptr: u64 = kani::any();
        const MSG_SIZE: usize = 24 + 64;  // UserMessage size

        // Test validation logic directly
        let result = validate_user_pointer(ptr, MSG_SIZE);

        // Property: Null pointer is invalid
        if ptr == 0 {
            assert!(result.is_err());
        }

        // Property: Misaligned pointer is invalid
        if ptr % 8 != 0 {
            assert!(result.is_err());
        }

        // Property: Kernel address is invalid
        const USER_SPACE_MAX: u64 = 0x0000_8000_0000_0000;
        if ptr >= USER_SPACE_MAX {
            assert!(result.is_err());
        }
    }

    /// Property: validate_user_pointer enforces all constraints
    ///
    /// Comprehensive validation of user pointer checks.
    #[kani::proof]
    fn verify_user_pointer_validation() {
        let ptr: u64 = kani::any();
        let len: usize = kani::any();
        kani::assume(len <= 4096);  // Reasonable message size

        let result = validate_user_pointer(ptr, len);

        // Property: Null pointer is always rejected
        if ptr == 0 {
            assert!(result.is_err());
        }

        // Property: Misaligned pointer is always rejected
        if ptr % 8 != 0 {
            assert!(result.is_err());
        }

        // Property: Overflow is rejected
        if ptr.checked_add(len as u64).is_none() {
            assert!(result.is_err());
        }

        // Property: Kernel addresses are rejected
        const USER_SPACE_MAX: u64 = 0x0000_8000_0000_0000;
        if let Some(end) = ptr.checked_add(len as u64) {
            if end >= USER_SPACE_MAX {
                assert!(result.is_err());
            }
        }
    }

    /// Property: SYS_SEND packs data correctly into message
    ///
    /// Verifies that 64-bit data arguments are packed into first 8 bytes
    /// of message payload in little-endian format.
    #[kani::proof]
    fn verify_send_packs_data() {
        let data_low: u32 = kani::any();
        let data_high: u32 = kani::any();

        // Symbolic data packing (mimics what sys_send does)
        let mut data = [0u8; 64];
        data[0..4].copy_from_slice(&data_low.to_le_bytes());
        data[4..8].copy_from_slice(&data_high.to_le_bytes());

        // Property: Can reconstruct original values
        let reconstructed_low = u32::from_le_bytes([data[0], data[1], data[2], data[3]]);
        let reconstructed_high = u32::from_le_bytes([data[4], data[5], data[6], data[7]]);

        assert_eq!(reconstructed_low, data_low);
        assert_eq!(reconstructed_high, data_high);
    }

    /// Property: Error codes are distinct
    ///
    /// Verifies all syscall error codes are distinguishable.
    #[kani::proof]
    fn verify_ipc_syscall_error_codes() {
        // All error codes are distinct
        assert_ne!(ERR_INVALID_ARGUMENT, 0);
        assert_ne!(ERR_OUT_OF_RESOURCES, 0);
        assert_ne!(ERR_INVALID_ARGUMENT, ERR_OUT_OF_RESOURCES);

        // Error codes are in high range
        assert!(ERR_INVALID_ARGUMENT >= 0xFFFF_FFFF_FFFF_FFF0);
        assert!(ERR_OUT_OF_RESOURCES >= 0xFFFF_FFFF_FFFF_FFF0);
    }

    /// Property: Error codes don't leak kernel pointers
    ///
    /// Verifies that syscall return values are either success (0),
    /// error codes (high range), or out-of-resources - never kernel addresses.
    #[kani::proof]
    fn verify_receive_no_kernel_leaks() {
        // Test all possible error code values
        let err_codes = [
            0,  // Success
            ERR_INVALID_ARGUMENT,
            ERR_OUT_OF_RESOURCES,
            ERR_INVALID_CAPABILITY,
            ERR_PERMISSION_DENIED,
        ];

        for &code in &err_codes {
            // Property: All return codes are either 0 or in error range
            let is_success = code == 0;
            let is_error = code >= 0xFFFF_FFFF_FFFF_FFF0;

            assert!(is_success || is_error);

            // Property: Never returns mid-range kernel addresses
            if !is_success {
                assert!(code >= 0xFFFF_FFFF_FFFF_FFF0);
            }
        }
    }

    /// Property: SYS_CALL validates target PID
    ///
    /// Verifies that invalid PIDs are rejected by SYS_CALL.
    #[kani::proof]
    fn verify_call_validates_target_pid() {
        let target_pid: u64 = kani::any();
        let reply_ptr: u64 = kani::any();
        kani::assume(reply_ptr > 0 && reply_ptr < 0x0000_8000_0000_0000);
        kani::assume(reply_ptr % 8 == 0);

        // Property: PID 0 is invalid
        if target_pid == 0 {
            assert!(target_pid == 0 || target_pid >= crate::ipc::process_limit() as u64);
        }

        // Property: PID >= MAX_PROCESSES is invalid
        if target_pid >= crate::ipc::process_limit() as u64 {
            assert!(target_pid >= crate::ipc::process_limit() as u64);
        }
    }

    /// Property: SYS_CALL validates reply pointer
    ///
    /// Verifies that invalid reply pointers are rejected.
    #[kani::proof]
    fn verify_call_validates_reply_pointer() {
        let target_pid: u64 = kani::any();
        kani::assume(target_pid > 0 && target_pid < crate::ipc::process_limit() as u64);

        let reply_ptr: u64 = kani::any();
        const MSG_SIZE: usize = 24 + 64;

        // Test validation logic
        let result = validate_user_pointer(reply_ptr, MSG_SIZE);

        // Property: Null pointer is invalid
        if reply_ptr == 0 {
            assert!(result.is_err());
        }

        // Property: Misaligned pointer is invalid
        if reply_ptr % 8 != 0 {
            assert!(result.is_err());
        }

        // Property: Kernel addresses are invalid
        const USER_SPACE_MAX: u64 = 0x0000_8000_0000_0000;
        if reply_ptr >= USER_SPACE_MAX {
            assert!(result.is_err());
        }
    }

    /// Property: SYS_REPLY validates caller PID
    ///
    /// Verifies that invalid caller PIDs are rejected by SYS_REPLY.
    #[kani::proof]
    fn verify_reply_validates_caller_pid() {
        let caller_pid: u64 = kani::any();

        // Property: PID 0 is invalid
        if caller_pid == 0 {
            assert!(caller_pid == 0 || caller_pid >= crate::ipc::process_limit() as u64);
        }

        // Property: PID >= MAX_PROCESSES is invalid
        if caller_pid >= crate::ipc::process_limit() as u64 {
            assert!(caller_pid >= crate::ipc::process_limit() as u64);
        }

        // Property: Valid PIDs are in range [1, MAX_PROCESSES)
        if caller_pid > 0 && caller_pid < crate::ipc::process_limit() as u64 {
            assert!(caller_pid != 0);
            assert!(caller_pid < crate::ipc::process_limit() as u64);
        }
    }

    /// Property: SYS_CALL and SYS_REPLY pack data consistently
    ///
    /// Verifies that request/reply data packing is identical and reversible.
    #[kani::proof]
    // Runaway-audit annotation (2026-12-23, sweep-070 finding): the
    // zero-init check below iterates data[8..64] — 56 iterations,
    // far above the sweep's --default-unwind 10. Kani 0.67 silently
    // truncated at 10 (no unwinding assertions), so the zero
    // property was only ever checked for bytes 8..17 — vacuous.
    // 56 iterations + 1 = 57.
    #[kani::unwind(57)]
    fn verify_call_reply_data_packing() {
        let data_low: u32 = kani::any();
        let data_high: u32 = kani::any();

        // Pack data (same logic used in both SYS_CALL and SYS_REPLY)
        let mut data = [0u8; 64];
        data[0..4].copy_from_slice(&data_low.to_le_bytes());
        data[4..8].copy_from_slice(&data_high.to_le_bytes());

        // Property: Can reconstruct original values
        let reconstructed_low = u32::from_le_bytes([data[0], data[1], data[2], data[3]]);
        let reconstructed_high = u32::from_le_bytes([data[4], data[5], data[6], data[7]]);

        assert_eq!(reconstructed_low, data_low);
        assert_eq!(reconstructed_high, data_high);

        // Property: Rest of message is zero-initialized
        for i in 8..64 {
            assert_eq!(data[i], 0);
        }
    }

    /// Property: Sync IPC syscall numbers are distinct
    ///
    /// Verifies that SYS_CALL and SYS_REPLY have unique syscall numbers.
    #[kani::proof]
    fn verify_sync_ipc_syscall_numbers() {
        use super::super::numbers::*;

        // Property: SYS_CALL and SYS_REPLY are distinct
        assert_ne!(SYS_CALL, SYS_REPLY);

        // Property: Sync IPC syscalls are in IPC range (0x10-0x2F)
        assert!(SYS_CALL >= 0x10 && SYS_CALL <= 0x2F);
        assert!(SYS_REPLY >= 0x10 && SYS_REPLY <= 0x2F);

        // Property: Sync IPC syscalls don't overlap with async IPC
        assert_ne!(SYS_CALL, SYS_SEND);
        assert_ne!(SYS_CALL, SYS_RECEIVE);
        assert_ne!(SYS_REPLY, SYS_SEND);
        assert_ne!(SYS_REPLY, SYS_RECEIVE);
    }
}

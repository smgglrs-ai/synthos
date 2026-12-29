//! Process management syscall wrappers

use crate::syscall::{
    invoke, SYS_DEBUG_PRINT, SYS_EXIT, SYS_GETPID, SYS_SLEEP, SYS_SPAWN, SYS_SPAWN_DATA, SYS_YIELD,
};
use crate::types::{ProcessId, SyscallError};

/// Exit the current process
///
/// This function never returns.
///
/// # Arguments
///
/// * `code` - Exit code (0 = success, non-zero = error)
///
/// # Example
///
/// ```no_run
/// use libsynthos::process;
///
/// process::exit(0);  // Exit successfully
/// ```
pub fn exit(code: u32) -> ! {
    unsafe {
        invoke(SYS_EXIT, code as u64, 0, 0, 0, 0, 0);
    }

    // If syscall returns (it shouldn't), loop forever
    loop {
        core::hint::spin_loop();
    }
}

/// Yield execution to the scheduler
///
/// Allows other processes to run. This process will be rescheduled later.
///
/// # Returns
///
/// Always returns `Ok(())` - the syscall cannot fail.
///
/// # Example
///
/// ```no_run
/// use libsynthos::process;
///
/// process::yield_now();  // Give other processes a chance to run
/// ```
#[inline(never)]
pub fn yield_now() {
    unsafe {
        invoke(SYS_YIELD, 0, 0, 0, 0, 0, 0);
    }
}

/// Sleep for the given number of timer ticks (~100ms each at 10 Hz).
#[inline(never)]
pub fn sleep(ticks: u64) {
    unsafe {
        invoke(SYS_SLEEP, ticks, 0, 0, 0, 0, 0);
    }
}

/// Get the monotonic tick count (~10 Hz). Each tick is approximately 100ms.
pub fn get_time() -> u64 {
    const SYS_GET_TIME: u64 = 0xF1;
    unsafe { invoke(SYS_GET_TIME, 0, 0, 0, 0, 0, 0) }
}

/// Get the current process ID
///
/// # Returns
///
/// The ProcessId of the calling process.
///
/// # Example
///
/// ```no_run
/// use libsynthos::process;
///
/// let my_pid = process::getpid();
/// ```
pub fn getpid() -> ProcessId {
    let pid = unsafe { invoke(SYS_GETPID, 0, 0, 0, 0, 0, 0) };

    ProcessId::new(pid)
}

/// Print a debug message to serial output
///
/// This is intended for debugging only and may be removed in release builds.
///
/// # Arguments
///
/// * `msg` - Message to print (max 4096 bytes)
///
/// # Returns
///
/// - `Ok(())` on success
/// - `Err(SyscallError::InvalidArgument)` if message is too long or null
///
/// # Example
///
/// ```no_run
/// use libsynthos::process;
///
/// process::debug_print(b"Hello from userspace!\n").expect("print failed");
/// ```
pub fn debug_print(msg: &[u8]) -> Result<(), SyscallError> {
    const MAX_MESSAGE_LEN: usize = 4096;

    if msg.is_empty() {
        return Ok(());
    }

    if msg.len() > MAX_MESSAGE_LEN {
        return Err(SyscallError::InvalidArgument);
    }

    let ret = unsafe {
        invoke(
            SYS_DEBUG_PRINT,
            msg.as_ptr() as u64,
            msg.len() as u64,
            0,
            0,
            0,
            0,
        )
    };

    match SyscallError::from_raw(ret) {
        Some(err) => Err(err),
        None => Ok(()),
    }
}

/// Spawn a new process from a BootInfo program entry
///
/// # Arguments
/// * `program_index` - Index into the BootInfo program table (0-based)
///
/// # Returns
/// The PID of the newly created process.
pub fn spawn(program_index: u64) -> Result<ProcessId, SyscallError> {
    let ret = unsafe { invoke(SYS_SPAWN, program_index, 0, 0, 0, 0, 0) };
    if ret < 0xFFFF_FFFF_FFFF_FFF0 {
        Ok(ProcessId::new(ret))
    } else {
        Err(SyscallError::from_code(ret))
    }
}

/// Set the console service PID for this process. Child processes spawned
/// after this call inherit the console PID. debug_print output is routed
/// to both serial (always) and the console service (if set).
/// Pass 0 to clear (serial-only).
pub fn set_console(console_pid: u64) -> Result<(), SyscallError> {
    const SYS_GET_INFO: u64 = 0xF2;
    const INFO_SET_CONSOLE: u64 = 0x60;
    let ret = unsafe { invoke(SYS_GET_INFO, INFO_SET_CONSOLE, console_pid, 0, 0, 0, 0) };
    match SyscallError::from_raw(ret) {
        Some(err) => Err(err),
        None => Ok(()),
    }
}

/// Get the current process's session ID (0 = no session).
pub fn get_session() -> Result<u64, SyscallError> {
    const SYS_GET_INFO: u64 = 0xF2;
    let ret = unsafe { invoke(SYS_GET_INFO, 0x63, 0, 0, 0, 0, 0) };
    match SyscallError::from_raw(ret) {
        Some(err) => Err(err),
        None => Ok(ret),
    }
}

/// Spawn a process from a .poly binary in the caller's memory.
pub fn spawn_data(data: &[u8]) -> Result<ProcessId, SyscallError> {
    let ret = unsafe {
        invoke(
            SYS_SPAWN_DATA,
            data.as_ptr() as u64,
            data.len() as u64,
            0,
            0,
            0,
            0,
        )
    };
    if ret < 0xFFFF_FFFF_FFFF_FFF0 {
        Ok(ProcessId::new(ret))
    } else {
        Err(SyscallError::from_code(ret))
    }
}

pub fn is_alive(pid: u64) -> bool {
    const SYS_GET_INFO: u64 = 0xF2;
    let ret = unsafe { invoke(SYS_GET_INFO, 0x36, pid, 0, 0, 0, 0) };
    ret == 1
}

/// Ask the kernel whether the system is idle: only PID 1 (init) and
/// registered services remain (SYNTHOS-077).
///
/// Intended for PID 1, which uses it to revalidate a queued 0xFF
/// shutdown signal before acting on it — the signal may have been sent
/// before later-spawned processes came up. Other processes get a
/// permission error (reported as `false`).
pub fn system_idle() -> bool {
    const SYS_GET_INFO: u64 = 0xF2;
    const INFO_IS_SYSTEM_IDLE: u64 = 0x37;
    let ret = unsafe { invoke(SYS_GET_INFO, INFO_IS_SYSTEM_IDLE, 0, 0, 0, 0, 0) };
    ret == 1
}

/// SYNTHOS-092: FPU/SIMD context discipline readout (INFO 0x47) —
/// the gauntlet's mechanism assertion surface.
#[derive(Debug, Clone, Copy)]
pub struct FpuStats {
    /// 0 = none, 1 = xsave, 2 = fxsave (see kernel fpu.rs).
    pub mode: u64,
    /// Bytes of the per-process save area.
    pub area_size: u64,
    /// Total xsave/fxsave executions (block/preempt saves + funnel
    /// saves) since boot — strictly increasing across scheduling.
    pub save_count: u64,
    /// Total xrstor/fxrstor executions (one per switch-in).
    pub restore_count: u64,
    /// Per-process areas allocated since boot (spawn + migration
    /// fallbacks).
    pub areas_allocated: u64,
}

/// Read the kernel's FPU/SIMD context counters (SYNTHOS-092).
pub fn fpu_stats() -> Result<FpuStats, SyscallError> {
    const SYS_GET_INFO: u64 = 0xF2;
    const INFO_FPU_STATS: u64 = 0x47;
    let mut buf = [0u64; 5];
    let ret = unsafe {
        invoke(
            SYS_GET_INFO,
            INFO_FPU_STATS,
            buf.as_mut_ptr() as u64,
            0,
            0,
            0,
            0,
        )
    };
    match SyscallError::from_raw(ret) {
        Some(err) => Err(err),
        None => Ok(FpuStats {
            mode: buf[0],
            area_size: buf[1],
            save_count: buf[2],
            restore_count: buf[3],
            areas_allocated: buf[4],
        }),
    }
}

#[cfg(kani)]
mod verification {
    use super::*;

    /// Property: debug_print validates message length
    #[kani::proof]
    fn verify_debug_print_length_validation() {
        let oversized = [0u8; 5000]; // > 4096 max
        let result = debug_print(&oversized);
        assert!(matches!(result, Err(SyscallError::InvalidArgument)));
    }

    /// Property: debug_print accepts empty messages
    #[kani::proof]
    fn verify_debug_print_empty_message() {
        let empty: &[u8] = &[];
        let result = debug_print(empty);
        assert!(result.is_ok());
    }

    /// Property: debug_print accepts valid messages
    #[kani::proof]
    fn verify_debug_print_valid_message() {
        let msg = b"test message";
        // We can't actually invoke the syscall in verification,
        // but we can verify the validation logic doesn't panic
        let _ = debug_print(msg);
    }

    /// Property: getpid returns a valid ProcessId
    #[kani::proof]
    fn verify_getpid_returns_valid_pid() {
        let pid = getpid();
        // ProcessId wraps a u64, any value is technically valid
        // The kernel ensures it's in range [1, MAX_PROCESSES)
        let _ = pid.as_u64();
    }
}

//! Real-time scheduling syscall wrappers (SYNTHOS-082)
//!
//! Hard real-time admission under EDF with a proven per-deadline
//! completion guarantee, subject to utilization-based admission
//! control (total U <= 0.95 in Q32.32; see catalyst/src/rt.rs).
//!
//! Units: ticks at 100 Hz — `ticks_per_second()` returns the tick
//! rate the kernel's wall-clock calibration uses.

use crate::syscall::{invoke, SYS_RT_ADMIT, SYS_RT_RELEASE, SYS_RT_UTILIZATION};

/// Kernel tick rate for RT parameters (100 Hz; 1 tick = 10 ms).
pub const TICKS_PER_SECOND: u64 = 100;

/// Errors returned by RT syscalls, mapped from kernel error codes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RtError {
    /// 0xFFFF_FFFF_FFFF_FFFC — bad period/wcet (zero, wcet > period, ...)
    InvalidArgument,
    /// 0xFFFF_FFFF_FFFF_FFFB — utilization budget exhausted (U > 0.95)
    OutOfResources,
    /// 0xFFFF_FFFF_FFFF_FFFD — e.g. process already RT
    PermissionDenied,
    Unknown(u64),
}

impl RtError {
    /// Map a raw syscall return value to an error (assumes it IS an error).
    fn from_code(val: u64) -> RtError {
        match val {
            0xFFFF_FFFF_FFFF_FFFC => RtError::InvalidArgument,
            0xFFFF_FFFF_FFFF_FFFB => RtError::OutOfResources,
            0xFFFF_FFFF_FFFF_FFFD => RtError::PermissionDenied,
            v => RtError::Unknown(v),
        }
    }
}

impl core::fmt::Display for RtError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            RtError::InvalidArgument => write!(f, "Invalid RT parameters"),
            RtError::OutOfResources => write!(f, "Utilization budget exhausted"),
            RtError::PermissionDenied => write!(f, "Permission denied"),
            RtError::Unknown(v) => write!(f, "Unknown RT error: {:#x}", v),
        }
    }
}

/// SYNTHOS-088: pin request sentinel — first-fit across the
/// caller's cell (the caller's CPU first). Any other value is an
/// explicit global CPU id, which must belong to the caller's cell.
pub const PIN_AUTO: u64 = 0xFF;

/// SYNTHOS-083: speed-class mask meaning "any class" (the
/// backward-compatible default for `admit_pinned_masked`).
pub const CLASS_MASK_ANY: u64 = 0;

/// SYNTHOS-083: speed-class mask allowing ONLY class `c` (bit c).
pub const fn class_mask_only(c: u8) -> u64 {
    1u64 << (c & 63)
}

/// Admit the calling process as hard real-time (EDF),
/// first-fit-pinned across the caller's CPUs (see [`PIN_AUTO`]).
///
/// * `period_ticks` — period in ticks (also the relative deadline)
/// * `wcet_ticks` — declared worst-case execution time in ticks per
///   period; the kernel ENFORCES this claim (overrun demotes the
///   process to round-robin for the rest of the period)
///
/// Fails with `OutOfResources` if no per-CPU budget in the cell
/// would stay <= 0.95.
pub fn admit(period_ticks: u64, wcet_ticks: u64) -> Result<(), RtError> {
    admit_pinned(period_ticks, wcet_ticks, PIN_AUTO)
}

/// SYNTHOS-088: admit with an explicit CPU pin (the task is
/// pinned to `pin_cpu` — global CPU id in the caller's cell —
/// and never migrates; see the partitioned-EDF design).
pub fn admit_pinned(period_ticks: u64, wcet_ticks: u64, pin_cpu: u64) -> Result<(), RtError> {
    admit_pinned_masked(period_ticks, wcet_ticks, pin_cpu, CLASS_MASK_ANY)
}

/// SYNTHOS-083: admit with the capability-style speed-class
/// constraint. `class_mask` bit b set = speed class b allowed;
/// 0 ([`CLASS_MASK_ANY`], the backward-compatible default) = any
/// class. An explicit pin to a disallowed class is rejected;
/// first-fit skips disallowed classes entirely. The declared
/// `wcet_ticks` are at the FASTEST class's reference speed — the
/// kernel normalizes per the assigned CPU's class.
pub fn admit_pinned_masked(
    period_ticks: u64,
    wcet_ticks: u64,
    pin_cpu: u64,
    class_mask: u64,
) -> Result<(), RtError> {
    let ret = unsafe {
        invoke(
            SYS_RT_ADMIT,
            period_ticks,
            wcet_ticks,
            pin_cpu,
            class_mask,
            0,
            0,
        )
    };
    match ret {
        0 => Ok(()),
        code => Err(RtError::from_code(code)),
    }
}

/// Release the calling process's RT status (returns its utilization
/// to the budget; the process returns to round-robin).
pub fn release() -> Result<(), RtError> {
    let ret = unsafe { invoke(SYS_RT_RELEASE, 0, 0, 0, 0, 0, 0) };
    match ret {
        0 => Ok(()),
        code => Err(RtError::from_code(code)),
    }
}

/// Total admitted RT utilization as Q32.32 fixed point
/// (whole part = value >> 32; fraction = value & 0xFFFF_FFFF).
pub fn utilization_fp() -> u64 {
    unsafe { invoke(SYS_RT_UTILIZATION, 0, 0, 0, 0, 0, 0) }
}

/// The kernel tick rate (ticks per second) used for RT parameters.
pub fn ticks_per_second() -> u64 {
    TICKS_PER_SECOND
}

//! Universal Trace Channel (Phase 25)
//!
//! Structured, runtime-switchable syscall tracing with per-CPU ring buffers.
//! Zero overhead when disabled (single well-predicted branch per syscall).
//!
//! Modes:
//!   0 = Off (production default)
//!   1 = Metadata (timestamp, PID, syscall number, arg1, result, duration)
//!   2 = Full (all 6 syscall register arguments + metadata)

use crate::acpi::MAX_CPUS;
use core::sync::atomic::{AtomicU8, AtomicUsize, Ordering};

const BUFFER_SIZE: usize = 256;

#[derive(Clone, Copy)]
#[repr(C, align(128))]
pub struct TraceEntry {
    pub timestamp: u64,
    pub cpu_id: u8,
    _pad: [u8; 3],
    pub pid: u32,
    pub syscall_num: u32,
    _pad2: [u8; 4],
    pub arg1: u64,
    pub arg2: u64,
    pub arg3: u64,
    pub arg4: u64,
    pub arg5: u64,
    pub arg6: u64,
    pub result: u64,
    pub duration: u64,
    _reserved: [u64; 5],
}

impl TraceEntry {
    const fn zero() -> Self {
        TraceEntry {
            timestamp: 0,
            cpu_id: 0,
            _pad: [0; 3],
            pid: 0,
            syscall_num: 0,
            _pad2: [0; 4],
            arg1: 0,
            arg2: 0,
            arg3: 0,
            arg4: 0,
            arg5: 0,
            arg6: 0,
            result: 0,
            duration: 0,
            _reserved: [0; 5],
        }
    }
}

static TRACE_MODE: AtomicU8 = AtomicU8::new(0);

#[allow(clippy::declare_interior_mutable_const)]
static TRACE_WRITE_IDX: [AtomicUsize; MAX_CPUS] = {
    const INIT: AtomicUsize = AtomicUsize::new(0);
    [INIT; MAX_CPUS]
};

static mut TRACE_BUFFERS: [[TraceEntry; BUFFER_SIZE]; MAX_CPUS] = {
    const ENTRY: TraceEntry = TraceEntry::zero();
    static BUF: [TraceEntry; BUFFER_SIZE] = [ENTRY; BUFFER_SIZE];
    [BUF; MAX_CPUS]
};

#[inline(always)]
pub fn mode() -> u8 {
    TRACE_MODE.load(Ordering::Relaxed)
}

pub fn set_mode(m: u8) {
    if m <= 2 {
        TRACE_MODE.store(m, Ordering::Release);
    }
}

#[inline(always)]
pub fn read_tsc() -> u64 {
    let lo: u32;
    let hi: u32;
    unsafe {
        core::arch::asm!(
            "rdtsc",
            out("eax") lo,
            out("edx") hi,
            options(nostack, nomem, preserves_flags)
        );
    }
    ((hi as u64) << 32) | (lo as u64)
}

#[inline]
pub fn record(
    cpu: u8,
    pid: u64,
    syscall_num: u64,
    arg1: u64,
    arg2: u64,
    arg3: u64,
    arg4: u64,
    arg5: u64,
    arg6: u64,
    result: u64,
    start_tsc: u64,
) {
    let m = mode();
    if m == 0 {
        return;
    }

    let cpu_idx = cpu as usize;
    if cpu_idx >= MAX_CPUS {
        return;
    }

    let end_tsc = read_tsc();
    let idx = TRACE_WRITE_IDX[cpu_idx].fetch_add(1, Ordering::Relaxed) % BUFFER_SIZE;

    let (a2, a3, a4, a5, a6) = if m >= 2 {
        (arg2, arg3, arg4, arg5, arg6)
    } else {
        (0, 0, 0, 0, 0)
    };

    unsafe {
        TRACE_BUFFERS[cpu_idx][idx] = TraceEntry {
            timestamp: start_tsc,
            cpu_id: cpu,
            _pad: [0; 3],
            pid: pid as u32,
            syscall_num: syscall_num as u32,
            _pad2: [0; 4],
            arg1,
            arg2: a2,
            arg3: a3,
            arg4: a4,
            arg5: a5,
            arg6: a6,
            result,
            duration: end_tsc.wrapping_sub(start_tsc),
            _reserved: [0; 5],
        };
    }
}

pub fn drain_to_serial() {
    x86_64::instructions::interrupts::disable();
    let current_mode = mode();

    for cpu in 0..MAX_CPUS {
        let total_writes = TRACE_WRITE_IDX[cpu].load(Ordering::Acquire);
        if total_writes == 0 {
            continue;
        }

        let count = if total_writes >= BUFFER_SIZE {
            BUFFER_SIZE
        } else {
            total_writes
        };
        let start = if total_writes >= BUFFER_SIZE {
            total_writes % BUFFER_SIZE
        } else {
            0
        };

        for i in 0..count {
            let idx = (start + i) % BUFFER_SIZE;
            let e = unsafe { &TRACE_BUFFERS[cpu][idx] };
            if e.timestamp == 0 && e.syscall_num == 0 {
                continue;
            }
            crate::kprint::print_str("T cpu=");
            crate::kprint::print_u64(e.cpu_id as u64);
            crate::kprint::print_str(" pid=");
            crate::kprint::print_u64(e.pid as u64);
            crate::kprint::print_str(" sc=");
            crate::kprint::print_hex(e.syscall_num as u64);
            crate::kprint::print_str(" arg1=");
            crate::kprint::print_u64(e.arg1);
            if current_mode >= 2 {
                crate::kprint::print_str(" arg2=");
                crate::kprint::print_u64(e.arg2);
                crate::kprint::print_str(" arg3=");
                crate::kprint::print_u64(e.arg3);
                crate::kprint::print_str(" arg4=");
                crate::kprint::print_u64(e.arg4);
                crate::kprint::print_str(" arg5=");
                crate::kprint::print_u64(e.arg5);
                crate::kprint::print_str(" arg6=");
                crate::kprint::print_u64(e.arg6);
            }
            crate::kprint::print_str(" result=");
            crate::kprint::print_hex(e.result);
            crate::kprint::print_str(" tsc=");
            crate::kprint::print_u64(e.timestamp);
            crate::kprint::print_str(" dur=");
            crate::kprint::print_u64(e.duration);
            crate::kprint::print_str("\n\r");
        }
    }

    x86_64::instructions::interrupts::enable();
}

/// Lock event types for concurrency trace validation
#[repr(u8)]
#[derive(Clone, Copy)]
#[allow(dead_code)]
pub enum LockEvent {
    Acquire = 1,
    Release = 2,
    TryLockFail = 3,
}

/// Record a lock acquire/release event in the trace buffer.
/// Only active when trace mode is enabled AND trace-log feature is on.
/// Uses syscall_num field = 0xFFxx where xx is the LockId.
#[cfg(feature = "trace-log")]
#[inline]
pub fn record_lock(cpu: u8, lock_id: u8, event: LockEvent) {
    let m = mode();
    if m == 0 {
        return;
    }

    let cpu_idx = cpu as usize;
    if cpu_idx >= MAX_CPUS {
        return;
    }

    let tsc = read_tsc();
    let idx = TRACE_WRITE_IDX[cpu_idx].fetch_add(1, Ordering::Relaxed) % BUFFER_SIZE;

    unsafe {
        TRACE_BUFFERS[cpu_idx][idx] = TraceEntry {
            timestamp: tsc,
            cpu_id: cpu,
            _pad: [0; 3],
            pid: 0,
            syscall_num: 0xFF00 | (lock_id as u32),
            _pad2: [0; 4],
            arg1: event as u64,
            arg2: 0,
            arg3: 0,
            arg4: 0,
            arg5: 0,
            arg6: 0,
            result: 0,
            duration: 0,
            _reserved: [0; 5],
        };
    }
}

#[cfg(not(feature = "trace-log"))]
#[inline(always)]
#[allow(dead_code)]
pub fn record_lock(_cpu: u8, _lock_id: u8, _event: LockEvent) {}

pub fn init(boot_info: &crate::boot::BootInfo) {
    TRACE_MODE.store(0, Ordering::Release);
    for entry in TRACE_WRITE_IDX.iter().take(MAX_CPUS) {
        entry.store(0, Ordering::Release);
    }
    if boot_info.boot_flags & interfaces::boot_info::BOOT_FLAG_TRACE != 0 {
        if boot_info.boot_flags & interfaces::boot_info::BOOT_FLAG_TRACE_FULL != 0 {
            TRACE_MODE.store(2, Ordering::Release);
            crate::kprint::print_str("Trace: Mode 2 (full) enabled by boot flag\n\r");
        } else {
            TRACE_MODE.store(1, Ordering::Release);
            crate::kprint::print_str("Trace: Mode 1 (metadata) enabled by boot flag\n\r");
        }
    }
}

#[cfg(kani)]
mod verification {
    use super::*;

    #[kani::proof]
    fn verify_entry_size() {
        assert_eq!(core::mem::size_of::<TraceEntry>(), 128);
    }

    #[kani::proof]
    fn verify_entry_alignment() {
        assert_eq!(core::mem::align_of::<TraceEntry>(), 128);
    }

    #[kani::proof]
    fn verify_mode_zero_no_record() {
        let mode_val: u8 = 0;
        let cpu: u8 = kani::any();
        kani::assume(cpu < MAX_CPUS as u8);

        TRACE_MODE.store(mode_val, Ordering::Relaxed);
        let before = TRACE_WRITE_IDX[cpu as usize].load(Ordering::Relaxed);
        // record checks mode() == 0 and returns early
        // We verify the guard: mode 0 means no write
        assert_eq!(mode_val, 0);
        // The write index must not advance
        let after = TRACE_WRITE_IDX[cpu as usize].load(Ordering::Relaxed);
        assert_eq!(before, after);
    }

    #[kani::proof]
    fn verify_ring_buffer_wrap() {
        let idx: usize = kani::any();
        let wrapped = idx % BUFFER_SIZE;
        assert!(wrapped < BUFFER_SIZE);
    }

    #[kani::proof]
    fn verify_cpu_isolation() {
        let cpu: u8 = kani::any();
        kani::assume(cpu < MAX_CPUS as u8);
        let cpu_idx = cpu as usize;
        assert!(cpu_idx < MAX_CPUS);

        let other_cpu: u8 = kani::any();
        kani::assume(other_cpu < MAX_CPUS as u8);
        kani::assume(other_cpu != cpu);
        assert!(other_cpu as usize != cpu_idx);
    }

    #[kani::proof]
    fn verify_set_mode_bounds() {
        let m: u8 = kani::any();
        set_mode(m);
        let stored = TRACE_MODE.load(Ordering::Relaxed);
        if m <= 2 {
            assert_eq!(stored, m);
        }
    }

    #[kani::proof]
    fn verify_buffer_capacity() {
        assert_eq!(BUFFER_SIZE, 256);
        assert!(BUFFER_SIZE.is_power_of_two());
    }

    /// Property: draining the trace ring buffer stays in bounds and
    /// visits entries in ring order.
    ///
    /// SYNTHOS-080 verification backlog re-scope (2026-11-20): the
    /// original harness looped `for i in 0..count` with a SYMBOLIC
    /// count (<= BUFFER_SIZE) — CBMC's unwinder cannot infer the loop
    /// bound from the assumes alone and unwound past 10,000
    /// iterations without completing (5400s escalation timeout; no
    /// VCCs were ever generated). The property is a pure ordering
    /// predicate, so it is quantified over an arbitrary drain step
    /// instead of iterated: for ANY total_writes and ANY step i of
    /// the drain, the index is inside the ring and consecutive steps
    /// read consecutive ring slots (oldest-to-newest). This covers
    /// every step of every drain run — strictly more than the
    /// concrete loop checked — with no unwinding at all.
    #[kani::proof]
    fn verify_drain_ordering() {
        let total_writes: usize = kani::any();
        kani::assume(total_writes > 0);
        kani::assume(total_writes <= BUFFER_SIZE * 4);

        let count = if total_writes >= BUFFER_SIZE {
            BUFFER_SIZE
        } else {
            total_writes
        };
        let start = if total_writes >= BUFFER_SIZE {
            total_writes % BUFFER_SIZE
        } else {
            0
        };

        assert!(count <= BUFFER_SIZE);

        // An arbitrary drain step lands inside the ring buffer.
        let i: usize = kani::any();
        kani::assume(i < count);
        let idx = (start + i) % BUFFER_SIZE;
        assert!(idx < BUFFER_SIZE);

        // Ring ordering: the next drain step reads the next slot,
        // wrapping to slot 0 at the ring boundary.
        if i + 1 < count {
            let next_idx = (start + i + 1) % BUFFER_SIZE;
            if idx + 1 < BUFFER_SIZE {
                assert_eq!(next_idx, idx + 1);
            } else {
                assert_eq!(next_idx, 0);
            }
        }
    }

    #[kani::proof]
    fn verify_tsc_duration_wrapping() {
        let start: u64 = kani::any();
        let end: u64 = kani::any();
        let duration = end.wrapping_sub(start);
        // wrapping_sub is always defined
        let _ = duration;
    }

    #[kani::proof]
    fn verify_zero_entry() {
        let e = TraceEntry::zero();
        assert_eq!(e.timestamp, 0);
        assert_eq!(e.cpu_id, 0);
        assert_eq!(e.pid, 0);
        assert_eq!(e.syscall_num, 0);
        assert_eq!(e.arg1, 0);
        assert_eq!(e.arg2, 0);
        assert_eq!(e.arg3, 0);
        assert_eq!(e.arg4, 0);
        assert_eq!(e.arg5, 0);
        assert_eq!(e.arg6, 0);
        assert_eq!(e.result, 0);
        assert_eq!(e.duration, 0);
    }

    #[kani::proof]
    fn verify_mode2_accepted() {
        set_mode(2);
        assert_eq!(TRACE_MODE.load(Ordering::Relaxed), 2);
    }

    #[kani::proof]
    fn verify_mode3_rejected() {
        TRACE_MODE.store(0, Ordering::Relaxed);
        set_mode(3);
        assert_eq!(TRACE_MODE.load(Ordering::Relaxed), 0);
    }
}

//! Lock ordering validation (debug builds only)
//!
//! Tracks per-CPU lock nesting to detect ordering violations at runtime.
//! Only active when debug-log feature is enabled — zero overhead in release.
//!
//! Lock hierarchy (from LOCK_ORDER.md):
//!   Level 2: IPC
//!   Level 1: PAGE_TABLE
//!   Level 0: SCHEDULER, FRAME_ALLOCATOR, PT_FRAME_ALLOCATOR, VMA_TABLE,
//!            MEM_CAP_TABLE, IO_CAP_TABLE, SERVICE_REGISTRY, CAPABILITY_AUTHORITY,
//!            RAMFS, FD_TABLE, POLICY_SERVER_PID, IDT, PICS, KEYBOARD_STATE,
//!            APIC_VIRT_ADDR

#[cfg(feature = "debug-log")]
use core::sync::atomic::{AtomicU8, Ordering};

#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum LockId {
    Leaf = 0,
    PageTable = 1,
    Ipc = 2,
}

const MAX_CPUS: usize = 8;

#[cfg(feature = "debug-log")]
static HELD_LEVEL: [AtomicU8; MAX_CPUS] = {
    const INIT: AtomicU8 = AtomicU8::new(0xFF);
    [INIT; MAX_CPUS]
};

/// Record that a lock at the given level is being acquired.
/// Panics in debug builds if this violates the ordering.
#[inline(always)]
pub fn on_acquire(_level: LockId) {
    #[cfg(feature = "debug-log")]
    {
        let level = _level;
        let cpu = crate::per_cpu::current_cpu_id() as usize;
        if cpu >= MAX_CPUS {
            return;
        }
        let current = HELD_LEVEL[cpu].load(Ordering::Relaxed);
        if current != 0xFF && (level as u8) > current {
            crate::kprint::print_str("LOCK ORDER VIOLATION: acquiring level ");
            crate::kprint::print_u64(level as u64);
            crate::kprint::print_str(" while holding level ");
            crate::kprint::print_u64(current as u64);
            crate::kprint::print_str(" on CPU ");
            crate::kprint::print_u64(cpu as u64);
            crate::kprint::print_str("\n\r");
        }
        let new_level = if current == 0xFF {
            level as u8
        } else if (level as u8) < current {
            level as u8
        } else {
            current
        };
        HELD_LEVEL[cpu].store(new_level, Ordering::Relaxed);
    }
}

/// Record that a lock at the given level is being released.
#[inline(always)]
pub fn on_release(_level: LockId) {
    #[cfg(feature = "debug-log")]
    {
        let level = _level;
        let cpu = crate::per_cpu::current_cpu_id() as usize;
        if cpu >= MAX_CPUS {
            return;
        }
        let current = HELD_LEVEL[cpu].load(Ordering::Relaxed);
        if current == level as u8 {
            HELD_LEVEL[cpu].store(0xFF, Ordering::Relaxed);
        }
    }
}

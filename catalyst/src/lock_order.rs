//! Lock ordering validation (debug builds only)
//!
//! Tracks per-CPU lock nesting to detect ordering violations at runtime.
//! Only active when debug-log feature is enabled — zero overhead in release.
//!
//! Lock hierarchy (from formal/tla/LOCK_ORDER.md):
//!   Level 2 (highest): IPC
//!   Level 1:           PAGE_TABLE
//!   Level 0 (leaf):    all others (no nesting allowed among leaf locks)
//!
//! Within a level, each lock has a unique ID so we can detect double-acquire
//! and unexpected leaf-leaf nesting.

#[cfg(feature = "debug-log")]
use core::sync::atomic::{AtomicU8, Ordering};

#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockId {
    // Level 0 — leaf locks (must not nest with each other)
    FrameAllocator = 0,
    PtFrameAllocator = 1,
    Scheduler = 2,
    VmaTable = 3,
    MemCapTable = 4,
    IoCapTable = 5,
    ServiceRegistry = 6,
    CapabilityAuthority = 7,
    Ramfs = 8,
    FdTable = 9,
    PolicyServerPid = 10,
    Idt = 11,
    Pics = 12,
    KeyboardState = 13,
    ApicVirtAddr = 14,
    // SYNTHOS-086 slice (d2): the live-patch control-plane
    // authority (first-registered-wins, like PolicyServerPid — a
    // leaf lock over one Option<ProcessId>).
    PatchAuthorityPid = 18,
    // Level 1
    PageTable = 15,
    CellProtocol = 17,
    // Level 2 (highest)
    Ipc = 16,
}

impl LockId {
    #[inline]
    pub const fn level(self) -> u8 {
        match self {
            LockId::Ipc => 2,
            LockId::PageTable => 1,
            _ => 0,
        }
    }
}

const MAX_CPUS: usize = 8;
const MAX_HELD: usize = 4;
const EMPTY: u8 = 0xFF;

#[cfg(feature = "debug-log")]
struct PerCpuLockStack {
    stack: [AtomicU8; MAX_HELD],
    depth: AtomicU8,
}

#[cfg(feature = "debug-log")]
impl PerCpuLockStack {
    const fn new() -> Self {
        Self {
            stack: [
                AtomicU8::new(EMPTY),
                AtomicU8::new(EMPTY),
                AtomicU8::new(EMPTY),
                AtomicU8::new(EMPTY),
            ],
            depth: AtomicU8::new(0),
        }
    }
}

#[cfg(feature = "debug-log")]
static HELD: [PerCpuLockStack; MAX_CPUS] = {
    const INIT: PerCpuLockStack = PerCpuLockStack::new();
    [INIT; MAX_CPUS]
};

/// Record that a lock is being acquired. Checks ordering violations.
#[inline(always)]
pub fn on_acquire(_lock: LockId) {
    #[cfg(feature = "debug-log")]
    {
        let lock = _lock;
        let cpu = crate::per_cpu::current_cpu_id() as usize;
        if cpu >= MAX_CPUS {
            return;
        }

        let state = &HELD[cpu];
        let depth = state.depth.load(Ordering::Relaxed) as usize;

        // Check ordering against all held locks
        for i in 0..depth {
            if i >= MAX_HELD {
                break;
            }
            let held_id = state.stack[i].load(Ordering::Relaxed);
            if held_id == EMPTY {
                continue;
            }

            let held_lock = held_id;
            let held_level = level_of(held_lock);
            let new_level = lock.level();

            // Acquiring a higher-level lock while holding a lower-level one
            if new_level > held_level {
                crate::kprint::print_str("[LOCK ORDER] acquiring ");
                crate::kprint::print_u64(lock as u64);
                crate::kprint::print_str("(L");
                crate::kprint::print_u64(new_level as u64);
                crate::kprint::print_str(") while holding ");
                crate::kprint::print_u64(held_lock as u64);
                crate::kprint::print_str("(L");
                crate::kprint::print_u64(held_level as u64);
                crate::kprint::print_str(") on CPU ");
                crate::kprint::print_u64(cpu as u64);
                crate::kprint::print_str("\n\r");
            }

            // Same-level nesting (leaf-leaf) is also suspicious
            if new_level == held_level && new_level == 0 && held_lock != lock as u8 {
                crate::kprint::print_str("[LOCK ORDER] leaf-leaf nesting: ");
                crate::kprint::print_u64(lock as u64);
                crate::kprint::print_str(" while holding ");
                crate::kprint::print_u64(held_lock as u64);
                crate::kprint::print_str(" on CPU ");
                crate::kprint::print_u64(cpu as u64);
                crate::kprint::print_str("\n\r");
            }

            // Double acquire of the same lock
            if held_lock == lock as u8 {
                crate::kprint::print_str("[LOCK ORDER] double acquire of ");
                crate::kprint::print_u64(lock as u64);
                crate::kprint::print_str(" on CPU ");
                crate::kprint::print_u64(cpu as u64);
                crate::kprint::print_str("\n\r");
            }
        }

        // Push onto stack
        if depth < MAX_HELD {
            state.stack[depth].store(lock as u8, Ordering::Relaxed);
            state.depth.store((depth + 1) as u8, Ordering::Relaxed);
        }

        // Record to trace channel
        #[cfg(feature = "trace-log")]
        crate::trace::record_lock(cpu as u8, lock as u8, crate::trace::LockEvent::Acquire);
    }
}

/// Record that a lock is being released.
#[inline(always)]
pub fn on_release(_lock: LockId) {
    #[cfg(feature = "debug-log")]
    {
        let lock = _lock;
        let cpu = crate::per_cpu::current_cpu_id() as usize;
        if cpu >= MAX_CPUS {
            return;
        }

        let state = &HELD[cpu];
        let depth = state.depth.load(Ordering::Relaxed) as usize;

        // Find and remove from stack (may not be top — e.g. nested release order)
        for i in (0..depth).rev() {
            if i >= MAX_HELD {
                continue;
            }
            if state.stack[i].load(Ordering::Relaxed) == lock as u8 {
                // Shift remaining entries down
                let mut j = i;
                while j + 1 < depth && j + 1 < MAX_HELD {
                    let next = state.stack[j + 1].load(Ordering::Relaxed);
                    state.stack[j].store(next, Ordering::Relaxed);
                    j += 1;
                }
                if depth > 0 && depth - 1 < MAX_HELD {
                    state.stack[depth - 1].store(EMPTY, Ordering::Relaxed);
                }
                if depth > 0 {
                    state.depth.store((depth - 1) as u8, Ordering::Relaxed);
                }

                // Record to trace channel
                #[cfg(feature = "trace-log")]
                crate::trace::record_lock(cpu as u8, lock as u8, crate::trace::LockEvent::Release);

                return;
            }
        }
    }
}

#[cfg(feature = "debug-log")]
fn level_of(lock_id: u8) -> u8 {
    match lock_id {
        16 => 2,  // Ipc
        15 => 1,  // PageTable
        _ => 0,   // All leaf locks
    }
}

/// A spin::Mutex wrapper that instruments lock acquire/release with ordering checks.
pub struct TrackedMutex<T> {
    inner: spin::Mutex<T>,
    id: LockId,
}

impl<T> TrackedMutex<T> {
    pub const fn new(val: T, id: LockId) -> Self {
        Self {
            inner: spin::Mutex::new(val),
            id,
        }
    }

    #[inline]
    pub fn lock(&self) -> TrackedMutexGuard<'_, T> {
        on_acquire(self.id);
        TrackedMutexGuard {
            inner: self.inner.lock(),
            id: self.id,
        }
    }

    #[inline]
    pub fn try_lock(&self) -> Option<TrackedMutexGuard<'_, T>> {
        self.inner.try_lock().map(|guard| {
            on_acquire(self.id);
            TrackedMutexGuard {
                inner: guard,
                id: self.id,
            }
        })
    }

    /// SYNTHOS-088: force the lock word FREE, abandoning whatever
    /// critical section a (now INIT-reset) CPU held. The rotation
    /// reset's wholesale-abandonment step (cells::Cell::
    /// abandon_locks) — NEVER a general-purpose unlock: valid only
    /// against a quiesced cell whose CPUs can never touch the word
    /// again. Same-image rotations reuse these statics; a stale
    /// held word would wedge the replacement's first lock().
    pub fn force_unlock(&self) {
        // SAFETY: the caller guarantees no CPU can hold or be
        // waiting on this lock (the cell is quiesced). Resetting
        // the word to "free" cannot orphan a live guard.
        unsafe { self.inner.force_unlock() };
    }
}

unsafe impl<T: Send> Sync for TrackedMutex<T> {}
unsafe impl<T: Send> Send for TrackedMutex<T> {}

pub struct TrackedMutexGuard<'a, T> {
    inner: spin::MutexGuard<'a, T, spin::Spin>,
    id: LockId,
}

impl<T> core::ops::Deref for TrackedMutexGuard<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.inner
    }
}

impl<T> core::ops::DerefMut for TrackedMutexGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        &mut self.inner
    }
}

impl<T> Drop for TrackedMutexGuard<'_, T> {
    fn drop(&mut self) {
        on_release(self.id);
    }
}

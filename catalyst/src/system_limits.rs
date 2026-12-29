//! Boot-configurable system limits
//!
//! Initialized from BootInfo at kernel startup. Defaults applied
//! when BootInfo values are zero.
//!
//! Process limit (SYNTHOS-080): the effective process limit is a
//! boot-time decision, derived from managed RAM like a filesystem
//! creator sizing inodes from volume size. A compile-time hard cap
//! (256) sizes the static per-process tables; the effective limit is
//! clamped to it and enforced at the admission points
//! (scheduler::allocate_pid, Scheduler::register_process*).
//! The <= 1GB tier keeps the limit at exactly 64 — the historical
//! value — so small-memory boots (including the 1G QEMU CI) behave
//! identically to the compile-time-64 kernel.

use core::sync::atomic::{AtomicUsize, Ordering};

const DEFAULT_MAX_SHM_PAGES: usize = 2048;
const DEFAULT_MAX_FRAMES_PER_PROCESS: usize = 4096;

/// Historical default — also the floor of the derivation below.
const DEFAULT_MAX_PROCESSES: usize = 64;

/// Hard upper bound on the effective process limit: the capacity of
/// the boot-allocated runtime-length kernel tables (SYNTHOS-080
/// slice (b) — the compile-time cap is gone). ~7KB of tables per
/// process in the 16MB kernel_tables region.
pub fn hard_max_processes() -> usize {
    crate::kernel_tables::process_capacity(7 * 1024)
}

static MAX_SHM_PAGES: AtomicUsize = AtomicUsize::new(DEFAULT_MAX_SHM_PAGES);
static MAX_FRAMES_PER_PROCESS: AtomicUsize = AtomicUsize::new(DEFAULT_MAX_FRAMES_PER_PROCESS);
static MAX_PROCESSES: AtomicUsize = AtomicUsize::new(DEFAULT_MAX_PROCESSES);

/// Derive the effective process limit from managed RAM.
///
/// Deterministic policy (same hardware -> same limit, boots stay
/// reproducible for the verification workflow):
/// - <= 1 GB: 64 (the historical value — no behavioral change on
///   small machines, including the 1G QEMU CI boot)
/// - >  1 GB: 64 + 32 per additional GB, capped at the hard limit
///   (2 GB -> 96, 4 GB -> 160, >= 7 GB -> 256)
fn derive_max_processes() -> usize {
    let (free_frames, used_frames) = crate::memory::get_memory_stats();
    let total_bytes = (free_frames + used_frames) as u64 * catalyst_verified::PAGE_SIZE as u64;
    let gb = (total_bytes / (1024 * 1024 * 1024)) as usize;
    let hard_max = hard_max_processes();
    if gb <= 1 {
        DEFAULT_MAX_PROCESSES
    } else {
        let derived = DEFAULT_MAX_PROCESSES + 32 * (gb - 1);
        if derived > hard_max {
            hard_max
        } else {
            derived
        }
    }
}

pub fn init(boot_info: &interfaces::boot_info::BootInfo) {
    if boot_info.max_shm_pages > 0 {
        MAX_SHM_PAGES.store(boot_info.max_shm_pages as usize, Ordering::Relaxed);
    }
    if boot_info.max_frames_per_process > 0 {
        MAX_FRAMES_PER_PROCESS.store(boot_info.max_frames_per_process as usize, Ordering::Relaxed);
    }

    // Effective process limit: BootInfo override (mkfs -N equivalent)
    // or the hardware-derived default, always clamped to the hard cap
    // so the static per-process tables can never be overrun.
    let hard_max = hard_max_processes();
    let (limit, provenance) = if boot_info.max_processes > 0 {
        let requested = boot_info.max_processes as usize;
        let clamped = if requested > hard_max {
            hard_max
        } else {
            requested
        };
        (clamped, "overridden")
    } else {
        let derived = derive_max_processes();
        (
            if derived > hard_max {
                hard_max
            } else {
                derived
            },
            "derived from RAM",
        )
    };
    MAX_PROCESSES.store(limit, Ordering::Relaxed);

    log_info!("System limits: max_shm_pages=");
    crate::kprint::print_u64(max_shm_pages() as u64);
    log_info!(", max_frames_per_process=");
    crate::kprint::print_u64(max_frames_per_process() as u64);
    log_info!(", max_processes=");
    crate::kprint::print_u64(max_processes() as u64);
    log_info!(" (");
    log_info!(provenance);
    log_info!(")\n\r");
}

pub fn max_shm_pages() -> usize {
    MAX_SHM_PAGES.load(Ordering::Relaxed)
}

pub fn max_frames_per_process() -> usize {
    MAX_FRAMES_PER_PROCESS.load(Ordering::Relaxed)
}

/// Effective process limit for this boot (<= HARD_MAX_PROCESSES).
///
/// Enforced at PID allocation and process registration. Reads before
/// init() return the historical default (64).
pub fn max_processes() -> usize {
    let limit = MAX_PROCESSES.load(Ordering::Relaxed);
    if limit == 0 {
        DEFAULT_MAX_PROCESSES
    } else {
        limit
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hard_cap_bounds_derivation() {
        // The derivation can never exceed the hard cap.
        for gb in 1..=1024 {
            let total = (gb as u64) * 1024 * 1024 * 1024;
            let frames = (total / catalyst_verified::PAGE_SIZE as u64) as usize;
            // Mirror of derive_max_processes with synthetic stats:
            let derived = if gb <= 1 {
                DEFAULT_MAX_PROCESSES
            } else {
                let d = DEFAULT_MAX_PROCESSES + 32 * (gb - 1);
                let cap = hard_max_processes();
                if d > cap {
                    cap
                } else {
                    d
                }
            };
            let _ = frames;
            assert!(derived <= hard_max_processes());
            assert!(derived >= DEFAULT_MAX_PROCESSES);
        }
    }

    #[test]
    fn default_is_historical_64() {
        assert_eq!(DEFAULT_MAX_PROCESSES, 64);
        // Region capacity (SYNTHOS-085 slice (b): cell 0's 8MB grant,
        // ~7KB per process) — still far above DEFAULT + derivation headroom
        assert!(crate::kernel_tables::process_capacity(7 * 1024) > 1000);
    }
}

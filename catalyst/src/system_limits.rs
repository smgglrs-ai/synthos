//! Boot-configurable system limits
//!
//! Initialized from BootInfo at kernel startup. Defaults applied
//! when BootInfo values are zero.

use core::sync::atomic::{AtomicUsize, Ordering};

const DEFAULT_MAX_SHM_PAGES: usize = 2048;
const DEFAULT_MAX_FRAMES_PER_PROCESS: usize = 4096;

static MAX_SHM_PAGES: AtomicUsize = AtomicUsize::new(DEFAULT_MAX_SHM_PAGES);
static MAX_FRAMES_PER_PROCESS: AtomicUsize = AtomicUsize::new(DEFAULT_MAX_FRAMES_PER_PROCESS);

pub fn init(boot_info: &interfaces::boot_info::BootInfo) {
    if boot_info.max_shm_pages > 0 {
        MAX_SHM_PAGES.store(boot_info.max_shm_pages as usize, Ordering::Relaxed);
    }
    if boot_info.max_frames_per_process > 0 {
        MAX_FRAMES_PER_PROCESS.store(boot_info.max_frames_per_process as usize, Ordering::Relaxed);
    }

    log_info!("System limits: max_shm_pages=");
    crate::kprint::print_u64(max_shm_pages() as u64);
    log_info!(", max_frames_per_process=");
    crate::kprint::print_u64(max_frames_per_process() as u64);
    log_info!("\n\r");
}

pub fn max_shm_pages() -> usize {
    MAX_SHM_PAGES.load(Ordering::Relaxed)
}

pub fn max_frames_per_process() -> usize {
    MAX_FRAMES_PER_PROCESS.load(Ordering::Relaxed)
}

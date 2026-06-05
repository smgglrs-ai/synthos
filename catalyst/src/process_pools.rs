//! Per-process pool lifecycle — single entry point for init and cleanup
//!
//! Consolidates the 4 per-process typed pool subsystems (FD, VMA, memory
//! capabilities, IO capabilities) into single init/cleanup calls.
//! Process exit calls `cleanup` which performs apoptotic destruction of
//! all pools, returning backing pages to the frame allocator.

use catalyst_verified::ProcessId;

pub fn init(pid: ProcessId) {
    if let Err(_) = crate::ramfs::init_process_fds(pid) {
        log_error!("process_pools: FD init failed for PID ");
        crate::kprint::print_u64(pid.as_u64());
        log_error!("\n\r");
    }
    if let Err(_) = crate::vma::init_process_vmas(pid) {
        log_error!("process_pools: VMA init failed for PID ");
        crate::kprint::print_u64(pid.as_u64());
        log_error!("\n\r");
    }
    if let Err(_) = crate::ipc::init_process_mem_caps(pid) {
        log_error!("process_pools: mem cap init failed for PID ");
        crate::kprint::print_u64(pid.as_u64());
        log_error!("\n\r");
    }
    if let Err(_) = crate::ipc::init_process_io_caps(pid) {
        log_error!("process_pools: IO cap init failed for PID ");
        crate::kprint::print_u64(pid.as_u64());
        log_error!("\n\r");
    }
}

pub fn cleanup(pid: ProcessId) {
    crate::ramfs::cleanup_fds(pid);
    crate::vma::cleanup_vmas(pid);
    crate::ipc::cleanup_mem_caps(pid);
    crate::ipc::cleanup_io_caps(pid);
}

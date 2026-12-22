use super::numbers::*;
use catalyst_verified::ProcessId;

/// Common spawn logic: allocate PID, create page tables, load binary,
/// set up stack, register with IPC + scheduler.
fn spawn_from_bytes(program_data: &[u8]) -> u64 {
    let new_pid = match crate::scheduler::allocate_pid() {
        Some(pid) => pid,
        None => return ERR_OUT_OF_RESOURCES,
    };

    // BISECT-10: reservation reverted; original reclaim+clone.
    crate::scheduler::reclaim_dead_slot(new_pid);

    let process_cr3 = match unsafe { crate::paging::clone_page_tables_for_process() } {
        Ok(cr3) => cr3,
        Err(_) => return ERR_OUT_OF_RESOURCES,
    };

    if crate::scheduler::register_process_held(new_pid, process_cr3).is_err() {
        // SYNTHOS-086 slice (e)-rollback: registration failed — free
        // the freshly cloned PT tree immediately (it previously
        // leaked: nothing referenced it and the PID slot was never
        // taken, so the lazy reclaim could never see it).
        unsafe { crate::paging::free_process_page_tables(process_cr3); }
        return ERR_OUT_OF_RESOURCES;
    }

    // SYNTHOS-086 slice (e)-rollback: from here on the process is
    // REGISTERED — every failure below must abandon_failed_spawn
    // (a half-spawned entry used to leak: held-for-policy zombie,
    // PT frames, pool pages — found by the rollback gauntlet's
    // spawn retry under load).

    if crate::ipc::register_process(new_pid).is_err() {
        crate::serial_println!("SYS_SPAWN: Failed to register with IPC");
    }

    crate::process_pools::init(new_pid);

    if let Some(caller_pid) = crate::scheduler::current() {
        let parent_console = crate::scheduler::get_console_pid(caller_pid);
        crate::scheduler::set_console_pid(new_pid, parent_console);
    }

    if crate::ipc::grant_initial_capability(new_pid).is_err() {
        crate::serial_println!("SYS_SPAWN: Failed to grant capability");
    }

    match crate::loader::polymer::load_binary(program_data, new_pid, Some(process_cr3)) {
        Ok((entry_point, manifest_opt)) => {
            if let Some(manifest) = manifest_opt {
                crate::scheduler::set_security_label(new_pid, manifest.security_label);
                crate::scheduler::set_manifest(new_pid, manifest);
            }
            match crate::scheduler::allocate_user_stack(new_pid, entry_point) {
                Ok(()) => {
                    if let Some(policy_pid) = crate::ipc::get_policy_server_pid() {
                        if new_pid != policy_pid {
                            let mut msg = catalyst_verified::Message::new(
                                ProcessId::new(0), policy_pid,
                            );
                            msg.data[0] = 0x01; // SPAWN_NOTIFY
                            msg.data[1..9].copy_from_slice(&new_pid.as_u64().to_le_bytes());
                            msg.len = 9;
                            let cap = catalyst_verified::Capability::new(
                                ProcessId::new(0), policy_pid,
                            );
                            let _ = crate::ipc::send(msg, &cap);
                        } else {
                            // SYNTHOS-088 RECOVERY: the policy server
                            // itself is auto-approved here — CLEAR the
                            // hold flag (held=true on a RUNNING process
                            // breaks the held invariant; see main.rs's
                            // boot-load unblock).
                            crate::scheduler::set_held_for_policy(new_pid, false);
                            let _ = crate::scheduler::unblock(new_pid);
                        }
                    } else {
                        // SYNTHOS-088 RECOVERY: same auto-approve
                        // flag-clear (no PolicyServer yet).
                        crate::scheduler::set_held_for_policy(new_pid, false);
                        let _ = crate::scheduler::unblock(new_pid);
                    }
                    new_pid.as_u64()
                }
                Err(_) => {
                    crate::scheduler::abandon_failed_spawn(new_pid);
                    ERR_OUT_OF_RESOURCES
                }
            }
        }
        Err(_) => {
            crate::scheduler::abandon_failed_spawn(new_pid);
            ERR_OUT_OF_RESOURCES
        }
    }
}

/// SYS_SPAWN — spawn from boot info program table (by index)
pub fn sys_spawn(program_index: u64) -> u64 {
    let _caller = match crate::scheduler::current() {
        Some(pid) => pid,
        None => return ERR_INVALID_ARGUMENT,
    };

    let boot_info = unsafe {
        let ptr = crate::BOOT_INFO;
        if ptr.is_null() {
            return ERR_OUT_OF_RESOURCES;
        }
        &*ptr
    };

    let idx = program_index as usize;
    if idx >= boot_info.program_count as usize {
        return ERR_INVALID_ARGUMENT;
    }

    let program_info = &boot_info.programs[idx];
    if program_info.phys_addr == 0 || program_info.size == 0 {
        return ERR_INVALID_ARGUMENT;
    }

    log_info!("Loading Polymer binary...\n\r");

    let program_data = unsafe {
        core::slice::from_raw_parts(
            crate::paging::phys_to_virt(program_info.phys_addr as usize) as *const u8,
            program_info.size as usize,
        )
    };

    let result = spawn_from_bytes(program_data);
    if result < ERR_INVALID_ARGUMENT {
        log_info!("SYS_SPAWN: Created PID ");
        crate::kprint::print_u64(result);
        log_info!(" from program ");
        crate::kprint::print_u64(idx as u64);
        log_info!("\n\r");
    }
    result
}

/// SYS_SPAWN_DATA — spawn from a .poly binary in the caller's memory
///
/// Arguments:
/// - arg1: data_ptr — pointer to .poly binary in user space
/// - arg2: data_len — size in bytes
///
/// Returns: new PID on success, error code on failure
pub fn sys_spawn_data(data_ptr: u64, data_len: u64) -> u64 {
    let _caller = match crate::scheduler::current() {
        Some(pid) => pid,
        None => return ERR_INVALID_ARGUMENT,
    };

    if data_ptr == 0 || data_len == 0 || data_len > 4 * 1024 * 1024 {
        return ERR_INVALID_ARGUMENT;
    }

    const USER_SPACE_MAX: u64 = 0x0000_8000_0000_0000;
    if data_ptr.checked_add(data_len).map_or(true, |end| end >= USER_SPACE_MAX) {
        return ERR_INVALID_ARGUMENT;
    }

    log_info!("SYS_SPAWN_DATA: ");
    crate::kprint::print_u64(data_len);
    log_info!(" bytes\n\r");

    // Copy binary into identity-mapped physical pages before spawn_from_bytes
    // switches CR3. The user pointer becomes invalid after the page table switch.
    let len = data_len as usize;
    let num_pages = (len + 4095) / 4096;

    let phys_base = match crate::memory::allocate_contiguous_frames(num_pages) {
        Ok(addr) => addr.as_usize() as u64,
        Err(_) => return ERR_OUT_OF_RESOURCES,
    };

    unsafe {
        core::ptr::copy_nonoverlapping(
            data_ptr as *const u8,
            phys_base as *mut u8,
            len,
        );
    }

    // NOTE (SYNTHOS-080 slice (m) regression fix): phys_base here is a
    // USER VIRTUAL address (the caller's buffer), NOT a physical one —
    // pre-(m) it worked via the identity coincidence (offset 0); do NOT
    // window it. The kernel reads the caller's memory through the
    // current CR3, where the vaddr is valid.
    let program_data = unsafe {
        core::slice::from_raw_parts(phys_base as *const u8, len)
    };

    let result = spawn_from_bytes(program_data);

    // Free the temporary pages
    for i in 0..num_pages {
        let addr = catalyst_verified::PhysAddr::new((phys_base as usize) + i * 4096);
        unsafe { crate::memory::free_frame(addr); }
    }

    result
}

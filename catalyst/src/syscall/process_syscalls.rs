//! Process Syscalls
//!
//! - SYS_SPAWN: Create a new process from BootInfo program table

use super::numbers::*;
use catalyst_verified::ProcessId;

/// SYS_SPAWN - Spawn a new process from a BootInfo program entry
///
/// Arguments:
/// - arg1: program index in BootInfo.programs[] (0-based)
///
/// Returns: new PID on success, or error code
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
        crate::serial_println!("SYS_SPAWN: Program index {} out of range (count={})",
            idx, boot_info.program_count);
        return ERR_INVALID_ARGUMENT;
    }

    let program_info = &boot_info.programs[idx];
    if program_info.phys_addr == 0 || program_info.size == 0 {
        return ERR_INVALID_ARGUMENT;
    }

    // Allocate a new PID
    let new_pid = match crate::scheduler::allocate_pid() {
        Some(pid) => pid,
        None => {
            crate::serial_println!("SYS_SPAWN: No free PIDs");
            return ERR_OUT_OF_RESOURCES;
        }
    };

    // Create per-process page tables
    let process_cr3 = match unsafe { crate::paging::clone_page_tables_for_process() } {
        Ok(cr3) => cr3,
        Err(_) => {
            crate::serial_println!("SYS_SPAWN: Failed to create page tables");
            return ERR_OUT_OF_RESOURCES;
        }
    };

    // Always register as held to prevent scheduling before context is set up
    let register_result = crate::scheduler::register_process_held(new_pid, process_cr3);
    if let Err(e) = register_result {
        crate::serial_println!("SYS_SPAWN: Failed to register: {}", e);
        return ERR_OUT_OF_RESOURCES;
    }

    // Register with IPC
    if crate::ipc::register_process(new_pid).is_err() {
        crate::serial_println!("SYS_SPAWN: Failed to register with IPC");
    }

    crate::process_pools::init(new_pid);

    // Grant initial memory capability
    if crate::ipc::grant_initial_capability(new_pid).is_err() {
        crate::serial_println!("SYS_SPAWN: Failed to grant capability");
    }

    // Load binary from physical memory
    let program_data = unsafe {
        core::slice::from_raw_parts(
            program_info.phys_addr as *const u8,
            program_info.size as usize,
        )
    };

    match crate::loader::polymer::load_binary(program_data, new_pid, Some(process_cr3)) {
        Ok((entry_point, manifest_opt)) => {
            if let Some(manifest) = manifest_opt {
                crate::scheduler::set_manifest(new_pid, manifest);
            }
            match crate::scheduler::allocate_user_stack(new_pid, entry_point) {
                Ok(()) => {
                    log_info!("SYS_SPAWN: Created PID ");
                    crate::kprint::print_u64(new_pid.as_u64());
                    log_info!(" from program ");
                    crate::kprint::print_u64(idx as u64);
                    log_info!("\n\r");

                    if let Some(policy_pid) = crate::ipc::get_policy_server_pid() {
                        if new_pid != policy_pid {
                            // Notify PolicyServer — process stays held until approved
                            let mut msg = catalyst_verified::Message::new(
                                ProcessId::new(0), policy_pid,
                            );
                            msg.data[0] = 0x01; // SPAWN_NOTIFY
                            msg.data[1..9].copy_from_slice(&new_pid.as_u64().to_le_bytes());
                            msg.len = 9;
                            let cap = catalyst_verified::Capability::new(
                                ProcessId::new(0), policy_pid,
                            );
                            let _ = crate::ipc::send(&msg, &cap);

                            log_info!("SYS_SPAWN: Held PID ");
                            crate::kprint::print_u64(new_pid.as_u64());
                            log_info!(" for PolicyServer\n\r");
                        } else {
                            let _ = crate::scheduler::unblock(new_pid);
                        }
                    } else {
                        let _ = crate::scheduler::unblock(new_pid);
                    }

                    new_pid.as_u64()
                }
                Err(_) => ERR_OUT_OF_RESOURCES,
            }
        }
        Err(_) => ERR_OUT_OF_RESOURCES,
    }
}

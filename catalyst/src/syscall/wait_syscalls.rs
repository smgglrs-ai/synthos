//! SYS_WAIT_EVENTS — multiplexed event wait
//!
//! Blocks a process until any of its declared event sources (IPC, IRQ) fires.
//! In deterministic mode, returns the highest-priority ready event.

use super::numbers::ERR_INVALID_ARGUMENT;
use crate::scheduler::{
    WaitEventKind, WaitEventResult, WaitEventSource, WaitEventsState, WaitMode, MAX_WAIT_SOURCES,
};
use catalyst_verified::ProcessId;

/// SYS_WAIT_EVENTS (0x75)
///
/// arg1 (rdi): pointer to EventSource array (8 bytes each)
/// arg2 (rsi): count of event sources (1..=8)
/// arg3 (rdx): mode (0=deterministic, 1=best-effort)
/// arg4 (r10): pointer to WaitResult output (16 bytes)
pub fn sys_wait_events(src_ptr: u64, count: u64, mode: u64, result_ptr: u64) -> u64 {
    let pid = match crate::scheduler::current() {
        Some(p) => p,
        None => return ERR_INVALID_ARGUMENT,
    };

    // On re-entry after wakeup, check if a fired event was recorded
    if let Some((result, saved_result_ptr)) = crate::scheduler::take_fired_event(pid) {
        write_result(saved_result_ptr, &result);
        return 0;
    }

    if count == 0 || count > MAX_WAIT_SOURCES as u64 {
        return ERR_INVALID_ARGUMENT;
    }
    if src_ptr == 0 || src_ptr > 0x7FFF_FFFF_FFFF {
        return ERR_INVALID_ARGUMENT;
    }
    if result_ptr == 0 || result_ptr > 0x7FFF_FFFF_FFFF {
        return ERR_INVALID_ARGUMENT;
    }

    let wait_mode = match mode {
        0 => WaitMode::Deterministic,
        1 => WaitMode::BestEffort,
        _ => return ERR_INVALID_ARGUMENT,
    };

    // Parse event sources from user space
    let mut wait = WaitEventsState::new();
    wait.source_count = count as u8;
    wait.mode = wait_mode;
    for i in 0..count as usize {
        let entry_ptr = (src_ptr + i as u64 * 8) as *const u8;
        unsafe {
            let kind = match core::ptr::read(entry_ptr) {
                1 => WaitEventKind::Ipc,
                2 => WaitEventKind::Irq,
                _ => return ERR_INVALID_ARGUMENT,
            };
            let priority = core::ptr::read(entry_ptr.add(1));
            let mut param_bytes = [0u8; 8];
            core::ptr::copy_nonoverlapping(entry_ptr.add(2), param_bytes.as_mut_ptr(), 6);
            let param = u64::from_le_bytes(param_bytes);

            wait.sources[i] = WaitEventSource {
                kind,
                priority,
                param,
            };
        }
    }

    // Phase 1: Check if any event is already ready (non-blocking scan)
    if let Some(result) = scan_ready(&wait, pid) {
        write_result(result_ptr, &result);
        return 0;
    }

    // SYNTHOS-088 (multi-AP cells): install the re-entry context
    // BEFORE the block (see sys_receive's comment) — the block
    // inside install_wait_and_block makes this process
    // requeueable; the sibling core can resume it before a
    // post-block save finishes.
    //
    // Save context for re-entry: on wakeup, syscall re-executes,
    // hits the take_fired_event check at the top, and returns.
    unsafe {
        let mut ctx = crate::scheduler::ProcessContext::new(
            catalyst_verified::VirtAddr::new(0),
            catalyst_verified::VirtAddr::new(0),
        );
        super::handler::save_user_context_to(&mut ctx);
        ctx.rip = super::handler::user_return_rip() - 2;
        crate::scheduler::update_context(pid, ctx);
    }

    // Phase 2: Nothing ready — save result_ptr and block
    wait.result_ptr = result_ptr;
    if let Err(_) = crate::scheduler::install_wait_and_block(pid, wait) {
        return ERR_INVALID_ARGUMENT;
    }

    // SYNTHOS-088: pivot STRAIGHT to the idle path — the
    // block above already made this process requeueable, and
    // every instruction still executed on its kernel stack is a
    // window the sibling core can smash by resuming it. The
    // pivot happens inside idle_wait_for_switch before any
    // further stack use; the idle loop schedules immediately.
    crate::scheduler::idle_wait_for_switch()
}

/// Scan all event sources for ready events (non-blocking).
fn scan_ready(wait: &WaitEventsState, pid: ProcessId) -> Option<WaitEventResult> {
    let mut best: Option<(WaitEventResult, u8)> = None;

    for i in 0..wait.source_count as usize {
        let src = &wait.sources[i];
        let ready = match src.kind {
            WaitEventKind::Ipc => crate::ipc::has_pending_message(pid),
            WaitEventKind::Irq => {
                crate::interrupts::has_pending_irq_for_vector(pid, src.param as u8)
            }
            WaitEventKind::None => false,
        };

        if ready {
            let result = WaitEventResult {
                kind: src.kind,
                param: src.param,
            };

            match wait.mode {
                WaitMode::BestEffort => return Some(result),
                WaitMode::Deterministic => {
                    if best.is_none() || src.priority < best.unwrap().1 {
                        best = Some((result, src.priority));
                    }
                }
            }
        }
    }

    best.map(|(r, _)| r)
}

fn write_result(result_ptr: u64, result: &WaitEventResult) {
    unsafe {
        let ptr = result_ptr as *mut u8;
        core::ptr::write(ptr, result.kind as u8);
        core::ptr::write_bytes(ptr.add(1), 0, 7);
        core::ptr::write(ptr.add(8) as *mut u64, result.param);
    }
}

//! IRQ Forwarding Syscalls
//!
//! Implements user-space interrupt handling:
//! - SYS_IRQ_REGISTER: Register current process for an IRQ vector
//! - SYS_IRQ_ACK: Acknowledge an interrupt (re-enable delivery)

use super::numbers::*;

pub fn sys_irq_register(vector: u64) -> u64 {
    let pid = match crate::scheduler::current() {
        Some(pid) => pid,
        None => return ERR_INVALID_ARGUMENT,
    };

    if vector > 255 {
        return ERR_INVALID_ARGUMENT;
    }

    match crate::interrupts::register_irq_forward(vector as u8, pid) {
        Ok(()) => {
            crate::serial_println!("SYS_IRQ_REGISTER: PID {} registered for vector {}",
                pid.as_u64(), vector);
            crate::interrupts::unmask_pic_irq(vector as u8);
            0
        }
        Err(_) => ERR_OUT_OF_RESOURCES,
    }
}

pub fn sys_irq_ack(vector: u64) -> u64 {
    let pid = match crate::scheduler::current() {
        Some(pid) => pid,
        None => return ERR_INVALID_ARGUMENT,
    };

    if vector > 255 {
        return ERR_INVALID_ARGUMENT;
    }

    crate::interrupts::ack_irq_forward(vector as u8, pid);
    0
}

/// SYS_IRQ_WAIT - Check for pending IRQ notification
///
/// Returns the IRQ vector if pending, or yields and re-checks on next schedule.
/// The caller should loop on this syscall until an IRQ is received.
pub fn sys_irq_wait() -> u64 {
    let pid = match crate::scheduler::current() {
        Some(pid) => pid,
        None => return ERR_INVALID_ARGUMENT,
    };

    // Check if there's a pending IRQ
    if let Some(vector) = crate::interrupts::has_pending_irq(pid) {
        return vector as u64;
    }

    // No pending IRQ — yield to give other processes a chance, then
    // re-execute the syscall on next schedule via saved context.
    unsafe {
        let mut ctx = crate::scheduler::ProcessContext::new(
            catalyst_verified::VirtAddr::new(0),
            catalyst_verified::VirtAddr::new(0),
        );
        super::handler::save_user_context_to(&mut ctx);
        ctx.rip = super::handler::user_return_rip() - 2;
        crate::scheduler::update_context(pid, ctx);
    }

    crate::scheduler::yield_current();
    match crate::scheduler::schedule() {
        catalyst_verified::SchedulerDecision::SwitchTo(next) => {
            unsafe { crate::scheduler::perform_context_switch(None, next) }
        }
        _ => crate::scheduler::idle_wait_for_switch(),
    }
}

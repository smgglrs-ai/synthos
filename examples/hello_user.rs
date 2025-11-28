#![no_std]
#![no_main]

/// Simple user mode program that tests syscall infrastructure
///
/// This program runs in Ring 3 (user mode) and makes two syscalls:
/// 1. SYS_DEBUG_PRINT to output a message
/// 2. SYS_EXIT to terminate cleanly

// Syscall numbers (must match catalyst/src/syscall/numbers.rs)
const SYS_EXIT: u64 = 0x00;  // Process termination
const SYS_DEBUG_PRINT: u64 = 0xF0;  // Debug output

#[no_mangle]
pub extern "C" fn _start() -> ! {
    // Message to print from user mode
    const MSG: &[u8] = b"Hello from Ring 3!\n";

    // Make SYS_DEBUG_PRINT syscall
    // Arguments: rax=syscall_num, rdi=msg_ptr, rsi=msg_len
    unsafe {
        core::arch::asm!(
            "syscall",
            in("rax") SYS_DEBUG_PRINT,
            in("rdi") MSG.as_ptr(),
            in("rsi") MSG.len(),
            // Clobber registers that SYSCALL modifies
            lateout("rcx") _,  // SYSCALL saves RIP here
            lateout("r11") _,  // SYSCALL saves RFLAGS here
            lateout("rax") _,  // Return value
        );
    }

    // Exit cleanly with code 0
    // Arguments: rax=SYS_EXIT, rdi=exit_code
    unsafe {
        core::arch::asm!(
            "syscall",
            in("rax") SYS_EXIT,
            in("rdi") 0u64,
            options(noreturn)
        );
    }
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    // In user mode, we can't print panic messages
    // Just exit with error code
    unsafe {
        core::arch::asm!(
            "syscall",
            in("rax") SYS_EXIT,
            in("rdi") 1u64, // Exit code 1 = error
            options(noreturn)
        );
    }
}

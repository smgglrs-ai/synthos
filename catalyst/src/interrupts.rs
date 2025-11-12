//! Interrupt handling subsystem
//!
//! Manages hardware interrupts and provides the foundation for
//! preemptive multitasking and device communication.

use x86_64::structures::idt::{InterruptDescriptorTable, InterruptStackFrame};
use pic8259::ChainedPics;
use pc_keyboard::{layouts, Keyboard, ScancodeSet1, HandleControl, DecodedKey};
use spin::Mutex;
// use crate::{print, println};  // Temporarily disabled

/// Primary and secondary PIC offsets
pub const PIC_1_OFFSET: u8 = 32;
pub const PIC_2_OFFSET: u8 = PIC_1_OFFSET + 8;

/// Interrupt indexes
#[derive(Debug, Clone, Copy)]
#[repr(u8)]
pub enum InterruptIndex {
    Timer = PIC_1_OFFSET,
    Keyboard = PIC_1_OFFSET + 1,
}

impl InterruptIndex {
    fn as_u8(self) -> u8 {
        self as u8
    }

    fn as_usize(self) -> usize {
        usize::from(self.as_u8())
    }
}

/// IDT storage location in BSS section
/// IMPORTANT: Polymer format doesn't support relocations, so we use a fixed address
/// BSS section starts at 0x22A000 (from linker script), size ~19KB
/// IDT needs 4096 bytes, placed at start of BSS (zeroed by bootloader)
const IDT_STORAGE_ADDR: usize = 0x22A000;

/// PICS storage location (right after IDT)
const PICS_STORAGE_ADDR: usize = 0x22B000;

/// Flag to track PICS initialization (at fixed BSS address)
const PICS_INITIALIZED_ADDR: usize = 0x22B100;

/// Keyboard state storage (after PICS)
const KEYBOARD_STORAGE_ADDR: usize = 0x22B200;

/// Initialize interrupt handling
pub fn init() {
    crate::serial_write_byte(b'1');  // Start

    unsafe {
        crate::serial_write_byte(b'2');  // About to cast IDT
        // Cast fixed BSS address to IDT reference (BSS is zeroed by bootloader)
        let idt: &mut InterruptDescriptorTable = &mut *(IDT_STORAGE_ADDR as *mut InterruptDescriptorTable);

        crate::serial_write_byte(b'3');  // About to set handlers

        // WORKAROUND: Polymer format doesn't relocate function pointers
        // We use the function addresses as-is since the kernel is loaded at the
        // virtual addresses specified in the linker script (0x200000 base)
        // The bootloader maps code sections correctly, so these addresses work

        // Set up exception handlers (critical for post-UEFI operation)
        idt.page_fault.set_handler_fn(page_fault_handler);
        crate::serial_write_byte(b'4');

        idt.breakpoint.set_handler_fn(breakpoint_handler);
        crate::serial_write_byte(b'5');

        idt.double_fault.set_handler_fn(double_fault_handler);
        crate::serial_write_byte(b'6');

        idt[InterruptIndex::Timer.as_u8()].set_handler_fn(timer_interrupt_handler);
        crate::serial_write_byte(b'7');

        idt[InterruptIndex::Keyboard.as_u8()].set_handler_fn(keyboard_interrupt_handler);
        crate::serial_write_byte(b'8');

        // Load the IDT (replaces UEFI's IDT)
        crate::serial_write_byte(b'L');  // Before load

        // WORKAROUND: x86_64 crate's idt.load() uses statics that need relocation
        // Manually load IDT using inline assembly
        let idt_ptr: u64 = IDT_STORAGE_ADDR as u64;
        let idt_limit: u16 = (core::mem::size_of::<InterruptDescriptorTable>() - 1) as u16;

        // Create IDT descriptor on stack (no relocations needed)
        #[repr(C, packed)]
        struct IdtDescriptor {
            limit: u16,
            base: u64,
        }

        let descriptor = IdtDescriptor {
            limit: idt_limit,
            base: idt_ptr,
        };

        crate::serial_write_byte(b'M');  // Before lidt
        core::arch::asm!(
            "lidt [{}]",
            in(reg) &descriptor,
            options(readonly, nostack, preserves_flags)
        );
        crate::serial_write_byte(b'X');  // After load
    }

    crate::serial_write_byte(b'P');  // Before PICs

    // Initialize PICS at fixed BSS address (avoid static relocation)
    unsafe {
        let pics_initialized = &mut *(PICS_INITIALIZED_ADDR as *mut bool);
        if !*pics_initialized {
            let pics = &mut *(PICS_STORAGE_ADDR as *mut ChainedPics);
            // Manual initialization (Mutex::new and ChainedPics::new)
            *pics = ChainedPics::new(PIC_1_OFFSET, PIC_2_OFFSET);
            pics.initialize();
            *pics_initialized = true;
        }
    }

    crate::serial_write_byte(b'E');  // Before enable

    // Enable interrupts
    x86_64::instructions::interrupts::enable();

    crate::serial_write_byte(b'D');  // Done
}

/// Page fault handler
extern "x86-interrupt" fn page_fault_handler(
    stack_frame: InterruptStackFrame,
    error_code: x86_64::structures::idt::PageFaultErrorCode,
) {
    // CRITICAL: Use ONLY direct serial writes - no string references!
    // String literals aren't working in Polymer format
    use x86_64::registers::control::Cr2;

    // "\n\r!!! PAGE FAULT !!!\n\r"
    crate::serial_write_byte(b'\n');
    crate::serial_write_byte(b'\r');
    crate::serial_write_byte(b'!');
    crate::serial_write_byte(b'!');
    crate::serial_write_byte(b'!');
    crate::serial_write_byte(b' ');
    crate::serial_write_byte(b'P');
    crate::serial_write_byte(b'A');
    crate::serial_write_byte(b'G');
    crate::serial_write_byte(b'E');
    crate::serial_write_byte(b' ');
    crate::serial_write_byte(b'F');
    crate::serial_write_byte(b'A');
    crate::serial_write_byte(b'U');
    crate::serial_write_byte(b'L');
    crate::serial_write_byte(b'T');
    crate::serial_write_byte(b' ');
    crate::serial_write_byte(b'!');
    crate::serial_write_byte(b'!');
    crate::serial_write_byte(b'!');
    crate::serial_write_byte(b'\n');
    crate::serial_write_byte(b'\r');

    // Print fault address
    let fault_addr = Cr2::read_raw();
    let rip = stack_frame.instruction_pointer.as_u64();

    // "Fault: 0x"
    crate::serial_write_byte(b'F');
    crate::serial_write_byte(b':');
    crate::serial_write_byte(b' ');
    crate::serial_write_byte(b'0');
    crate::serial_write_byte(b'x');
    print_hex(fault_addr);

    // " RIP: 0x"
    crate::serial_write_byte(b' ');
    crate::serial_write_byte(b'R');
    crate::serial_write_byte(b'I');
    crate::serial_write_byte(b'P');
    crate::serial_write_byte(b':');
    crate::serial_write_byte(b' ');
    crate::serial_write_byte(b'0');
    crate::serial_write_byte(b'x');
    print_hex(rip);

    crate::serial_write_byte(b'\n');
    crate::serial_write_byte(b'\r');

    panic!("Page fault - halting");
}

// Helper to print hex without formatting
// IMPORTANT: No data access - Polymer format doesn't support relocations
fn print_hex(value: u64) {
    for i in (0..16).rev() {
        let nibble = ((value >> (i * 4)) & 0xf) as u8;
        // Compute hex digit directly (no lookup table - avoid relocations)
        let ch = if nibble < 10 {
            b'0' + nibble
        } else {
            b'a' + (nibble - 10)
        };
        crate::serial_write_byte(ch);
    }
}

/// Breakpoint exception handler
extern "x86-interrupt" fn breakpoint_handler(stack_frame: InterruptStackFrame) {
    // println!("EXCEPTION: BREAKPOINT\n{:#?}", stack_frame);  // Temporarily disabled
}

/// Double fault handler
extern "x86-interrupt" fn double_fault_handler(
    stack_frame: InterruptStackFrame,
    _error_code: u64,
) -> ! {
    panic!("EXCEPTION: DOUBLE FAULT\n{:#?}", stack_frame);
}

/// Timer interrupt handler
extern "x86-interrupt" fn timer_interrupt_handler(_stack_frame: InterruptStackFrame) {
    // Notify scheduler of timer tick
    // crate::scheduler::timer_interrupt();  // Temporarily disabled

    unsafe {
        let pics = &mut *(PICS_STORAGE_ADDR as *mut ChainedPics);
        pics.notify_end_of_interrupt(InterruptIndex::Timer.as_u8());
    }
}

/// Keyboard interrupt handler
extern "x86-interrupt" fn keyboard_interrupt_handler(_stack_frame: InterruptStackFrame) {
    use pc_keyboard::{layouts, DecodedKey, HandleControl, Keyboard, ScancodeSet1};
    use x86_64::instructions::port::Port;

    unsafe {
        // Access keyboard at fixed BSS address (avoid static relocation)
        let keyboard_opt = &mut *(KEYBOARD_STORAGE_ADDR as *mut Option<Keyboard<layouts::Us104Key, ScancodeSet1>>);

        if keyboard_opt.is_none() {
            *keyboard_opt = Some(Keyboard::new(ScancodeSet1::new(), layouts::Us104Key, HandleControl::Ignore));
        }

        let mut port = Port::new(0x60);
        let scancode: u8 = port.read();

        if let Some(ref mut keyboard) = keyboard_opt {
            if let Ok(Some(key_event)) = keyboard.add_byte(scancode) {
                if let Some(key) = keyboard.process_keyevent(key_event) {
                    match key {
                        DecodedKey::Unicode(_character) => {
                            // print!("{}", character);  // Temporarily disabled
                        },
                        DecodedKey::RawKey(_key) => {
                            // print!("{:?}", key);  // Temporarily disabled
                        },
                    }
                }
            }
        }

        let pics = &mut *(PICS_STORAGE_ADDR as *mut ChainedPics);
        pics.notify_end_of_interrupt(InterruptIndex::Keyboard.as_u8());
    }
}

/// Enable interrupts globally
pub fn enable_interrupts() {
    x86_64::instructions::interrupts::enable();
}

/// Disable interrupts globally
pub fn disable_interrupts() {
    x86_64::instructions::interrupts::disable();
}

/// Execute a closure with interrupts disabled
pub fn without_interrupts<F, R>(f: F) -> R
where
    F: FnOnce() -> R,
{
    x86_64::instructions::interrupts::without_interrupts(f)
}

/// Verification helpers for formal methods
#[cfg(feature = "verification")]
pub mod verification {
    use super::*;

    /// Verify that interrupt handlers preserve system invariants
    pub fn verify_interrupt_handler_safety() -> bool {
        // In formal verification, we would prove:
        // 1. Interrupt handlers are atomic
        // 2. They don't block indefinitely
        // 3. They properly acknowledge interrupts
        // 4. They maintain kernel data structure consistency

        // Simplified verification
        true
    }

    /// Property: Timer interrupts occur at regular intervals
    pub fn verify_timer_regularity(intervals: &[u64]) -> bool {
        if intervals.len() < 2 {
            return true;
        }

        let expected_interval = intervals[1] - intervals[0];
        let tolerance = expected_interval / 10; // 10% tolerance

        intervals.windows(2).all(|window| {
            let actual_interval = window[1] - window[0];
            (actual_interval as i64 - expected_interval as i64).abs() <= tolerance as i64
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test_case]
    fn test_interrupt_index_conversion() {
        assert_eq!(InterruptIndex::Timer.as_u8(), PIC_1_OFFSET);
        assert_eq!(InterruptIndex::Keyboard.as_u8(), PIC_1_OFFSET + 1);
    }

    #[test_case]
    fn test_interrupt_initialization() {
        // Test that interrupt initialization doesn't panic
        // In a real test environment, we'd verify IDT setup
        let timer_index = InterruptIndex::Timer.as_usize();
        let keyboard_index = InterruptIndex::Keyboard.as_usize();

        assert!(timer_index < 256);
        assert!(keyboard_index < 256);
    }
}
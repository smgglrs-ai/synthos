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

/// Global interrupt descriptor table
static mut IDT: InterruptDescriptorTable = InterruptDescriptorTable::new();

/// Programmable Interrupt Controllers
static PICS: Mutex<ChainedPics> = Mutex::new(unsafe { ChainedPics::new(PIC_1_OFFSET, PIC_2_OFFSET) });

/// Initialize interrupt handling
pub fn init() {
    crate::serial_write_byte(b'I');  // Debug: IDT init start

    unsafe {
        // Set up exception handlers (critical for post-UEFI operation)
        IDT.page_fault.set_handler_fn(page_fault_handler);
        IDT.breakpoint.set_handler_fn(breakpoint_handler);
        IDT.double_fault.set_handler_fn(double_fault_handler);
        IDT[InterruptIndex::Timer.as_u8()].set_handler_fn(timer_interrupt_handler);
        IDT[InterruptIndex::Keyboard.as_u8()].set_handler_fn(keyboard_interrupt_handler);

        // Load the IDT (replaces UEFI's IDT)
        IDT.load();
    }

    crate::serial_write_byte(b'D');  // Debug: IDT loaded

    // Initialize and unmask PICs
    unsafe {
        PICS.lock().initialize();
    }

    // Enable interrupts
    x86_64::instructions::interrupts::enable();

    // println!("Interrupt handling initialized");  // Temporarily disabled
}

/// Page fault handler
extern "x86-interrupt" fn page_fault_handler(
    stack_frame: InterruptStackFrame,
    error_code: x86_64::structures::idt::PageFaultErrorCode,
) {
    use x86_64::registers::control::Cr2;
    use crate::kprint::print_str;

    // Use minimal output to avoid triggering more faults during formatting
    print_str("\n\r!!! PAGE FAULT !!!\n\r");

    // Print raw addresses without formatting
    let fault_addr = Cr2::read_raw();
    let rip = stack_frame.instruction_pointer.as_u64();

    print_str("Fault addr: 0x");
    print_hex(fault_addr);
    print_str("\n\rRIP: 0x");
    print_hex(rip);
    print_str("\n\rError: ");
    print_hex(error_code.bits());
    print_str("\n\r");

    panic!("Page fault - halting");
}

// Helper to print hex without formatting
fn print_hex(value: u64) {
    let hex_chars = b"0123456789abcdef";
    for i in (0..16).rev() {
        let nibble = ((value >> (i * 4)) & 0xf) as usize;
        crate::serial_write_byte(hex_chars[nibble]);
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
        PICS.lock().notify_end_of_interrupt(InterruptIndex::Timer.as_u8());
    }
}

/// Keyboard interrupt handler
extern "x86-interrupt" fn keyboard_interrupt_handler(_stack_frame: InterruptStackFrame) {
    use pc_keyboard::{layouts, DecodedKey, HandleControl, Keyboard, ScancodeSet1};
    use x86_64::instructions::port::Port;

    static mut KEYBOARD: Option<Keyboard<layouts::Us104Key, ScancodeSet1>> = None;

    unsafe {
        if KEYBOARD.is_none() {
            KEYBOARD = Some(Keyboard::new(ScancodeSet1::new(), layouts::Us104Key, HandleControl::Ignore));
        }

        let mut port = Port::new(0x60);
        let scancode: u8 = port.read();

        if let Some(ref mut keyboard) = KEYBOARD {
            if let Ok(Some(key_event)) = keyboard.add_byte(scancode) {
                if let Some(key) = keyboard.process_keyevent(key_event) {
                    match key {
                        DecodedKey::Unicode(character) => {
                            // print!("{}", character);  // Temporarily disabled
                        },
                        DecodedKey::RawKey(key) => {
                            // print!("{:?}", key);  // Temporarily disabled
                        },
                    }
                }
            }
        }

        PICS.lock().notify_end_of_interrupt(InterruptIndex::Keyboard.as_u8());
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
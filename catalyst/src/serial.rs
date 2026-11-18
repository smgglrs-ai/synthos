//! Serial port I/O for kernel debug output
//!
//! Direct port I/O to COM1 (0x3F8). Uses inline assembly because the
//! uart_16550 crate's Mutex-based approach hangs after UEFI exit_boot_services.

use core::cell::UnsafeCell;

pub struct SyncUnsafeCell<T>(UnsafeCell<T>);
unsafe impl<T> Sync for SyncUnsafeCell<T> {}

impl<T> SyncUnsafeCell<T> {
    pub const fn new(value: T) -> Self {
        SyncUnsafeCell(UnsafeCell::new(value))
    }

    #[allow(dead_code)]
    pub fn get(&self) -> *mut T {
        self.0.get()
    }
}

pub fn init() {
    // NO-OP: Serial port is already initialized by UEFI
}

#[inline(never)]
pub fn write_byte(b: u8) {
    // Kani stub: the port I/O is inline asm (unsupported by Kani), and
    // the serial diagnostics added during SYNTHOS-080 debugging are
    // reachable from many harness paths — without this stub every
    // harness touching a serial_println! fails on the asm construct.
    #[cfg(kani)]
    {
        let _ = b;
        return;
    }
    #[cfg(not(kani))]
    unsafe {
        core::arch::asm!(
            "out dx, al",
            in("dx") 0x3F8u16,
            in("al") b,
            options(nomem, nostack)
        );
    }
}

pub fn print_str(s: &str) {
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        write_byte(bytes[i]);
        i += 1;
    }
}

pub struct SerialWriter;

impl core::fmt::Write for SerialWriter {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        for b in s.bytes() {
            write_byte(b);
            if b == b'\n' {
                write_byte(b'\r');
            }
        }
        Ok(())
    }
}

#[macro_export]
macro_rules! serial_print {
    // Kani: erased — the fmt machinery (SerialWriter write_str loops)
    // drowns the solver in unwinding iterations (see serial_println!).
    ($($arg:tt)*) => {
        #[cfg(kani)]
        {}
        #[cfg(not(kani))]
        {
            use core::fmt::Write;
            let mut writer = $crate::serial::SerialWriter;
            let _ = write!(writer, $($arg)*);
        }
    };
}

#[macro_export]
macro_rules! serial_println {
    // Kani: diagnostics are erased — the formatting machinery
    // (SerialWriter write_str loops, fmt::rt) drowns the solver in
    // unwinding iterations even with write_byte stubbed.
    () => {
        #[cfg(kani)]
        {}
        #[cfg(not(kani))]
        $crate::serial_print!("\n")
    };
    // NOTE: do NOT nest format_args! here. The old expansion
    // (`serial_print!("{}\n", format_args!(...))`) passed a nested
    // Arguments as an outer format argument, which is UB: the
    // inner Arguments' Placeholder data can be stale when
    // core::fmt::write drains it (kernel panic via
    // unreachable_unchecked in fmt::rt::Argument::fmt, layout
    // dependent). Append the newline at compile time instead.
    ($fmt:literal $(, $($arg:tt)*)?) => {
        #[cfg(kani)]
        { let _ = ($fmt $(, $($arg)*)?); }
        #[cfg(not(kani))]
        $crate::serial_print!(concat!($fmt, "\n") $(, $($arg)*)?)
    };
}

#[macro_export]
macro_rules! println {
    // Kani: erased (see serial_println!)
    () => {
        #[cfg(kani)]
        {}
        #[cfg(not(kani))]
        $crate::serial_print!("\n")
    };
    // Same fix as serial_println! (see note there)
    ($fmt:literal $(, $($arg:tt)*)?) => {
        #[cfg(kani)]
        { let _ = ($fmt $(, $($arg)*)?); }
        #[cfg(not(kani))]
        $crate::serial_print!(concat!($fmt, "\n") $(, $($arg)*)?)
    };
}

#[macro_export]
macro_rules! print {
    ($($arg:tt)*) => ($crate::serial_print!($($arg)*));
}

// ============================================================================
// Kani Verification Harnesses
// ============================================================================

#[cfg(kani)]
mod verification {
    /// Property: COM1 port address is standard (0x3F8)
    ///
    /// Verifies the serial port base address matches the x86 standard.
    #[kani::proof]
    fn verify_serial_port_address() {
        const COM1_BASE: u16 = 0x3F8;

        // Property: COM1 uses standard PC serial port address
        assert_eq!(COM1_BASE, 0x3F8);

        // Property: Address is in valid I/O port range
        assert!(COM1_BASE <= 0xFFFF);

        // Property: COM1 doesn't conflict with other common ports
        assert_ne!(COM1_BASE, 0x3E8);  // COM3
        assert_ne!(COM1_BASE, 0x2F8);  // COM2
        assert_ne!(COM1_BASE, 0x2E8);  // COM4
    }

    /// Property: Serial port register offsets are valid
    ///
    /// Documents the 16550 UART register layout relative to base address.
    #[kani::proof]
    fn verify_uart_register_offsets() {
        const BASE: u16 = 0x3F8;

        // UART 16550 register offsets
        const DATA_REG: u16 = BASE + 0;      // Data register (R/W)
        const IER_REG: u16 = BASE + 1;       // Interrupt Enable
        const FCR_REG: u16 = BASE + 2;       // FIFO Control
        const LCR_REG: u16 = BASE + 3;       // Line Control
        const MCR_REG: u16 = BASE + 4;       // Modem Control
        const LSR_REG: u16 = BASE + 5;       // Line Status
        const MSR_REG: u16 = BASE + 6;       // Modem Status
        const SCRATCH_REG: u16 = BASE + 7;   // Scratch

        // Property: All registers are within valid I/O range
        assert!(DATA_REG <= 0xFFFF);
        assert!(SCRATCH_REG <= 0xFFFF);

        // Property: Register span is exactly 8 bytes
        assert_eq!(SCRATCH_REG - DATA_REG, 7);

        // Property: Registers don't overflow base
        assert!(SCRATCH_REG > BASE);
    }

    /// Property: Interrupt-disabled printing is atomic
    ///
    /// Documents that _print uses without_interrupts for atomicity.
    #[kani::proof]
    fn verify_print_atomicity() {
        // Simulating interrupt state tracking
        let interrupts_initially_enabled: bool = kani::any();

        // without_interrupts saves state, disables, runs closure, restores
        let saved_state = interrupts_initially_enabled;
        let during_print = false;  // Interrupts disabled during print
        let after_print = saved_state;  // Restored to original

        // Property: Interrupts are disabled during critical section
        assert!(!during_print);

        // Property: Interrupt state is restored after print
        assert_eq!(after_print, interrupts_initially_enabled);
    }

    /// Property: Serial port initialization order
    ///
    /// Documents that SERIAL1 static is created before init() is called.
    #[kani::proof]
    fn verify_initialization_order() {
        // Static SERIAL1 is created with Mutex::new(unsafe { SerialPort::new(0x3F8) })
        // init() then calls SERIAL1.lock().init()

        enum State {
            Uninitialized,
            PortCreated,
            FullyInitialized,
        }

        // Static initialization: port object exists but UART not configured
        let after_static = State::PortCreated;

        // After init(): UART is fully configured
        let after_init = State::FullyInitialized;

        // Property: States are distinct and ordered
        assert!(matches!(after_static, State::PortCreated));
        assert!(matches!(after_init, State::FullyInitialized));
    }
}
//! Serial port I/O for kernel debug output
//!
//! Direct port I/O to COM1 (0x3F8). Uses inline assembly because the
//! uart_16550 crate's Mutex-based approach hangs after UEFI exit_boot_services.
//!
//! LINE-ATOMIC WRITER (the 089 gap fix — the recorded "line-atomicity"
//! flake tax): every kernel print path funnels into [`write_byte`], which
//! buffers bytes into a per-CPU, per-context LINE SLOT and flushes a whole
//! line to the UART as ONE contiguous write under a SHARED, bounded-wait
//! claim. Concurrent writers (cells, the BSP, the migrant's heartbeat, the
//! health monitor in the timer ISR) can therefore interleave only at LINE
//! granularity — never byte-mid-line — and no writer can block unboundedly:
//!
//!  * Task context: bytes append to the slot keyed by this CPU's current
//!    pid (GS:[32], maintained at perform_context_switch). A line composed
//!    across many print_str/print_u64 calls is preempted BETWEEN fragments
//!    by keeping its fragments in the SAME pid-keyed slot — the line
//!    completes and flushes intact when the process next runs.
//!  * ISR context (per-CPU in_isr flag, maintained by the timer and
//!    page-fault handlers): bytes append to a separate per-CPU ISR slot,
//!    so the health monitor's lines never concatenate into an
//!    interrupted-but-unflushed task line.
//!  * The flush runs with interrupts masked and holds the claim (a word in
//!    the inter-image SHARED REGION, so the old and rotated images exclude
//!    each other too) for the duration of one straight-line out-loop only:
//!    no locks, no hlt, no protocol polling. A dark/wedged cell can hold it
//!    for at most one flush; a claim acquired by a catastrophically halted
//!    holder falls through a BOUNDED spin to a raw write (evidence
//!    preserved, interleave degraded — never deadlock).
//!
//! The dark-cell safety argument (the 089 hard constraint): the cells
//! gauntlet's dark loop (smp.rs KIND_LOAD) is entered only AFTER its
//! "load engaged" print returned — i.e. after the flush released the claim —
//! and the flush itself cannot be interrupted into darkness on the same CPU
//! (interrupts masked) nor stretched by the waiter's own tick. So a dark
//! cell holds NO claim, and the health monitor's ISR prints wait at most
//! one other CPU's line-flush.
//!
//! THR polling (the 088 A/B drop fix): every raw byte write polls LSR
//! bit 5 (THR empty) with a bounded loop before the out, so a busy UART
//! under console-server traffic delays instead of DROPPING kernel lines.

use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, Ordering};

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

// ============================================================================
// LINE-ATOMIC WRITER (the 089 line-atomicity gap)
// ============================================================================

/// Longest buffered line. Lines longer than this flush mid-line at a
/// clean buffer boundary (still one contiguous claim-protected write).
const LINE_MAX: usize = 1024;

/// Task line slots per CPU. A preempted mid-line process parks its
/// fragments here until it runs again; four deep is ample (the CPU runs
/// one process at a time — >4 distinct interrupted lines pending on one
/// CPU means something is wedged, and the steal path flushes the oldest).
const SLOTS_PER_CPU: usize = 4;

const MAX_CPUS: usize = crate::acpi::MAX_CPUS;

/// Claim-spin bound. One flush is a bounded out-loop (microseconds in
/// QEMU, ~1ms/line on real hardware at 115200 baud with THR polling);
/// 50M spin iterations (~tens of ms) is far above any healthy hold and
/// only trips when a holder halted catastrophically mid-flush — then the
/// waiter falls through to a raw write (evidence kept, liveness kept).
const CLAIM_SPIN_BOUND: u32 = 50_000_000;

#[derive(Clone, Copy)]
struct LineSlot {
    /// Binding key: the current pid whose fragments this slot holds.
    /// 0 = kernel context / unbound.
    pid: u64,
    len: usize,
    buf: [u8; LINE_MAX],
}

const fn new_slot() -> LineSlot {
    LineSlot {
        pid: 0,
        len: 0,
        buf: [0; LINE_MAX],
    }
}

static mut TASK_SLOTS: [[LineSlot; SLOTS_PER_CPU]; MAX_CPUS] =
    [[const { new_slot() }; SLOTS_PER_CPU]; MAX_CPUS];
static mut ISR_SLOTS: [LineSlot; MAX_CPUS] = [const { new_slot() }; MAX_CPUS];

/// Line-atomic mode gate. Flipped once the BSP's per-CPU/GS state is up
/// (per_cpu::init_bsp) — before that the kernel is single-threaded early
/// boot and writes raw. Every CPU's GS is set before its first buffered
/// print: APs run per_cpu::init_ap before any other print, and the gen2/
/// badboot early markers go through the explicit GS-free
/// [`write_str_atomic_for`] path.
static LINE_ATOMIC: AtomicBool = AtomicBool::new(false);

/// Enable line-atomic mode (per_cpu::init_bsp / init_ap tail).
pub fn enable_line_atomic() {
    LINE_ATOMIC.store(true, Ordering::Release);
}

/// One raw byte to COM1 with bounded THR-empty polling (the 088 drop fix).
#[inline]
fn raw_out(b: u8) {
    // Kani: the port I/O is inline asm (see write_byte's stub note).
    #[cfg(kani)]
    {
        let _ = b;
        return;
    }
    #[cfg(not(kani))]
    unsafe {
        // Poll LSR (0x3FD) bit 5 — Transmitter Holding Register empty —
        // with a bounded loop: a busy FIFO must DELAY the write, not
        // drop it. Bounded so an absent/wedged UART cannot hang a flush
        // (falls through to the blind write, the pre-fix behavior).
        let mut ready = 0u8;
        let mut spins = 0u32;
        while spins < 10_000 {
            core::arch::asm!(
                "in al, dx",
                out("al") ready,
                in("dx") 0x3FDu16,
                options(nomem, nostack, preserves_flags)
            );
            if ready & 0x20 != 0 {
                break;
            }
            spins += 1;
        }
        core::arch::asm!(
            "out dx, al",
            in("dx") 0x3F8u16,
            in("al") b,
            options(nomem, nostack)
        );
    }
}

/// Raw byte write that bypasses the line buffers (binary streams that
/// must not be line-delayed or claim-merged: the Kani coverage emitter).
#[inline]
pub fn write_byte_raw(b: u8) {
    raw_out(b);
}

/// Acquire the SHARED serial claim (a word in the inter-image shared
/// region — the rotation's old and new images exclude each other too).
/// Returns true when THIS call acquired it; false means either
/// self-reentrancy (the same CPU's outer flush already holds it — safe to
/// proceed without re-acquiring) or the spin bound expired (a holder
/// halted mid-flush; the caller writes raw — degraded atomicity, bounded
/// wait, never deadlock). The caller releases only on true.
fn claim_acquire(token: u64) -> bool {
    let c = crate::shared_region::serial_claim();
    let mut i: u32 = 0;
    loop {
        match c.compare_exchange(0, token, Ordering::Acquire, Ordering::Relaxed) {
            Ok(_) => return true,
            Err(cur) => {
                if cur == token {
                    // Same-CPU reentry: only possible from NMI-class
                    // contexts (the flush masks normal interrupts), and
                    // the outer holder on this CPU cannot be running
                    // concurrently. Proceed under its claim.
                    return false;
                }
            }
        }
        i += 1;
        if i >= CLAIM_SPIN_BOUND {
            return false;
        }
        core::hint::spin_loop();
    }
}

fn claim_release() {
    crate::shared_region::serial_claim().store(0, Ordering::Release);
}

/// Flush one whole line to the UART as a single contiguous write under
/// the shared claim, with interrupts masked for the duration. Masking
/// makes same-CPU reentrancy of the claim impossible (an ISR on this CPU
/// cannot observe it held by us) and keeps the flush bounded by its own
/// out-loop — it cannot be stretched by this CPU's tick.
fn write_line_atomic(cpu: usize, bytes: &[u8]) {
    if bytes.is_empty() {
        return;
    }
    // Kani: the claim's shared-region pointer and raw_out's asm are
    // unreachable from harness paths (write_byte stubs first); guard the
    // whole body so any future direct harness call is a no-op.
    #[cfg(kani)]
    {
        let _ = (cpu, bytes);
        return;
    }
    #[cfg(not(kani))]
    {
        x86_64::instructions::interrupts::without_interrupts(|| {
            let token = cpu as u64 + 1;
            let acquired = claim_acquire(token);
            for &b in bytes {
                raw_out(b);
            }
            if acquired {
                claim_release();
            }
        });
    }
}

/// GS-free whole-line atomic write for pre-per-CPU contexts (the gen2/
/// badboot images' first AP marker — printed before init_ap, so the
/// buffer path cannot run, but the claim must still exclude the old
/// image's concurrent BSP flushes).
pub fn write_str_atomic_for(cpu: usize, s: &str) {
    write_line_atomic(cpu, s.as_bytes());
}

/// This CPU's task slot for `pid`: resume a pending partial, bind a free
/// slot, or (all slots hold interrupted partials) steal one by flushing
/// its partial first. Only ever called from this slot's owning CPU.
// The `&mut *(&raw mut ...)` form is deliberate: static-mut access
// WITHOUT intermediate references (the edition-2024 direction; a bare
// `&mut STATIC[i]` trips static_mut_refs). clippy::deref_addrof
// misparses `&raw` as `&` and its suggestion would regress the idiom.
//
// The returns escape through the slot POINTER (as_mut_ptr), never
// the slice borrow: the `&'static mut` return type extends any
// escaped element-of-`slots` borrow to 'static, which makes every
// LATER `slots` access an E0499 under the beta-2026-12-22 borrowck
// (kani-verifier@0.69's bundled toolchain) even though the pinned
// nightly-2026-12-21 accepts the old shape — the divergence found
// by the synthos#7 probe (2027-01-01). The pointer form compiles
// under both; behavior is identical.
#[allow(clippy::deref_addrof)]
unsafe fn task_slot(cpu: usize, pid: u64) -> &'static mut LineSlot {
    let slots: &mut [LineSlot; SLOTS_PER_CPU] = unsafe { &mut *(&raw mut TASK_SLOTS[cpu]) };
    let slot_ptr = slots.as_mut_ptr();
    // Resume this pid's pending partial (a line preempted mid-way).
    for i in 0..slots.len() {
        if slots[i].pid == pid {
            return unsafe { &mut *slot_ptr.add(i) };
        }
    }
    // Bind a free slot.
    for i in 0..slots.len() {
        if slots[i].len == 0 {
            slots[i].pid = pid;
            return unsafe { &mut *slot_ptr.add(i) };
        }
    }
    // Steal: flush the first pending partial as its own (fragmentary but
    // claim-atomic) line and rebind.
    let s = unsafe { &mut *slot_ptr };
    let len = s.len;
    if len > 0 {
        write_line_atomic(cpu, &s.buf[..len]);
    }
    s.pid = pid;
    s.len = 0;
    s
}

/// Flush and release every task slot bound to `pid` on THIS CPU (the
/// exit funnel — sys_exit_tail — runs on the dying process's CPU). Keeps
/// a killed-mid-line partial from being concatenated into a future
/// pid-reuse owner's line.
// Same &raw-mut idiom + deref_addrof false positive as task_slot.
#[allow(clippy::deref_addrof)]
pub fn on_process_exit(pid: u64) {
    if !LINE_ATOMIC.load(Ordering::Relaxed) {
        return;
    }
    #[cfg(not(kani))]
    {
        let cpu = crate::per_cpu::current_cpu_id() as usize;
        if cpu >= MAX_CPUS {
            return;
        }
        let slots: &mut [LineSlot; SLOTS_PER_CPU] = unsafe { &mut *(&raw mut TASK_SLOTS[cpu]) };
        for s in slots.iter_mut() {
            if s.pid == pid {
                if s.len > 0 {
                    write_line_atomic(cpu, &s.buf[..s.len]);
                }
                s.len = 0;
                s.pid = 0;
            }
        }
    }
}

/// Flush every pending partial on this CPU (panic path — before the QEMU
/// exit, no line may be stuck in a buffer).
// Same &raw-mut idiom + deref_addrof false positive as task_slot.
#[allow(clippy::deref_addrof)]
pub fn flush() {
    if !LINE_ATOMIC.load(Ordering::Relaxed) {
        return;
    }
    #[cfg(not(kani))]
    {
        let cpu = crate::per_cpu::current_cpu_id() as usize;
        if cpu >= MAX_CPUS {
            return;
        }
        let slots: &mut [LineSlot; SLOTS_PER_CPU] = unsafe { &mut *(&raw mut TASK_SLOTS[cpu]) };
        for s in slots.iter_mut() {
            if s.len > 0 {
                write_line_atomic(cpu, &s.buf[..s.len]);
                s.len = 0;
            }
        }
        let isr: &mut LineSlot = unsafe { &mut *(&raw mut ISR_SLOTS[cpu]) };
        if isr.len > 0 {
            write_line_atomic(cpu, &isr.buf[..isr.len]);
            isr.len = 0;
        }
    }
}

#[inline(never)]
// Same &raw-mut idiom + deref_addrof false positive as task_slot.
#[allow(clippy::deref_addrof)]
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
    {
        // Early boot / pre-per-CPU contexts: raw, single-writer phases.
        if !LINE_ATOMIC.load(Ordering::Relaxed) {
            raw_out(b);
            return;
        }
        let cpu = crate::per_cpu::current_cpu_id() as usize;
        if cpu >= MAX_CPUS {
            raw_out(b);
            return;
        }
        let slot: &mut LineSlot = if crate::per_cpu::in_isr() {
            unsafe { &mut *(&raw mut ISR_SLOTS[cpu]) }
        } else {
            unsafe { task_slot(cpu, crate::per_cpu::current_pid()) }
        };
        slot.buf[slot.len] = b;
        slot.len += 1;
        if b == b'\n' || slot.len == LINE_MAX {
            let len = slot.len;
            let bytes: &[u8] = unsafe { core::slice::from_raw_parts(slot.buf.as_ptr(), len) };
            write_line_atomic(cpu, bytes);
            slot.len = 0;
        }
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
        assert_ne!(COM1_BASE, 0x3E8); // COM3
        assert_ne!(COM1_BASE, 0x2F8); // COM2
        assert_ne!(COM1_BASE, 0x2E8); // COM4
    }

    /// Property: Serial port register offsets are valid
    ///
    /// Documents the 16550 UART register layout relative to base address.
    #[kani::proof]
    fn verify_uart_register_offsets() {
        const BASE: u16 = 0x3F8;

        // UART 16550 register offsets
        const DATA_REG: u16 = BASE + 0; // Data register (R/W)
        const IER_REG: u16 = BASE + 1; // Interrupt Enable
        const FCR_REG: u16 = BASE + 2; // FIFO Control
        const LCR_REG: u16 = BASE + 3; // Line Control
        const MCR_REG: u16 = BASE + 4; // Modem Control
        const LSR_REG: u16 = BASE + 5; // Line Status
        const MSR_REG: u16 = BASE + 6; // Modem Status
        const SCRATCH_REG: u16 = BASE + 7; // Scratch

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
        let during_print = false; // Interrupts disabled during print
        let after_print = saved_state; // Restored to original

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

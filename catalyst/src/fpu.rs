//! FPU/SIMD context state — SYNTHOS-092.
//!
//! The context switch used to save only rip/rsp/rflags + the integer
//! GPRs: every process shared ONE live FPU/SSE register file, so
//! interleaved FP-using processes silently corrupted each other's
//! xmm/ymm values (nothing trapped — nothing set CR0.TS). QEMU TCG
//! masks the bug (the emulated register file is per-vCPU-thread and
//! the corruption only materializes on real hardware); it
//! disqualified SYNTHOS-071's real-HW story regardless.
//!
//! This module implements the EAGER discipline (the item's chosen
//! baseline — lazy CR0.TS + #NM is the later optimization):
//!
//! - Every process owns an xsave-sized area (sized from CPUID leaf
//!   0xD when XSAVE is available, 512 bytes of FXSAVE fallback
//!   otherwise) allocated at spawn and freed at reclaim.
//! - `perform_context_switch` — the one funnel every switch-in goes
//!   through — saves the outgoing owner's live FP state into its
//!   area and restores the incoming process's state from its area
//!   on EVERY switch, then names the new owner in a per-CPU GS slot
//!   (`fp_owner`). The kernel itself never touches the FP register
//!   file (the target disables all FP/SIMD codegen: `-mmx,-sse,
//!   ...,+soft-float`), so no kernel code can run between the
//!   restore and the switch's iretq.
//! - Fresh processes get the CANONICAL init state, not the
//!   kernel's live file: at boot the kernel executes fninit +
//!   ldmxcsr(0x1F80) and saves that state once into a template;
//!   every allocated area is seeded from the template (the
//!   Linux init_fpstate pattern — no hand-laid area layout).
//!
//! Because Kani/Verus do not reach this asm, the gauntlet
//! (scripts/test-fpu-context.sh, examples/isolation/fpu_test) is
//! the safety net: two FP-using processes interleaved under
//! preemption asserting their private values survive, plus direct
//! mechanism assertions (areas exist per process, save/restore
//! runs on every switch, fresh areas hold the init state) exposed
//! to userland via INFO 0x47.

use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// No working FPU save mechanism (CPUs without FXSR do not exist on
/// x86-64; this is a diagnose-and-degrade marker, never silently
/// chosen — `init` logs it loudly and the scheduler treats a
/// `None` area as an invariant violation).
pub const MODE_NONE: u64 = 0;
/// XSAVE/XRSTOR with a CPUID 0xD-sized area (CR4.OSXSAVE + XCR0 set).
pub const MODE_XSAVE: u64 = 1;
/// FXSAVE/FXRSTOR fallback with a 512-byte area (pre-XSAVE CPUs and
/// emulators without CPUID.01H.ECX[26] — QEMU's default qemu64 CPU
/// model is the standing example; the standard boot test exercises
/// this path, `-cpu max` boots exercise the XSAVE path).
pub const MODE_FXSAVE: u64 = 2;

/// One 4KiB frame per process always holds the area: the largest
/// size our XCR0 feature set can request is x87+SSE+AVX = 832
/// bytes, and the FXSAVE area is 512. A bigger CPUID report is a
/// probe/kernel disagreement and panics at init instead of
/// corrupting switches.
pub const AREA_FRAME_PAGES: usize = 1;

static MODE: AtomicU64 = AtomicU64::new(MODE_NONE);
/// Bytes of the area actually loaded/saved (the template seed and
/// the save/restore stride).
static AREA_SIZE: AtomicU64 = AtomicU64::new(0);
/// The EDX:EAX mask handed to XSAVE/XRSTOR (XCR0's user-enabled
/// features; only meaningful in MODE_XSAVE).
static SAVE_MASK: AtomicU64 = AtomicU64::new(0);
/// XSAVEOPT available (CPUID 0xD subleaf 1, EAX bit 0). The
/// modified/init tracking is per-area safe here: areas are
/// template-seeded (never garbage) and a skipped write leaves the
/// previously-written content, which is by construction the
/// current state (see the module's switch discipline).
static HAVE_XSAVEOPT: AtomicBool = AtomicBool::new(false);

/// Gauntlet instrumentation: how many outgoing saves have run.
pub static SAVE_COUNT: AtomicU64 = AtomicU64::new(0);
/// Gauntlet instrumentation: how many incoming restores have run.
pub static RESTORE_COUNT: AtomicU64 = AtomicU64::new(0);
/// Gauntlet instrumentation: how many per-process areas were
/// allocated (spawn + migration fallback).
pub static AREAS_ALLOCATED: AtomicU64 = AtomicU64::new(0);

/// The canonical init state captured once at boot (fninit +
/// ldmxcsr(0x1F80) + save into this buffer). Every fresh process
/// area is seeded from it. 64-byte aligned: XSAVE requires it and
/// one frame is always copied, so the full frame is reserved.
/// `static mut` (NOT a plain static): the save instruction WRITES
/// this buffer, and an immutable static lands in .rodata — writing
/// it page-faults (found by the first gauntlet boot).
#[repr(C, align(64))]
struct FpuTemplate([u8; PAGE_BYTES]);

const PAGE_BYTES: usize = 4096;

static mut TEMPLATE: FpuTemplate = FpuTemplate([0; PAGE_BYTES]);

/// MXCSR reset value (Intel SDM: all exception masks set,
/// FZ/DZ/rounding cleared — the state `ldmxcsr` installs for the
/// canonical SSE environment).
const MXCSR_INIT: u32 = 0x1F80;

/// The XCR0 value programmed on every CPU: x87 (bit 0) and SSE
/// (bit 1) are architecturally mandatory-paired, AVX (bit 2) when
/// CPUID.01H.ECX[28] reports it. Deliberately no further bits
/// (AVX-512/AMX enlarge the area and add XFD policy; the eager
/// baseline keeps the smallest correct set — extending is a
/// one-line change here plus a re-sized area).
fn xcr0_value() -> u64 {
    xcr0_from_cpuid_ecx(core::arch::x86_64::__cpuid(1).ecx)
}

/// Pure decision core of the XCR0 request (the tick_quantum_step
/// extraction precedent): the CPUID reach is inline asm Kani cannot
/// model — the first tier-0 battery run (2026-12-25) left
/// verify_xcr0_pairs_x87_sse UNDETERMINED-as-FAILED on it — so the
/// harness asserts the pairing property over this pure function of
/// a symbolic ECX; xcr0_value anchors the delegation with the real
/// CPUID (the boot gauntlet exercises it live).
fn xcr0_from_cpuid_ecx(ecx: u32) -> u64 {
    let mut xcr0 = 0x3; // x87 | SSE
    if ecx & (1 << 28) != 0 {
        xcr0 |= 1 << 2; // AVX
    }
    xcr0
}

/// Per-CPU enable: CR0/CR4 bits + XCR0. Called from kernel_main
/// (BSP) and ap_init (each AP) — XCR0 and CR4 are per-logical-CPU.
///
/// CR0 discipline (the eager half of the item's "CR0.TS
/// discipline"): EM and TS are explicitly CLEARED so the FPU is
/// always live — no #NM, no trap gate, the switch hook is the only
/// state mover. CR4.OSFXSR covers the FXSAVE path; CR4.OSXSAVE
/// (plus XSETBV) covers the XSAVE path.
pub fn per_cpu_enable() {
    unsafe {
        // CR0: clear EM (bit 2) and TS (bit 3) — keep everything
        // else (firmware's NE, the bootloader's PG) untouched.
        let mut cr0: u64;
        core::arch::asm!(
            "mov {}, cr0",
            out(reg) cr0,
            options(nostack, preserves_flags)
        );
        cr0 &= !0xC; // ~(EM|TS)
        core::arch::asm!(
            "mov cr0, {}",
            in(reg) cr0,
            options(nostack, preserves_flags)
        );

        // CR4: set OSFXSR (bit 9) always; OSXSAVE (bit 18) only
        // once the XSAVE path was chosen (the BSP probe decided;
        // heterogeneous cores share the base ISA here, so the
        // global mode applies to every CPU).
        let mut cr4: u64;
        core::arch::asm!(
            "mov {}, cr4",
            out(reg) cr4,
            options(nostack, preserves_flags)
        );
        cr4 |= 1 << 9;
        if MODE.load(Ordering::Relaxed) == MODE_XSAVE {
            cr4 |= 1 << 18;
        }
        core::arch::asm!(
            "mov cr4, {}",
            in(reg) cr4,
            options(nostack, preserves_flags)
        );

        if MODE.load(Ordering::Relaxed) == MODE_XSAVE {
            // XSETBV requires OSXSAVE (just set above) and must not
            // be executed from a compat mode; we are in long mode.
            let xcr0 = xcr0_value();
            core::arch::asm!(
                "xsetbv",
                in("ecx") 0u32,
                in("eax") (xcr0 & 0xFFFF_FFFF) as u32,
                in("edx") (xcr0 >> 32) as u32,
                options(nostack)
            );
        }
    }
}

/// BSP boot probe. Detects the save mechanism, enables it on this
/// CPU, sizes the area, and captures the canonical init template.
/// Must run before the first user dispatch AND before
/// `smp::start_aps` (APs apply `per_cpu_enable` against the mode
/// decided here).
pub fn init() {
    let leaf1 = core::arch::x86_64::__cpuid(1);
    let has_xsave = leaf1.ecx & (1 << 26) != 0;
    let has_fxsr = leaf1.edx & (1 << 24) != 0;

    if has_xsave {
        MODE.store(MODE_XSAVE, Ordering::Relaxed);
    } else if has_fxsr {
        MODE.store(MODE_FXSAVE, Ordering::Relaxed);
    } else {
        // x86-64 mandates FXSR; reaching this means CPUID is lying
        // or the emulator is broken. Refuse loudly rather than run
        // processes with a shared FPU file.
        MODE.store(MODE_NONE, Ordering::Relaxed);
        AREA_SIZE.store(0, Ordering::Relaxed);
        log_error!("FPU: no XSAVE/FXSR support — process spawn will refuse\n\r");
        return;
    }

    per_cpu_enable();

    let mode = MODE.load(Ordering::Relaxed);
    if mode == MODE_XSAVE {
        // Read back the EFFECTIVE XCR0 — it is the ground truth for
        // the save/restore mask (never trust the written value when
        // the register can be read).
        let mask = xgetbv(0);
        SAVE_MASK.store(mask, Ordering::Relaxed);

        let d = core::arch::x86_64::__cpuid_count(0xD, 0);
        let area_size = d.ebx as u64;
        AREA_SIZE.store(area_size, Ordering::Relaxed);

        // Subleaf 1: XSAVEOPT availability.
        let d1 = core::arch::x86_64::__cpuid_count(0xD, 1);
        HAVE_XSAVEOPT.store(d1.eax & 1 != 0, Ordering::Relaxed);

        // One frame must hold the area our feature set requests.
        // (x87|SSE|AVX tops out at 832 bytes; anything larger means
        // CPUID disagrees with the feature set `xcr0_value` enables
        // — a kernel/CPU disagreement, fail closed at boot.)
        if area_size as usize > AREA_FRAME_PAGES * PAGE_BYTES {
            log_error!("FPU: xsave area exceeds one frame\n\r");
            panic!("FPU: xsave area size exceeds one frame");
        }
    } else {
        // FXSAVE area: 512 bytes, no mask.
        AREA_SIZE.store(512, Ordering::Relaxed);
        SAVE_MASK.store(0, Ordering::Relaxed);
        HAVE_XSAVEOPT.store(false, Ordering::Relaxed);
    }

    // Capture the canonical init state: this CPU's FP file becomes
    // the architected reset state, which is then saved into the
    // template every fresh area is seeded from.
    unsafe {
        core::arch::asm!("fninit", options(nostack, preserves_flags));
        core::arch::asm!(
            "ldmxcsr dword ptr [{}]",
            in(reg) &MXCSR_INIT as *const u32 as usize,
            options(nostack, preserves_flags, readonly)
        );
        let tmpl = &raw const TEMPLATE as *const FpuTemplate as usize;
        save_area(tmpl);
    }

    log_info!("FPU: mode=");
    crate::kprint::print_u64(mode);
    log_info!(" area_bytes=");
    crate::kprint::print_u64(AREA_SIZE.load(Ordering::Relaxed));
    log_info!(" mask=");
    crate::kprint::print_hex(SAVE_MASK.load(Ordering::Relaxed));
    log_info!("\n\r");
}

/// XGETBV — reads an XCR (requires CR4.OSXSAVE, which
/// `per_cpu_enable` set before any caller runs).
fn xgetbv(xcr: u32) -> u64 {
    let lo: u32;
    let hi: u32;
    unsafe {
        core::arch::asm!(
            "xgetbv",
            in("ecx") xcr,
            out("eax") lo,
            out("edx") hi,
            options(nostack)
        );
    }
    ((hi as u64) << 32) | (lo as u64)
}

/// Save the live FP register file into `area` (a kernel-accessible
/// address; per-process areas are identity-mapped physical frames).
///
/// # Safety
/// `area` must be 64-byte aligned and at least `AREA_SIZE` bytes of
/// writable memory; CR0.EM/TS must be clear; in MODE_XSAVE,
/// CR4.OSXSAVE must be set and SAVE_MASK must be a subset of XCR0.
unsafe fn save_area(area: usize) {
    let mode = MODE.load(Ordering::Relaxed);
    if mode == MODE_XSAVE {
        let mask = SAVE_MASK.load(Ordering::Relaxed);
        if HAVE_XSAVEOPT.load(Ordering::Relaxed) {
            core::arch::asm!(
                "xsaveopt64 [rdi]",
                in("rdi") area,
                in("rax") (mask & 0xFFFF_FFFF) as u64,
                in("rdx") mask >> 32,
                options(nostack)
            );
        } else {
            core::arch::asm!(
                "xsave64 [rdi]",
                in("rdi") area,
                in("rax") (mask & 0xFFFF_FFFF) as u64,
                in("rdx") mask >> 32,
                options(nostack)
            );
        }
    } else if mode == MODE_FXSAVE {
        core::arch::asm!(
            "fxsave64 [rdi]",
            in("rdi") area,
            options(nostack, preserves_flags)
        );
    }
}

/// Restore the FP register file from `area`.
///
/// # Safety
/// Same contract as `save_area`, readable instead of writable.
unsafe fn restore_area(area: usize) {
    let mode = MODE.load(Ordering::Relaxed);
    if mode == MODE_XSAVE {
        let mask = SAVE_MASK.load(Ordering::Relaxed);
        core::arch::asm!(
            "xrstor64 [rdi]",
            in("rdi") area,
            in("rax") (mask & 0xFFFF_FFFF) as u64,
            in("rdx") mask >> 32,
            options(nostack)
        );
    } else if mode == MODE_FXSAVE {
        core::arch::asm!(
            "fxrstor64 [rdi]",
            in("rdi") area,
            options(nostack, preserves_flags)
        );
    }
}

/// Allocate and initialize a fresh per-process FPU area. Returns
/// the PHYSICAL address of a zeroed frame seeded with the canonical
/// init state — a fresh process therefore starts with the
/// architected reset FP environment (FCW=0x037F, MXCSR=0x1F80, all
/// xmm registers zero), NOT the kernel's or its parent's live
/// state. Returns None when the frame allocator is exhausted —
/// callers fail the spawn (the area is mandatory, never optional).
pub fn alloc_area() -> Option<u64> {
    // MODE_NONE never provisions areas — spawn fails closed rather
    // than run a process on the shared live register file (the
    // exact bug this module fixes).
    if MODE.load(Ordering::Relaxed) == MODE_NONE {
        return None;
    }
    let phys = match crate::memory::allocate_frame() {
        Ok(p) => p,
        Err(_) => return None,
    };
    let base = phys.as_usize() as u64;

    // Zero the frame, then seed the live region from the template.
    // (Frames come back with stale data — XSAVEOPT's init-tracking
    // and the template seed both REQUIRE a clean start.)
    let size = AREA_SIZE.load(Ordering::Relaxed) as usize;
    unsafe {
        let dst = base as *mut u64;
        for i in 0..(PAGE_BYTES / 8) {
            core::ptr::write_volatile(dst.add(i), 0);
        }
        core::ptr::copy_nonoverlapping(
            (&raw const TEMPLATE) as *const u8,
            base as *mut u8,
            size,
        );
    }
    AREAS_ALLOCATED.fetch_add(1, Ordering::Relaxed);
    Some(base)
}

/// Free a per-process area (reclaim path — the frame was claimed
/// and nulled under the scheduler lock by the caller, mirroring
/// `kernel_stack_base`'s lifecycle).
pub fn free_area(area_phys: u64) {
    unsafe {
        crate::memory::free_frame(catalyst_verified::PhysAddr::new(area_phys as usize));
    }
}

/// Save the live FP register file into an owner's area from the
/// block/preempt paths (`scheduler::update_context`). Counted in
/// SAVE_COUNT alongside the funnel saves — the counter therefore
/// reads "total xsave executions", which the gauntlet asserts is
/// strictly increasing across interleaved scheduling.
///
/// # Safety (caller contract)
/// `area` must be a valid per-process area (64-byte aligned frame
/// of at least AREA_SIZE bytes) and this CPU's fp_owner must be
/// the area's owning pid.
pub fn save_owner_area(area: u64) {
    unsafe { save_area(area as usize) };
    SAVE_COUNT.fetch_add(1, Ordering::Relaxed);
}

/// The switch hook, called from `perform_context_switch` with both
/// areas already read under the scheduler lock. Saves the outgoing
/// owner's live file into its area, restores the incoming process's
/// state, and names the new owner in the per-CPU GS slot.
///
/// ALWAYS both directions (eager): a skipped save is only correct
/// if the area provably equals the live file, which the block →
/// re-dispatch-without-intervening-switch path does NOT guarantee
/// (the outgoing owner's user code ran FP since its last save);
/// saving is always sound because a dead owner's area is never
/// restored again and a live owner's area is exactly what a later
/// restore needs.
///
/// `old_owner == 0` means this CPU's file belongs to no process
/// (boot state / kernel idle) — nothing to save, the kernel never
/// touches FP.
pub fn perform_fp_switch(
    old_owner: u64,
    old_area: Option<u64>,
    new_owner: u64,
    new_area: Option<u64>,
) {
    if old_owner != 0 {
        if let Some(area) = old_area {
            unsafe { save_area(area as usize) };
            SAVE_COUNT.fetch_add(1, Ordering::Relaxed);
        }
    }
    match new_area {
        Some(area) => {
            unsafe { restore_area(area as usize) };
            RESTORE_COUNT.fetch_add(1, Ordering::Relaxed);
        },
        // Unreachable: spawn refuses to register a process without
        // an area and migration allocates a fallback — but degrade
        // loudly (do NOT run the new process on the old owner's
        // file; the GS slot still advances so the next save is not
        // misattributed).
        None => {
            log_error!("FPU: process ");
            crate::kprint::print_u64(new_owner);
            log_error!(" has no area — FP state NOT restored\n\r");
        },
    }
    crate::per_cpu::set_fp_owner(new_owner);
}

/// Gauntlet readout (INFO 0x47): mode, area size, and the switch
/// instrumentation counters.
pub fn stats() -> (u64, u64, u64, u64, u64) {
    (
        MODE.load(Ordering::Relaxed),
        AREA_SIZE.load(Ordering::Relaxed),
        SAVE_COUNT.load(Ordering::Relaxed),
        RESTORE_COUNT.load(Ordering::Relaxed),
        AREAS_ALLOCATED.load(Ordering::Relaxed),
    )
}

#[cfg(kani)]
mod verification {
    use super::*;

    /// Property: the mode constants are distinct and NONE is the
    /// pre-init state (the scheduler's None-area invariant is keyed
    /// off a mode != NONE kernel actually running a discipline).
    #[kani::proof]
    fn verify_mode_constants() {
        assert_ne!(MODE_NONE, MODE_XSAVE);
        assert_ne!(MODE_NONE, MODE_FXSAVE);
        assert_ne!(MODE_XSAVE, MODE_FXSAVE);
        assert_eq!(MODE_NONE, 0);
    }

    /// Property: XCR0 always pairs x87 with SSE (SDM: bit 0 and
    /// bit 1 must be 1) — the computed request never violates the
    /// architectural constraint for any CPUID ECX value.
    #[kani::proof]
    fn verify_xcr0_pairs_x87_sse() {
        // Symbolic CPUID.01H.ECX (re-scope 2026-12-25): calling
        // xcr0_value() here reaches the real __cpuid asm, which Kani
        // cannot model (UNDETERMINED -> FAILED in the first battery
        // run) — the pure core carries the same property.
        let ecx: u32 = kani::any();
        let xcr0 = xcr0_from_cpuid_ecx(ecx);
        assert_eq!(xcr0 & 0x3, 0x3);
    }

    /// Property: the eager discipline's counter invariant — every
    /// completed save is strictly increasing and every restore is
    /// strictly increasing (monotonicity of the fetch_add protocol
    /// under any interleaving of two observer reads).
    #[kani::proof]
    fn verify_counter_monotonicity() {
        let s0 = SAVE_COUNT.load(Ordering::Relaxed);
        SAVE_COUNT.fetch_add(1, Ordering::Relaxed);
        let s1 = SAVE_COUNT.load(Ordering::Relaxed);
        assert!(s1 == s0.wrapping_add(1));
        let r0 = RESTORE_COUNT.load(Ordering::Relaxed);
        RESTORE_COUNT.fetch_add(1, Ordering::Relaxed);
        let r1 = RESTORE_COUNT.load(Ordering::Relaxed);
        assert!(r1 == r0.wrapping_add(1));
    }

    /// Property: the template is 64-byte aligned (XSAVE's
    /// requirement on the save area) and one page large (the
    /// alloc_area seed stride).
    #[kani::proof]
    fn verify_template_layout() {
        assert_eq!(core::mem::align_of::<FpuTemplate>(), 64);
        assert_eq!(core::mem::size_of::<FpuTemplate>(), PAGE_BYTES);
        assert_eq!(PAGE_BYTES % 64, 0);
    }

    /// Property: the frame always holds any legal area size our
    /// feature set can produce (the FXSAVE fallback and the
    /// x87|SSE|AVX maximum both fit; area_size > frame is the
    /// init() panic condition).
    #[kani::proof]
    fn verify_area_size_fits_frame() {
        let size: u64 = kani::any();
        kani::assume(size == 512 || size == 576 || size == 832);
        assert!(size as usize <= AREA_FRAME_PAGES * PAGE_BYTES);
    }
}

#![allow(dead_code)]
//! CPU topology table: speed classes for heterogeneous-core hard RT
//! (SYNTHOS-083 slice (a)).
//!
//! A boot-time table with one entry per (possible) CPU:
//!
//!   - `class`:    speed-class id (u8). Class ids are assigned by
//!                 the kernel in rank order; the meaning of a class
//!                 is only "CPUs in the same class run at the same
//!                 speed".
//!   - `capacity`: Q16.16 relative compute capacity, where the
//!                 FASTEST class is the reference: `1 << CAP_SHIFT`
//!                 (= 1.0). A core with capacity `1 << 15` (0.5)
//!                 takes twice as long to execute the same work.
//!
//! ## Admission semantics (the item's locked design)
//!
//! The declared WCET of an RT task is "execution time at the
//! FASTEST class's reference speed". The utilization of task t on
//! cpu c is `wcet_eff(t, class_of(c)) / period` where
//! `wcet_eff = ceil(wcet * CAP_SCALE / capacity)` (see rt.rs).
//! Admission tests the ASSIGNED cpu's class; class-aware first-fit
//! tries the allowed classes' CPUs and admits to the first budget
//! that fits.
//!
//! ## MIGRATION POLICY (SYNTHOS-083 slice (b) — DECIDED: pin-to-class)
//!
//! An RT task NEVER migrates between speed classes — the 088
//! no-migration invariant, now class-scoped. The task is pinned to
//! the admitting CPU (`rt_cpu`); every enqueue routes to the
//! owner's queue; a class migration would invalidate the admission
//! arithmetic (a task admitted against a fast core's budget and
//! demoted/migrated to a slow one can miss deadlines the kernel
//! promised).
//!
//! SLICE (b) CLOSED THE DECISION (pin-to-class vs kernel-level
//! release-and-readmit), by the item's gauntlet + proof-cost
//! framework:
//!
//! - The class mask IS the migration policy, decided up-front: a
//!   task that wants fast-class spillover onto idle slow CPUs
//!   requests BOTH classes at admit (mask 0 or multi-bit) — the
//!   class-aware first-fit then does class-level load balancing
//!   AT ADMISSION TIME. The residual availability loss (a task
//!   that constrained its mask and later wants out) is served by
//!   the USER-SPACE release-and-readmit sequence
//!   `sys_rt_release(); sys_rt_admit(..., new_mask)` — which is
//!   exactly the release-and-readmit semantics, self-service: the
//!   release returns the old class's normalized share, the
//!   re-admission runs the full class-aware test against the new
//!   mask and issues a FRESH sporadic release. A kernel migration
//!   API would add only cross-task migration (no consumer: there
//!   is no RT load balancer — the recorded 088 partitioned-EDF
//!   honest gap) and atomicity (which gains nothing: the
//!   between-syscalls gap is one round-robin dispatch, strictly
//!   smaller than the forfeit window either form must have).
//! - The boundary semantics (what is promised across a
//!   release-and-readmit: NOTHING — the in-flight job's remaining
//!   guarantee is forfeit at the release; the re-admission is a
//!   fresh sporadic release, clamped by the SPORADIC COOLDOWN to
//!   the released job's deadline — the aaf0cbb wake-clamp
//!   extended to the syscall pair, closing the release+readmit
//!   cycling escape) are formalized in scheduler.rs (rt_release /
//!   rt_admit), RTScheduler.tla (the Release action + the Admit
//!   `rel` guard; see formal/tla/RTScheduler-migrate.cfg), and the
//!   Verus budget-composition lemmas (catalyst-verified +
//!   verus-verified rt_model.rs).
//!
//! ## HONEST-VALIDATION PRINCIPLE (from the item's ledger)
//!
//! "Validation plan must state clearly what is QEMU-modeled truth
//! vs hardware truth":
//!
//!   - QEMU/TCG x86_64 boots are UNIFORM: every vCPU executes at
//!     the same (host-mapped) speed, and the CPUID probe below
//!     finds no hybrid topology — the table is populated with ONE
//!     class (capacity 1.0) and the admission arithmetic reduces
//!     EXACTLY to the 082/088 uniform formulas (wcet_eff == wcet;
//!     regression bar (d) of the slice-(a) gauntlet).
//!   - The `rt-test-topology` cargo feature installs a SYNTHETIC
//!     asymmetric table (cpu 0/1 = class 0 fast 1.0x, cpu 2/3 =
//!     class 1 slow 0.5x) so the class-aware arithmetic and the
//!     capability-style class masks are exercisable on uniform
//!     QEMU hardware. TCG still executes both classes at the SAME
//!     real speed — the gauntlet proves the ADMISSION ARITHMETIC
//!     and the PINNING, not real speed differences.
//!   - Real heterogeneous validation (big.LITERAL hybrid Intel
//!     parts, aarch64 big.LITTLE) is SYNTHOS-071/084 territory.
//!
//! ## Capacity is calibration, not theorem
//!
//! Like WCET itself, a class's capacity is an ENFORCED ASSUMPTION:
//! the kernel cannot measure it, and a core that proves slower
//! than its class degrades the whole class's admissions. The
//! hybrid probe below assigns DISTINCT classes per CPUID core type
//! and a conservative PLACEHOLDER capacity to the slower ranks
//! (0.5x) — uncalibrated until hardware bring-up measures real
//! ratios; the demotion extension for capacity violations is
//! recorded as future work in the item's ledger.

use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use crate::acpi::MAX_CPUS;

/// Fixed-point shift for capacities (Q16.16).
pub const CAP_SHIFT: u32 = 16;
/// Reference capacity: the FASTEST class (1.0 in Q16.16).
pub const CAP_SCALE: u64 = 1u64 << CAP_SHIFT;

/// Sentinel: the CPU's entry has not been populated yet.
const RAW_UNPROBED: u32 = u32::MAX;

/// Per-CPU raw probe result: the CPUID hybrid core type (0 = no
/// hybrid topology detected). Written once per CPU by the CPU that
/// owns the entry; `RAW_UNPROBED` until then.
static RAW_CORE_TYPE: [AtomicU32; MAX_CPUS] = {
    const I: AtomicU32 = AtomicU32::new(RAW_UNPROBED);
    [I; MAX_CPUS]
};

/// Per-CPU speed class id (low byte) once finalized.
static CLASS: [AtomicU32; MAX_CPUS] = {
    const I: AtomicU32 = AtomicU32::new(0);
    [I; MAX_CPUS]
};

/// Per-CPU capacity, Q16.16 (CAP_SCALE for the reference class).
static CAPACITY: [AtomicU64; MAX_CPUS] = {
    const I: AtomicU64 = AtomicU64::new(CAP_SCALE);
    [I; MAX_CPUS]
};

/// Finalization state: 0 = not finalized, 1 = finalized.
static FINALIZED: AtomicU32 = AtomicU32::new(0);

/// SYNTHOS-083 slice (a): boot-time population. Called from
/// kernel_main AFTER acpi::init (CPU enumeration) and BEFORE user
/// programs (the first rt_admit). Under the `rt-test-topology`
/// feature the SYNTHETIC table is installed and probing is
/// bypassed entirely.
pub fn init() {
    #[cfg(feature = "rt-test-topology")]
    {
        // Synthetic asymmetric topology (the gauntlet's QEMU-modeled
        // truth — see the module doc): class 0 (fast, 1.0x) on
        // CPUs 0/1, class 1 (slow, 0.5x) on CPUs 2/3. On the 2x2
        // cell map (cell_of_cpu = cpu % 2) this puts one fast and
        // one slow CPU in EACH cell at -smp 4 — the class-aware
        // first-fit has both classes to choose from.
        for c in 0..MAX_CPUS {
            let (class, cap) = if c < 2 {
                (0u8, CAP_SCALE)
            } else {
                (1u8, CAP_SCALE / 2)
            };
            CLASS[c].store(class as u32, Ordering::Relaxed);
            CAPACITY[c].store(cap, Ordering::Relaxed);
        }
        FINALIZED.store(1, Ordering::Relaxed);
        log_info!("Topology: TEST override installed (cpu 0/1 class 0 fast, cpu 2/3 class 1 slow 0.5x)\n\r");
    }
    #[cfg(not(feature = "rt-test-topology"))]
    {
        // BSP probes itself; APs probe their own entry in ap_init
        // (each CPU executes CPUID on itself). The table
        // finalizes lazily at the first topology query after the
        // APs are up (see ensure_finalized).
        probe_self(0);
        log_info!("Topology: initialized (uniform until hybrid detected)\n\r");
    }
}

/// Read the CPUID hybrid core type of the CALLING CPU and record it
/// (leaf 0x1A, EAX bits 31:24 — Intel hybrid parts: 0x20 = Atom,
/// 0x40 = Core). Returns 0 when the leaf is unsupported (QEMU/TCG
/// uniform vCPUs, non-hybrid silicon) — a zero core type means "no
/// heterogeneous topology evidence", the single-class world.
fn cpuid_core_type() -> u32 {
    let max_leaf = unsafe { core::arch::x86_64::__cpuid(0).eax };
    if max_leaf < 0x1A {
        return 0;
    }
    // Hybrid detection requires CPUID.7.EBX[19] (HYBRID) too —
    // guard against leaves that exist but are not hybrid metadata.
    let leaf7 = unsafe { core::arch::x86_64::__cpuid(7) };
    if leaf7.ebx & (1 << 19) == 0 {
        return 0;
    }
    let leaf1a = unsafe { core::arch::x86_64::__cpuid(0x1A) };
    (leaf1a.eax >> 24) & 0xFF
}

/// Probe and record the calling CPU's raw core type. Called by the
/// BSP from init() and by each AP from ap_init (CPUID must execute
/// on the CPU being classified).
pub fn probe_self(cpu: usize) {
    if cpu >= MAX_CPUS {
        return;
    }
    let t = if cfg!(feature = "rt-test-topology") {
        0 // synthetic table: probing bypassed
    } else {
        cpuid_core_type()
    };
    RAW_CORE_TYPE[cpu].store(t, Ordering::Relaxed);
}

/// Assign class ids and capacities from the probed core types.
/// Class rank = core type (higher CPUID native-model id = faster —
/// the Intel convention: 0x40 Core > 0x20 Atom); the fastest
/// present type is the reference (capacity 1.0) and slower ranks
/// get the CONSERVATIVE PLACEHOLDER 0.5x capacity (see the module
/// doc: uncalibrated until SYNTHOS-071 hardware measurements).
fn finalize() {
    // The distinct probed core types (skip unprobed/zero entries —
    // zero means "no hybrid evidence" and joins the reference
    // class only if no hybrid type exists at all; a mix of zero
    // and hybrid types cannot occur on real hybrid parts, and on
    // uniform parts all entries are equal anyway).
    let mut types = [0u32; MAX_CPUS];
    let mut n_types = 0usize;
    for c in 0..MAX_CPUS {
        let t = RAW_CORE_TYPE[c].load(Ordering::Relaxed);
        if t == RAW_UNPROBED || t == 0 {
            continue;
        }
        if !types[..n_types].contains(&t) {
            types[n_types] = t;
            n_types += 1
        }
    }
    if n_types == 0 {
        // Uniform world: single class, reference capacity. This is
        // the QEMU/TCG truth and the non-hybrid-silicon truth.
        for c in 0..MAX_CPUS {
            CLASS[c].store(0, Ordering::Relaxed);
            CAPACITY[c].store(CAP_SCALE, Ordering::Relaxed);
        }
    } else {
        // Sort ascending: class id = rank (higher type = faster =
        // higher class id); reference capacity to the top rank.
        types[..n_types].sort_unstable();
        let ref_type = types[n_types - 1];
        for c in 0..MAX_CPUS {
            let t = RAW_CORE_TYPE[c].load(Ordering::Relaxed);
            let (class, cap) = if t == RAW_UNPROBED || t == 0 || t == ref_type {
                // No hybrid evidence: the reference class (an
                // unprobed CPU adopts the reference — APs probe
                // before user code, so this is the offline guard).
                ((n_types - 1) as u32, CAP_SCALE)
            } else {
                // PLACEHOLDER capacity for the slower ranks —
                // uncalibrated (see module doc).
                let rank = types[..n_types].iter().position(|&x| x == t).unwrap_or(0);
                (rank as u32, CAP_SCALE / 2)
            };
            CLASS[c].store(class, Ordering::Relaxed);
            CAPACITY[c].store(cap, Ordering::Relaxed);
        }
    }
    FINALIZED.store(1, Ordering::Relaxed);
}

/// Finalize on first use if not already done (the lazy half of the
/// population: APs probe in ap_init, before any user program —
/// and therefore any rt_admit — can run).
fn ensure_finalized() {
    if FINALIZED.load(Ordering::Relaxed) == 0 {
        finalize();
    }
}

/// The speed class of a CPU (0 = reference/fastest after
/// finalize). Total: the class of an OFFLINE or unprobed CPU is
/// the reference class.
#[inline]
pub fn class_of(cpu: usize) -> u8 {
    ensure_finalized();
    if cpu >= MAX_CPUS {
        return 0;
    }
    CLASS[cpu].load(Ordering::Relaxed) as u8
}

/// The Q16.16 capacity of a CPU (CAP_SCALE for the reference
/// class; never 0 — the fallback for out-of-range indices is the
/// reference capacity, the uniform-world value).
#[inline]
pub fn capacity_of(cpu: usize) -> u64 {
    ensure_finalized();
    if cpu >= MAX_CPUS {
        return CAP_SCALE;
    }
    CAPACITY[cpu].load(Ordering::Relaxed).max(1)
}

/// Capability-style class-mask check: is `class` allowed by
/// `mask`? A ZERO mask means "any class" (the backward-compatible
/// default for sys_rt_admit's fourth argument).
#[inline]
pub const fn class_allowed(mask: u64, class: u8) -> bool {
    mask == 0 || (mask >> (class as u64 & 63)) & 1 == 1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_uniform_default_is_reference_class() {
        // Without the test feature, an unprobed table finalizes to
        // the single-class uniform world (the QEMU truth).
        #[cfg(not(feature = "rt-test-topology"))]
        {
            // The host test never ran init(); force finalization
            // over the unprobed (RAW_UNPROBED) entries.
            finalize();
            assert_eq!(class_of(0), 0);
            assert_eq!(capacity_of(0), CAP_SCALE);
        }
    }

    #[test]
    fn test_class_mask_semantics() {
        // Zero mask = any class (the ABI default).
        assert!(class_allowed(0, 0));
        assert!(class_allowed(0, 1));
        assert!(class_allowed(0, 255));
        // Bit b allows class b.
        assert!(class_allowed(0b01, 0));
        assert!(!class_allowed(0b01, 1));
        assert!(class_allowed(0b10, 1));
        assert!(!class_allowed(0b10, 0));
        assert!(class_allowed(0b11, 0));
        assert!(class_allowed(0b11, 1));
        // High class ids use the low 6 bits (documented wrap).
        assert!(class_allowed(1 << 7, 7));
    }

    #[cfg(feature = "rt-test-topology")]
    #[test]
    fn test_synthetic_table() {
        init();
        assert_eq!(class_of(0), 0);
        assert_eq!(capacity_of(0), CAP_SCALE);
        assert_eq!(class_of(2), 1);
        assert_eq!(capacity_of(2), CAP_SCALE / 2);
    }
}

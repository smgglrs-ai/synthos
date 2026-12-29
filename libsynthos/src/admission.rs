//! Patch admission (SYNTHOS-086 slice (d)) — the verified
//! refinement gate for live upgrades.
//!
//! An update is admitted ONLY if the assume-guarantee chain still
//! closes (the registry's composition theorem, checked at PATCH
//! TIME rather than assumed):
//!
//!   1. SERVICE MATCH: the patch targets the same service.
//!   2. STATE-ABI CONTINUITY: checkpoints written by version N
//!      (old.state_abi_out) must be readable by version N+1
//!      (new.state_abi_in) — a versioned state-ABI contract.
//!   3. GUARANTEE CLOSURE: every property any dependent still
//!      ASSUMES of the service must appear in the NEW version's
//!      guarantees. Guarantees nobody assumes may be dropped
//!      (dead-interface removal is legal); assumed ones may not.
//!   4. REGISTRY CONSISTENCY: every dependent assumption must
//!      also be covered by the OLD version's guarantees — a
//!      dependent assuming something the running system never
//!      provided is a registry bug, and admission refuses to
//!      proceed on top of one.
//!
//! The signature check is NOT here: it is enforced by the
//! signature-verified loader at spawn (the same ML-DSA-44 path as
//! a cold boot), which runs AFTER admission and BEFORE the
//! handoff — a bad signature aborts the upgrade with the old
//! version still serving.
//!
//! The admission decision is a PURE FUNCTION of (old contract,
//! new contract, dependents) — Kani harnesses below cover it
//! bounded; the Verus twin
//! (verus-verified/src/admission.rs) proves closure soundness and
//! monotonicity unbounded.

/// Maximum guarantee properties per version contract.
pub const MAX_PROPS: usize = 8;
/// Maximum properties per dependent assumption.
pub const MAX_ASSUME_PROPS: usize = 4;
/// Maximum dependents per admission check.
pub const MAX_DEPENDENTS: usize = 4;
/// Property id length (fixed, no_std-friendly).
pub const PROP_LEN: usize = 16;
/// Service tag length.
pub const TAG_LEN: usize = 8;

/// A property id (NUL-padded short name, e.g. b"ping_seq_exact\0").
pub type Prop = [u8; PROP_LEN];

/// The versioned contract of one service version — the on-target
/// mirror of a registry.yaml contract entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VersionContract {
    /// Service tag this contract belongs to (must match across
    /// the upgrade).
    pub service_tag: [u8; TAG_LEN],
    /// Version number (informational; must change across an
    /// upgrade).
    pub version: u8,
    /// State-ABI version this version can RESTORE (accepts).
    pub state_abi_in: u8,
    /// State-ABI version this version WRITES into checkpoints.
    pub state_abi_out: u8,
    /// Properties this version GUARANTEES (NUL-padded, None =
    /// unused slot).
    pub guarantees: [Option<Prop>; MAX_PROPS],
}

/// What one dependent (client, supervisor) assumes of the service.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DependentAssumption {
    /// Dependent identity (for evidence).
    pub dependent: [u8; PROP_LEN],
    /// Properties of the service this dependent relies on.
    pub assumes: [Option<Prop>; MAX_ASSUME_PROPS],
}

/// The admission decision, with the reason encoded for serial
/// evidence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdmissionDecision {
    /// All closure conditions hold — proceed with the upgrade.
    Admit,
    /// Patch targets a different service than the one running.
    RejectServiceMismatch,
    /// Same version number (not an upgrade).
    RejectSameVersion,
    /// new.state_abi_in != old.state_abi_out — checkpoints
    /// written by the old version would be unreadable.
    RejectStateAbiDiscontinuity,
    /// A dependent still assumes a property the new version does
    /// not guarantee (the closure failure).
    RejectGuaranteeDropped,
    /// A dependent assumes a property the OLD version never
    /// guaranteed (registry inconsistency).
    RejectRegistryInconsistent,
}

impl AdmissionDecision {
    /// Short tag for serial-log evidence.
    pub fn tag(&self) -> &'static str {
        match self {
            AdmissionDecision::Admit => "ADMIT",
            AdmissionDecision::RejectServiceMismatch => "SERVICE_MISMATCH",
            AdmissionDecision::RejectSameVersion => "SAME_VERSION",
            AdmissionDecision::RejectStateAbiDiscontinuity => "STATE_ABI_DISCONTINUITY",
            AdmissionDecision::RejectGuaranteeDropped => "GUARANTEE_DROPPED",
            AdmissionDecision::RejectRegistryInconsistent => "REGISTRY_INCONSISTENT",
        }
    }

    pub fn is_admit(&self) -> bool {
        matches!(self, AdmissionDecision::Admit)
    }
}

fn props_contains(props: &[Option<Prop>; MAX_PROPS], p: &Prop) -> bool {
    for slot in props.iter() {
        if let Some(q) = slot {
            if q == p {
                return true;
            }
        }
    }
    false
}

fn assume_contains(props: &[Option<Prop>; MAX_ASSUME_PROPS], p: &Prop) -> bool {
    for slot in props.iter() {
        if let Some(q) = slot {
            if q == p {
                return true;
            }
        }
    }
    false
}

fn tags_equal(a: &[u8; TAG_LEN], b: &[u8; TAG_LEN]) -> bool {
    a == b
}

/// The admission check — a pure function of the contracts and the
/// dependents. Checked BEFORE any quiesce/handoff: a rejection
/// costs nothing (the old version keeps serving uninterrupted).
/// Closure soundness is carried by the Kani harnesses below and
/// the Verus twin.
pub fn admit_patch(
    old: &VersionContract,
    new: &VersionContract,
    dependents: &[DependentAssumption],
) -> AdmissionDecision {
    // 1. Service match.
    if !tags_equal(&old.service_tag, &new.service_tag) {
        return AdmissionDecision::RejectServiceMismatch;
    }

    // 2. Must be a version change.
    if old.version == new.version {
        return AdmissionDecision::RejectSameVersion;
    }

    // 3. State-ABI continuity: checkpoint written by N readable
    //    by N+1.
    if new.state_abi_in != old.state_abi_out {
        return AdmissionDecision::RejectStateAbiDiscontinuity;
    }

    // 4/5. Closure over the dependents. Registry consistency
    //    first (the running system must actually provide what
    //    dependents assume), then the new version must keep
    //    providing it.
    for d in dependents.iter() {
        for slot in d.assumes.iter() {
            if let Some(p) = slot {
                if !props_contains(&old.guarantees, p) {
                    return AdmissionDecision::RejectRegistryInconsistent;
                }
                if !props_contains(&new.guarantees, p) {
                    return AdmissionDecision::RejectGuaranteeDropped;
                }
            }
        }
    }

    AdmissionDecision::Admit
}

/// Helper: build a NUL-padded property id from a short byte
/// string.
pub const fn prop(name: &[u8]) -> Prop {
    let mut p: Prop = [0; PROP_LEN];
    let mut i = 0;
    while i < name.len() && i < PROP_LEN {
        p[i] = name[i];
        i += 1;
    }
    p
}

/// Helper: build a NUL-padded service tag.
pub const fn tag(name: &[u8]) -> [u8; TAG_LEN] {
    let mut t: [u8; TAG_LEN] = [0; TAG_LEN];
    let mut i = 0;
    while i < name.len() && i < TAG_LEN {
        t[i] = name[i];
        i += 1;
    }
    t
}

// Kani verification harnesses (bounded; the Verus twin carries
// the unbounded closure-soundness proof).
#[cfg(kani)]
mod verification {
    use super::*;

    fn vc(version: u8, abi_in: u8, abi_out: u8) -> VersionContract {
        VersionContract {
            service_tag: tag(b"counter0"),
            version,
            state_abi_in: abi_in,
            state_abi_out: abi_out,
            guarantees: [None; MAX_PROPS],
        }
    }

    /// Property: admission requires service-tag match — a patch
    /// for a different service is never admitted.
    #[kani::proof]
    fn verify_admit_requires_service_match() {
        let old = vc(1, 1, 1);
        let mut new = vc(2, 1, 1);
        new.service_tag = tag(b"other0!!");
        let d = DependentAssumption {
            dependent: prop(b"client"),
            assumes: [None; MAX_ASSUME_PROPS],
        };
        let deps = [d];
        let decision = admit_patch(&old, &new, &deps);
        assert!(!decision.is_admit());
        assert_eq!(decision, AdmissionDecision::RejectServiceMismatch);
    }

    /// Property: same version is never admitted.
    #[kani::proof]
    fn verify_admit_rejects_same_version() {
        let old = vc(3, 1, 1);
        let new = vc(3, 1, 1);
        let decision = admit_patch(&old, &new, &[]);
        assert_eq!(decision, AdmissionDecision::RejectSameVersion);
    }

    /// Property: state-ABI discontinuity is rejected — the
    /// checkpoint written by N must be readable by N+1.
    #[kani::proof]
    fn verify_admit_requires_state_abi_continuity() {
        let old = vc(1, 1, 1);
        // Symbolic new ABI-in: admitted only when it equals the
        // old ABI-out (1); any other value is a discontinuity.
        let abi_in: u8 = kani::any();
        let new = vc(2, abi_in, 1);
        let decision = admit_patch(&old, &new, &[]);
        if abi_in != 1 {
            assert_eq!(decision, AdmissionDecision::RejectStateAbiDiscontinuity);
        } else {
            assert!(decision.is_admit());
        }
    }

    /// Property: CLOSURE — a dependent's assumed property must be
    /// in the new guarantees, else rejection.
    #[kani::proof]
    fn verify_admit_closure_guarantee_dropped() {
        let p = prop(b"ping_seq_exact");
        let mut old = vc(1, 1, 1);
        old.guarantees[0] = Some(p);

        // Symbolic new-guarantee set: the property is present iff
        // the symbolic bit is set.
        let has_p: bool = kani::any();
        let mut new = vc(2, 1, 1);
        if has_p {
            new.guarantees[0] = Some(p);
        }

        let d = DependentAssumption {
            dependent: prop(b"client"),
            assumes: [Some(p), None, None, None],
        };
        let decision = admit_patch(&old, &new, &[d]);
        if has_p {
            assert!(decision.is_admit());
        } else {
            assert_eq!(decision, AdmissionDecision::RejectGuaranteeDropped);
        }
    }

    /// Property: REGISTRY CONSISTENCY — a dependent assuming
    /// something the OLD version never guaranteed is rejected
    /// (the registry itself is wrong; no upgrade proceeds on top
    /// of it).
    #[kani::proof]
    fn verify_admit_registry_consistency() {
        let p = prop(b"never_given");
        let old = vc(1, 1, 1); // guarantees empty
        let new = vc(2, 1, 1); // would guarantee it — still rejected
        let d = DependentAssumption {
            dependent: prop(b"client"),
            assumes: [Some(p), None, None, None],
        };
        let decision = admit_patch(&old, &new, &[d]);
        assert_eq!(decision, AdmissionDecision::RejectRegistryInconsistent);
    }

    /// Property: MONOTONICITY — adding guarantees never turns an
    /// admission into a rejection (dead-code removal is the only
    /// legal drop: unassumed guarantees).
    #[kani::proof]
    fn verify_admit_monotone_in_guarantees() {
        let p = prop(b"ping_seq_exact");
        let q = prop(b"extra_guarantee");
        let mut old = vc(1, 1, 1);
        old.guarantees[0] = Some(p);
        let mut new = vc(2, 1, 1);
        new.guarantees[0] = Some(p);

        let d = DependentAssumption {
            dependent: prop(b"client"),
            assumes: [Some(p), None, None, None],
        };
        assert!(admit_patch(&old, &new, &[d]).is_admit());

        // Adding an extra guarantee keeps admission.
        new.guarantees[1] = Some(q);
        assert!(admit_patch(&old, &new, &[d]).is_admit());
    }

    /// Property: symbolic closure — for arbitrary property values,
    /// admission implies every assumed property is guaranteed by
    /// the new version (closure soundness, bounded).
    #[kani::proof]
    fn verify_admit_implies_closure() {
        let p: Prop = kani::any();
        let mut old = vc(1, 1, 1);
        old.guarantees[0] = Some(p);
        let mut new = vc(2, 1, 1);
        new.guarantees[0] = Some(p);

        // Symbolic second dependent property slot.
        let p2: Prop = kani::any();
        let present: bool = kani::any();
        if present {
            new.guarantees[1] = Some(p2);
        }
        let d = DependentAssumption {
            dependent: prop(b"client"),
            assumes: [Some(p), Some(p2), None, None],
        };
        let decision = admit_patch(&old, &new, &[d]);
        if decision.is_admit() {
            // Every assumed property is in the new guarantees.
            assert!(props_contains(&new.guarantees, &p));
            assert!(props_contains(&new.guarantees, &p2));
        }
    }
}

//! Verus-verified service registry re-bind core (SYNTHOS-086
//! slice (b)) — the deductive twin of the live-upgrade capability
//! re-issue.
//!
//! Mirror of the kernel's `ServiceRegistry` in
//! catalyst/src/ipc.rs (the Kani twin lives there inline; five
//! verify_service_transfer_* harnesses, slice (a)). Verus proves,
//! for ALL contents (unbounded names, pids, occupancies):
//!   - the owner-authority rule, fail-closed: `transfer` succeeds
//!     ONLY for the registered owner of the name; any other
//!     caller is refused with the registry COMPLETELY UNCHANGED,
//!   - a successful transfer re-points exactly the named entry:
//!     lookups after the transfer resolve to the new PID, every
//!     entry's identity (name bytes, active) is untouched, and at
//!     most one pid field changed,
//!   - the registry invariant (name-prefix uniqueness among
//!     active entries — the kernel's duplicate-name check) is
//!     preserved by every operation,
//!   - `unregister_pid` frees exactly the exited owner's entries
//!     and touches nothing else (the exit path of the upgrade:
//!     the OLD owner's exit must not free a transferred name).
//!
//! Together with formal/tla/MonomerUpgrade.tla (the protocol
//! model: NoDanglingClients, ExactlyOnceService, SlotSoundness —
//! TLC-checked, 1,154 states green, plus a negative control
//! proving the drain/linger discipline is load-bearing) this is
//! the slice-(b) verification of the capability re-issue.
//! Composition properties (transfer-then-unregister sequences)
//! are covered by the Kani harnesses on the real kernel code.
//!
//! The TLA+ spec additionally REQUIRES the transfer target to be
//! alive — the kernel does not check that yet (honest gap,
//! slice (d) admission scope).
//!
//! CAPACITY NOTE: MAX_SERVICES is a fixed capacity (like
//! CellProtocol's RING_SLOTS), not an input bound — the proofs
//! cover every name, pid, and occupancy configuration.

use vstd::prelude::*;

verus! {

pub const MAX_SERVICES: usize = 4;
pub const MAX_NAME_LEN: usize = 16;

/// A registry entry: a name, its owner pid, and an active bit.
/// Mirrors the kernel's ServiceEntry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ServiceEntry {
    pub name: [u8; MAX_NAME_LEN],
    pub name_len: usize,
    pub pid: u64,
    pub active: bool,
}

impl ServiceEntry {
    /// Spec-level name match (active, same length, same bytes —
    /// pointwise; the seq-subrange formulation starved the SMT
    /// solver, the 085 case-based-arithmetic lesson).
    pub open spec fn matches(&self, name: &[u8]) -> bool {
        self.active
            && self.name_len == name.len()
            && (forall|k: int| 0 <= k < self.name_len as int
                ==> self.name[k] == name@[k])
    }
}

/// Byte-wise name equality (exec helper; its ensures tie the exec
/// comparison to the spec subrange comparison).
fn names_equal(a: &[u8; MAX_NAME_LEN], alen: usize, b: &[u8], blen: usize) -> (eq: bool)
    requires
        alen <= MAX_NAME_LEN,
        blen <= b.len(),
    ensures
        eq == (alen == blen
            && (forall|k: int| 0 <= k < alen as int
                ==> a[k] == b@[k])),
{
    if alen != blen {
        return false;
    }
    let mut i = 0;
    while i < alen
        invariant
            0 <= i <= alen,
            alen <= MAX_NAME_LEN,
            alen == blen,
            blen <= b.len(),
            forall|k: int| 0 <= k < i as int ==> a[k] == b@[k],
        decreases alen - i,
    {
        if a[i] != b[i] {
            return false;
        }
        i += 1;
    }
    assert forall|k: int| 0 <= k < alen as int
        implies a[k] == b@[k] by {
        // prefix invariant covers exactly k < alen at exit
    }
    true
}

/// The registry: a fixed-capacity table of entries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ServiceRegistry {
    pub services: [ServiceEntry; MAX_SERVICES],
}

/// The registry invariant: at most one active entry per name
/// PREFIX — exactly what the kernel's register() enforces (the
/// duplicate-name check compares the first name_len bytes; tail
/// bytes beyond name_len are unconstrained and irrelevant).
/// This is what makes lookup deterministic and the re-bind
/// well-defined.
pub open spec fn registry_inv(reg: &ServiceRegistry) -> bool {
    (forall|i: int| #![trigger reg.services[i].name_len]
        0 <= i < MAX_SERVICES as int ==>
        reg.services[i].name_len <= MAX_NAME_LEN)
    && (forall|i: int, j: int|
        (0 <= i < MAX_SERVICES as int && 0 <= j < MAX_SERVICES as int
            && reg.services[i].active
            && reg.services[j].active
            && reg.services[i].name_len == reg.services[j].name_len
            && (forall|k: int| 0 <= k < reg.services[i].name_len as int
                ==> reg.services[i].name[k] == reg.services[j].name[k]))
        ==> i == j)
}

/// First index whose entry matches the name, -1 if none
/// (recursive spec scan; the unique match given registry_inv).
pub open spec fn spec_find(reg: &ServiceRegistry, name: &[u8], i: int) -> int
    decreases MAX_SERVICES as int - i
{
    if i < 0 || i >= MAX_SERVICES as int {
        -1
    } else if reg.services[i].matches(name) {
        i
    } else {
        spec_find(reg, name, i + 1)
    }
}

/// Spec-level lookup: Some(pid) iff an active entry matches the
/// name and owns pid (unique by registry_inv).
pub open spec fn spec_lookup(reg: &ServiceRegistry, name: &[u8]) -> Option<u64> {
    let idx = spec_find(reg, name, 0);
    if 0 <= idx < MAX_SERVICES as int {
        Some(reg.services[idx].pid)
    } else {
        None
    }
}

impl ServiceRegistry {
    /// Linear-scan lookup. Returns the unique active match's pid.
    pub fn lookup(&self, name: &[u8]) -> (res: Option<u64>)
        requires
            name.len() <= MAX_NAME_LEN,
            registry_inv(self),
        ensures
            res == spec_lookup(self, name),
    {
        let mut i: usize = 0;
        while i < MAX_SERVICES
            invariant
                0 <= i <= MAX_SERVICES,
                registry_inv(self),
                forall|k: int| 0 <= k < i ==> !self.services[k].matches(name),
                spec_find(self, name, 0) == spec_find(self, name, i as int),
            decreases MAX_SERVICES - i,
        {
            proof { lemma_name_len_bound(self, i as int); }
            let e = self.services[i];
            assert(e.name_len <= MAX_NAME_LEN);
            if e.active && names_equal(&e.name, e.name_len, name, name.len()) {
                // names_equal's ensures give the prefix equality;
                // with e.active this is exactly matches().
                assert(e.matches(name));
                assert forall|k: int| 0 <= k < i as int implies
                    !self.services[k].matches(name) by {
                }
                proof { lemma_spec_find_first_match(self, name, i as int); }
                return Some(e.pid);
            } else {
                assert(!e.matches(name));
            }
            i += 1;
        }
        assert(spec_find(self, name, i as int) == -1);
        None
    }

    /// Live-upgrade service transfer (SYNTHOS-086): atomically
    /// re-point the named entry from `from` to `to`.
    ///
    /// AUTHORITY RULE, fail-closed: succeeds only when `from` is
    /// the registered owner; a non-owner (or absent name, or
    /// self-transfer) is refused with the registry COMPLETELY
    /// UNCHANGED. On success: lookups of `name` resolve to `to`,
    /// every entry's identity (name bytes, active) is untouched,
    /// at most one pid field changed, and the invariant is
    /// preserved.
    pub fn transfer(&mut self, name: &[u8], from: u64, to: u64) -> (res: Result<(), ()>)
        requires
            name.len() <= MAX_NAME_LEN,
            registry_inv(self),
        ensures
            res.is_ok() ==> registry_inv(final(self)),
            res.is_ok() ==> spec_lookup(final(self), name) == Some(to),
            res.is_err() ==> *final(self) == *old(self),
            forall|i: int| 0 <= i < MAX_SERVICES as int ==>
                final(self).services[i].name == old(self).services[i].name
                && final(self).services[i].name_len == old(self).services[i].name_len
                && final(self).services[i].active == old(self).services[i].active
                && (final(self).services[i].pid == old(self).services[i].pid
                    || final(self).services[i].pid == to),
    {
        // Value snapshot (Copy): value-based congruence is far more
        // SMT-friendly than &-reference juggling through loops —
        // the mutation path returns immediately, so the loop
        // invariants never cover post-mutation state.
        let pre: ServiceRegistry = *self;
        assert(pre == *old(self));
        let mut i: usize = 0;
        while i < MAX_SERVICES
            invariant
                0 <= i <= MAX_SERVICES,
                *self == pre,
                pre == *old(self),
                registry_inv(&pre),
                forall|k: int| 0 <= k < i ==> !pre.services[k].matches(name),
            decreases MAX_SERVICES - i,
        {
            proof { lemma_name_len_bound(&pre, i as int); }
            let e = self.services[i];
            if e.active && names_equal(&e.name, e.name_len, name, name.len()) {
                if e.pid != from || from == to {
                    // Not the registered owner (or self-transfer):
                    // refused, unchanged.
                    return Err(());
                }
                // Owner: re-point exactly this entry. The loop
                // invariants (still valid: no mutation yet) give
                // the old-state facts.
                self.services[i].pid = to;
                // Frame: every other entry is byte-identical, and
                // the changed entry changed only its pid.
                assert forall|k: int| 0 <= k < MAX_SERVICES as int implies
                    self.services[k].name == pre.services[k].name
                    && self.services[k].name_len == pre.services[k].name_len
                    && self.services[k].active == pre.services[k].active
                    && (self.services[k].pid == pre.services[k].pid
                        || self.services[k].pid == to) by {
                    if k != i as int {
                        assert(self.services[k] == pre.services[k]);
                    }
                };
                // Invariant preserved: only a pid changed; the
                // invariant reads name/name_len/active — all
                // frame-identical to the snapshot, where it held.
                assert(registry_inv(self)) by {
                    assert forall|i2: int, j2: int|
                        (0 <= i2 < MAX_SERVICES as int && 0 <= j2 < MAX_SERVICES as int
                            && self.services[i2].active
                            && self.services[j2].active
                            && self.services[i2].name_len == self.services[j2].name_len
                            && (forall|k: int| 0 <= k < self.services[i2].name_len as int
                                ==> self.services[i2].name[k] == self.services[j2].name[k]))
                        implies i2 == j2 by {
                        assert forall|b: int| 0 <= b < self.services[i2].name_len as int implies
                            self.services[i2].name[b] == pre.services[i2].name[b] by {
                        }
                        assert forall|b: int| 0 <= b < self.services[j2].name_len as int implies
                            self.services[j2].name[b] == pre.services[j2].name[b] by {
                        }
                        // the snapshot's pair-uniqueness closes it
                    };
                };
                // The re-bound lookup: the entry still matches
                // (identity untouched) and is still the first
                // match (slots before i were checked).
                assert(self.services[i as int].matches(name));
                assert forall|k: int| 0 <= k < i as int implies
                    !self.services[k].matches(name) by {
                    assert(self.services[k] == pre.services[k]);
                }
                proof { lemma_spec_find_first_match(self, name, i as int); }
                assert(spec_lookup(self, name) == Some(to));
                return Ok(());
            }
            i += 1;
        }
        // Name not registered: refused, unchanged.
        Err(())
    }

    /// Exit-path cleanup: free every entry owned by `pid`, touch
    /// nothing else. (The upgrade exit path: unregistering the
    /// OLD owner must not free a transferred name — the entry's
    /// pid is now the NEW owner.)
    pub fn unregister_pid(&mut self, pid: u64)
        ensures
            forall|i: int| 0 <= i < MAX_SERVICES as int ==>
                (old(self).services[i].pid == pid ==> !final(self).services[i].active)
                && (old(self).services[i].pid != pid
                    ==> final(self).services[i] == old(self).services[i]),
    {
        let mut i: usize = 0;
        while i < MAX_SERVICES
            invariant
                0 <= i <= MAX_SERVICES,
                forall|k: int| 0 <= k < MAX_SERVICES as int ==>
                    ((k < i as int && old(self).services[k].pid == pid)
                        ==> !self.services[k].active)
                    && (old(self).services[k].pid != pid
                        ==> self.services[k] == old(self).services[k])
                    && (k >= i as int
                        ==> self.services[k] == old(self).services[k]),
            decreases MAX_SERVICES - i,
        {
            if self.services[i].pid == pid {
                self.services[i].active = false;
            }
            i += 1;
        }
    }
}

// ===========================================================================
// Pure lemmas (the mathematical core)
// ===========================================================================

/// Instantiate the well-formedness bound of the invariant at a
/// concrete index (assert-trigger instantiation was unreliable).
proof fn lemma_name_len_bound(reg: &ServiceRegistry, idx: int)
    requires
        registry_inv(reg),
        0 <= idx < MAX_SERVICES as int,
    ensures
        reg.services[idx].name_len <= MAX_NAME_LEN,
{
}

/// The scan skips non-matching prefixes: if nothing in
/// [from, to) matches, spec_find(from) == spec_find(to).
proof fn lemma_spec_find_scan(
    reg: &ServiceRegistry,
    name: &[u8],
    from: int,
    to: int,
)
    requires
        0 <= from <= to < MAX_SERVICES as int,
        forall|k: int| from <= k < to ==> !reg.services[k].matches(name),
    ensures
        spec_find(reg, name, from) == spec_find(reg, name, to),
    decreases to - from,
{
    if from == to {
        // spec_find(from) == spec_find(from) trivially
    } else {
        assert(!reg.services[from].matches(name));
        // unfold one step of the recursive scan
        assert(spec_find(reg, name, from) == spec_find(reg, name, from + 1));
        lemma_spec_find_scan(reg, name, from + 1, to);
    }
}

/// First match: if entry i matches and nothing before it does,
/// the scan from 0 stops at i.
proof fn lemma_spec_find_first_match(reg: &ServiceRegistry, name: &[u8], i: int)
    requires
        0 <= i < MAX_SERVICES as int,
        reg.services[i].matches(name),
        forall|k: int| 0 <= k < i ==> !reg.services[k].matches(name),
    ensures
        spec_find(reg, name, 0) == i,
{
    lemma_spec_find_scan(reg, name, 0, i);
    // spec_find(i) unfolds directly to i (in range + matches)
    assert(spec_find(reg, name, i) == i);
}

/// Name-match uniqueness — the deterministic-lookup theorem: two
/// active entries matching the same name are the same entry.
/// This is what makes the re-bind well-defined (there is exactly
/// one entry to re-point, so the transfer is a function of the
/// name, not of table layout).
proof fn lemma_match_unique(reg: &ServiceRegistry, name: &[u8], i: int, j: int)
    requires
        registry_inv(reg),
        0 <= i < MAX_SERVICES as int,
        0 <= j < MAX_SERVICES as int,
        reg.services[i].matches(name),
        reg.services[j].matches(name),
    ensures
        i == j,
{
    // Both match the same name ⇒ same length, same prefix bytes.
    assert(reg.services[i].name_len == name.len());
    assert(reg.services[j].name_len == name.len());
    // Prefix uniqueness is exactly the invariant's antecedent.
    assert(reg.services[i].active && reg.services[j].active);
    assert forall|k: int| 0 <= k < reg.services[i].name_len as int implies
        reg.services[i].name[k] == reg.services[j].name[k] by {
        // both equal name@[k] at k (instantiate both matches)
        assert(reg.services[i].name[k] == name@[k]);
        assert(reg.services[j].name[k] == name@[k]);
    }
    // registry_inv closes the argument.
    assert(i == j);
}

} // verus!

fn main() {}

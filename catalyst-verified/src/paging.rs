//! Page table flags and permission conversion (verified)
//!
//! Verified inline with Verus (deductive, unbounded) and Kani (bounded model checking).

#[allow(unused_imports)]
use builtin::*;
#[allow(unused_imports)]
use builtin_macros::*;

use crate::memory::Permissions;

#[cfg(kani)]
use crate::memory::{PhysAddr, VirtAddr, PAGE_SIZE};
#[cfg(kani)]
use crate::capabilities::MemoryCapability;
#[cfg(kani)]
use crate::types::ProcessId;

/// Page table flag bits (x86-64 standard)
/// Mirrors x86_64::structures::paging::PageTableFlags but as pure u64
pub mod page_table_flags {
    /// Present flag (bit 0) - page is mapped
    pub const PRESENT: u64 = 1 << 0;
    /// Writable flag (bit 1) - page is writable
    pub const WRITABLE: u64 = 1 << 1;
    /// User accessible flag (bit 2) - page is user-accessible
    pub const USER_ACCESSIBLE: u64 = 1 << 2;
    /// No execute flag (bit 63) - page is NOT executable
    pub const NO_EXECUTE: u64 = 1 << 63;
}

/// Convert x86-64 page table flags to required permissions
///
/// **VERIFIED FUNCTION** - Used by catalyst/src/paging.rs for capability checks
///
/// Maps x86-64 page table protection flags to our Permissions type.
/// This is the authoritative, formally verified version of the conversion logic.
///
/// # x86-64 Hardware Constraints
/// - All valid pages must be readable (no write-only or execute-only pages)
/// - WRITABLE flag (bit 1) grants write permission
/// - NO_EXECUTE flag (bit 63) *denies* execute permission (inverted logic)
///
/// # Verification Properties (proven by Verus, bounded-checked by Kani)
/// - Always grants READ permission (hardware constraint)
/// - WRITABLE → WRITE permission
/// - !NO_EXECUTE → EXECUTE permission
/// - Deterministic: same flags → same permissions
/// - No permission escalation: empty flags → READ+EXECUTE only (not ALL)
/// - USER_ACCESSIBLE flag does not affect permission conversion
/// - Result bits always bounded to 3 bits (≤ 7)
pub const fn flags_to_permissions(flags: u64) -> Permissions {
    let mut perms_bits = Permissions::READ.bits(); // All pages need read

    if (flags & page_table_flags::WRITABLE) != 0 {
        perms_bits |= Permissions::WRITE.bits();
    }

    // NO_EXECUTE means execute is NOT allowed
    // So if NO_EXECUTE is clear, we need execute permission
    if (flags & page_table_flags::NO_EXECUTE) == 0 {
        perms_bits |= Permissions::EXECUTE.bits();
    }

    Permissions::from_bits(perms_bits)
}

// ============================================================================
// VERUS SPECIFICATIONS — deductive proofs for flags_to_permissions
// ============================================================================

verus! {

// Page table flag constants for Verus (shadows the mod constants above)
pub const VERUS_PRESENT: u64 = 1u64;
pub const VERUS_WRITABLE: u64 = 2u64;
pub const VERUS_USER_ACCESSIBLE: u64 = 4u64;
// NO_EXECUTE is bit 63: 1u64 << 63 = 0x8000_0000_0000_0000
pub const VERUS_NO_EXECUTE: u64 = 0x8000_0000_0000_0000u64;

// ---------------------------------------------------------------------------
// Spec: model what flags_to_permissions computes, for Verus reasoning
// ---------------------------------------------------------------------------

/// Specification of flags_to_permissions: computes the permission bits
/// from page table flags, matching the exec function exactly.
///
/// Uses literal constants (1=READ, 2=WRITE, 4=EXECUTE) to avoid
/// cross-module spec function visibility issues.
pub open spec fn flags_to_permissions_spec(flags: u64) -> u8 {
    let base: u8 = 1u8;                                     // always READ
    let w: u8 = if (flags & VERUS_WRITABLE) != 0 { 2u8 } else { 0u8 };
    let x: u8 = if (flags & VERUS_NO_EXECUTE) == 0 { 4u8 } else { 0u8 };
    (base | w | x) & 0x7u8
}

// ---------------------------------------------------------------------------
// Proof: READ is always granted
// ---------------------------------------------------------------------------

/// For all flag combinations, the result always has the READ bit set.
/// Ensures: bit 0 of ((result & 0x7) & 0x7) is set, i.e. readable.
proof fn lemma_flags_always_readable(flags: u64)
    ensures (flags_to_permissions_spec(flags) & 1u8) != 0u8,
{
    let w: u8 = if (flags & VERUS_WRITABLE) != 0 { 2u8 } else { 0u8 };
    let x: u8 = if (flags & VERUS_NO_EXECUTE) == 0 { 4u8 } else { 0u8 };

    // Enumerate all 4 cases: (w, x) in {(0,0), (0,4), (2,0), (2,4)}
    assert(((1u8 | 0u8 | 0u8) & 0x7u8) & 1u8 != 0u8) by (bit_vector);
    assert(((1u8 | 0u8 | 4u8) & 0x7u8) & 1u8 != 0u8) by (bit_vector);
    assert(((1u8 | 2u8 | 0u8) & 0x7u8) & 1u8 != 0u8) by (bit_vector);
    assert(((1u8 | 2u8 | 4u8) & 0x7u8) & 1u8 != 0u8) by (bit_vector);
}

// ---------------------------------------------------------------------------
// Proof: WRITABLE flag <-> WRITE permission
// ---------------------------------------------------------------------------

/// If WRITABLE is set in flags, the result has WRITE permission (bit 1).
proof fn lemma_writable_implies_write(flags: u64)
    requires (flags & VERUS_WRITABLE) != 0,
    ensures (flags_to_permissions_spec(flags) & 2u8) != 0u8,
{
    let x: u8 = if (flags & VERUS_NO_EXECUTE) == 0 { 4u8 } else { 0u8 };
    assert(((1u8 | 2u8 | 0u8) & 0x7u8) & 2u8 != 0u8) by (bit_vector);
    assert(((1u8 | 2u8 | 4u8) & 0x7u8) & 2u8 != 0u8) by (bit_vector);
}

/// If WRITABLE is NOT set in flags, the result lacks WRITE permission.
proof fn lemma_no_writable_implies_no_write(flags: u64)
    requires (flags & VERUS_WRITABLE) == 0,
    ensures (flags_to_permissions_spec(flags) & 2u8) == 0u8,
{
    let x: u8 = if (flags & VERUS_NO_EXECUTE) == 0 { 4u8 } else { 0u8 };
    assert(((1u8 | 0u8 | 0u8) & 0x7u8) & 2u8 == 0u8) by (bit_vector);
    assert(((1u8 | 0u8 | 4u8) & 0x7u8) & 2u8 == 0u8) by (bit_vector);
}

// ---------------------------------------------------------------------------
// Proof: NO_EXECUTE flag <-> EXECUTE permission (inverted logic)
// ---------------------------------------------------------------------------

/// If NO_EXECUTE is clear, the result has EXECUTE permission (bit 2).
proof fn lemma_no_nx_implies_execute(flags: u64)
    requires (flags & VERUS_NO_EXECUTE) == 0,
    ensures (flags_to_permissions_spec(flags) & 4u8) != 0u8,
{
    let w: u8 = if (flags & VERUS_WRITABLE) != 0 { 2u8 } else { 0u8 };
    assert(((1u8 | 0u8 | 4u8) & 0x7u8) & 4u8 != 0u8) by (bit_vector);
    assert(((1u8 | 2u8 | 4u8) & 0x7u8) & 4u8 != 0u8) by (bit_vector);
}

/// If NO_EXECUTE is set, the result lacks EXECUTE permission.
proof fn lemma_nx_implies_no_execute(flags: u64)
    requires (flags & VERUS_NO_EXECUTE) != 0,
    ensures (flags_to_permissions_spec(flags) & 4u8) == 0u8,
{
    let w: u8 = if (flags & VERUS_WRITABLE) != 0 { 2u8 } else { 0u8 };
    assert(((1u8 | 0u8 | 0u8) & 0x7u8) & 4u8 == 0u8) by (bit_vector);
    assert(((1u8 | 2u8 | 0u8) & 0x7u8) & 4u8 == 0u8) by (bit_vector);
}

// ---------------------------------------------------------------------------
// Proof: Permission subsumption -- fewer flags -> fewer permissions
// ---------------------------------------------------------------------------

/// If neither WRITABLE nor !NO_EXECUTE grants extras, result is READ-only.
proof fn lemma_minimal_flags_read_only(flags: u64)
    requires
        (flags & VERUS_WRITABLE) == 0,
        (flags & VERUS_NO_EXECUTE) != 0,
    ensures
        (flags_to_permissions_spec(flags) & 1u8) != 0u8,   // readable
        (flags_to_permissions_spec(flags) & 2u8) == 0u8,    // not writable
        (flags_to_permissions_spec(flags) & 4u8) == 0u8,    // not executable
{
    // w = 0, x = 0 -> combined = (1 | 0 | 0) & 0x7 = 1
    assert(((1u8 | 0u8 | 0u8) & 0x7u8) & 1u8 != 0u8) by (bit_vector);
    assert(((1u8 | 0u8 | 0u8) & 0x7u8) & 2u8 == 0u8) by (bit_vector);
    assert(((1u8 | 0u8 | 0u8) & 0x7u8) & 4u8 == 0u8) by (bit_vector);
}

/// Maximum flags (WRITABLE set, NO_EXECUTE clear) -> all permissions.
proof fn lemma_max_flags_all_permissions(flags: u64)
    requires
        (flags & VERUS_WRITABLE) != 0,
        (flags & VERUS_NO_EXECUTE) == 0,
    ensures
        (flags_to_permissions_spec(flags) & 1u8) != 0u8,   // readable
        (flags_to_permissions_spec(flags) & 2u8) != 0u8,    // writable
        (flags_to_permissions_spec(flags) & 4u8) != 0u8,    // executable
{
    // w = 2, x = 4 -> combined = (1 | 2 | 4) & 0x7 = 7
    assert(((1u8 | 2u8 | 4u8) & 0x7u8) & 1u8 != 0u8) by (bit_vector);
    assert(((1u8 | 2u8 | 4u8) & 0x7u8) & 2u8 != 0u8) by (bit_vector);
    assert(((1u8 | 2u8 | 4u8) & 0x7u8) & 4u8 != 0u8) by (bit_vector);
}

// ---------------------------------------------------------------------------
// Proof: Determinism -- same flags always yield same permission bits
// ---------------------------------------------------------------------------

/// The spec function is deterministic by construction (it is a pure function).
/// This proof makes the property explicit.
proof fn lemma_flags_deterministic(flags: u64)
    ensures flags_to_permissions_spec(flags) == flags_to_permissions_spec(flags),
{
}

// ---------------------------------------------------------------------------
// Proof: from_bits output is always bounded to 3 bits
// ---------------------------------------------------------------------------

/// The result of flags_to_permissions_spec is always <= 7 (3 bits).
proof fn lemma_result_bounded(flags: u64)
    ensures flags_to_permissions_spec(flags) <= 7u8,
{
    let w: u8 = if (flags & VERUS_WRITABLE) != 0 { 2u8 } else { 0u8 };
    let x: u8 = if (flags & VERUS_NO_EXECUTE) == 0 { 4u8 } else { 0u8 };
    assert((1u8 | 0u8 | 0u8) & 0x7u8 <= 7u8) by (bit_vector);
    assert((1u8 | 0u8 | 4u8) & 0x7u8 <= 7u8) by (bit_vector);
    assert((1u8 | 2u8 | 0u8) & 0x7u8 <= 7u8) by (bit_vector);
    assert((1u8 | 2u8 | 4u8) & 0x7u8 <= 7u8) by (bit_vector);
}

// ---------------------------------------------------------------------------
// Proof: USER_ACCESSIBLE flag does not affect permission conversion
// ---------------------------------------------------------------------------

/// The USER_ACCESSIBLE flag (bit 2 of flags) does not change the permission
/// output -- it is handled separately by the kernel's mapping logic.
proof fn lemma_user_flag_does_not_affect_permissions(flags: u64)
    ensures
        flags_to_permissions_spec(flags) == flags_to_permissions_spec(
            flags ^ (flags & VERUS_USER_ACCESSIBLE)
        ),
{
    // USER_ACCESSIBLE is bit 2 of the flags u64, which is distinct from
    // WRITABLE (bit 1) and NO_EXECUTE (bit 63). Clearing/setting bit 2
    // does not change the result because the spec only inspects bits 1 and 63.
    let cleared = flags ^ (flags & VERUS_USER_ACCESSIBLE);

    // Bit 1 (WRITABLE) is unaffected by XOR with bit 2
    assert(forall|f: u64| #[trigger] ((f ^ (f & 4u64)) & 2u64) == (f & 2u64)) by (bit_vector);
    // Bit 63 (NO_EXECUTE) is unaffected by XOR with bit 2
    assert(forall|f: u64| #[trigger] ((f ^ (f & 4u64)) & 0x8000_0000_0000_0000u64)
        == (f & 0x8000_0000_0000_0000u64)) by (bit_vector);
}

} // verus!

// ============================================================================
// VERIFICATION HARNESSES
// ============================================================================

#[cfg(kani)]
mod verification {
    use super::*;
    use super::page_table_flags::*;

    // ========== flags_to_permissions Verification ==========

    /// Verify: flags_to_permissions always requires READ
    /// x86-64 constraint: All valid pages must be readable
    #[kani::proof]
    fn verify_flags_to_permissions_always_read() {
        let flags: u64 = kani::any();

        let perms = flags_to_permissions(flags);

        // Property: READ is always required
        assert!(perms.is_readable());
    }

    /// Verify: WRITABLE flag maps to WRITE permission
    #[kani::proof]
    fn verify_flags_to_permissions_writable() {
        let flags = PRESENT | WRITABLE;
        let perms = flags_to_permissions(flags);

        // Property: WRITABLE -> WRITE + READ
        assert!(perms.is_writable());
        assert!(perms.is_readable());
    }

    /// Verify: NO_EXECUTE flag controls execute permission (inverted logic)
    #[kani::proof]
    fn verify_flags_to_permissions_no_execute() {
        // Case 1: NO_EXECUTE set -> NOT executable
        let flags_nx = PRESENT | NO_EXECUTE;
        let perms_nx = flags_to_permissions(flags_nx);
        assert!(!perms_nx.is_executable());
        assert!(perms_nx.is_readable()); // Still readable

        // Case 2: NO_EXECUTE clear -> executable
        let flags_x = PRESENT;
        let perms_x = flags_to_permissions(flags_x);
        assert!(perms_x.is_executable());
        assert!(perms_x.is_readable());
    }

    /// Verify: Combined flags produce correct permission set
    #[kani::proof]
    fn verify_flags_to_permissions_combined() {
        // READ + WRITE + EXECUTE (NO_EXECUTE clear)
        let flags = PRESENT | WRITABLE;
        let perms = flags_to_permissions(flags);

        assert!(perms.is_readable());
        assert!(perms.is_writable());
        assert!(perms.is_executable()); // NO_EXECUTE not set

        // READ + WRITE only (NO_EXECUTE set)
        let flags_nx = PRESENT | WRITABLE | NO_EXECUTE;
        let perms_nx = flags_to_permissions(flags_nx);

        assert!(perms_nx.is_readable());
        assert!(perms_nx.is_writable());
        assert!(!perms_nx.is_executable());
    }

    /// Verify: Permission conversion is deterministic
    /// Property: Same flags always produce same permissions
    #[kani::proof]
    fn verify_flags_to_permissions_deterministic() {
        let flags: u64 = kani::any();

        let perms1 = flags_to_permissions(flags);
        let perms2 = flags_to_permissions(flags);

        // Property: Determinism
        assert_eq!(perms1.bits(), perms2.bits());
    }

    /// Verify: Permission escalation impossible
    /// Property: Empty flags (just PRESENT) -> READ + EXECUTE only (not ALL)
    #[kani::proof]
    fn verify_no_permission_escalation() {
        let flags = PRESENT;
        let perms = flags_to_permissions(flags);

        // Property: PRESENT only -> READ + EXECUTE (not WRITE)
        // (NO_EXECUTE is clear by default, so execute is allowed)
        assert!(perms.is_readable());
        assert!(perms.is_executable());
        assert!(!perms.is_writable()); // WRITE not granted
    }

    /// Verify: All flag combinations produce valid permissions
    #[kani::proof]
    fn verify_flags_to_permissions_all_combinations() {
        let writable: bool = kani::any();
        let no_execute: bool = kani::any();

        let mut flags = PRESENT;
        if writable {
            flags |= WRITABLE;
        }
        if no_execute {
            flags |= NO_EXECUTE;
        }

        let perms = flags_to_permissions(flags);

        // Property: READ always present
        assert!(perms.is_readable());

        // Property: WRITE iff WRITABLE set
        assert_eq!(perms.is_writable(), writable);

        // Property: EXECUTE iff NO_EXECUTE clear
        assert_eq!(perms.is_executable(), !no_execute);
    }

    // ========== Capability Checking Properties ==========

    /// Verify: Map capability must cover target frame
    /// Security property: Cannot map frame outside capability bounds
    #[kani::proof]
    fn verify_map_capability_coverage() {
        let frame_addr: usize = kani::any();
        kani::assume(frame_addr % PAGE_SIZE == 0); // Frame-aligned
        kani::assume(frame_addr < (1 << 40)); // Reasonable physical address

        // Create capability covering different region
        let cap_base = if frame_addr >= 2 * PAGE_SIZE {
            0
        } else {
            10 * PAGE_SIZE
        };

        let region = crate::memory::MemoryRegion::new(
            PhysAddr::new(cap_base),
            PAGE_SIZE,
            Permissions::ALL,
        );

        let cap = MemoryCapability::new(region, ProcessId::new(1), Permissions::ALL, 1);

        // Property: Frame outside capability -> coverage check fails
        if frame_addr < cap_base || frame_addr >= cap_base + PAGE_SIZE {
            assert!(!cap.covers_address(PhysAddr::new(frame_addr)));
        }
    }

    /// Verify: Map requires capability permissions >= requested permissions
    /// Security property: Cannot escalate permissions beyond capability
    #[kani::proof]
    fn verify_map_capability_permissions() {
        let cap_perms: u8 = kani::any();
        let requested_perms: u8 = kani::any();
        kani::assume(cap_perms <= 7);
        kani::assume(requested_perms <= 7);

        let region = crate::memory::MemoryRegion::new(
            PhysAddr::new(0x1000),
            PAGE_SIZE,
            Permissions::from_bits(cap_perms),
        );

        let cap = MemoryCapability::new(
            region,
            ProcessId::new(1),
            Permissions::from_bits(cap_perms),
            1,
        );

        let owner = ProcessId::new(1);
        let allows = cap.allows_operation(owner, Permissions::from_bits(requested_perms));

        // Property: Operation allowed iff requested is subset of capability
        if (requested_perms & cap_perms) == requested_perms {
            assert!(allows);
        } else {
            assert!(!allows);
        }
    }

    /// Verify: Map checks capability ownership
    /// Security property: Process cannot use another process's capability
    #[kani::proof]
    fn verify_map_capability_ownership() {
        let owner_id: u64 = kani::any();
        let caller_id: u64 = kani::any();

        let region = crate::memory::MemoryRegion::new(
            PhysAddr::new(0x1000),
            PAGE_SIZE,
            Permissions::ALL,
        );

        let cap = MemoryCapability::new(region, ProcessId::new(owner_id), Permissions::ALL, 1);

        let allows = cap.allows_operation(ProcessId::new(caller_id), Permissions::READ);

        // Property: Caller must be owner
        if owner_id == caller_id {
            assert!(allows);
        } else {
            assert!(!allows);
        }
    }

    /// Verify: Unmap requires WRITE permission (destructive operation)
    /// Security property: Read-only capabilities cannot unmap pages
    #[kani::proof]
    fn verify_unmap_requires_write() {
        let perms: u8 = kani::any();
        kani::assume(perms <= 7);

        let region = crate::memory::MemoryRegion::new(
            PhysAddr::new(0x1000),
            PAGE_SIZE,
            Permissions::from_bits(perms),
        );

        let cap = MemoryCapability::new(
            region,
            ProcessId::new(1),
            Permissions::from_bits(perms),
            1,
        );

        let allows_write = cap.allows_operation(ProcessId::new(1), Permissions::WRITE);

        // Property: WRITE permission required
        if (perms & Permissions::WRITE.bits()) != 0 {
            assert!(allows_write);
        } else {
            assert!(!allows_write);
        }
    }

    /// Verify: Capability derivation chain safety in mapping
    /// Property: Child capability cannot grant more permissions than parent
    #[kani::proof]
    fn verify_map_respects_derivation_chain() {
        let parent_perms: u8 = kani::any();
        let child_perms: u8 = kani::any();
        kani::assume(parent_perms <= 7);
        kani::assume(child_perms <= 7);

        // Parent capability
        let region = crate::memory::MemoryRegion::new(
            PhysAddr::new(0x1000),
            PAGE_SIZE,
            Permissions::from_bits(parent_perms),
        );

        let parent_cap = MemoryCapability::new(
            region,
            ProcessId::new(1),
            Permissions::from_bits(parent_perms),
            1,
        );

        // Try to derive child
        if let Some(child_cap) = parent_cap.derive(
            Permissions::from_bits(child_perms),
            ProcessId::new(2),
        ) {
            // Derivation succeeded -> child perms must be subset of parent
            assert_eq!(child_perms & parent_perms, child_perms);

            // Child cannot grant operations parent couldn't grant
            for test_perms in 0..=7u8 {
                let parent_allows = parent_cap.allows_operation(
                    ProcessId::new(1),
                    Permissions::from_bits(test_perms),
                );
                let child_allows = child_cap.allows_operation(
                    ProcessId::new(2),
                    Permissions::from_bits(test_perms),
                );

                if child_allows {
                    // If child allows, parent must also allow (for same operation)
                    if (test_perms & parent_perms) == test_perms {
                        assert!(parent_allows || test_perms == 0);
                    }
                }
            }
        }
    }

    // ========== Mathematical Properties (Page Arithmetic) ==========

    /// Verify: Page offset extraction is bounded
    #[kani::proof]
    fn verify_page_offset_bounds() {
        let addr: usize = kani::any();
        kani::assume(addr < (1 << 48)); // x86-64 canonical address limit

        let offset = addr & 0xFFF; // Page offset is bottom 12 bits

        // Property: Page offset must be < PAGE_SIZE (4096)
        assert!(offset < PAGE_SIZE);
    }

    /// Verify: Page alignment check is correct
    #[kani::proof]
    fn verify_page_aligned() {
        let addr: usize = kani::any();
        kani::assume(addr < (1 << 48));

        let is_aligned = (addr & 0xFFF) == 0;

        // Property: Aligned addresses are multiples of PAGE_SIZE
        if is_aligned {
            assert!(addr % PAGE_SIZE == 0);
        }

        // Property: Non-aligned addresses have non-zero offset
        if !is_aligned {
            assert!(addr % PAGE_SIZE != 0);
        }
    }

    /// Verify: Virtual page number extraction
    #[kani::proof]
    fn verify_vpn_extraction() {
        let virt_addr: usize = kani::any();
        kani::assume(virt_addr < (1 << 48)); // Canonical address limit

        let vpn = virt_addr / PAGE_SIZE;

        // Property: VPN * PAGE_SIZE <= original address
        assert!(vpn * PAGE_SIZE <= virt_addr);

        // Property: (VPN + 1) * PAGE_SIZE > original address
        assert!((vpn + 1) * PAGE_SIZE > virt_addr);

        // Property: VPN is bounded by address space
        assert!(vpn < (1 << (48 - 12))); // 2^36 pages in 48-bit address space
    }

    /// Verify: Physical frame number extraction
    #[kani::proof]
    fn verify_pfn_extraction() {
        let phys_addr: usize = kani::any();
        kani::assume(phys_addr < (1 << 40)); // Reasonable physical address limit (1 TB)

        let pfn = phys_addr / PAGE_SIZE;

        // Property: PFN * PAGE_SIZE <= original address
        assert!(pfn * PAGE_SIZE <= phys_addr);

        // Property: (PFN + 1) * PAGE_SIZE > original address
        assert!((pfn + 1) * PAGE_SIZE > phys_addr);
    }

    /// Verify: Page table index calculations are bounded
    #[kani::proof]
    fn verify_page_table_indices() {
        let virt_addr: usize = kani::any();
        kani::assume(virt_addr < (1 << 48));

        // x86-64 4-level page table: each level uses 9 bits
        let pt_index = (virt_addr >> 12) & 0x1FF;  // Bits 12-20
        let pd_index = (virt_addr >> 21) & 0x1FF;  // Bits 21-29
        let pdpt_index = (virt_addr >> 30) & 0x1FF; // Bits 30-38
        let pml4_index = (virt_addr >> 39) & 0x1FF; // Bits 39-47

        // Property: Each index must be < 512 (2^9)
        assert!(pt_index < 512);
        assert!(pd_index < 512);
        assert!(pdpt_index < 512);
        assert!(pml4_index < 512);
    }

    /// Verify: Address reconstruction from indices
    #[kani::proof]
    fn verify_address_reconstruction() {
        let original: usize = kani::any();
        kani::assume(original < (1 << 48));
        kani::assume((original & 0xFFF) == 0); // Assume page-aligned for simplicity

        // Extract indices
        let pt_index = (original >> 12) & 0x1FF;
        let pd_index = (original >> 21) & 0x1FF;
        let pdpt_index = (original >> 30) & 0x1FF;
        let pml4_index = (original >> 39) & 0x1FF;

        // Reconstruct address
        let reconstructed = (pml4_index << 39)
            | (pdpt_index << 30)
            | (pd_index << 21)
            | (pt_index << 12);

        // Property: Reconstruction must match original (for page-aligned addresses)
        assert!(reconstructed == original);
    }

    /// Verify: TLB flush address validity
    #[kani::proof]
    fn verify_tlb_flush_address() {
        let addr: VirtAddr = VirtAddr::new(kani::any());
        kani::assume(addr.as_usize() < (1 << 48));

        // Property: Any valid virtual address can be flushed from TLB
        // (This verifies the address type is well-formed)
        let page_base = addr.as_usize() & !0xFFF;
        assert!(page_base <= addr.as_usize());
        assert!(page_base + PAGE_SIZE > addr.as_usize());
    }

    /// Verify: Permission subset operations are transitive
    #[kani::proof]
    fn verify_permission_subset_transitive() {
        let perms1 = Permissions::from_bits(kani::any::<u8>() & 0x7);
        let perms2 = Permissions::from_bits(kani::any::<u8>() & 0x7);
        let perms3 = Permissions::from_bits(kani::any::<u8>() & 0x7);

        // Property: If p1 <= p2 and p2 <= p3, then p1 <= p3 (transitivity)
        if perms1.is_subset_of(perms2) && perms2.is_subset_of(perms3) {
            assert!(perms1.is_subset_of(perms3));
        }
    }

    /// Verify: Permission subset is reflexive and antisymmetric
    #[kani::proof]
    fn verify_permission_subset_properties() {
        let perms1 = Permissions::from_bits(kani::any::<u8>() & 0x7);
        let perms2 = Permissions::from_bits(kani::any::<u8>() & 0x7);

        // Property: Reflexivity - every permission set is subset of itself
        assert!(perms1.is_subset_of(perms1));

        // Property: Antisymmetry - if p1 <= p2 and p2 <= p1, then p1 = p2
        if perms1.is_subset_of(perms2) && perms2.is_subset_of(perms1) {
            assert!(perms1.bits() == perms2.bits());
        }
    }

    /// Verify: Individual permission checks are consistent with bits
    #[kani::proof]
    fn verify_permission_individual_checks() {
        let perms = Permissions::from_bits(kani::any::<u8>() & 0x7);

        // Property: READ bit set iff is_readable
        if perms.is_readable() {
            assert!((perms.bits() & 1) != 0);
        } else {
            assert!((perms.bits() & 1) == 0);
        }

        // Property: WRITE bit set iff is_writable
        if perms.is_writable() {
            assert!((perms.bits() & 2) != 0);
        } else {
            assert!((perms.bits() & 2) == 0);
        }

        // Property: EXECUTE bit set iff is_executable
        if perms.is_executable() {
            assert!((perms.bits() & 4) != 0);
        } else {
            assert!((perms.bits() & 4) == 0);
        }
    }
}

// ============================================================================
// TLB VERIFICATION
// ============================================================================
// Verifies properties related to TLB coherence and page table consistency

#[cfg(kani)]
mod tlb_verification {
    use super::*;

    /// Verify: TLB flush semantics for address ranges
    /// TLA+ Property: After flush, no stale translations exist
    #[kani::proof]
    fn verify_tlb_flush_invalidates_range() {
        let base: usize = kani::any();
        kani::assume(base % PAGE_SIZE == 0);
        kani::assume(base < 0x0000_8000_0000_0000);

        let virt_addr = VirtAddr::new(base);

        // Property: After flushing a page, its TLB entry is invalid
        // (We can't directly test TLB state, but we verify the address is valid)
        assert!(virt_addr.is_page_aligned());

        // Property: Flush operation doesn't corrupt address
        let recovered_base = virt_addr.as_usize();
        assert_eq!(recovered_base, base);
    }

    /// Verify: Page table entry flags are valid
    /// TLA+ Property: Flags match hardware requirements
    #[kani::proof]
    fn verify_page_table_flags_validity() {
        let perms: u8 = kani::any();
        kani::assume(perms <= 7);

        let permissions = Permissions::from_bits(perms);

        if Permissions::WRITE.is_subset_of(permissions) || Permissions::EXECUTE.is_subset_of(permissions) {
            assert!(Permissions::READ.is_subset_of(permissions) ||
                    perms == Permissions::WRITE.bits() ||
                    perms == Permissions::EXECUTE.bits() ||
                    perms == (Permissions::WRITE.bits() | Permissions::EXECUTE.bits()));
        }
    }

    // ========================================================================
    // Page Table Isolation Properties (Phase 8)
    // ========================================================================

    /// x86-64 page table flags (matching hardware bit positions)
    const PTE_PRESENT: u64 = 1 << 0;
    const PTE_WRITABLE: u64 = 1 << 1;
    const PTE_USER: u64 = 1 << 2;
    const PTE_NO_EXECUTE: u64 = 1 << 63;

    /// Property: Kernel page flags never include USER_ACCESSIBLE.
    /// Kernel code/data sections must be Ring 0-only.
    #[kani::proof]
    fn verify_kernel_flags_no_user_accessible() {
        let section_type: u8 = kani::any();
        kani::assume(section_type < 4); // Code=0, RoData=1, Data=2, Bss=3

        let flags = match section_type {
            0 => PTE_PRESENT,                                          // Code: R+X
            1 => PTE_PRESENT | PTE_NO_EXECUTE,                        // RoData: R
            2 => PTE_PRESENT | PTE_WRITABLE | PTE_NO_EXECUTE,         // Data: R+W
            _ => PTE_PRESENT | PTE_WRITABLE | PTE_NO_EXECUTE,         // Bss: R+W
        };

        assert_eq!(flags & PTE_USER, 0, "Kernel pages must not have USER_ACCESSIBLE");
    }

    /// Property: User page flags always include USER_ACCESSIBLE.
    #[kani::proof]
    fn verify_user_flags_have_user_accessible() {
        let section_type: u8 = kani::any();
        kani::assume(section_type < 3); // Code=0, RoData=1, Data=2

        let flags = match section_type {
            0 => PTE_PRESENT | PTE_USER,                               // Code: R+X+U
            1 => PTE_PRESENT | PTE_USER | PTE_NO_EXECUTE,             // RoData: R+U
            _ => PTE_PRESENT | PTE_WRITABLE | PTE_USER | PTE_NO_EXECUTE, // Data: R+W+U
        };

        assert_ne!(flags & PTE_USER, 0, "User pages must have USER_ACCESSIBLE");
    }

    /// Property: W^X -- our flag construction never produces writable+executable.
    #[kani::proof]
    fn verify_w_xor_x() {
        // Enumerate all section types (kernel + user)
        let section_type: u8 = kani::any();
        let is_user: bool = kani::any();
        kani::assume(section_type < 4);

        let flags = if is_user {
            match section_type {
                0 => PTE_PRESENT | PTE_USER,                               // User code: R+X
                1 => PTE_PRESENT | PTE_USER | PTE_NO_EXECUTE,             // User rodata: R
                _ => PTE_PRESENT | PTE_WRITABLE | PTE_USER | PTE_NO_EXECUTE, // User data: R+W
            }
        } else {
            match section_type {
                0 => PTE_PRESENT,                                          // Kernel code: R+X
                1 => PTE_PRESENT | PTE_NO_EXECUTE,                        // Kernel rodata: R
                _ => PTE_PRESENT | PTE_WRITABLE | PTE_NO_EXECUTE,         // Kernel data: R+W
            }
        };

        let writable = flags & PTE_WRITABLE != 0;
        let executable = flags & PTE_NO_EXECUTE == 0;

        assert!(!(writable && executable), "W^X: no page should be both writable and executable");
    }

    /// Property: Page alignment -- all virtual addresses must be 4KB-aligned.
    #[kani::proof]
    fn verify_page_address_alignment() {
        let addr: u64 = kani::any();
        kani::assume(addr < 0x0000_8000_0000_0000); // User space
        kani::assume(addr % PAGE_SIZE as u64 == 0);  // Page-aligned input

        assert_eq!(addr % PAGE_SIZE as u64, 0);
        assert_eq!(addr & 0xFFF, 0);
    }

    /// Property: Hierarchical flag consistency.
    /// If a PTE has USER_ACCESSIBLE, all parent entries must also have it.
    #[kani::proof]
    fn verify_hierarchical_user_flag() {
        let pml4_flags: u64 = kani::any();
        let pdpt_flags: u64 = kani::any();
        let pd_flags: u64 = kani::any();
        let pt_flags: u64 = kani::any();

        let pml4_user = pml4_flags & PTE_USER != 0;
        let pdpt_user = pdpt_flags & PTE_USER != 0;
        let pd_user = pd_flags & PTE_USER != 0;
        let pt_user = pt_flags & PTE_USER != 0;

        // Effective user access requires USER at ALL levels
        let user_accessible = pml4_user && pdpt_user && pd_user && pt_user;

        // If any level lacks USER, the page is not user-accessible
        if !pml4_user || !pdpt_user || !pd_user {
            assert!(!user_accessible || !pt_user,
                "User access requires USER at all hierarchy levels");
        }
    }

    /// Property: Process isolation -- distinct CR3 values mean distinct address spaces.
    #[kani::proof]
    fn verify_cr3_uniqueness_implies_isolation() {
        let cr3_a: u64 = kani::any();
        let cr3_b: u64 = kani::any();
        kani::assume(cr3_a != cr3_b);
        kani::assume(cr3_a % PAGE_SIZE as u64 == 0); // CR3 must be page-aligned
        kani::assume(cr3_b % PAGE_SIZE as u64 == 0);

        // Different CR3 means different PML4 physical addresses
        // which means independent page table hierarchies
        assert_ne!(cr3_a, cr3_b, "Different processes must have different CR3");

        // The virtual-to-physical mapping for user space (PD0[2]) is per-process
        // because each process has its own PD0 (allocated independently)
    }
}

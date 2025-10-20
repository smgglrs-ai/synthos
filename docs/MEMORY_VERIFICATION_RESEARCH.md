# Research: Formally Verified Memory Management for Microkernels

**Research Date:** October 19, 2025
**Focus:** Memory management verification strategies for SynthOS Phase 3
**Target Application:** SynthOS Catalyst microkernel memory subsystem

## Executive Summary

This document surveys memory management approaches in formally verified microkernels (seL4, CertiKOS) and provides concrete recommendations for SynthOS's Phase 3 memory subsystem. We focus on capability-based memory protection, page table verification, and TLA+ specification strategies suitable for a no_std Rust microkernel.

### Key Findings

1. **Capability-Based Memory Model:** seL4's untyped memory abstraction provides both security and verifiability through capability-based access control
2. **Layered Verification:** CertiKOS demonstrates successful memory isolation proofs using compositional verification in Coq with separation logic
3. **Page Table Verification:** x86-64 paging requires careful modeling of 4-level hierarchies, TLB behavior, and entry flags
4. **TLA+ Modeling:** Memory systems can be specified in TLA+ focusing on allocation invariants and isolation properties
5. **Rust Implementation:** The x86_64 crate provides verified-friendly page table abstractions suitable for no_std kernels
6. **Kani Verification:** Bounded model checking can prove memory safety properties for fixed-size allocators

---

## 1. seL4 Memory Management

### 1.1 Core Concepts

seL4 uses a **capability-based memory model** where all memory access is mediated through unforgeable capability tokens. This design provides both security and formal verifiability.

**Key Abstractions:**
- **Untyped Memory:** Raw physical memory with no assigned type
- **Typed Memory Objects:** Kernel objects derived from untyped memory (page tables, frames, endpoints)
- **Capabilities:** Unforgeable tokens granting access to memory objects
- **Retyping:** Converting untyped memory into typed objects via capability operations

**Reference:** seL4 API Documentation - https://docs.sel4.systems/

### 1.2 Untyped Memory Abstraction

Untyped memory represents raw physical memory that can be **retyped** into kernel objects. This abstraction enables:

1. **Capability-based allocation:** All memory allocation requires holding an untyped capability
2. **Capability derivation:** Child capabilities are derived from parent untyped regions
3. **Revocation:** Deleting parent capability revokes all derived children
4. **Size alignment:** Untyped regions are power-of-2 sized for efficient management

**Example Operations (from seL4 API):**
```c
// Retype untyped memory into page frames
seL4_Untyped_Retype(
    untyped_cap,        // Capability to untyped memory
    seL4_X86_4K,        // Object type (4KB page)
    size_bits,          // Object size (log2)
    cnode,              // Destination CNode
    node_index,         // Slot in CNode
    node_depth,         // Depth of CNode
    num_objects         // Number of objects to create
);

// Map page into address space
seL4_X86_Page_Map(
    page_cap,           // Capability to page
    vspace_cap,         // Capability to page directory
    vaddr,              // Virtual address
    rights,             // Access rights (read/write/execute)
    attributes          // VM attributes (caching, etc.)
);
```

**Verified Properties:**
- **Type safety:** Only valid retyping operations succeed
- **Capability integrity:** Capabilities cannot be forged or corrupted
- **Memory isolation:** Processes can only access memory via valid capabilities

### 1.3 Memory Capabilities

seL4 defines several capability types for memory management:

| Capability Type | Purpose | Operations |
|----------------|---------|------------|
| Untyped | Raw physical memory | Retype into typed objects |
| Frame (Page) | Page of physical memory | Map/Unmap from virtual address space |
| Page Table | Level 1 page table | Install in page directory |
| Page Directory | Level 2 page table | Install in PDPT |
| PDPT | Level 3 page table | Install in PML4 |
| PML4 | Level 4 page table (root) | Set as root page table (CR3) |

**Capability Derivation Rules:**
1. Child capabilities inherit properties from parent
2. Rights can only be reduced, never increased
3. Derivation creates a capability tree for revocation
4. Delete operation removes all derived children

### 1.4 Page Table Management

seL4 manages x86-64's 4-level page table hierarchy through capabilities:

**Page Table Hierarchy:**
```
PML4 (Level 4) -> 512 entries -> 256 TiB
  └─> PDPT (Level 3) -> 512 entries -> 512 GiB
      └─> PD (Level 2) -> 512 entries -> 1 GiB
          └─> PT (Level 1) -> 512 entries -> 2 MiB
              └─> Frame (4 KiB page)
```

**Verified Invariants:**
- Page table entries are valid before installation
- No circular page table references
- Mapped pages have appropriate capabilities
- Unmapped pages cannot be accessed

**Reference:** seL4 Manual - Page Table Structures

### 1.5 Verified Properties

seL4's memory management verification (in Isabelle/HOL) proves:

1. **Functional Correctness:** Implementation matches specification
2. **Integrity:** Processes cannot access memory without valid capabilities
3. **Isolation:** Memory regions are properly isolated between processes
4. **Authority Confinement:** Capabilities cannot be escalated
5. **Spatial Safety:** No out-of-bounds memory access

**NOT Verified:**
- Temporal safety (use-after-free) - prevented by design (no free)
- Quantitative properties (allocation performance)
- Real-time allocation bounds

**References:**
- seL4 Verification: https://github.com/seL4/l4v
- Klein, G., et al. (2009). "seL4: Formal verification of an OS kernel." SOSP.

---

## 2. CertiKOS Memory Management

### 2.1 Layered Verification Approach

CertiKOS uses **compositional verification** where the OS is divided into abstraction layers, each verified independently and composed.

**Memory Management Layers:**
```
Layer N:   High-level memory allocation (malloc/free interface)
Layer N-1: Page allocator with bitmap
Layer N-2: Physical memory manager
Layer N-3: Page table walker
Layer N-4: Raw page table entries
```

Each layer:
1. Provides an abstract specification
2. Has an implementation in C/assembly
3. Proves refinement to its specification
4. Hides implementation details from upper layers

**Reference:** Gu, R., et al. (2016). "CertiKOS: An Extensible Architecture for Building Certified Concurrent OS Kernels." OSDI.

### 2.2 Separation Logic for Memory Isolation

CertiKOS uses **separation logic** in Coq to prove memory isolation between processes:

**Key Concepts:**
- **Separation conjunction (*):** `P * Q` means P and Q hold for disjoint memory regions
- **Points-to predicate:** `x ↦ v` means location x contains value v
- **Frame rule:** If operation modifies region P, it doesn't affect separate region Q

**Example Invariant (conceptual):**
```coq
(* Process 1's memory is separate from Process 2's memory *)
Theorem process_isolation:
  forall (p1_mem p2_mem : mem_region) (p1_data p2_data : data),
    p1_mem ↦ p1_data * p2_mem ↦ p2_data
    -> disjoint p1_mem p2_mem.
```

**Verification Strategy:**
1. Model memory as finite maps from addresses to values
2. Use separation logic to reason about disjoint regions
3. Prove that page table mappings enforce separation
4. Show that system calls preserve memory isolation

### 2.3 Page Table Verification

CertiKOS verifies page table operations through multiple abstraction layers:

**Layer 1: Page Table Entries (PTE)**
```c
// Abstract specification
Spec: set_pte(pde_t* pd, vaddr_t va, paddr_t pa, flags_t flags)
  Requires: pd is valid page directory
  Requires: va and pa are page-aligned
  Ensures: Virtual address va maps to physical address pa
  Ensures: PTE has specified flags (R/W/X)
  Ensures: Other mappings unchanged
```

**Layer 2: Page Table Walker**
```c
// Abstract specification
Spec: vaddr_to_paddr(vaddr_t va) -> option<paddr_t>
  Requires: Current page table is valid
  Ensures: Returns Some(pa) if va is mapped to pa
  Ensures: Returns None if va is unmapped
  Ensures: No side effects
```

**Layer 3: Memory Access**
```c
// Abstract specification
Spec: read_mem(vaddr_t va) -> option<value>
  Requires: Current process has read permission for va
  Ensures: Returns Some(v) if va is readable and contains v
  Ensures: Returns None if va is inaccessible
  Ensures: No side effects
```

**Verified Properties:**
- Page table walk correctness (virtual to physical translation)
- TLB coherency (flush after page table modification)
- Permission enforcement (read/write/execute flags respected)
- Isolation (process cannot access other process's memory)

### 2.4 Memory Allocation Verification

CertiKOS verifies a simple page allocator:

**Allocator Specification:**
```coq
Definition alloc_page : state -> option (state * page) :=
  match find_free_page(s) with
  | Some p => Some (mark_allocated(s, p), p)
  | None => None
  end.

Theorem alloc_page_correct:
  forall s p s',
    alloc_page s = Some (s', p) ->
    is_free(s, p) /\ is_allocated(s', p).
```

**Verified Invariants:**
1. **No double allocation:** Allocated page is marked busy
2. **Free list integrity:** Free list only contains free pages
3. **Bounded allocation:** Total allocated pages ≤ total physical pages
4. **Page ownership:** Each page has at most one owner

**Reference:** USENIX OSDI 2016 - https://www.usenix.org/conference/osdi16/technical-sessions/presentation/gu

---

## 3. Page Table Management in Verified Kernels

### 3.1 x86-64 Page Table Architecture

Modern x86-64 processors use a **4-level page table** in long mode (48-bit addressing):

**Virtual Address Breakdown (48 bits):**
```
Bits 47-39: PML4 index (9 bits, 512 entries)
Bits 38-30: PDPT index (9 bits, 512 entries)
Bits 29-21: PD index (9 bits, 512 entries)
Bits 20-12: PT index (9 bits, 512 entries)
Bits 11-0:  Page offset (12 bits, 4096 bytes)
```

**Page Table Entry (PTE) Format (64 bits):**
```
Bit 0:     Present (P)
Bit 1:     Read/Write (R/W)
Bit 2:     User/Supervisor (U/S)
Bit 3:     Page-level Write-Through (PWT)
Bit 4:     Page-level Cache Disable (PCD)
Bit 5:     Accessed (A)
Bit 6:     Dirty (D)
Bit 7:     Page Size (PS) - 0 for 4KB, 1 for huge page
Bit 8:     Global (G)
Bits 9-11: Available for OS use
Bits 12-51: Physical address (40 bits)
Bit 63:    Execute Disable (XD/NX)
```

**Reference:** OSDev Wiki - https://wiki.osdev.org/Page_Tables

### 3.2 Page Table Invariants

Verified kernels must maintain several critical page table invariants:

#### 3.2.1 Structural Invariants

**Well-formedness:**
```tla
PageTableWellFormed ==
    \A level \in 1..4 :
        \A entry \in PageTable[level] :
            entry.present => ValidPhysicalAddress(entry.address)
```

**No Cycles:**
```tla
PageTableAcyclic ==
    \* Page tables cannot reference themselves
    \A pml4_entry \in PML4 :
        \A pdpt_entry \in PointedTo(pml4_entry) :
            \A pd_entry \in PointedTo(pdpt_entry) :
                pd_entry.address # pml4_entry.address
```

**Canonical Addresses:**
```tla
CanonicalAddresses ==
    \A va \in VirtualAddress :
        \* Bits 48-63 must match bit 47 (sign extension)
        (Bit(va, 47) = 0 => Bits(va, 48, 63) = 0) /\
        (Bit(va, 47) = 1 => Bits(va, 48, 63) = 0xFFFF)
```

#### 3.2.2 Access Control Invariants

**Permission Monotonicity:**
```tla
PermissionMonotonicity ==
    \* Child pages cannot have more permissions than parent tables
    \A pml4_e \in PML4, pdpt_e \in PDPT[pml4_e], pd_e \in PD[pdpt_e], pt_e \in PT[pd_e] :
        /\ pt_e.writable => pd_e.writable /\ pdpt_e.writable /\ pml4_e.writable
        /\ pt_e.user => pd_e.user /\ pdpt_e.user /\ pml4_e.user
```

**Isolation Invariant:**
```tla
ProcessMemoryIsolation ==
    \A p1, p2 \in Process :
        p1 # p2 =>
            \A va \in VirtualAddress :
                (Mapped(p1.page_table, va) /\ Mapped(p2.page_table, va)) =>
                    Translate(p1.page_table, va) # Translate(p2.page_table, va)
```

### 3.3 TLB (Translation Lookaside Buffer) Handling

The TLB caches page table translations for performance, but must be managed carefully:

**TLB Coherency Invariant:**
```tla
TLBCoherent ==
    \A va \in VirtualAddress :
        va \in TLB =>
            TLB[va] = PageTableWalk(CurrentPageTable, va)
```

**TLB Flush Requirements:**
```rust
// After modifying page table, flush TLB
fn unmap_page(va: VirtualAddr) {
    // 1. Remove page table entry
    page_table.clear_entry(va);

    // 2. Flush TLB for this address
    flush_tlb_single(va);

    // Invariant: TLB no longer caches stale translation
}

// After switching page tables, flush entire TLB
fn switch_page_table(new_pt: PhysAddr) {
    unsafe {
        // Set CR3 register (implicitly flushes TLB)
        asm!("mov cr3, {}", in(reg) new_pt.as_u64());
    }
}
```

**Reference:** Intel SDM Vol. 3A, Section 4.10

### 3.4 Huge Pages

x86-64 supports larger page sizes for reduced TLB pressure:

**Page Sizes:**
- 4 KiB: Standard pages (all levels)
- 2 MiB: Huge pages (PS bit in PD entry)
- 1 GiB: Huge pages (PS bit in PDPT entry)

**Verification Considerations:**
```tla
HugePageInvariant ==
    \A entry \in PageDirectory :
        entry.page_size = TRUE =>
            /\ Aligned(entry.address, 2_MiB)
            /\ \* No PT level below this entry
```

**Performance vs. Flexibility Trade-off:**
- 4 KiB pages: Fine-grained control, more page table overhead
- 2 MiB pages: Reduced overhead, ~23% potential waste
- 1 GiB pages: Minimal overhead, high waste for small allocations

**Reference:** OSDev Wiki - https://wiki.osdev.org/Setting_Up_Paging

---

## 4. Capability-Based Memory Protection

### 4.1 Memory Capability Design

A capability-based memory system uses unforgeable tokens to control memory access:

**Capability Structure:**
```rust
pub struct MemoryCapability {
    /// Base physical address (page-aligned)
    pub base: PhysAddr,

    /// Size in bytes (power-of-2)
    pub size: usize,

    /// Access permissions
    pub permissions: Permissions,

    /// Capability type
    pub cap_type: CapabilityType,
}

pub struct Permissions {
    pub read: bool,
    pub write: bool,
    pub execute: bool,
}

pub enum CapabilityType {
    /// Untyped physical memory (can be retyped)
    Untyped,

    /// Page frame (can be mapped)
    Frame,

    /// Page table structure
    PageTable { level: PageTableLevel },

    /// Memory-mapped I/O region
    DeviceMemory,
}
```

### 4.2 Capability Operations

**Retype (Untyped → Typed):**
```rust
/// Convert untyped memory into typed object
/// Returns None if capability is wrong type or size mismatch
fn retype(
    untyped_cap: MemoryCapability,
    target_type: CapabilityType,
    size: usize,
) -> Option<MemoryCapability> {
    // Verify preconditions
    if untyped_cap.cap_type != CapabilityType::Untyped {
        return None;
    }
    if size > untyped_cap.size {
        return None;
    }

    // Create new capability with reduced size
    Some(MemoryCapability {
        base: untyped_cap.base,
        size,
        permissions: untyped_cap.permissions,
        cap_type: target_type,
    })
}
```

**Map (Frame → Virtual Address):**
```rust
/// Map physical frame into virtual address space
/// Returns error if permissions insufficient or address already mapped
fn map_page(
    frame_cap: MemoryCapability,
    page_table_cap: MemoryCapability,
    vaddr: VirtualAddr,
    permissions: Permissions,
) -> Result<(), MapError> {
    // Verify capabilities
    if frame_cap.cap_type != CapabilityType::Frame {
        return Err(MapError::WrongCapabilityType);
    }
    if !frame_cap.permissions.contains(permissions) {
        return Err(MapError::InsufficientPermissions);
    }

    // Perform mapping
    install_page_table_entry(page_table_cap, vaddr, frame_cap.base, permissions);

    Ok(())
}
```

### 4.3 Capability Derivation

Capabilities form a **derivation tree** for revocation:

```
Untyped(0x1000_0000, 1 GiB)
  ├─> Untyped(0x1000_0000, 2 MiB) [Process A]
  │     ├─> Frame(0x1000_0000, 4 KiB)
  │     └─> Frame(0x1000_1000, 4 KiB)
  └─> Untyped(0x1020_0000, 2 MiB) [Process B]
        ├─> PageTable(0x1020_0000, 4 KiB)
        └─> Frame(0x1020_1000, 4 KiB)
```

**Revocation:**
```rust
/// Delete capability and all derived children
fn revoke(cap: CapabilityId) {
    // Recursively delete all capabilities derived from cap
    for child in get_derived_capabilities(cap) {
        revoke(child);
    }

    // Delete the capability itself
    delete_capability(cap);
}
```

**Verified Property:**
```tla
CapabilityIntegrity ==
    \* Revoking a capability removes all derived capabilities
    \A cap \in Capability :
        Revoked(cap) =>
            \A derived \in DerivedFrom(cap) : Revoked(derived)
```

### 4.4 Capability Invariants for Memory

**Type Safety:**
```tla
CapabilityTypeSafety ==
    \A cap \in Capability :
        cap.type = Frame =>
            /\ Aligned(cap.base, PAGE_SIZE)
            /\ cap.size \in {4096, 2_MiB, 1_GiB}
```

**No Overlap (for different processes):**
```tla
CapabilityIsolation ==
    \A cap1, cap2 \in Capability :
        (cap1.owner # cap2.owner) =>
            (Overlaps(cap1, cap2) => cap1.permissions.write = FALSE /\ cap2.permissions.write = FALSE)
```

**Authority Confinement:**
```tla
AuthorityConfinement ==
    \A parent, child \in Capability :
        DerivedFrom(child, parent) =>
            /\ child.permissions \subseteq parent.permissions
            /\ child.base >= parent.base
            /\ child.base + child.size <= parent.base + parent.size
```

---

## 5. TLA+ Specification for Memory Management

### 5.1 Recommended Specification Approach

Based on the scheduler TLA+ specification pattern, we can model memory management similarly:

**Specification Structure:**
```tla
-------------------------------- MODULE Memory --------------------------------
EXTENDS Naturals, Sequences, FiniteSets, TLC

CONSTANTS
    PhysicalPage,      \* Set of physical page IDs {pg1, pg2, ...}
    Process,           \* Set of process IDs {p1, p2, p3}
    VirtualAddress,    \* Set of virtual addresses (simplified)
    Null               \* Null value

VARIABLES
    page_owner,        \* [PhysicalPage -> Process \cup {Null}]
    page_mapping,      \* [Process -> [VirtualAddress -> PhysicalPage \cup {Null}]]
    free_pages,        \* Set of free pages
    page_permissions   \* [Process -> [VirtualAddress -> Permissions]]

vars == <<page_owner, page_mapping, free_pages, page_permissions>>
```

### 5.2 Memory Allocation Specification

**Type Invariant:**
```tla
TypeOK ==
    /\ page_owner \in [PhysicalPage -> Process \cup {Null}]
    /\ page_mapping \in [Process -> [VirtualAddress -> PhysicalPage \cup {Null}]]
    /\ free_pages \subseteq PhysicalPage
    /\ page_permissions \in [Process -> [VirtualAddress -> SUBSET {"read", "write", "exec"}]]
```

**Allocation Action:**
```tla
AllocatePage(p) ==
    /\ free_pages # {}
    /\ LET page == CHOOSE pg \in free_pages : TRUE
       IN
           /\ page_owner' = [page_owner EXCEPT ![page] = p]
           /\ free_pages' = free_pages \ {page}
           /\ UNCHANGED <<page_mapping, page_permissions>>
```

**Free Action:**
```tla
FreePage(p, page) ==
    /\ page_owner[page] = p
    /\ \* Remove all mappings to this page
       page_mapping' = [proc \in Process |->
           [va \in VirtualAddress |->
               IF page_mapping[proc][va] = page THEN Null
               ELSE page_mapping[proc][va]
           ]
       ]
    /\ page_owner' = [page_owner EXCEPT ![page] = Null]
    /\ free_pages' = free_pages \cup {page}
    /\ UNCHANGED page_permissions
```

**Map Action:**
```tla
MapPage(p, page, va, perms) ==
    /\ page_owner[page] = p
    /\ page_mapping[p][va] = Null  \* Address not already mapped
    /\ page_mapping' = [page_mapping EXCEPT ![p][va] = page]
    /\ page_permissions' = [page_permissions EXCEPT ![p][va] = perms]
    /\ UNCHANGED <<page_owner, free_pages>>
```

### 5.3 Safety Properties

**Memory Isolation:**
```tla
MemoryIsolation ==
    \A p1, p2 \in Process :
        p1 # p2 =>
            \A va \in VirtualAddress :
                (page_mapping[p1][va] # Null /\ page_mapping[p2][va] # Null) =>
                    page_mapping[p1][va] # page_mapping[p2][va]
```

**No Double Free:**
```tla
NoDoubleFree ==
    \A page \in PhysicalPage :
        page \in free_pages => page_owner[page] = Null
```

**Page Ownership Integrity:**
```tla
PageOwnershipIntegrity ==
    \A p \in Process :
        \A page \in PhysicalPage :
            page_owner[page] = p =>
                \* Page is either free or mapped by owner
                (page \notin free_pages /\
                 \E va \in VirtualAddress : page_mapping[p][va] = page)
```

**No Use-After-Free:**
```tla
NoUseAfterFree ==
    \A p \in Process :
        \A va \in VirtualAddress :
            page_mapping[p][va] # Null =>
                page_mapping[p][va] \notin free_pages
```

### 5.4 Liveness Properties

**Allocation Eventually Succeeds:**
```tla
AllocationLiveness ==
    \A p \in Process :
        free_pages # {} ~> \E page \in PhysicalPage : page_owner[page] = p
```

**Free Pages Eventually Available:**
```tla
MemoryReclamation ==
    []<>(free_pages # {})
```

### 5.5 Example TLA+ Module

**Complete specification sketch:**
```tla
-------------------------------- MODULE SimpleMemory --------------------------------
EXTENDS Naturals, Sequences, FiniteSets, TLC

CONSTANTS
    PhysicalPage,
    Process,
    Null

VARIABLES
    page_owner,
    free_pages

vars == <<page_owner, free_pages>>

TypeOK ==
    /\ page_owner \in [PhysicalPage -> Process \cup {Null}]
    /\ free_pages \subseteq PhysicalPage

Init ==
    /\ page_owner = [p \in PhysicalPage |-> Null]
    /\ free_pages = PhysicalPage

AllocatePage(proc) ==
    /\ free_pages # {}
    /\ LET page == CHOOSE pg \in free_pages : TRUE
       IN
           /\ page_owner' = [page_owner EXCEPT ![page] = proc]
           /\ free_pages' = free_pages \ {page}

FreePage(page) ==
    /\ page_owner[page] # Null
    /\ page_owner' = [page_owner EXCEPT ![page] = Null]
    /\ free_pages' = free_pages \cup {page}

Next ==
    \/ \E p \in Process : AllocatePage(p)
    \/ \E pg \in PhysicalPage : FreePage(pg)

Spec == Init /\ [][Next]_vars

MemoryIsolation ==
    \A pg \in PhysicalPage :
        \A p1, p2 \in Process :
            (page_owner[pg] = p1 /\ page_owner[pg] = p2) => p1 = p2

NoDoubleFree ==
    \A pg \in PhysicalPage :
        pg \in free_pages => page_owner[pg] = Null

THEOREM Spec => []TypeOK
THEOREM Spec => []MemoryIsolation
THEOREM Spec => []NoDoubleFree

=============================================================================
```

**Model Configuration (SimpleMemory.cfg):**
```
CONSTANTS
    PhysicalPage = {pg1, pg2, pg3, pg4}
    Process = {p1, p2}
    Null = Null

SPECIFICATION Spec

INVARIANTS
    TypeOK
    MemoryIsolation
    NoDoubleFree
```

### 5.6 TLA+ Resources

**Learning Resources:**
- Leslie Lamport's TLA+ Video Course: http://lamport.azurewebsites.net/video/videos.html
- Learn TLA+: https://learntla.com/
- TLA+ Examples: https://github.com/tlaplus/Examples

**Modeling Patterns:**
- Use CONSTANTS for fixed sets (pages, processes)
- Use VARIABLES for mutable state
- Model allocation/free as state machine transitions
- Express invariants as predicates over states
- Use temporal operators for liveness (eventually, always)

---

## 6. Key Safety Properties to Verify

Based on research findings, SynthOS should verify these properties:

### 6.1 Must Verify (Critical)

**1. Spatial Safety**
```rust
/// No out-of-bounds memory access
#[kani::proof]
fn verify_no_out_of_bounds_access() {
    let base: usize = kani::any();
    let size: usize = kani::any();
    let offset: usize = kani::any();

    kani::assume(size > 0);
    kani::assume(base.checked_add(size).is_some());

    let region = MemoryRegion { base, size };

    // Access should only succeed if offset is within bounds
    let result = region.access(offset);
    if offset < size {
        assert!(result.is_some());
    } else {
        assert!(result.is_none());
    }
}
```

**2. Temporal Safety**
```rust
/// No use-after-free
#[kani::proof]
fn verify_no_use_after_free() {
    let mut allocator = PageAllocator::new();

    let page = allocator.alloc().unwrap();
    allocator.free(page);

    // Accessing freed page should fail
    assert!(!allocator.is_allocated(page));
}
```

**3. Memory Isolation**
```tla
ProcessMemoryIsolation ==
    \A p1, p2 \in Process :
        p1 # p2 =>
            \A va \in VirtualAddress :
                (Mapped(p1, va) /\ Mapped(p2, va)) =>
                    PhysAddr(p1, va) # PhysAddr(p2, va)
```

**4. Type Safety**
```rust
/// Capability type safety
#[kani::proof]
fn verify_capability_type_safety() {
    let cap_type: u8 = kani::any();
    let cap = MemoryCapability::new(cap_type);

    // Operations should only succeed for correct type
    match cap_type {
        FRAME => assert!(cap.can_map()),
        UNTYPED => assert!(cap.can_retype()),
        _ => assert!(!cap.can_map() && !cap.can_retype()),
    }
}
```

**5. No Privilege Escalation**
```tla
NoPrivilegeEscalation ==
    \A p \in Process :
        \A page \in PhysicalPage :
            AccessGranted(p, page) =>
                \E cap \in p.capabilities : GrantsAccess(cap, page)
```

### 6.2 Should Verify (Important)

**6. Page Table Integrity**
```tla
PageTableIntegrity ==
    \A p \in Process :
        \A va \in VirtualAddress :
            Mapped(p, va) =>
                ValidPageTableWalk(p.page_table, va)
```

**7. TLB Coherency**
```rust
/// TLB must be flushed after page table modification
fn unmap_page_verified(pt: &mut PageTable, va: VirtualAddr) {
    pt.clear_entry(va);
    flush_tlb_single(va);

    // Post-condition: TLB does not cache stale translation
    // (verified through architectural invariant)
}
```

**8. Allocation Bounds**
```rust
#[kani::proof]
fn verify_allocator_bounds() {
    let total_pages: usize = kani::any();
    kani::assume(total_pages > 0 && total_pages < 100);

    let allocator = PageAllocator::with_capacity(total_pages);

    // Cannot allocate more pages than capacity
    let mut allocated = 0;
    while allocator.alloc().is_some() {
        allocated += 1;
    }

    assert!(allocated <= total_pages);
}
```

### 6.3 Nice to Verify (Determinism Goals)

**9. Deterministic Allocation**
```tla
DeterministicAllocation ==
    \A s1, s2 \in State :
        (s1.free_pages = s2.free_pages) =>
            NextPage(s1) = NextPage(s2)
```

**10. Bounded Allocation Time**
```rust
/// Page allocation completes in bounded time
/// (For real-time systems, not critical for SynthOS Phase 3)
```

---

## 7. no_std Implementation Strategies

### 7.1 Fixed-Size Page Table Structures

In a no_std kernel, we cannot use dynamic allocation. Solutions:

**Option 1: Static Page Tables**
```rust
/// Fixed-size page table at compile time
static mut KERNEL_PAGE_TABLE: PageTable = PageTable::empty();

impl PageTable {
    const fn empty() -> Self {
        PageTable {
            entries: [PageTableEntry::empty(); 512]
        }
    }
}
```

**Option 2: Boot-Time Allocation**
```rust
/// Use bootloader-provided memory map
fn init_memory(memory_map: &BootInfo) {
    // Find largest usable region
    let usable_region = memory_map.find_usable_region();

    // Carve out memory for page tables
    let page_table_region = usable_region.allocate_frames(1024);

    // Use region for page table storage
    unsafe {
        PAGE_TABLE_ALLOCATOR.init(page_table_region);
    }
}
```

**Option 3: Fixed-Size Slab Allocator**
```rust
/// Pre-allocated pool of page tables
const MAX_PAGE_TABLES: usize = 128;

static mut PAGE_TABLE_POOL: [PageTable; MAX_PAGE_TABLES] =
    [PageTable::empty(); MAX_PAGE_TABLES];

static mut PAGE_TABLE_BITMAP: [u8; MAX_PAGE_TABLES / 8] = [0; MAX_PAGE_TABLES / 8];

fn alloc_page_table() -> Option<&'static mut PageTable> {
    // Find free slot in bitmap
    // Return reference to page table
}
```

### 7.2 Page Table Walker (no_std)

Implement page table walking without allocator:

```rust
/// Walk page table to translate virtual to physical address
/// No allocation required - just pointer chasing
pub fn translate_addr(page_table: &PageTable, vaddr: VirtualAddr) -> Option<PhysAddr> {
    let pml4_index = (vaddr.as_u64() >> 39) & 0x1FF;
    let pdpt_index = (vaddr.as_u64() >> 30) & 0x1FF;
    let pd_index = (vaddr.as_u64() >> 21) & 0x1FF;
    let pt_index = (vaddr.as_u64() >> 12) & 0x1FF;
    let offset = vaddr.as_u64() & 0xFFF;

    // Level 4: PML4
    let pml4_entry = &page_table.entries[pml4_index];
    if !pml4_entry.is_present() {
        return None;
    }

    // Level 3: PDPT
    let pdpt = unsafe { &*(pml4_entry.address().as_u64() as *const PageTable) };
    let pdpt_entry = &pdpt.entries[pdpt_index];
    if !pdpt_entry.is_present() {
        return None;
    }

    // Check for 1 GiB huge page
    if pdpt_entry.is_huge_page() {
        let page_offset = vaddr.as_u64() & 0x3FFF_FFFF; // 1 GiB offset
        return Some(PhysAddr::new(pdpt_entry.address().as_u64() + page_offset));
    }

    // Level 2: PD
    let pd = unsafe { &*(pdpt_entry.address().as_u64() as *const PageTable) };
    let pd_entry = &pd.entries[pd_index];
    if !pd_entry.is_present() {
        return None;
    }

    // Check for 2 MiB huge page
    if pd_entry.is_huge_page() {
        let page_offset = vaddr.as_u64() & 0x1F_FFFF; // 2 MiB offset
        return Some(PhysAddr::new(pd_entry.address().as_u64() + page_offset));
    }

    // Level 1: PT
    let pt = unsafe { &*(pd_entry.address().as_u64() as *const PageTable) };
    let pt_entry = &pt.entries[pt_index];
    if !pt_entry.is_present() {
        return None;
    }

    // 4 KiB page
    Some(PhysAddr::new(pt_entry.address().as_u64() + offset))
}
```

### 7.3 Memory Allocator Designs

**Bump Allocator (simplest):**
```rust
pub struct BumpAllocator {
    next: usize,
    end: usize,
}

impl BumpAllocator {
    pub fn alloc(&mut self, size: usize) -> Option<usize> {
        let addr = self.next;
        let new_next = addr.checked_add(size)?;

        if new_next > self.end {
            return None; // Out of memory
        }

        self.next = new_next;
        Some(addr)
    }

    // Cannot free individual allocations
    // Only reset entire allocator
    pub fn reset(&mut self) {
        self.next = self.start;
    }
}
```

**Fixed-Block Allocator (for page frames):**
```rust
pub struct PageFrameAllocator {
    free_list: [u64; MAX_PAGES / 64], // Bitmap
    base: PhysAddr,
    num_pages: usize,
}

impl PageFrameAllocator {
    pub fn alloc(&mut self) -> Option<PhysAddr> {
        // Find first free bit
        for (i, &word) in self.free_list.iter().enumerate() {
            if word != 0 {
                let bit = word.trailing_zeros() as usize;
                let page_index = i * 64 + bit;

                if page_index < self.num_pages {
                    // Mark as allocated
                    self.free_list[i] &= !(1 << bit);

                    // Return physical address
                    return Some(self.base + page_index * PAGE_SIZE);
                }
            }
        }

        None
    }

    pub fn free(&mut self, addr: PhysAddr) {
        let page_index = (addr - self.base) / PAGE_SIZE;
        let word_index = page_index / 64;
        let bit_index = page_index % 64;

        // Mark as free
        self.free_list[word_index] |= 1 << bit_index;
    }
}
```

**Reference:** Writing an OS in Rust - https://os.phil-opp.com/allocator-designs/

### 7.4 Using the x86_64 Crate

The `x86_64` crate provides verified-friendly abstractions:

```rust
use x86_64::structures::paging::{
    PageTable, PageTableFlags, PhysFrame, Page, Size4KiB, Mapper, FrameAllocator
};

/// Map a page using the x86_64 crate
fn map_page<A>(
    page: Page<Size4KiB>,
    frame: PhysFrame<Size4KiB>,
    flags: PageTableFlags,
    mapper: &mut impl Mapper<Size4KiB>,
    frame_allocator: &mut A,
) -> Result<(), MapToError<Size4KiB>>
where
    A: FrameAllocator<Size4KiB>
{
    unsafe {
        mapper.map_to(page, frame, flags, frame_allocator)?
            .flush(); // Flush TLB
    }

    Ok(())
}
```

**Benefits:**
- Type-safe page table operations
- Automatic TLB flushing
- Support for huge pages
- no_std compatible

**Reference:** x86_64 crate documentation - https://docs.rs/x86_64/

---

## 8. Kani Verification Strategy

### 8.1 Memory Safety Properties

Kani can verify bounded memory safety properties:

```rust
#[cfg(kani)]
mod verification {
    use super::*;

    /// Verify page allocator does not double-allocate
    #[kani::proof]
    fn verify_no_double_allocation() {
        let mut allocator = PageFrameAllocator::new();

        let page1 = allocator.alloc();
        let page2 = allocator.alloc();

        // If both allocations succeeded, addresses must be different
        if let (Some(p1), Some(p2)) = (page1, page2) {
            assert_ne!(p1, p2);
        }
    }

    /// Verify free-after-use correctness
    #[kani::proof]
    fn verify_free_correctness() {
        let mut allocator = PageFrameAllocator::new();

        // Allocate and free
        let page = allocator.alloc().unwrap();
        allocator.free(page);

        // Page should be available for re-allocation
        let page2 = allocator.alloc().unwrap();
        assert_eq!(page, page2); // Should get same page back
    }

    /// Verify page table entry flags
    #[kani::proof]
    fn verify_pte_flags() {
        let present: bool = kani::any();
        let writable: bool = kani::any();
        let user: bool = kani::any();

        let pte = PageTableEntry::new()
            .with_present(present)
            .with_writable(writable)
            .with_user(user);

        // Flags should be preserved
        assert_eq!(pte.is_present(), present);
        assert_eq!(pte.is_writable(), writable);
        assert_eq!(pte.is_user(), user);
    }

    /// Verify no out-of-bounds page table access
    #[kani::proof]
    fn verify_page_table_bounds() {
        let index: usize = kani::any();
        kani::assume(index < 512); // Valid index range

        let page_table = PageTable::new();
        let entry = page_table.get_entry(index);

        // Access should succeed
        assert!(entry.is_some());
    }

    /// Verify memory region overlap detection
    #[kani::proof]
    fn verify_region_overlap() {
        let base1: usize = kani::any();
        let size1: usize = kani::any();
        let base2: usize = kani::any();
        let size2: usize = kani::any();

        // Assume valid regions
        kani::assume(size1 > 0 && size2 > 0);
        kani::assume(base1.checked_add(size1).is_some());
        kani::assume(base2.checked_add(size2).is_some());

        let region1 = MemoryRegion { base: base1, size: size1 };
        let region2 = MemoryRegion { base: base2, size: size2 };

        // Overlap detection should be correct
        let overlaps = region1.overlaps(&region2);

        if base1 + size1 <= base2 || base2 + size2 <= base1 {
            assert!(!overlaps); // No overlap
        } else {
            assert!(overlaps); // Overlap
        }
    }
}
```

### 8.2 Capability Verification

```rust
#[kani::proof]
fn verify_capability_authority_confinement() {
    let parent_base: usize = kani::any();
    let parent_size: usize = kani::any();
    let child_base: usize = kani::any();
    let child_size: usize = kani::any();

    kani::assume(parent_size > 0 && child_size > 0);
    kani::assume(parent_base.checked_add(parent_size).is_some());
    kani::assume(child_base.checked_add(child_size).is_some());

    let parent_cap = MemoryCapability::new(parent_base, parent_size, Permissions::RW);

    // Derive child capability
    let child_result = parent_cap.derive(child_base, child_size, Permissions::R);

    if let Some(child_cap) = child_result {
        // Child must be within parent bounds
        assert!(child_cap.base >= parent_cap.base);
        assert!(child_cap.base + child_cap.size <= parent_cap.base + parent_cap.size);

        // Child permissions must be subset of parent
        assert!(child_cap.permissions.is_subset_of(&parent_cap.permissions));
    } else {
        // Derivation failed because child would violate constraints
        assert!(
            child_base < parent_base ||
            child_base + child_size > parent_base + parent_size ||
            !Permissions::R.is_subset_of(&parent_cap.permissions)
        );
    }
}
```

### 8.3 Verification Limitations

**What Kani CAN verify:**
- Memory safety (bounds checking, null pointer dereference)
- Integer overflow/underflow
- Assertion violations
- Bounded state space properties

**What Kani CANNOT verify:**
- Unbounded properties (requires theorem proving)
- Concurrency (not yet supported)
- Real-time properties (timing)
- Large state spaces (state explosion)

**Recommendation:** Use Kani for unit-level memory safety properties, TLA+ for system-level invariants.

**Reference:** Kani Verification Tool - https://model-checking.github.io/kani/

---

## 9. Integration with Existing SynthOS Components

### 9.1 Integration with IPC System

Memory and IPC interact when sending messages:

```rust
/// Send message via IPC (requires memory capabilities)
pub fn ipc_send(
    sender: ProcessId,
    receiver: ProcessId,
    message_buffer: &[u8],
    buffer_cap: MemoryCapability,
) -> Result<(), IPCError> {
    // Verify sender has capability to access message buffer
    if !buffer_cap.holder == sender {
        return Err(IPCError::InvalidCapability);
    }
    if !buffer_cap.permissions.contains(Permissions::READ) {
        return Err(IPCError::InsufficientPermissions);
    }

    // Verify buffer bounds
    if message_buffer.len() > buffer_cap.size {
        return Err(IPCError::BufferTooLarge);
    }

    // Copy message (capability-checked memory access)
    let message = Message::from_bytes(sender, receiver, message_buffer)?;

    // Send via IPC mechanism
    ipc_deliver(receiver, message)
}
```

**TLA+ Integration:**
```tla
IPCSend(sender, receiver, buffer) ==
    /\ HasCapability(sender, buffer)
    /\ buffer.permissions.read = TRUE
    /\ LET msg == CreateMessage(sender, receiver, buffer.data)
       IN DeliverMessage(receiver, msg)
    /\ UNCHANGED memory_state
```

### 9.2 Integration with Scheduler

Scheduler must ensure memory isolation when switching processes:

```rust
/// Context switch (requires page table switch)
pub fn context_switch(
    from: ProcessId,
    to: ProcessId,
    process_table: &ProcessTable,
) {
    // Save current process state
    save_context(from);

    // Switch to new process's page table
    let new_page_table = process_table.get_page_table(to);
    switch_page_table(new_page_table);

    // Restore new process state
    restore_context(to);
}

/// Switch page table (flushes TLB automatically)
fn switch_page_table(page_table: PhysAddr) {
    unsafe {
        asm!("mov cr3, {}", in(reg) page_table.as_u64());
    }
    // CR3 write automatically flushes TLB (except global pages)
}
```

**TLA+ Invariant:**
```tla
MemoryIsolationOnSchedule ==
    \A from, to \in Process :
        Schedule(from, to) =>
            /\ page_table' = process_table[to].page_table
            /\ \A va \in VirtualAddress :
                Mapped(to, va) =>
                    TranslatesTo(to, va, process_table[to].page_table)
```

### 9.3 Memory Types for SynthOS

Based on existing verified components, define memory types:

```rust
// In catalyst-verified/src/lib.rs

/// Physical page frame identifier
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[repr(transparent)]
pub struct PageFrame(u64);

impl PageFrame {
    pub const fn new(frame_number: u64) -> Self {
        PageFrame(frame_number)
    }

    pub const fn as_u64(self) -> u64 {
        self.0
    }

    pub const fn to_phys_addr(self) -> usize {
        (self.0 as usize) * PAGE_SIZE
    }
}

/// Virtual address
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[repr(transparent)]
pub struct VirtualAddr(usize);

impl VirtualAddr {
    pub const fn new(addr: usize) -> Self {
        VirtualAddr(addr)
    }

    pub const fn as_usize(self) -> usize {
        self.0
    }

    pub const fn is_page_aligned(self) -> bool {
        self.0 % PAGE_SIZE == 0
    }
}

/// Physical address
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[repr(transparent)]
pub struct PhysAddr(usize);

impl PhysAddr {
    pub const fn new(addr: usize) -> Self {
        PhysAddr(addr)
    }

    pub const fn as_usize(self) -> usize {
        self.0
    }

    pub const fn is_page_aligned(self) -> bool {
        self.0 % PAGE_SIZE == 0
    }

    pub const fn to_page_frame(self) -> PageFrame {
        PageFrame::new((self.0 / PAGE_SIZE) as u64)
    }
}

/// Page size constant
pub const PAGE_SIZE: usize = 4096;
```

---

## 10. Recommended Implementation Strategy

### Phase 3A: Basic Memory Types (Week 1)

**Deliverables:**
1. Define memory types in `catalyst-verified/src/lib.rs`:
   - `PageFrame`, `VirtualAddr`, `PhysAddr`
   - `MemoryRegion`, `Permissions`
   - `MemoryCapability`

2. Kani verification harnesses:
   - Address alignment checks
   - Address arithmetic (no overflow)
   - Permission subsetting

**Example:**
```rust
#[kani::proof]
fn verify_phys_addr_to_page_frame() {
    let addr: usize = kani::any();
    kani::assume(addr % PAGE_SIZE == 0);

    let phys = PhysAddr::new(addr);
    let frame = phys.to_page_frame();

    assert_eq!(frame.to_phys_addr(), addr);
}
```

### Phase 3B: Page Frame Allocator (Week 2-3)

**Deliverables:**
1. Implement bitmap-based page frame allocator
2. Verify allocator properties:
   - No double allocation
   - Free makes page available
   - Bounded allocation (≤ total pages)

**Code:**
```rust
pub struct PageFrameAllocator {
    bitmap: [u64; MAX_FRAMES / 64],
    num_frames: usize,
}

#[kani::proof]
fn verify_allocator_isolation() {
    let mut allocator = PageFrameAllocator::new(16);

    let frame1 = allocator.alloc().unwrap();
    let frame2 = allocator.alloc().unwrap();

    assert_ne!(frame1, frame2);
}
```

### Phase 3C: TLA+ Memory Specification (Week 3-4)

**Deliverables:**
1. `formal/tla/Memory.tla` - Memory allocation specification
2. Model checking with TLC:
   - Memory isolation invariant
   - No double free
   - No use-after-free

**Specification:**
```tla
-------------------------------- MODULE Memory --------------------------------
(* Based on Section 5.2 of this document *)

EXTENDS Naturals, FiniteSets

CONSTANTS PhysicalPage, Process, Null

VARIABLES page_owner, free_pages

(* ... see Section 5.5 for complete specification ... *)
=============================================================================
```

### Phase 3D: Page Table Implementation (Week 4-6)

**Deliverables:**
1. Page table structures using `x86_64` crate
2. Page table walker (virtual to physical translation)
3. TLB management (flush after modifications)

**Code:**
```rust
use x86_64::structures::paging::{PageTable, PageTableFlags};

pub fn map_kernel_page(
    page_table: &mut PageTable,
    vaddr: VirtualAddr,
    paddr: PhysAddr,
) -> Result<(), MapError> {
    // Implementation using x86_64 crate
    // See Section 7.4
}
```

### Phase 3E: Memory Capabilities (Week 6-8)

**Deliverables:**
1. Capability types and derivation
2. Capability-based memory operations
3. Kani verification of capability properties

**Verification:**
```rust
#[kani::proof]
fn verify_capability_authority_confinement() {
    // See Section 8.2
}
```

### Phase 3F: Integration Testing (Week 8-9)

**Deliverables:**
1. End-to-end test: Process creation with isolated memory
2. IPC test: Message passing with capability checks
3. TLA+ composition: Memory + Scheduler + IPC

**Test:**
```rust
#[test_case]
fn test_process_memory_isolation() {
    let mut memory = MemoryManager::new();

    let p1_cap = memory.alloc_process_memory(ProcessId::new(1), 4096);
    let p2_cap = memory.alloc_process_memory(ProcessId::new(2), 4096);

    // Ensure different physical pages
    assert_ne!(p1_cap.base, p2_cap.base);

    // Process 1 cannot access Process 2's memory
    assert!(memory.check_access(ProcessId::new(1), p2_cap.base).is_err());
}
```

---

## 11. Key Invariants to Verify

### 11.1 Safety Invariants (TLA+)

**Memory Isolation:**
```tla
MemoryIsolation ==
    \A p1, p2 \in Process :
        p1 # p2 =>
            \A va \in VirtualAddress :
                (Mapped(p1, va) /\ Mapped(p2, va)) =>
                    PhysicalAddress(p1, va) # PhysicalAddress(p2, va)
```

**No Double Allocation:**
```tla
NoDuplicateAllocation ==
    \A pg \in PhysicalPage :
        \A p1, p2 \in Process :
            (Owner(pg) = p1 /\ Owner(pg) = p2) => p1 = p2
```

**No Use-After-Free:**
```tla
NoUseAfterFree ==
    \A pg \in PhysicalPage :
        pg \in FreePages => \A p \in Process : \A va \in VirtualAddress :
            Mapped(p, va) => PhysicalPage(p, va) # pg
```

**Capability Authority Confinement:**
```tla
CapabilityConfinement ==
    \A parent, child \in Capability :
        DerivedFrom(child, parent) =>
            /\ child.base >= parent.base
            /\ child.base + child.size <= parent.base + parent.size
            /\ child.permissions \subseteq parent.permissions
```

### 11.2 Liveness Properties (TLA+)

**Allocation Progress:**
```tla
AllocationProgress ==
    \A p \in Process :
        RequestAllocation(p) /\ FreePages # {} ~> Allocated(p)
```

**Memory Reclamation:**
```tla
MemoryReclamation ==
    []<>(FreePages # {})
```

### 11.3 Kani Properties

**Spatial Safety:**
```rust
#[kani::proof]
fn verify_no_out_of_bounds() {
    // See Section 6.1
}
```

**Type Safety:**
```rust
#[kani::proof]
fn verify_capability_type_safety() {
    // See Section 6.1
}
```

**Allocation Bounds:**
```rust
#[kani::proof]
fn verify_allocator_capacity() {
    // See Section 6.2
}
```

---

## 12. Conclusions and Recommendations

### Summary of Findings

1. **seL4's capability model** provides a proven approach for verified memory management
2. **CertiKOS's layered verification** demonstrates feasibility of compositional memory proofs
3. **TLA+ specifications** can model memory allocation, mapping, and isolation properties
4. **Kani verification** enables bounded proofs of memory safety for Rust implementations
5. **no_std constraints** require careful design but are compatible with verification

### Recommendations for SynthOS Phase 3

#### 1. Adopt Capability-Based Memory Model
- Use untyped memory as base abstraction
- Derive typed capabilities (frames, page tables)
- Enforce all memory access through capabilities
- Verify capability derivation rules with Kani

**Rationale:** Proven in seL4, verification-friendly, supports fine-grained access control

#### 2. Start with Simple Fixed-Size Allocator
- Bitmap-based page frame allocator
- Fixed-size page tables (no dynamic allocation)
- Boot-time initialization from bootloader memory map

**Rationale:** Simplifies verification, avoids dynamic allocation complexity, sufficient for Phase 3

#### 3. Use TLA+ for System-Level Properties
- Specify memory allocation, mapping, and isolation
- Model check with 4-8 pages, 2-3 processes
- Verify safety invariants (isolation, no double allocation)

**Rationale:** TLA+ excels at system-level invariants, complements Kani

#### 4. Use Kani for Implementation-Level Properties
- Verify memory type operations (address arithmetic)
- Verify allocator operations (no double alloc)
- Verify capability operations (authority confinement)

**Rationale:** Kani provides bounded proofs for Rust code, catches implementation bugs

#### 5. Leverage x86_64 Crate
- Use proven page table abstractions
- Automatic TLB management
- Type-safe page table operations

**Rationale:** Well-tested, no_std compatible, reduces verification burden

#### 6. Integrate with Existing Components
- Memory capabilities enable IPC security
- Page table switching during context switch
- Unified TLA+ specification (Memory + Scheduler + IPC)

**Rationale:** Realistic system model, detect integration bugs early

### Novel Contribution Opportunity

**Research Gap:** No verified microkernel combines:
1. Capability-based memory management
2. Deterministic execution (from scheduler)
3. TLA+ + Kani dual verification
4. Rust implementation

**SynthOS Opportunity:**
- First Rust microkernel with dual verification (TLA+ + Kani)
- Capability-based memory with deterministic scheduler
- Published specification and proofs (reproducible science)

**Potential Publication:** "Dual Verification of Capability-Based Memory Management in a Rust Microkernel"

---

## 13. Recommended Reading and Resources

### Essential Papers

1. **Klein, G., et al.** "seL4: Formal verification of an OS kernel." (SOSP 2009)
   - Foundational work on microkernel verification
   - https://www.sigops.org/s/conferences/sosp/2009/

2. **Gu, R., et al.** "CertiKOS: An Extensible Architecture for Building Certified Concurrent OS Kernels." (OSDI 2016)
   - Compositional verification approach
   - https://www.usenix.org/conference/osdi16/technical-sessions/presentation/gu

3. **Lamport, L.** "Specifying Systems" (Book, 2002)
   - TLA+ reference for formal specification
   - Free PDF: http://lamport.azurewebsites.net/tla/book.html

4. **Jung, R., et al.** "Iris: Monoids and Invariants as an Orthogonal Basis for Concurrent Reasoning." (POPL 2015)
   - Separation logic framework used in verification
   - https://iris-project.org/

### Technical Resources

**seL4:**
- Manual: https://docs.sel4.systems/
- Verification: https://github.com/seL4/l4v
- API Reference: https://docs.sel4.systems/projects/sel4/api-doc.html

**TLA+:**
- Video Course: http://lamport.azurewebsites.net/video/videos.html
- Learn TLA+: https://learntla.com/
- Examples: https://github.com/tlaplus/Examples

**Rust OS Development:**
- Writing an OS in Rust: https://os.phil-opp.com/
- x86_64 crate: https://docs.rs/x86_64/
- OSDev Wiki: https://wiki.osdev.org/

**Kani Verification:**
- Documentation: https://model-checking.github.io/kani/
- Tutorial: https://model-checking.github.io/kani/tutorial-first-steps.html

### Community Resources

**Iris Project:** https://iris-project.org/
- Separation logic for verification
- Examples of concurrent system verification

**Trustworthy Systems Group:** https://trustworthy.systems/
- seL4 development and research
- Publications on verified systems

**FLINT Group (Yale):** https://flint.cs.yale.edu/
- CertiKOS development
- Certified OS research

---

## Appendix A: TLA+ Memory Specification Template

See Section 5.5 for complete specification of `SimpleMemory.tla`.

**Files to create:**
- `formal/tla/Memory.tla` - Full specification
- `formal/tla/Memory.cfg` - Model configuration
- `formal/tla/MEMORY_README.md` - Documentation

---

## Appendix B: Kani Harness Templates

**Memory Type Verification:**
```rust
#[kani::proof]
fn verify_address_alignment() {
    let addr: usize = kani::any();
    let aligned = addr & !(PAGE_SIZE - 1);

    let phys = PhysAddr::new(aligned);
    assert!(phys.is_page_aligned());
}
```

**Allocator Verification:**
```rust
#[kani::proof]
fn verify_allocator_no_double_alloc() {
    let mut allocator = PageFrameAllocator::new(8);

    let frame1 = allocator.alloc();
    let frame2 = allocator.alloc();

    if let (Some(f1), Some(f2)) = (frame1, frame2) {
        assert_ne!(f1, f2);
    }
}
```

---

## Appendix C: x86-64 Page Table Reference

**Entry Format (64-bit):**
```
 63  62-52  51-12      11-9  8  7  6  5  4  3  2  1  0
+---+------+----------+-----+--+--+--+--+--+--+--+--+--+
|NX | Avail| PhysAddr |Avail|G |PS|D |A |PCD|PWT|U|W|P |
+---+------+----------+-----+--+--+--+--+--+--+--+--+--+
```

**Flags:**
- P (bit 0): Present
- W (bit 1): Writable
- U (bit 2): User accessible
- PWT (bit 3): Write-through caching
- PCD (bit 4): Cache disable
- A (bit 5): Accessed
- D (bit 6): Dirty
- PS (bit 7): Page size (1=huge page)
- G (bit 8): Global
- NX (bit 63): No execute

---

**Document Version:** 1.0
**Last Updated:** October 19, 2025
**Next Review:** Phase 3 implementation kickoff

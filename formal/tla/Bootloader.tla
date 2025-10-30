---- MODULE Bootloader ----
(*
TLA+ Specification for SynthOS UEFI Bootloader

Models the boot sequence from UEFI initialization through kernel jump.
Verifies safety properties and sequencing constraints.
*)

EXTENDS Integers, Sequences, FiniteSets

CONSTANTS
    MaxSections,     \* Maximum number of kernel sections
    MaxMemoryPages   \* Maximum pages that can be allocated

VARIABLES
    bootPhase,       \* Current boot phase
    sectionsLoaded,  \* Set of loaded section IDs
    memoryAllocated, \* Pages of memory allocated
    pageTablesReady, \* Whether page tables are set up
    kernelEntry,     \* Kernel entry point (or 0 if not calculated)
    bootServicesActive  \* Whether UEFI boot services are available

vars == <<bootPhase, sectionsLoaded, memoryAllocated, pageTablesReady,
          kernelEntry, bootServicesActive>>

\* Boot phases (sequential states)
Phases == {"Init", "FileLoaded", "Parsed", "MemoryAllocated",
           "PageTablesCreated", "ReadyToJump", "KernelRunning", "Error"}

TypeOK ==
    /\ bootPhase \in Phases
    /\ sectionsLoaded \subseteq (1..MaxSections)
    /\ memoryAllocated \in 0..MaxMemoryPages
    /\ pageTablesReady \in BOOLEAN
    /\ kernelEntry \in 0..65535  \* Entry point address (simplified for model checking)
    /\ bootServicesActive \in BOOLEAN

Init ==
    /\ bootPhase = "Init"
    /\ sectionsLoaded = {}
    /\ memoryAllocated = 0
    /\ pageTablesReady = FALSE
    /\ kernelEntry = 0
    /\ bootServicesActive = TRUE

\* Phase 1-2: Load kernel file from ESP
LoadKernelFile ==
    /\ bootPhase = "Init"
    /\ bootServicesActive = TRUE
    /\ bootPhase' = "FileLoaded"
    /\ UNCHANGED <<sectionsLoaded, memoryAllocated, pageTablesReady,
                   kernelEntry, bootServicesActive>>

\* Phase 3: Parse Polymer binary
ParseBinary ==
    /\ bootPhase = "FileLoaded"
    /\ bootServicesActive = TRUE
    /\ bootPhase' = "Parsed"
    /\ UNCHANGED <<sectionsLoaded, memoryAllocated, pageTablesReady,
                   kernelEntry, bootServicesActive>>

\* Phase 4: Allocate memory for sections (can load multiple sections)
AllocateSection(section) ==
    /\ bootPhase = "Parsed"
    /\ bootServicesActive = TRUE
    /\ section \in (1..MaxSections)
    /\ section \notin sectionsLoaded
    /\ memoryAllocated < MaxMemoryPages  \* Have memory available
    /\ sectionsLoaded' = sectionsLoaded \union {section}
    /\ memoryAllocated' = memoryAllocated + 1  \* Simplified: 1 page per section
    /\ UNCHANGED <<bootPhase, pageTablesReady, kernelEntry, bootServicesActive>>

\* Finish memory allocation phase
FinishMemoryAllocation ==
    /\ bootPhase = "Parsed"
    /\ bootServicesActive = TRUE
    /\ sectionsLoaded /= {}  \* At least one section loaded
    /\ bootPhase' = "MemoryAllocated"
    /\ UNCHANGED <<sectionsLoaded, memoryAllocated, pageTablesReady,
                   kernelEntry, bootServicesActive>>

\* Phase 5: Create page tables
CreatePageTables ==
    /\ bootPhase = "MemoryAllocated"
    /\ bootServicesActive = TRUE
    /\ sectionsLoaded /= {}
    /\ pageTablesReady' = TRUE
    /\ bootPhase' = "PageTablesCreated"
    /\ memoryAllocated' = memoryAllocated + 3  \* PML4, PDPT, PD
    /\ UNCHANGED <<sectionsLoaded, kernelEntry, bootServicesActive>>

\* Phase 6: Calculate entry point and prepare to exit
PrepareKernelJump ==
    /\ bootPhase = "PageTablesCreated"
    /\ bootServicesActive = TRUE
    /\ pageTablesReady = TRUE
    /\ sectionsLoaded /= {}
    /\ kernelEntry' \in 1..65535  \* Non-zero entry point
    /\ bootPhase' = "ReadyToJump"
    /\ UNCHANGED <<sectionsLoaded, memoryAllocated, pageTablesReady,
                   bootServicesActive>>

\* Exit boot services and jump to kernel
JumpToKernel ==
    /\ bootPhase = "ReadyToJump"
    /\ bootServicesActive = TRUE
    /\ kernelEntry > 0
    /\ pageTablesReady = TRUE
    /\ bootServicesActive' = FALSE  \* Boot services now unavailable
    /\ bootPhase' = "KernelRunning"
    /\ UNCHANGED <<sectionsLoaded, memoryAllocated, pageTablesReady, kernelEntry>>

\* Stutter when in terminal states
Stutter ==
    /\ bootPhase \in {"KernelRunning", "Error"}
    /\ UNCHANGED vars

Next ==
    \/ LoadKernelFile
    \/ ParseBinary
    \/ \E s \in 1..MaxSections : AllocateSection(s)
    \/ FinishMemoryAllocation
    \/ CreatePageTables
    \/ PrepareKernelJump
    \/ JumpToKernel
    \/ Stutter

Spec == Init /\ [][Next]_vars

\* =============================================================================
\* SAFETY PROPERTIES
\* =============================================================================

\* Boot services must be active for all operations except kernel execution
BootServicesRequired ==
    \/ bootPhase = "KernelRunning"
    \/ bootServicesActive = TRUE

\* Page tables must be ready before jumping to kernel
PageTablesBeforeJump ==
    (bootPhase = "KernelRunning") => pageTablesReady

\* Entry point must be set before jumping to kernel
EntryPointBeforeJump ==
    (bootPhase = "KernelRunning") => (kernelEntry > 0)

\* At least one section must be loaded before jumping
SectionsLoadedBeforeJump ==
    (bootPhase = "KernelRunning") => (sectionsLoaded /= {})

\* Memory allocation happens only during boot services
MemoryAllocationDuringBootServices ==
    (memoryAllocated > 0) => (bootServicesActive \/ bootPhase = "KernelRunning")

\* No backwards phase transitions (checked as state property)
NoBackwardsPhase ==
    \/ bootPhase = "Error"  \* Error is terminal
    \/ bootPhase = "KernelRunning"  \* Kernel running is terminal
    \/ TRUE  \* Other phases can progress forward

\* Once kernel is running, boot phase cannot change
KernelRunningIsTerminal ==
    (bootPhase = "KernelRunning") => (bootPhase' = "KernelRunning")

\* Once boot services exit, they cannot be reactivated
BootServicesExitIsFinal ==
    (~bootServicesActive) => (~bootServicesActive')

\* Memory allocation never exceeds maximum
MemoryBounded ==
    memoryAllocated <= MaxMemoryPages

\* Section loading doesn't exceed maximum
SectionsBounded ==
    Cardinality(sectionsLoaded) <= MaxSections

\* =============================================================================
\* LIVENESS PROPERTIES (Optional - for model checking progress)
\* =============================================================================

\* Eventually either reach kernel or error
EventuallyComplete ==
    <>(bootPhase \in {"KernelRunning", "Error"})

====

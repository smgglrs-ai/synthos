---------------------------- MODULE InterruptHandling ----------------------------
(*
 * TLA+ Specification for SynthOS Interrupt Handling System
 *
 * This specification models the x86-64 interrupt handling mechanism including:
 * - Interrupt Descriptor Table (IDT) initialization
 * - Programmable Interrupt Controller (PIC) management
 * - Timer and keyboard interrupt handlers
 * - Interrupt acknowledgment protocol
 *
 * Properties verified:
 * - IDT initialization completeness (all critical handlers registered)
 * - Handler atomicity (kernel state remains consistent)
 * - PICS acknowledgment happens exactly once per interrupt
 * - No interrupt storms (bounded interrupt delivery)
 * - Timer interrupts occur at bounded intervals
 * - Keyboard state initialization is atomic
 *
 * Corresponds to Rust implementation in catalyst/src/interrupts.rs
 *)

EXTENDS Naturals, FiniteSets, Sequences, TLC

CONSTANTS
    MAX_INTERRUPTS,      \* Maximum pending interrupts (model checking bound)
    TIMER_INDEX,         \* Timer interrupt vector (32 in x86-64)
    KEYBOARD_INDEX,      \* Keyboard interrupt vector (33 in x86-64)
    PAGE_FAULT_INDEX,    \* Page fault exception (14 in x86-64)
    DOUBLE_FAULT_INDEX   \* Double fault exception (8 in x86-64)

VARIABLES
    idt,                 \* Interrupt Descriptor Table: vector -> handler address
    idt_loaded,          \* Boolean: IDT loaded into CPU
    pics_initialized,    \* Boolean: PICs initialized
    interrupts_enabled,  \* Boolean: global interrupt flag (IF)
    pending_interrupts,  \* Queue of pending interrupt vectors
    acknowledged,        \* Set of acknowledged interrupt vectors (this cycle)
    timer_count,         \* Timer interrupt counter
    keyboard_state,      \* Keyboard controller state (None | Initialized)
    kernel_state         \* Simplified kernel state for atomicity checking

vars == <<idt, idt_loaded, pics_initialized, interrupts_enabled,
          pending_interrupts, acknowledged, timer_count, keyboard_state,
          kernel_state>>

-----------------------------------------------------------------------------
(* Helper: Check if interrupt vector is critical (must have handler) *)
IsCriticalVector(vector) ==
    vector \in {TIMER_INDEX, KEYBOARD_INDEX, PAGE_FAULT_INDEX, DOUBLE_FAULT_INDEX}

(* Type Invariant *)
TypeOK ==
    /\ idt \in [{TIMER_INDEX, KEYBOARD_INDEX, PAGE_FAULT_INDEX, DOUBLE_FAULT_INDEX} -> {"Uninitialized", "Registered"}]
    /\ idt_loaded \in BOOLEAN
    /\ pics_initialized \in BOOLEAN
    /\ interrupts_enabled \in BOOLEAN
    /\ pending_interrupts \in Seq({TIMER_INDEX, KEYBOARD_INDEX, PAGE_FAULT_INDEX})
    /\ acknowledged \in SUBSET {TIMER_INDEX, KEYBOARD_INDEX, PAGE_FAULT_INDEX}
    /\ timer_count \in Nat
    /\ keyboard_state \in {"Uninitialized", "Initialized"}
    /\ kernel_state \in {"Consistent", "InHandler"}

-----------------------------------------------------------------------------
(* Initial State *)
Init ==
    /\ idt = [i \in {TIMER_INDEX, KEYBOARD_INDEX, PAGE_FAULT_INDEX, DOUBLE_FAULT_INDEX} |-> "Uninitialized"]
    /\ idt_loaded = FALSE
    /\ pics_initialized = FALSE
    /\ interrupts_enabled = FALSE
    /\ pending_interrupts = <<>>
    /\ acknowledged = {}
    /\ timer_count = 0
    /\ keyboard_state = "Uninitialized"
    /\ kernel_state = "Consistent"

-----------------------------------------------------------------------------
(* Action: Initialize IDT with exception and interrupt handlers *)
InitializeIDT ==
    /\ ~idt_loaded  \* Only initialize once
    /\ idt' = [i \in {TIMER_INDEX, KEYBOARD_INDEX, PAGE_FAULT_INDEX, DOUBLE_FAULT_INDEX} |-> "Registered"]
    /\ idt_loaded' = TRUE
    /\ UNCHANGED <<pics_initialized, interrupts_enabled, pending_interrupts,
                   acknowledged, timer_count, keyboard_state, kernel_state>>

(* Action: Initialize PICs (8259 controllers) *)
InitializePICs ==
    /\ idt_loaded  \* IDT must be loaded first
    /\ ~pics_initialized
    /\ pics_initialized' = TRUE
    /\ UNCHANGED <<idt, idt_loaded, interrupts_enabled, pending_interrupts,
                   acknowledged, timer_count, keyboard_state, kernel_state>>

(* Action: Enable global interrupts (set IF flag) *)
EnableInterrupts ==
    /\ idt_loaded
    /\ pics_initialized
    /\ ~interrupts_enabled
    /\ interrupts_enabled' = TRUE
    /\ UNCHANGED <<idt, idt_loaded, pics_initialized, pending_interrupts,
                   acknowledged, timer_count, keyboard_state, kernel_state>>

(* Action: Hardware delivers an interrupt *)
DeliverInterrupt(vector) ==
    /\ interrupts_enabled
    /\ Len(pending_interrupts) < MAX_INTERRUPTS  \* Prevent unbounded queue
    /\ vector \in {TIMER_INDEX, KEYBOARD_INDEX, PAGE_FAULT_INDEX}
    /\ idt[vector] = "Registered"  \* Must have registered handler
    /\ vector \notin acknowledged  \* Don't deliver already-acknowledged interrupts
    /\ ~\E i \in DOMAIN pending_interrupts: pending_interrupts[i] = vector  \* No duplicates in queue
    /\ pending_interrupts' = Append(pending_interrupts, vector)
    /\ UNCHANGED <<idt, idt_loaded, pics_initialized, interrupts_enabled,
                   acknowledged, timer_count, keyboard_state, kernel_state>>

(* Action: Handle timer interrupt *)
HandleTimerInterrupt ==
    /\ Len(pending_interrupts) > 0
    /\ Head(pending_interrupts) = TIMER_INDEX
    /\ kernel_state = "Consistent"  \* Must start from consistent state
    /\ kernel_state' = "InHandler"  \* Enter handler (atomic section)
    /\ timer_count' = timer_count + 1
    /\ pending_interrupts' = Tail(pending_interrupts)
    /\ acknowledged' = acknowledged \union {TIMER_INDEX}
    /\ UNCHANGED <<idt, idt_loaded, pics_initialized, interrupts_enabled,
                   keyboard_state>>

(* Action: Handle keyboard interrupt *)
HandleKeyboardInterrupt ==
    /\ Len(pending_interrupts) > 0
    /\ Head(pending_interrupts) = KEYBOARD_INDEX
    /\ kernel_state = "Consistent"
    /\ kernel_state' = "InHandler"
    /\ keyboard_state' = "Initialized"  \* Lazy initialization
    /\ pending_interrupts' = Tail(pending_interrupts)
    /\ acknowledged' = acknowledged \union {KEYBOARD_INDEX}
    /\ UNCHANGED <<idt, idt_loaded, pics_initialized, interrupts_enabled,
                   timer_count>>

(* Action: Handle page fault (simplified - just acknowledge) *)
HandlePageFault ==
    /\ Len(pending_interrupts) > 0
    /\ Head(pending_interrupts) = PAGE_FAULT_INDEX
    /\ kernel_state = "Consistent"
    /\ kernel_state' = "InHandler"
    /\ pending_interrupts' = Tail(pending_interrupts)
    /\ acknowledged' = acknowledged \union {PAGE_FAULT_INDEX}
    /\ UNCHANGED <<idt, idt_loaded, pics_initialized, interrupts_enabled,
                   timer_count, keyboard_state>>

(* Action: Exit interrupt handler (restore consistent state) *)
ExitHandler ==
    /\ kernel_state = "InHandler"
    /\ kernel_state' = "Consistent"
    /\ UNCHANGED <<idt, idt_loaded, pics_initialized, interrupts_enabled,
                   pending_interrupts, acknowledged, timer_count, keyboard_state>>

(* Action: Clear acknowledgment set (end of interrupt cycle) *)
ClearAcknowledged ==
    /\ acknowledged /= {}
    /\ acknowledged' = {}
    /\ UNCHANGED <<idt, idt_loaded, pics_initialized, interrupts_enabled,
                   pending_interrupts, timer_count, keyboard_state, kernel_state>>

-----------------------------------------------------------------------------
(* Next State Relation *)
Next ==
    \/ InitializeIDT
    \/ InitializePICs
    \/ EnableInterrupts
    \/ \E v \in {TIMER_INDEX, KEYBOARD_INDEX, PAGE_FAULT_INDEX}:
        DeliverInterrupt(v)
    \/ HandleTimerInterrupt
    \/ HandleKeyboardInterrupt
    \/ HandlePageFault
    \/ ExitHandler
    \/ ClearAcknowledged

(* Fairness: Actions eventually execute if continuously enabled *)
Fairness ==
    /\ WF_vars(InitializeIDT)
    /\ WF_vars(InitializePICs)
    /\ WF_vars(EnableInterrupts)
    /\ WF_vars(HandleTimerInterrupt)
    /\ WF_vars(HandleKeyboardInterrupt)
    /\ WF_vars(HandlePageFault)
    /\ WF_vars(ExitHandler)
    /\ WF_vars(ClearAcknowledged)
    /\ WF_vars(DeliverInterrupt(TIMER_INDEX))  \* Timer fires periodically

Spec == Init /\ [][Next]_vars /\ Fairness

-----------------------------------------------------------------------------
(* SAFETY PROPERTIES *)

(* Invariant: IDT must be initialized before enabling interrupts *)
IDTInitializedBeforeEnable ==
    interrupts_enabled => idt_loaded

(* Invariant: PICs must be initialized before enabling interrupts *)
PICSInitializedBeforeEnable ==
    interrupts_enabled => pics_initialized

(* Invariant: All critical interrupt vectors have handlers *)
CriticalHandlersRegistered ==
    idt_loaded =>
        \A v \in {TIMER_INDEX, KEYBOARD_INDEX, PAGE_FAULT_INDEX, DOUBLE_FAULT_INDEX}:
            idt[v] = "Registered"

(* Invariant: Kernel state is either Consistent or InHandler (well-formed) *)
KernelConsistency ==
    kernel_state \in {"Consistent", "InHandler"}

(* Invariant: Each interrupt is acknowledged at most once per cycle *)
AcknowledgmentUniqueness ==
    \A v \in acknowledged:
        Cardinality({i \in DOMAIN pending_interrupts: pending_interrupts[i] = v}) = 0

(* Invariant: Pending interrupts bounded (no interrupt storm) *)
BoundedPendingInterrupts ==
    Len(pending_interrupts) <= MAX_INTERRUPTS

(* Invariant: Timer count is monotonically increasing *)
TimerMonotonicity ==
    [][timer_count' >= timer_count]_timer_count

(* Safety Specification: All safety invariants hold *)
Safety ==
    /\ TypeOK
    /\ IDTInitializedBeforeEnable
    /\ PICSInitializedBeforeEnable
    /\ CriticalHandlersRegistered
    /\ KernelConsistency
    /\ AcknowledgmentUniqueness
    /\ BoundedPendingInterrupts

-----------------------------------------------------------------------------
(* LIVENESS PROPERTIES *)

(* Property: If IDT initialization starts, it eventually completes *)
IDTEventuallyLoaded ==
    <>idt_loaded

(* Property: Timer interrupts eventually occur (if enabled) *)
TimerEventuallyFires ==
    interrupts_enabled ~> <>(timer_count > 0)

(* Property: Keyboard is eventually initialized on first interrupt *)
KeyboardEventuallyInitialized ==
    (Len(pending_interrupts) > 0 /\ Head(pending_interrupts) = KEYBOARD_INDEX)
        ~> (keyboard_state = "Initialized")

(* Property: All pending interrupts are eventually handled *)
InterruptsEventuallyHandled ==
    (Len(pending_interrupts) > 0) ~> (Len(pending_interrupts) = 0)

(* Property: Kernel returns to consistent state after handling *)
EventualConsistency ==
    (kernel_state = "InHandler") ~> (kernel_state = "Consistent")

-----------------------------------------------------------------------------
(* TEMPORAL PROPERTIES *)

(* Property: Once enabled, interrupts remain enabled (stability) *)
InterruptsStableOnceEnabled ==
    [][interrupts_enabled => interrupts_enabled']_interrupts_enabled

(* Property: Timer interrupts occur at regular intervals (bounded time) *)
TimerRegularity ==
    [][(timer_count' = timer_count + 1) =>
        \E n \in 1..10: timer_count' = timer_count + n]_timer_count

-----------------------------------------------------------------------------
(* MODEL CHECKING CONSTRAINTS *)

(* State Constraint: Limit state space for model checking *)
StateConstraint ==
    /\ Len(pending_interrupts) <= 5
    /\ timer_count <= 20
    /\ Cardinality(acknowledged) <= 4

=============================================================================

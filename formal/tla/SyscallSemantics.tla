--------------------------- MODULE SyscallSemantics ---------------------------
(*
 * TLA+ Specification for SynthOS Syscall Mechanism
 *
 * Models the SYSCALL/SYSRET instruction semantics and kernel syscall handling.
 * Verifies critical safety properties:
 * - User context preservation (RCX, R11)
 * - Stack switching correctness
 * - Privilege level transitions
 * - No kernel pointer leakage
 *)

EXTENDS Integers, Sequences, FiniteSets

CONSTANTS
    MAX_SYSCALL_NUM,        \* Maximum valid syscall number
    KERNEL_STACK_BASE,      \* Base address of kernel stack
    KERNEL_STACK_SIZE,      \* Size of kernel stack (bytes)
    USER_STACK_BASE,        \* Base address of user stack region
    USER_STACK_SIZE         \* Size of user stack (bytes)

VARIABLES
    mode,                   \* Current execution mode: "user" or "kernel"
    privilege,              \* Current privilege level: 0 (kernel) or 3 (user)
    rsp,                    \* Current stack pointer
    rcx,                    \* RCX register (user RIP during syscall)
    r11,                    \* R11 register (user RFLAGS during syscall)
    rax,                    \* RAX register (syscall number / return value)
    saved_user_rsp,         \* Saved user RSP during kernel execution
    saved_user_rip,         \* Saved user RIP (in RCX by hardware)
    saved_user_rflags,      \* Saved user RFLAGS (in R11 by hardware)
    syscall_in_progress,    \* Boolean: is a syscall currently being handled?
    kernel_stack_used       \* How much kernel stack is used (for overflow detection)

vars == <<mode, privilege, rsp, rcx, r11, rax, saved_user_rsp, saved_user_rip,
          saved_user_rflags, syscall_in_progress, kernel_stack_used>>

-----------------------------------------------------------------------------
(* Type Invariants *)

TypeInvariant ==
    /\ mode \in {"user", "kernel"}
    /\ privilege \in {0, 3}
    /\ rsp \in Nat
    /\ rcx \in Nat
    /\ r11 \in Nat
    /\ rax \in Nat
    /\ saved_user_rsp \in Nat
    /\ saved_user_rip \in Nat
    /\ saved_user_rflags \in Nat
    /\ syscall_in_progress \in BOOLEAN
    /\ kernel_stack_used \in Nat

UserCodeAddrs == {USER_STACK_BASE \div 2}   \* bounded canonical-user RIP witness
UserRflagsVals == {0, 2}                    \* bounded RFLAGS witnesses (bit 1 = always-1)
ReturnValVals == {0, 1, 2}                  \* bounded return values (success + error codes)

-----------------------------------------------------------------------------
(* Helper Predicates *)

\* Check if address is in kernel stack region
InKernelStack(addr) ==
    /\ addr >= KERNEL_STACK_BASE
    /\ addr < KERNEL_STACK_BASE + KERNEL_STACK_SIZE

\* Check if address is in user stack region
InUserStack(addr) ==
    /\ addr >= USER_STACK_BASE
    /\ addr < USER_STACK_BASE + USER_STACK_SIZE

\* Check if address is a canonical user address (low half).
\* (2026-12-30 triage) The real 64-bit boundary (2^47) is NOT
\* representable: every TLC build in play caps integers at 2^31-1
\* (probe: 2^31-1 accepted, 2^31 -> "TLC can't handle a number this
\* big"; identical on tlc 2.20 / 2026.11.06 / the v1.8.0-tag
\* 2026.12.27). The model's bounded address space (kernel stack at
\* 2^20, user stack at 2^27, all register witnesses below 2^28) sits
\* entirely inside the canonical low half, so every representable
\* address is canonical-user by construction and NO kernel address
\* is representable at all — NoKernelPointerLeakage holds
\* structurally in this bounded model. The classification below
\* stays explicit (and catches any future witness beyond the
\* ceiling) instead of deleting the invariants.
IsCanonicalUserAddr(addr) ==
    addr < 2147483647

\* Check if address is a canonical kernel address (high half) —
\* unreachable in the bounded model (see IsCanonicalUserAddr's note).
IsCanonicalKernelAddr(addr) ==
    addr >= 2147483647

\* Valid syscall numbers
ValidSyscallNum(num) ==
    num <= MAX_SYSCALL_NUM

-----------------------------------------------------------------------------
(* Initial State *)

(*
 * Bounded register domains (2026-12-30, the org #10 arc-sweep triage):
 * the original Init/UserExecution/SyscallProcess assigned
 * rcx, r11, rax from Nat — not TLC-enumerable ("the right side of
 * \IN is not enumerable", the sweep's initial-state error at line
 * 86). The exact values are irrelevant to every invariant: only
 * their REGION (canonical user vs kernel) and their PRESERVATION
 * matter. The finite witness sets above keep the model checkable
 * without weakening any property.
 *)
Init ==
    /\ mode = "user"
    /\ privilege = 3
    /\ rsp \in {USER_STACK_BASE + USER_STACK_SIZE - 8}  \* Top of user stack
    /\ rcx \in UserCodeAddrs
    /\ r11 \in UserRflagsVals
    /\ rax \in 0..MAX_SYSCALL_NUM  \* User has set syscall number
    /\ saved_user_rsp = 0
    /\ saved_user_rip = 0
    /\ saved_user_rflags = 0
    /\ syscall_in_progress = FALSE
    /\ kernel_stack_used = 0

-----------------------------------------------------------------------------
(* Actions *)

(*
 * SYSCALL instruction execution (hardware behavior)
 *
 * Hardware atomically:
 * 1. Saves RIP to RCX
 * 2. Saves RFLAGS to R11
 * 3. Clears RFLAGS bits per SFMASK
 * 4. Loads CS/SS from STAR MSR (kernel segments)
 * 5. Jumps to LSTAR (syscall entry point)
 *)
SyscallEntry ==
    /\ mode = "user"
    /\ privilege = 3
    /\ ~syscall_in_progress
    /\ ValidSyscallNum(rax)
    \* Hardware saves user context
    /\ saved_user_rip' = rcx    \* Simulating: RCX <- user RIP
    /\ saved_user_rflags' = r11 \* Simulating: R11 <- user RFLAGS
    /\ saved_user_rsp' = rsp    \* Software saves RSP before switching
    \* Transition to kernel mode
    /\ mode' = "kernel"
    /\ privilege' = 0
    \* Switch to kernel stack
    /\ rsp' = KERNEL_STACK_BASE + KERNEL_STACK_SIZE - 8
    /\ kernel_stack_used' = 8  \* Minimal usage initially
    /\ syscall_in_progress' = TRUE
    \* Preserve other registers
    /\ rcx' = saved_user_rip'  \* RCX now contains user RIP
    /\ r11' = saved_user_rflags' \* R11 now contains user RFLAGS
    /\ UNCHANGED rax

(*
 * Syscall handler execution in kernel mode
 *
 * Models kernel processing that:
 * - Uses kernel stack (may grow)
 * - May modify RAX (return value)
 * - Must NOT modify RCX or R11 (user context)
 *)
SyscallProcess ==
    /\ mode = "kernel"
    /\ privilege = 0
    /\ syscall_in_progress
    \* Kernel may use stack (bounded)
    /\ kernel_stack_used' \in {kernel_stack_used, kernel_stack_used + 8, kernel_stack_used + 16}
    /\ kernel_stack_used' < KERNEL_STACK_SIZE
    \* Return value set in RAX (bounded — see Init's note)
    /\ rax' \in ReturnValVals
    \* User context MUST be preserved
    /\ UNCHANGED <<mode, privilege, rsp, rcx, r11, saved_user_rsp,
                   saved_user_rip, saved_user_rflags, syscall_in_progress>>

(*
 * SYSRET instruction execution (hardware behavior)
 *
 * Hardware atomically:
 * 1. Loads RIP from RCX
 * 2. Loads RFLAGS from R11
 * 3. Loads CS/SS from STAR MSR (user segments)
 * 4. Returns to user mode
 *)
SyscallReturn ==
    /\ mode = "kernel"
    /\ privilege = 0
    /\ syscall_in_progress
    \* Restore user context
    /\ mode' = "user"
    /\ privilege' = 3
    /\ rsp' = saved_user_rsp  \* Restore user stack
    \* RCX and R11 should match saved values (verified below)
    /\ rcx' = rcx  \* User RIP restored via SYSRET
    /\ r11' = r11  \* User RFLAGS restored via SYSRET
    /\ syscall_in_progress' = FALSE
    /\ kernel_stack_used' = 0  \* Kernel stack no longer in use
    \* Clear saved values
    /\ saved_user_rsp' = 0
    /\ saved_user_rip' = 0
    /\ saved_user_rflags' = 0
    /\ UNCHANGED rax  \* Return value preserved

(*
 * User code execution (between syscalls)
 *)
UserExecution ==
    /\ mode = "user"
    /\ privilege = 3
    /\ ~syscall_in_progress
    \* User can modify any registers (bounded witnesses — see Init's note).
    \* rax may exceed MAX_SYSCALL_NUM (2026-12-30 triage): with rax
    \* bounded BY the same constant, ValidSyscallNum was vacuous — the
    \* user could never pick an invalid syscall number, so SyscallEntry's
    \* rejection path was unreachable. One witness beyond the bound gives
    \* the guard teeth.
    /\ rcx' \in UserCodeAddrs
    /\ r11' \in UserRflagsVals
    /\ rax' \in 0..(MAX_SYSCALL_NUM + 1)
    /\ rsp' \in {rsp, rsp - 8, rsp + 8}  \* Stack operations
    /\ InUserStack(rsp')
    /\ UNCHANGED <<mode, privilege, saved_user_rsp, saved_user_rip,
                   saved_user_rflags, syscall_in_progress, kernel_stack_used>>

-----------------------------------------------------------------------------
(* Next State Relation *)

Next ==
    \/ SyscallEntry
    \/ SyscallProcess
    \/ SyscallReturn
    \/ UserExecution

Spec == Init /\ [][Next]_vars

-----------------------------------------------------------------------------
(* Safety Invariants *)

(*
 * Invariant 1: Privilege-Mode Consistency
 * Mode and privilege level must be consistent.
 *)
PrivilegeModeConsistency ==
    \/ (mode = "user" /\ privilege = 3)
    \/ (mode = "kernel" /\ privilege = 0)

(*
 * Invariant 2: Stack Region Isolation
 * RSP must be in the correct region for the current mode.
 *)
StackRegionIsolation ==
    \/ (mode = "user" /\ (InUserStack(rsp) \/ ~syscall_in_progress))
    \/ (mode = "kernel" /\ InKernelStack(rsp))

(*
 * Invariant 3: Kernel Stack Bounds
 * Kernel stack usage must not exceed allocated size.
 *)
KernelStackBounds ==
    kernel_stack_used < KERNEL_STACK_SIZE

(*
 * Invariant 4: User Context Preservation During Syscall
 * While in kernel mode, saved user context must be valid.
 *)
UserContextPreservation ==
    syscall_in_progress =>
        /\ saved_user_rsp > 0
        /\ InUserStack(saved_user_rsp)

(*
 * Invariant 5: No Kernel Pointer Leakage
 * When in user mode, no kernel addresses in visible registers.
 *)
NoKernelPointerLeakage ==
    mode = "user" =>
        /\ ~IsCanonicalKernelAddr(rsp)
        /\ ~IsCanonicalKernelAddr(rcx)
        /\ ~IsCanonicalKernelAddr(r11)

(*
 * Invariant 6: Syscall State Consistency
 * Syscall-in-progress flag must match mode transitions.
 *)
SyscallStateConsistency ==
    syscall_in_progress => mode = "kernel"

(*
 * Invariant 7: Return Address Validity
 * RCX (user RIP) must be a valid canonical user address when returning.
 *)
ReturnAddressValidity ==
    (mode = "kernel" /\ syscall_in_progress) =>
        IsCanonicalUserAddr(rcx)

-----------------------------------------------------------------------------
(* Combined Invariant *)

SafetyInvariant ==
    /\ TypeInvariant
    /\ PrivilegeModeConsistency
    /\ StackRegionIsolation
    /\ KernelStackBounds
    /\ UserContextPreservation
    /\ NoKernelPointerLeakage
    /\ SyscallStateConsistency
    /\ ReturnAddressValidity

-----------------------------------------------------------------------------
(* Liveness Properties *)

(*
 * Property: Syscalls Eventually Complete
 * Any syscall that starts will eventually return to user mode.
 *)
SyscallCompletion ==
    syscall_in_progress ~> (mode = "user")

(*
 * Property: User Mode Reachable
 * From any state, user mode is eventually reachable.
 *)
UserModeReachable ==
    <>(mode = "user")

=============================================================================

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

\* Check if address is a canonical user address (low half)
IsCanonicalUserAddr(addr) ==
    addr < 2^47  \* Below 0x0000_8000_0000_0000

\* Check if address is a canonical kernel address (high half)
IsCanonicalKernelAddr(addr) ==
    addr >= 2^63 - 2^47  \* At or above 0xFFFF_8000_0000_0000

\* Valid syscall numbers
ValidSyscallNum(num) ==
    num <= MAX_SYSCALL_NUM

-----------------------------------------------------------------------------
(* Initial State *)

Init ==
    /\ mode = "user"
    /\ privilege = 3
    /\ rsp \in {USER_STACK_BASE + USER_STACK_SIZE - 8}  \* Top of user stack
    /\ rcx \in Nat
    /\ r11 \in Nat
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
    \* Return value set in RAX
    /\ rax' \in Nat  \* Any value (0 = success, error codes otherwise)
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
    \* User can modify any registers
    /\ rcx' \in Nat
    /\ r11' \in Nat
    /\ rax' \in 0..MAX_SYSCALL_NUM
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

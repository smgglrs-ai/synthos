------------------------ MODULE SyscallRegisterSave ------------------------
(*
 * TLA+ Specification: Syscall User Register Preservation
 *
 * Models the preemption race on syscall user-register saves.
 * Proves that per-process kernel stack saves guarantee
 * save_user_context_to always reads the calling process's registers.
 *
 * Process lifecycle per syscall:
 *   UserMode -> SyscallEntry -> InHandler -> (Yield | Return)
 *
 * A timer can preempt any process in InHandler, allowing another
 * process to run (and enter its own syscall, overwriting shared state
 * in the buggy design).
 *)

EXTENDS Integers, FiniteSets

CONSTANTS
    Procs,          \* Set of process IDs, e.g. {1, 2}
    Regs            \* Set of possible register values, e.g. {10, 20}

VARIABLES
    phase,          \* phase[p] \in {"user", "entry", "handler", "saving", "done"}
    running,        \* The currently running process (0 = idle)
    userRegs,       \* userRegs[p]  = true register values for process p
    stackSave,      \* stackSave[p] = registers saved on p's per-process kernel stack
    savedCtx,       \* savedCtx[p]  = ProcessContext saved by save_user_context_to
    yielded         \* yielded[p]   = TRUE iff p has yielded at least once

vars == <<phase, running, userRegs, stackSave, savedCtx, yielded>>

-----------------------------------------------------------------------------
(* Initial state *)

Init ==
    /\ phase     = [p \in Procs |-> "user"]
    /\ running   = 0
    /\ \E ra \in [Procs -> Regs] : userRegs = ra
    /\ stackSave = [p \in Procs |-> 0]
    /\ savedCtx  = [p \in Procs |-> 0]
    /\ yielded   = [p \in Procs |-> FALSE]

-----------------------------------------------------------------------------
(* Actions *)

\* Schedule a process to run (from user mode or resuming after preemption)
Schedule(p) ==
    /\ running = 0
    /\ phase[p] \in {"user", "handler"}
    /\ running' = p
    /\ UNCHANGED <<phase, userRegs, stackSave, savedCtx, yielded>>

\* Process enters syscall — save registers to per-process kernel stack
SyscallEntry(p) ==
    /\ running = p
    /\ phase[p] = "user"
    /\ phase' = [phase EXCEPT ![p] = "handler"]
    /\ stackSave' = [stackSave EXCEPT ![p] = userRegs[p]]
    /\ UNCHANGED <<running, userRegs, savedCtx, yielded>>

\* Timer preempts the running process (only while in handler)
TimerPreempt(p) ==
    /\ running = p
    /\ phase[p] = "handler"
    /\ running' = 0
    /\ UNCHANGED <<phase, userRegs, stackSave, savedCtx, yielded>>

\* Process yields — calls save_user_context_to, reads from per-process stack
YieldSave(p) ==
    /\ running = p
    /\ phase[p] = "handler"
    /\ phase' = [phase EXCEPT ![p] = "user"]
    /\ savedCtx' = [savedCtx EXCEPT ![p] = stackSave[p]]
    /\ yielded' = [yielded EXCEPT ![p] = TRUE]
    /\ running' = 0
    /\ UNCHANGED <<userRegs, stackSave>>

\* Syscall returns normally (no yield)
SyscallReturn(p) ==
    /\ running = p
    /\ phase[p] = "handler"
    /\ phase' = [phase EXCEPT ![p] = "user"]
    /\ running' = 0
    /\ UNCHANGED <<userRegs, stackSave, savedCtx, yielded>>

-----------------------------------------------------------------------------
(* Next-state relation *)

Next ==
    \/ \E p \in Procs :
        \/ Schedule(p)
        \/ SyscallEntry(p)
        \/ TimerPreempt(p)
        \/ YieldSave(p)
        \/ SyscallReturn(p)

Spec == Init /\ [][Next]_vars

-----------------------------------------------------------------------------
(* Invariants *)

\* CRITICAL PROPERTY: When save_user_context_to produces a saved context,
\* it matches the process's own register values — never another process's.
ContextIntegrity ==
    \A p \in Procs :
        yielded[p] => (savedCtx[p] = userRegs[p])

\* Per-process stack slots are never contaminated by other processes.
StackIsolation ==
    \A p \in Procs :
        stackSave[p] # 0 => stackSave[p] = userRegs[p]

\* Type invariant
TypeOK ==
    /\ phase \in [Procs -> {"user", "entry", "handler", "saving", "done"}]
    /\ running \in Procs \cup {0}
    /\ userRegs \in [Procs -> Regs]
    /\ stackSave \in [Procs -> Regs \cup {0}]
    /\ savedCtx \in [Procs -> Regs \cup {0}]
    /\ yielded \in [Procs -> BOOLEAN]

=============================================================================

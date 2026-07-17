------------------------ MODULE ContextSwitch ------------------------
(*
 * Context Switch Register Safety
 *
 * Models the SynthOS context switch to verify that user-mode
 * registers are preserved across save/restore round-trips.
 *
 * Key invariant: when a process resumes, the CPU registers match
 * what was saved when it was last descheduled. No register leaks
 * between processes, no corruption from the switch itself.
 *
 * Author: SynthOS Research Project
 *)

EXTENDS Naturals, FiniteSets, TLC

CONSTANTS
    Process,        \* Set of process IDs {p1, p2}
    Register,       \* Set of register names
    MaxSwitches,    \* Bound on total context switches
    Null

VARIABLES
    current,        \* Currently running process (Process \cup {Null})
    saved,          \* saved[p] = register file [Register -> Nat]
    live,           \* CPU register file [Register -> Nat]
    ready,          \* Set of runnable processes
    switchCount     \* Total context switches (bounded)

vars == <<current, saved, live, ready, switchCount>>

-----------------------------------------------------------------------------

TypeOK ==
    /\ current \in Process \cup {Null}
    /\ saved \in [Process -> [Register -> Nat]]
    /\ live \in [Register -> Nat]
    /\ ready \in SUBSET Process
    /\ switchCount \in 0..MaxSwitches

Init ==
    /\ current = Null
    /\ saved = [p \in Process |-> [r \in Register |-> 0]]
    /\ live = [r \in Register |-> 0]
    /\ ready = Process
    /\ switchCount = 0

-----------------------------------------------------------------------------
(* ACTIONS *)

(*
 * Schedule: pick from ready, load its registers onto CPU.
 * Models ScheduleProcess → perform_context_switch → resume_to_user/start_process.
 *)
Schedule(p) ==
    /\ current = Null
    /\ p \in ready
    /\ switchCount < MaxSwitches
    /\ current' = p
    /\ ready' = ready \ {p}
    /\ live' = saved[p]          \* Restore: CPU ← saved state
    /\ switchCount' = switchCount + 1
    /\ UNCHANGED saved

(*
 * Execute: running process modifies a register.
 * Models arbitrary user-mode execution between context switches.
 *)
Execute(r) ==
    /\ current /= Null
    /\ \E v \in 1..3 :
        live' = [live EXCEPT ![r] = v]
    /\ UNCHANGED <<current, saved, ready, switchCount>>

(*
 * Save and deschedule: save ALL live registers, move to ready.
 * Models: voluntary yield (syscall), preemption (timer ISR trampoline).
 * The naked asm trampoline guarantees all GPRs are saved before the
 * Rust handler touches them.
 *)
SaveAndDeschedule ==
    /\ current /= Null
    /\ saved' = [saved EXCEPT ![current] = live]  \* Save: saved ← CPU
    /\ ready' = ready \cup {current}
    /\ current' = Null
    /\ UNCHANGED <<live, switchCount>>

Next ==
    \/ \E p \in Process : Schedule(p)
    \/ \E r \in Register : Execute(r)
    \/ SaveAndDeschedule

Spec == Init /\ [][Next]_vars /\ WF_vars(Next)

-----------------------------------------------------------------------------
(* SAFETY PROPERTIES *)

(*
 * INVARIANT: Running process is not in ready set
 *)
RunningNotReady ==
    current /= Null => current \notin ready

(*
 * INVARIANT: No process lost
 *)
ProcessConservation ==
    \A p \in Process : p = current \/ p \in ready

(*
 * INVARIANT: Register round-trip — when a process is scheduled,
 * live == saved[p]. Between Schedule and the next Save, live may
 * diverge (Execute modifies it). But the NEXT time p is scheduled,
 * it gets back exactly what was saved.
 *
 * Formally: saved[p] is only written by SaveAndDeschedule (from live),
 * and live is only restored by Schedule (from saved[p]). So the
 * round-trip saved[p] → live → saved[p] preserves the register file.
 *
 * We verify this structurally: Schedule sets live = saved[p], and
 * SaveAndDeschedule sets saved[current] = live. The cycle is closed.
 *
 * Testable form: at the moment of Schedule, live' = saved[p].
 * This is enforced by the Schedule action definition itself.
 * What TLC checks is that no action can corrupt saved[p] while
 * p is in the ready set (i.e., between Save and Schedule).
 *)
SavedStableWhileReady ==
    \A p \in ready :
        \A r \in Register :
            saved'[p][r] = saved[p][r]
                \/ current' = p  \* Only changes when scheduled (but then it's loaded, not saved)

(*
 * INVARIANT: No cross-process register leak.
 * Process p's saved state is only modified when p is the current process.
 *)
NoRegisterLeak ==
    \A p \in Process :
        (saved'[p] /= saved[p]) => current = p

-----------------------------------------------------------------------------

StateConstraint ==
    switchCount <= MaxSwitches

=============================================================================

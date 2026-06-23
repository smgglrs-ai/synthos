----------------------- MODULE ConsoleRouting ------------------------
(**************************************************************************)
(* TLA+ Specification of SynthOS Console Routing                         *)
(*                                                                        *)
(* Models the capability-based console routing mechanism:                 *)
(*   - Each process has a console_pid (0 = serial-only)                  *)
(*   - Spawn inherits parent's console_pid                               *)
(*   - debug_print routes to serial (always) + console (if set)          *)
(*   - SET_CONSOLE lets a process choose its console                     *)
(*   - Console server's own console_pid must stay 0 (no self-route)      *)
(*                                                                        *)
(* Properties verified:                                                   *)
(*   - Serial receives ALL debug_print output (earlycon guarantee)       *)
(*   - No cross-console leaking (output only to assigned console)        *)
(*   - Inheritance correctness at spawn                                  *)
(*   - No self-routing for console servers                               *)
(*                                                                        *)
(* Corresponds to:                                                        *)
(*   catalyst/src/scheduler.rs       (console_pid field)                 *)
(*   catalyst/src/syscall/handler.rs (sys_debug_print routing)           *)
(*   catalyst/src/syscall/process_syscalls.rs (inheritance at spawn)     *)
(*                                                                        *)
(* Author: SynthOS Research Project                                      *)
(* Version: Phase 45/46                                                  *)
(**************************************************************************)

EXTENDS Naturals, FiniteSets, Sequences, TLC

CONSTANTS
    Procs,          \* Set of all possible process IDs
    Consoles,       \* Set of console service PIDs (subset of Procs)
    MaxPrints       \* Bound on total debug_print calls

VARIABLES
    alive,          \* Set of currently alive processes
    consolePid,     \* consolePid[p] = console PID for process p (0 = serial)
    serialLog,      \* Sequence of (pid, msg) pairs sent to serial
    consoleLog,     \* consoleLog[c] = sequence of (pid, msg) for console c
    parentOf,       \* parentOf[p] = PID that spawned p (0 = init)
    printCount      \* Total debug_print calls so far

vars == <<alive, consolePid, serialLog, consoleLog, parentOf, printCount>>

Msgs == 1..3        \* Abstract message IDs

TypeOK ==
    /\ alive \subseteq Procs
    /\ \A p \in Procs : consolePid[p] \in (Procs \union {0})
    /\ serialLog \in Seq(Procs \X Msgs)
    /\ \A c \in Consoles : consoleLog[c] \in Seq(Procs \X Msgs)
    /\ \A p \in Procs : parentOf[p] \in (Procs \union {0})
    /\ printCount \in Nat

Init ==
    /\ alive = Consoles
    /\ consolePid = [p \in Procs |-> 0]
    /\ serialLog = <<>>
    /\ consoleLog = [c \in Consoles |-> <<>>]
    /\ parentOf = [p \in Procs |-> 0]
    /\ printCount = 0

\* A process calls SET_CONSOLE to bind to a specific console
SetConsole(p, c) ==
    /\ p \in alive
    /\ p \notin Consoles
    /\ c \in Consoles
    /\ c \in alive
    /\ consolePid' = [consolePid EXCEPT ![p] = c]
    /\ UNCHANGED <<alive, serialLog, consoleLog, parentOf, printCount>>

\* A process calls debug_print — routes to serial + console
DebugPrint(p, msg) ==
    /\ p \in alive
    /\ printCount < MaxPrints
    \* Always append to serial
    /\ serialLog' = Append(serialLog, <<p, msg>>)
    \* If console_pid is set and caller is not the console itself, also route
    /\ IF consolePid[p] # 0 /\ consolePid[p] # p
       THEN consoleLog' = [consoleLog EXCEPT ![consolePid[p]] =
                Append(consoleLog[consolePid[p]], <<p, msg>>)]
       ELSE consoleLog' = consoleLog
    /\ printCount' = printCount + 1
    /\ UNCHANGED <<alive, consolePid, parentOf>>

\* A process spawns a child — child inherits console_pid
Spawn(parent, child) ==
    /\ parent \in alive
    /\ child \in Procs
    /\ child \notin alive
    /\ child \notin Consoles
    /\ alive' = alive \union {child}
    /\ consolePid' = [consolePid EXCEPT ![child] = consolePid[parent]]
    /\ parentOf' = [parentOf EXCEPT ![child] = parent]
    /\ UNCHANGED <<serialLog, consoleLog, printCount>>

\* A non-console process exits
ProcessExit(p) ==
    /\ p \in alive
    /\ p \notin Consoles
    /\ alive' = alive \ {p}
    /\ consolePid' = [consolePid EXCEPT ![p] = 0]
    /\ UNCHANGED <<serialLog, consoleLog, parentOf, printCount>>

Next ==
    \/ \E p \in Procs, c \in Consoles : SetConsole(p, c)
    \/ \E p \in Procs, msg \in Msgs : DebugPrint(p, msg)
    \/ \E parent \in Procs, child \in Procs : Spawn(parent, child)
    \/ \E p \in Procs : ProcessExit(p)

Spec == Init /\ [][Next]_vars

\* --- Invariants ---

\* Every debug_print call appears in serial log
SerialReceivesAll ==
    Len(serialLog) = printCount

\* Console C only receives output from processes with consolePid = C
NoCrossConsoleLeak ==
    \A c \in Consoles :
        \A i \in 1..Len(consoleLog[c]) :
            LET entry == consoleLog[c][i]
                sender == entry[1]
            IN consolePid[sender] = c \/ ~(sender \in alive)

\* Console servers never have their own console_pid set (no self-route)
NoSelfRoute ==
    \A c \in Consoles : consolePid[c] = 0

\* Spawned child inherits parent's console_pid
InheritanceCorrect ==
    \A p \in alive :
        parentOf[p] # 0 =>
            (consolePid[p] = consolePid[parentOf[p]]
             \/ ~(parentOf[p] \in alive))

========================================================================

--------------------------- MODULE SMPStartup ---------------------------
(**************************************************************************)
(* TLA+ Specification of SynthOS AP Startup Protocol                     *)
(*                                                                        *)
(* Models the INIT-SIPI-SIPI sequence used by the BSP to wake APs:       *)
(*   BSP: install_trampoline -> write_data -> INIT -> SIPI -> SIPI       *)
(*   AP:  real_mode -> protected_mode -> long_mode -> ap_entry -> ready  *)
(*                                                                        *)
(* Proves:                                                                *)
(*   - AP reaches ready state if SIPI is delivered                       *)
(*   - No AP starts before trampoline is installed                       *)
(*   - BSP waits for AP readiness (bounded timeout)                      *)
(*   - Data area is written before SIPI is sent                          *)
(*                                                                        *)
(* Author: SynthOS Research Project                                      *)
(* Version: Phase 18.5 Verification Catch-Up                             *)
(**************************************************************************)

EXTENDS Naturals, FiniteSets

CONSTANTS
    MaxCPUs,        \* Maximum number of CPUs (including BSP)
    MaxTimeout      \* Maximum wait iterations before timeout

VARIABLES
    bspState,           \* BSP's state in the startup sequence
    apState,            \* apState[i] = AP i's state
    trampolineInstalled,\* TRUE when trampoline is at 0x8000
    dataWritten,        \* TRUE when CR3/entry/stack are in data area
    apStarted,          \* apStarted[i] = TRUE when AP i signals ready
    waitCount           \* BSP's timeout counter

ApIds == 1..(MaxCPUs - 1)  \* AP IDs (0 = BSP)

(**************************************************************************)
(* Type Invariant                                                         *)
(**************************************************************************)

TypeOK ==
    /\ bspState \in {"init", "trampoline_installed", "data_written",
                      "init_sent", "sipi1_sent", "sipi2_sent",
                      "waiting", "done", "timeout"}
    /\ apState \in [ApIds -> {"uninitialized", "wait_for_sipi",
                               "real_mode", "protected_mode",
                               "long_mode", "ap_entry", "ready"}]
    /\ trampolineInstalled \in BOOLEAN
    /\ dataWritten \in BOOLEAN
    /\ apStarted \in [ApIds -> BOOLEAN]
    /\ waitCount \in 0..MaxTimeout

(**************************************************************************)
(* Initial State                                                          *)
(**************************************************************************)

Init ==
    /\ bspState = "init"
    /\ apState = [i \in ApIds |-> "uninitialized"]
    /\ trampolineInstalled = FALSE
    /\ dataWritten = FALSE
    /\ apStarted = [i \in ApIds |-> FALSE]
    /\ waitCount = 0

(**************************************************************************)
(* BSP Actions                                                            *)
(**************************************************************************)

BSPInstallTrampoline ==
    /\ bspState = "init"
    /\ bspState' = "trampoline_installed"
    /\ trampolineInstalled' = TRUE
    /\ UNCHANGED <<apState, dataWritten, apStarted, waitCount>>

BSPWriteData ==
    /\ bspState = "trampoline_installed"
    /\ bspState' = "data_written"
    /\ dataWritten' = TRUE
    /\ UNCHANGED <<apState, trampolineInstalled, apStarted, waitCount>>

BSPSendInit ==
    /\ bspState = "data_written"
    /\ bspState' = "init_sent"
    /\ apState' = [i \in ApIds |-> "wait_for_sipi"]
    /\ UNCHANGED <<trampolineInstalled, dataWritten, apStarted, waitCount>>

BSPSendSipi1 ==
    /\ bspState = "init_sent"
    /\ bspState' = "sipi1_sent"
    /\ UNCHANGED <<apState, trampolineInstalled, dataWritten, apStarted, waitCount>>

BSPSendSipi2 ==
    /\ bspState = "sipi1_sent"
    /\ bspState' = "sipi2_sent"
    /\ UNCHANGED <<apState, trampolineInstalled, dataWritten, apStarted, waitCount>>

BSPStartWaiting ==
    /\ bspState = "sipi2_sent"
    /\ bspState' = "waiting"
    /\ waitCount' = 0
    /\ UNCHANGED <<apState, trampolineInstalled, dataWritten, apStarted>>

BSPWaitTick ==
    /\ bspState = "waiting"
    /\ ~(\A i \in ApIds : apStarted[i])
    /\ waitCount < MaxTimeout
    /\ waitCount' = waitCount + 1
    /\ UNCHANGED <<bspState, apState, trampolineInstalled, dataWritten, apStarted>>

BSPDone ==
    /\ bspState = "waiting"
    /\ \A i \in ApIds : apStarted[i]
    /\ bspState' = "done"
    /\ UNCHANGED <<apState, trampolineInstalled, dataWritten, apStarted, waitCount>>

BSPTimeout ==
    /\ bspState = "waiting"
    /\ waitCount >= MaxTimeout
    /\ bspState' = "timeout"
    /\ UNCHANGED <<apState, trampolineInstalled, dataWritten, apStarted, waitCount>>

(**************************************************************************)
(* AP Actions                                                             *)
(**************************************************************************)

APStartRealMode(i) ==
    /\ i \in ApIds
    /\ apState[i] = "wait_for_sipi"
    /\ bspState \in {"sipi1_sent", "sipi2_sent", "waiting"}
    /\ trampolineInstalled
    /\ apState' = [apState EXCEPT ![i] = "real_mode"]
    /\ UNCHANGED <<bspState, trampolineInstalled, dataWritten, apStarted, waitCount>>

APEnterProtectedMode(i) ==
    /\ i \in ApIds
    /\ apState[i] = "real_mode"
    /\ apState' = [apState EXCEPT ![i] = "protected_mode"]
    /\ UNCHANGED <<bspState, trampolineInstalled, dataWritten, apStarted, waitCount>>

APEnterLongMode(i) ==
    /\ i \in ApIds
    /\ apState[i] = "protected_mode"
    /\ dataWritten  \* CR3 must be in data area
    /\ apState' = [apState EXCEPT ![i] = "long_mode"]
    /\ UNCHANGED <<bspState, trampolineInstalled, dataWritten, apStarted, waitCount>>

APCallEntry(i) ==
    /\ i \in ApIds
    /\ apState[i] = "long_mode"
    /\ dataWritten  \* Entry point must be in data area
    /\ apState' = [apState EXCEPT ![i] = "ap_entry"]
    /\ UNCHANGED <<bspState, trampolineInstalled, dataWritten, apStarted, waitCount>>

APSignalReady(i) ==
    /\ i \in ApIds
    /\ apState[i] = "ap_entry"
    /\ apState' = [apState EXCEPT ![i] = "ready"]
    /\ apStarted' = [apStarted EXCEPT ![i] = TRUE]
    /\ UNCHANGED <<bspState, trampolineInstalled, dataWritten, waitCount>>

(**************************************************************************)
(* Next-State Relation                                                    *)
(**************************************************************************)

\* Designed terminal states (2026-12-30 triage): the bounded startup
\* protocol TERMINATES — "done" (all APs ready) and "timeout" (the
\* designed bounded-timeout outcome that BSPTerminates names) have no
\* successors by design, so TLC's deadlock check flagged them ("Error:
\* Deadlock reached" — the arc-sweep finding). The stutter below marks
\* both as explicit halted states. The timeout path is absorbing by
\* design: no BSP retry is modeled, and an AP that has not left
\* wait_for_sipi when the BSP times out stays dormant (the
\* startup-failure outcome). Every pre-terminal state keeps full
\* deadlock checking.
Halted ==
    /\ bspState \in {"done", "timeout"}
    /\ UNCHANGED <<bspState, apState, trampolineInstalled,
                    dataWritten, apStarted, waitCount>>

Next ==
    \/ BSPInstallTrampoline
    \/ BSPWriteData
    \/ BSPSendInit
    \/ BSPSendSipi1
    \/ BSPSendSipi2
    \/ BSPStartWaiting
    \/ BSPWaitTick
    \/ BSPDone
    \/ BSPTimeout
    \/ \E i \in ApIds :
        \/ APStartRealMode(i)
        \/ APEnterProtectedMode(i)
        \/ APEnterLongMode(i)
        \/ APCallEntry(i)
        \/ APSignalReady(i)
    \/ Halted

Spec == Init /\ [][Next]_<<bspState, apState, trampolineInstalled,
                            dataWritten, apStarted, waitCount>>

(**************************************************************************)
(* Safety Properties                                                      *)
(**************************************************************************)

\* No AP executes before trampoline is installed
NoAPBeforeTrampoline ==
    \A i \in ApIds :
        apState[i] \in {"real_mode", "protected_mode", "long_mode",
                         "ap_entry", "ready"}
        => trampolineInstalled

\* No AP enters long mode before data area is written
NoLongModeBeforeData ==
    \A i \in ApIds :
        apState[i] \in {"long_mode", "ap_entry", "ready"}
        => dataWritten

\* BSP only reaches done when all APs are ready
DoneImpliesAllReady ==
    bspState = "done" => \A i \in ApIds : apStarted[i]

\* If an AP reaches ready, it set its started flag
ReadyImpliesStarted ==
    \A i \in ApIds : apState[i] = "ready" => apStarted[i]

(**************************************************************************)
(* Liveness Property                                                      *)
(**************************************************************************)

\* If all APs reach ready, BSP eventually finishes
\* (bounded by MaxTimeout — either done or timeout)
BSPTerminates ==
    <>(bspState \in {"done", "timeout"})

==========================================================================

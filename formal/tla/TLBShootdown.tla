--------------------------- MODULE TLBShootdown -------------------------
(**************************************************************************)
(* TLA+ Specification of SynthOS TLB Shootdown Protocol                  *)
(*                                                                        *)
(* Models IPI-based TLB invalidation when page tables change:            *)
(*   Initiator: modify_page_table -> flush_local -> send_ipi -> done     *)
(*   Receiver:  running -> ipi_received -> flush_tlb -> ack              *)
(*                                                                        *)
(* Proves:                                                                *)
(*   - No CPU uses stale TLB entries after shootdown completes           *)
(*   - Initiator flushes its own TLB before returning                    *)
(*   - All remote CPUs flush before initiator considers shootdown done   *)
(*                                                                        *)
(* Author: SynthOS Research Project                                      *)
(* Version: Phase 18.5 Verification Catch-Up                             *)
(**************************************************************************)

EXTENDS Naturals, FiniteSets

CONSTANTS
    NumCPUs     \* Number of CPUs

VARIABLES
    ptVersion,      \* Global page table version (monotonically increasing)
    tlbVersion,     \* tlbVersion[i] = version of CPU i's TLB
    cpuState,       \* cpuState[i] = CPU i's shootdown state
    initiator,      \* Which CPU initiated the current shootdown (0 = none)
    ipiPending      \* ipiPending[i] = TRUE if CPU i has a pending TLB IPI

CPUs == 0..(NumCPUs - 1)

(**************************************************************************)
(* Type Invariant                                                         *)
(**************************************************************************)

TypeOK ==
    /\ ptVersion \in Nat
    /\ tlbVersion \in [CPUs -> Nat]
    /\ cpuState \in [CPUs -> {"idle", "modifying", "flushed_local",
                               "ipi_sent", "shootdown_done",
                               "ipi_received", "flushing"}]
    /\ initiator \in CPUs \cup {NumCPUs}  \* NumCPUs = "none"
    /\ ipiPending \in [CPUs -> BOOLEAN]

(**************************************************************************)
(* Initial State                                                          *)
(**************************************************************************)

Init ==
    /\ ptVersion = 0
    /\ tlbVersion = [i \in CPUs |-> 0]
    /\ cpuState = [i \in CPUs |-> "idle"]
    /\ initiator = NumCPUs  \* none
    /\ ipiPending = [i \in CPUs |-> FALSE]

(**************************************************************************)
(* Initiator Actions                                                      *)
(**************************************************************************)

\* A CPU begins modifying page tables
BeginModify(cpu) ==
    /\ cpuState[cpu] = "idle"
    /\ initiator = NumCPUs  \* No other shootdown in progress
    /\ cpuState' = [cpuState EXCEPT ![cpu] = "modifying"]
    /\ ptVersion' = ptVersion + 1
    /\ initiator' = cpu
    /\ UNCHANGED <<tlbVersion, ipiPending>>

\* Initiator flushes its own TLB
FlushLocal(cpu) ==
    /\ cpuState[cpu] = "modifying"
    /\ initiator = cpu
    /\ cpuState' = [cpuState EXCEPT ![cpu] = "flushed_local"]
    /\ tlbVersion' = [tlbVersion EXCEPT ![cpu] = ptVersion]
    /\ UNCHANGED <<ptVersion, initiator, ipiPending>>

\* Initiator sends IPI to all other CPUs
SendIPI(cpu) ==
    /\ cpuState[cpu] = "flushed_local"
    /\ initiator = cpu
    /\ cpuState' = [cpuState EXCEPT ![cpu] = "ipi_sent"]
    /\ ipiPending' = [i \in CPUs |-> IF i # cpu THEN TRUE ELSE FALSE]
    /\ UNCHANGED <<ptVersion, tlbVersion, initiator>>

\* Initiator finishes (all remote CPUs have flushed)
ShootdownDone(cpu) ==
    /\ cpuState[cpu] = "ipi_sent"
    /\ initiator = cpu
    /\ \A i \in CPUs : i # cpu => tlbVersion[i] >= ptVersion
    /\ cpuState' = [cpuState EXCEPT ![cpu] = "idle"]
    /\ initiator' = NumCPUs
    /\ UNCHANGED <<ptVersion, tlbVersion, ipiPending>>

(**************************************************************************)
(* Receiver Actions                                                       *)
(**************************************************************************)

\* A CPU receives the TLB shootdown IPI
ReceiveIPI(cpu) ==
    /\ ipiPending[cpu]
    /\ cpuState[cpu] \in {"idle", "ipi_received"}
    /\ cpuState' = [cpuState EXCEPT ![cpu] = "ipi_received"]
    /\ ipiPending' = [ipiPending EXCEPT ![cpu] = FALSE]
    /\ UNCHANGED <<ptVersion, tlbVersion, initiator>>

\* A CPU flushes its TLB in response to the IPI
FlushRemote(cpu) ==
    /\ cpuState[cpu] = "ipi_received"
    /\ cpuState' = [cpuState EXCEPT ![cpu] = "idle"]
    /\ tlbVersion' = [tlbVersion EXCEPT ![cpu] = ptVersion]
    /\ UNCHANGED <<ptVersion, initiator, ipiPending>>

(**************************************************************************)
(* Next-State Relation                                                    *)
(**************************************************************************)

Next ==
    \E cpu \in CPUs :
        \/ BeginModify(cpu)
        \/ FlushLocal(cpu)
        \/ SendIPI(cpu)
        \/ ShootdownDone(cpu)
        \/ ReceiveIPI(cpu)
        \/ FlushRemote(cpu)

Spec == Init /\ [][Next]_<<ptVersion, tlbVersion, cpuState, initiator, ipiPending>>

(**************************************************************************)
(* Safety Properties                                                      *)
(**************************************************************************)

\* After shootdown completes, all CPUs have current TLB
ShootdownEnsuresCoherence ==
    \A cpu \in CPUs :
        cpuState[cpu] = "idle" /\ initiator = NumCPUs
        => \A i \in CPUs : tlbVersion[i] >= ptVersion

\* Initiator always flushes its own TLB
InitiatorFlushesSelf ==
    \A cpu \in CPUs :
        cpuState[cpu] = "ipi_sent"
        => tlbVersion[cpu] = ptVersion

\* No IPI sent before local flush
NoIPIBeforeLocalFlush ==
    \A cpu \in CPUs :
        cpuState[cpu] = "ipi_sent"
        => tlbVersion[cpu] >= ptVersion

\* At most one shootdown at a time
MutualExclusion ==
    Cardinality({cpu \in CPUs : cpuState[cpu] \in
        {"modifying", "flushed_local", "ipi_sent"}}) <= 1

==========================================================================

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
    NumCPUs,     \* Number of CPUs
    MaxPtVersion \* 2026-12-30 triage: bound on page-table version rounds.
                 \* ptVersion' = ptVersion + 1 was the spec's only unbounded
                 \* state: TLC ground 770M states / 30min and died on its
                 \* 65535-state behavior limit ("TLC threw an unexpected
                 \* exception" — the arc-sweep finding). Each shootdown round
                 \* is state-independent of every other (the version counters
                 \* are the only round-carrying state), so bounding the rounds
                 \* loses no per-round invariant coverage.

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
    /\ ptVersion \in 0..MaxPtVersion
    /\ tlbVersion \in [CPUs -> 0..MaxPtVersion]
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

\* A CPU begins modifying page tables (bounded: no new round once the
\* version cap is reached — see MaxPtVersion)
BeginModify(cpu) ==
    /\ cpuState[cpu] = "idle"
    /\ initiator = NumCPUs  \* No other shootdown in progress
    /\ ptVersion < MaxPtVersion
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

\* The bounded-rounds abstraction boundary (2026-12-30 triage): at
\* the version cap, with no shootdown in progress, no IPIs in
\* flight, everything idle, the modeled system has done all it can —
\* behaviors beyond MaxPtVersion rounds are identical modulo version
\* values. The stutter marks the boundary so TLC's deadlock check
\* does not flag it; every OTHER quiescent state (a CPU stuck
\* mid-shootdown, an undelivered IPI with no consumer) remains a
\* real finding the check will catch.
RoundsExhausted ==
    /\ ptVersion = MaxPtVersion
    /\ initiator = NumCPUs
    /\ \A i \in CPUs :
        /\ cpuState[i] = "idle"
        /\ ~ipiPending[i]
    /\ UNCHANGED <<ptVersion, tlbVersion, cpuState, initiator, ipiPending>>

Next ==
    \E cpu \in CPUs :
        \/ BeginModify(cpu)
        \/ FlushLocal(cpu)
        \/ SendIPI(cpu)
        \/ ShootdownDone(cpu)
        \/ ReceiveIPI(cpu)
        \/ FlushRemote(cpu)
    \/ RoundsExhausted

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

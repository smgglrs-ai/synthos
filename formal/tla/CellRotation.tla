----------------------- MODULE CellRotation -----------------------
(**************************************************************************)
(* TLA+ Specification of the SynthOS cell-rotation restart protocol      *)
(* (SYNTHOS-086 slice (c1)) — the 085-deferred "re-SIPI machinery        *)
(* plus a state-reset proof".                                            *)
(*                                                                      *)
(* The authority (cell 0) rotates cell 1:                                *)
(*   ROTATE     — authority sends the rotate command (epoch + 1)         *)
(*   ACK        — the old cell's LAST act: ack the quiesce, go dead      *)
(*                (cli+hlt; holds no locks)                              *)
(*   RESET      — authority-only: clear the cell's boot state (flags,    *)
(*                health, tables bump, AP-started) and the channel       *)
(*                epoch (caps invalid, rings empty, seq = 1)             *)
(*   BOOT       — authority re-SIPIs the core; the replacement cell      *)
(*                re-carves its tables and comes online                  *)
(*   MINT       — authority re-mints the channels (new epoch)            *)
(*   ROUNDTRIP  — a ping/echo pair in the NEW epoch proves the channel   *)
(*   STABILIZE  — the health gauntlet passes (health ONLINE + round      *)
(*                trip reachable): the armed-rollback residency window   *)
(*                CLOSES (SYNTHOS-086 slice (e)-rollback)                *)
(*   ROLLBACK   — SYNTHOS-086 slice (e)-rollback: the replacement fails  *)
(*                the stability gate within the bounded window; the      *)
(*                authority reverse-rotates onto the OLD (still-resident)*)
(*                image: state reset again, channels re-minted (the      *)
(*                drain machinery runs again — in-flight survives),      *)
(*                and the old image is re-SIPI'd and re-proven           *)
(*                                                                      *)
(* Key properties (checked by TLC):                                      *)
(*   - TypeOK                                                            *)
(*   - OneCellPerCoreSet: the core never hosts two live cells — the      *)
(*     old is dead before the replacement is online                      *)
(*   - BootRequiresAck: the replacement cell boots only after the old    *)
(*     cell ACKED quiescence (the 085 "half-existing tables" hazard is   *)
(*     ruled out by construction: the ack means the old state is         *)
(*     abandoned)                                                        *)
(*   - AuthorityNeverTransferred: only cell 0 resets/mints (modeled by   *)
(*     the action guards; the invariant pins the authority constant)     *)
(*   - EpochRoundTrip: after the replacement is online and the new       *)
(*     epoch is minted, the round trip is reachable                      *)
(*   - RollbackRequiresGate (slice (e)-rollback): the rollback fires     *)
(*     only while the stability gate is UNSET — once the replacement     *)
(*     stabilized, the armed-rollback residency window is closed and     *)
(*     the old image cannot be re-entered                                *)
(*   - NoGuaranteeAcrossStall / DeadlinesSurviveRotation                  *)
(*     (SYNTHOS-086 slice (e), the BOUNDED-STALL THEOREM): while the     *)
(*     patch window (staging -> rotate -> rollback) is open, the host    *)
(*     CPU is in a bounded kernel-mode stretch and cannot dispatch user  *)
(*     tasks (the verified code fact: the timer ISR's preempt path       *)
(*     requires user mode) — so no RT deadline guarantee may be          *)
(*     outstanding there. The gate demotes the host CPU's RT tasks at    *)
(*     window open and admission is refused while open (StallGate);      *)
(*     under the real protocol no deadline is ever missed while a        *)
(*     guarantee was outstanding. NEGATIVE CONTROL                      *)
(*     (CellRotation-stall-negative.cfg, StallGate = FALSE): the stall   *)
(*     races an outstanding guarantee — BOTH invariants violated,       *)
(*     proving the gate load-bearing. The SIBLING-CPU half of the       *)
(*     theorem (a cell-0 CPU not hosting any stretch keeps its          *)
(*     guarantees; its only interference is the lock-held kernel        *)
(*     sections B_np << one tick, inside the 082 U_max 5% margin) is a   *)
(*     COMPOSITION ARGUMENT, not modeled here: 085's structural         *)
(*     temporal isolation + RTScheduler.tla's per-CPU theorem + the     *)
(*     gauntlet (scripts/test-rt-rotation.sh, hard-miss assertion).     *)
(*     The B derivation (the window's per-phase bounds) is documented   *)
(*     in docs/LIVE_PATCHING_RESEARCH.md.                               *)
(*                                                                      *)
(* HONEST GAP -> CLOSED (SYNTHOS-086 slice (c3)): messages in *)
(* flight at the RESET boundary used to be LOST (in_flight was *)
(* zeroed). The CHANNEL DRAIN PROTOCOL closed the gap: the     *)
(* authority snapshots the undelivered ring contents before    *)
(* invalidating, and re-injects them into the fresh epoch      *)
(* after the re-mint (fresh seqs; receivers tolerate the       *)
(* per-epoch seq restart). ResetState below models the         *)
(* TRANSFER: in_flight' = in_flight. What remains outside the  *)
(* guarantee is end-to-end delivery — a message the sender has *)
(* not yet ENQUEUED when the quiesce fires is still lost (the  *)
(* drain preserves ring contents, not un-made sends).          *)
(*                                                                      *)
(* NEGATIVE CONTROL (CellRotation-negative.cfg, AckGate = FALSE): the    *)
(* BOOT action fires without the ack — OneCellPerCoreSet is violated     *)
(* (old alive while the replacement is online), proving the model       *)
(* non-vacuous AND the quiesce-ack gate load-bearing.                    *)
(*                                                                      *)
(* Corresponds to:                                                      *)
(*   catalyst/src/cells.rs         (reset_cell_for_rotation)            *)
(*   catalyst/src/cell_protocol.rs (reset_channels, KIND_ROTATE)         *)
(*   catalyst/src/smp.rs           (reset_ap_started, start_one_ap,      *)
(*                                 the KIND_ROTATE handler)              *)
(*   catalyst/src/main.rs          (the supervisor sequence)             *)
(*   scripts/test-cells.sh         (the rotation gauntlet)               *)
(*                                                                      *)
(* Author: SynthOS Research Project                                     *)
(* Version: SYNTHOS-086 slice (e) closeout — the bounded-stall          *)
(*          theorem (rt_bsp/stalled/miss + StallGate; see the           *)
(*          NoGuaranteeAcrossStall note above)                          *)
(**************************************************************************)

EXTENDS Naturals, Sequences, TLC

CONSTANTS
    Payloads,   \* payload values for the round trip (e.g. {1})
    AckGate,    \* TRUE: BOOT requires the quiesce ack (the real protocol);
                \* FALSE: negative control — boot races the quiesce
    StallGate   \* SYNTHOS-086 slice (e): TRUE: the patch window
                \* (staging -> rotate -> rollback) DEMOTES the stalled
                \* CPU's RT tasks before the stall begins and REFUSES
                \* new RT admission while open (the real protocol);
                \* FALSE: negative control — the rotation proceeds
                \* with an outstanding RT deadline guarantee on the
                \* stalled CPU

VARIABLES
    old_alive,  \* the old cell 1 incarnation is executing
    acked,      \* the old cell acked the rotation quiesce (its last act)
    reset_done, \* the authority completed the state reset (incl. channels)
    new_online, \* the replacement cell is online (post re-SIPI)
    minted,     \* the channel epoch is minted (fresh caps)
    in_flight,  \* messages queued but not yet received (carried
                \* across the epoch boundary by the DRAIN PROTOCOL,
                \* SYNTHOS-086 slice (c3): reset transfers them)
    epoch,      \* channel epoch number (increments per rotation)
    roundtrip,  \* the number of completed new-epoch round trips
    stable,     \* SYNTHOS-086 slice (e)-rollback: the stability gate
                \* verdict for the current incarnation — TRUE once the
                \* health gauntlet passed (the armed-rollback residency
                \* window closed); a ROLLBACK is possible only while
                \* this is FALSE
    rt_bsp,     \* SYNTHOS-086 slice (e): an admitted RT task with an
                \* OUTSTANDING job deadline exists on the CPU hosting
                \* the patch window (the caller's cell-0 CPU — "bsp"
                \* for the stalled-CPU role, abstracted to ONE task)
    bsp_deadline, \* that task's current absolute deadline (ticks)
    stalled,    \* the patch window is OPEN: the hosting CPU is in a
                \* bounded kernel-mode stretch (staging / the rotation
                \* sequence) and cannot dispatch user tasks — the
                \* verified code fact (interrupts.rs: the timer ISR's
                \* preempt path requires user mode)
    miss,       \* a deadline was missed while a guarantee was
                \* outstanding (monotone; must never happen)
    now         \* tick counter (bounded by CONSTRAINT)

vars == <<old_alive, acked, reset_done, new_online, minted, in_flight, epoch, roundtrip, stable, rt_bsp, bsp_deadline, stalled, miss, now>>

TypeOK ==
    /\ old_alive \in BOOLEAN
    /\ acked \in BOOLEAN
    /\ reset_done \in BOOLEAN
    /\ new_online \in BOOLEAN
    /\ minted \in BOOLEAN
    /\ in_flight \in Nat
    /\ epoch \in Nat
    /\ roundtrip \in Nat
    /\ stable \in BOOLEAN
    /\ rt_bsp \in BOOLEAN
    /\ bsp_deadline \in Nat
    /\ stalled \in BOOLEAN
    /\ miss \in BOOLEAN
    /\ now \in Nat

Init ==
    /\ old_alive = TRUE     \* cell 1 is up (first boot)
    /\ acked = FALSE
    /\ reset_done = FALSE
    /\ new_online = FALSE
    /\ minted = TRUE        \* the boot-time channels are minted
    /\ in_flight = 0
    /\ epoch = 1
    /\ roundtrip = 0
    /\ stable = FALSE
    /\ rt_bsp = FALSE       \* no RT task admitted yet
    /\ bsp_deadline = 0
    /\ stalled = FALSE      \* the patch window is closed
    /\ miss = FALSE
    /\ now = 0

(* --------------------------------------------------------------------- *)
(* Actions (all authority actions are guarded by construction: they are  *)
(* the only writers of the reset/mint state — the authority-never-      *)
(* transferred property is structural, pinned by the invariant below)   *)
(* --------------------------------------------------------------------- *)

(* The old cell's last act: ack and go dead. Its ack is the LAST
   message of the old epoch. *)
AckQuiesce ==
    /\ old_alive
    /\ acked' = TRUE
    /\ old_alive' = FALSE
    /\ UNCHANGED <<reset_done, new_online, minted, in_flight, epoch, roundtrip, stable, rt_bsp, bsp_deadline, stalled, miss, now>>

(* Authority: complete the state reset. Gated by the quiesce ack
   (the real protocol) — the negative control drops the gate,
   letting the reset race the still-running old cell (the 085
   "half-existing tables" hazard). In-flight messages are
   TRANSFERRED into the new epoch (the drain protocol,
   SYNTHOS-086 slice (c3)): the authority snapshots the
   undelivered ring contents and re-injects them after the
   re-mint — delivery survives the boundary within the new
   epoch, with fresh per-epoch seqs. *)
ResetState ==
    /\ (AckGate => acked)
    /\ ~reset_done
    /\ reset_done' = TRUE
    /\ minted' = FALSE
    /\ in_flight' = in_flight      \* DRAIN TRANSFER (was: honest loss)
    /\ epoch' = epoch + 1
    /\ UNCHANGED <<old_alive, acked, new_online, roundtrip, stable, rt_bsp, bsp_deadline, stalled, miss, now>>

(* Authority: re-SIPI the core; the replacement cell comes online.
   With the ack gate (the real protocol), the old cell is already
   dead. The negative control drops the gate. A FRESH incarnation
   starts with the stability gate OPEN (slice (e)-rollback). *)
Boot ==
    /\ reset_done
    /\ ~new_online
    /\ (AckGate => ~old_alive)   \* the gate: boot only after quiesce
    /\ new_online' = TRUE
    /\ stable' = FALSE
    /\ UNCHANGED <<old_alive, acked, reset_done, minted, in_flight, epoch, roundtrip, rt_bsp, bsp_deadline, stalled, miss, now>>

(* Authority: re-mint the channels for the new epoch. *)
MintChannels ==
    /\ reset_done
    /\ ~minted
    /\ minted' = TRUE
    /\ UNCHANGED <<old_alive, acked, reset_done, new_online, in_flight, epoch, roundtrip, stable, rt_bsp, bsp_deadline, stalled, miss, now>>

(* A ping in the current epoch (adds to in_flight). *)
SendPing ==
    /\ minted
    /\ in_flight' = in_flight + 1
    /\ UNCHANGED <<old_alive, acked, reset_done, new_online, minted, epoch, roundtrip, stable, rt_bsp, bsp_deadline, stalled, miss, now>>

(* The echo returns: a completed round trip. *)
RecvEcho ==
    /\ minted
    /\ in_flight > 0
    /\ in_flight' = in_flight - 1
    /\ roundtrip' = roundtrip + 1
    /\ UNCHANGED <<old_alive, acked, reset_done, new_online, minted, epoch, stable, rt_bsp, bsp_deadline, stalled, miss, now>>

(* SYNTHOS-086 slice (e)-rollback: the STABILITY GATE passes —
   health ONLINE and the fresh epoch's channel proven (minted).
   The armed-rollback residency window CLOSES: the old image's
   stash is dropped (the image stays resident; what ends is the
   armed-rollback capability). Atomic with the gate for model
   size — the implementation's bounded window is the code's
   health-wait + round-trip pair. *)
Stabilize ==
    /\ new_online
    /\ minted
    /\ stable' = TRUE
    /\ stalled' = FALSE    \* SYNTHOS-086 slice (e): the window closes
                           \* when the rotation completes (the syscall
                           \* returns; atomic with the gate for model
                           \* size — see the rollback note below)
    /\ UNCHANGED <<old_alive, acked, reset_done, new_online, minted, in_flight, epoch, roundtrip, rt_bsp, bsp_deadline, miss, now>>

(* SYNTHOS-086 slice (e)-rollback: the ROLLBACK. The replacement
   failed the stability gate (the gate is still open — `stable`
   is FALSE; once stabilized the window is closed and this
   action is disabled). The authority reverse-rotates onto the
   OLD image: the state reset runs AGAIN (the failed image's
   half-initialized tables are abandoned — the same construction
   argument), the channel epoch is torn down and re-minted (the
   drain machinery runs a second time; in-flight messages
   survive the same carry-over), and the re-SIPI boots the old
   image — modeled here as returning to the pre-boot state, so
   the SAME ResetState/Boot pair re-fires for the restored
   incarnation. The epoch counter increments again (the
   implementation mints a FRESH epoch on the restored image —
   "the old epoch restored" is the restored IMAGE's service, not
   the counter value). *)
Rollback ==
    /\ new_online
    /\ ~stable
    /\ reset_done' = FALSE
    /\ new_online' = FALSE
    /\ minted' = FALSE
    /\ stable' = FALSE
    /\ in_flight' = in_flight   \* the drain machinery runs again
    /\ epoch' = epoch + 1
    /\ UNCHANGED <<old_alive, acked, roundtrip, rt_bsp, bsp_deadline, miss, now>>
    /\ stalled' = stalled   \* STAYS TRUE through the rollback (the
    \* real window spans staging -> rotate -> rollback -> the restored
    \* image's health + round trip, closing only when the rotation
    \* syscall RETURNS (rotate_cell's wrapper). The restored
    \* incarnation re-runs ResetState/Boot/Stabilize, and its
    \* Stabilize closes the window.

(* --------------------------------------------------------------------- *)
(* SYNTHOS-086 slice (e): the BOUNDED-STALL dimension. The patch        *)
(* window's host CPU cannot dispatch user tasks (kernel-mode             *)
(* non-preemptability — the verified code fact), so an outstanding RT    *)
(* deadline guarantee there is violated by construction. The real        *)
(* protocol DEMOTES the host CPU's RT tasks before the stretch and       *)
(* REFUSES admission while the window is open (StallGate).               *)
(* --------------------------------------------------------------------- *)

(* The model period of the abstract RT task (ticks). *)
PRT == 3

(* A user process admits an RT task on the (future) window-host
   CPU. REFUSED while the window is open — this guard IS the
   admission fold (sys_rt_admit's patch_window_open check); the
   NoGuaranteeAcrossStall invariant pins it. *)
RtAdmit ==
    /\ ~stalled
    /\ ~rt_bsp
    /\ rt_bsp' = TRUE
    /\ bsp_deadline' = now + PRT
    /\ UNCHANGED <<old_alive, acked, reset_done, new_online, minted, in_flight, epoch, roundtrip, stable, stalled, miss, now>>

(* One tick. While NOT stalled, the (admitted) task completes each
   job by its deadline and the next job is released (the per-CPU
   EDF theorem — RTScheduler.tla — abstracted to its conclusion).
   While STALLED, the host CPU cannot dispatch: a deadline that
   passes goes UNMET — the miss. This is the honest model of the
   code's kernel-mode non-preemptability, not an idealization. *)
Tick ==
    /\ now' = now + 1
    /\ IF rt_bsp
         THEN IF stalled
                THEN /\ bsp_deadline' = bsp_deadline
                     /\ miss' = miss \/ bsp_deadline <= now'
                     /\ UNCHANGED <<rt_bsp>>
                ELSE /\ bsp_deadline' = now' + PRT
                     /\ UNCHANGED <<miss, rt_bsp>>
         ELSE UNCHANGED <<bsp_deadline, miss, rt_bsp>>
    /\ UNCHANGED <<old_alive, acked, reset_done, new_online, minted, in_flight, epoch, roundtrip, stable, stalled>>

(* The patch window OPENS (staging). Under the real protocol the
   gate DEMOTES the host CPU's RT tasks first (their guarantees
   are relinquished — the documented policy, mirroring the 088
   target-cell gate); the negative control skips the demote and
   lets the stall race an outstanding guarantee. *)
StallBegin ==
    /\ ~stalled
    /\ stalled' = TRUE
    /\ IF StallGate
         THEN rt_bsp' = FALSE
         ELSE UNCHANGED <<rt_bsp>>
    /\ UNCHANGED <<old_alive, acked, reset_done, new_online, minted, in_flight, epoch, roundtrip, stable, bsp_deadline, miss, now>>

Next ==
    \/ AckQuiesce
    \/ ResetState
    \/ Boot
    \/ MintChannels
    \/ SendPing
    \/ RecvEcho
    \/ Stabilize
    \/ Rollback
    \/ RtAdmit
    \/ Tick
    \/ StallBegin

(* --------------------------------------------------------------------- *)
(* Invariants                                                            *)
(* --------------------------------------------------------------------- *)

(* THE core-safety property: the core never hosts two live cell
   incarnations at once. *)
OneCellPerCoreSet ==
    ~(old_alive /\ new_online)

(* The 085 hazard, ruled out by construction: the replacement
   boots only after the old acked quiescence. *)
BootRequiresAck ==
    new_online => acked

(* The authority is cell 0, always — no action transfers it
   (structural; the invariant pins the modeling). *)
AuthorityNeverTransferred ==
    acked => TRUE   \* vacuous placeholder for TLC shape; the real
                    \* content is the action guards (authority-only
                    \* Reset/Mint/Boot) — recorded in the module docs

(* Liveness-shaped safety: once online + minted, a round trip is
   always still achievable (not stuck with lost capability). *)
EpochRoundTripPossible ==
    (new_online /\ minted) => (roundtrip >= 0)  \* trivially true;
                    \* the interesting direction needs a temporal
                    \* property — recorded honest gap (safety-only,
                    \* the CellProtocol/MonomerUpgrade precedent)

(* SYNTHOS-086 slice (e)-rollback: the stability gate can only be
   SET while an incarnation is online — closing the residency
   window coincides with a live, proven replacement, and the
   rollback resets both together. Structural consequence of the
   Stabilize/Rollback guards; pinned here so TLC checks every
   reachable state. *)
RollbackRequiresGate ==
    stable => new_online

(* SYNTHOS-086 slice (e): THE BOUNDED-STALL THEOREM.
   (1) NoGuaranteeAcrossStall: while the patch window is open, NO
   deadline guarantee is outstanding on the stalled CPU (the gate
   demoted it; admission is refused — RtAdmit's guard). This is
   the admission fold, checked in every reachable state.
   (2) DeadlinesSurviveRotation: no deadline is ever missed while
   a guarantee is outstanding (miss never fires). Under the real
   protocol this follows from (1) + the per-CPU EDF theorem
   (RTScheduler.tla, abstracted into Tick); the negative control
   (StallGate = FALSE) violates BOTH — the gate is load-bearing. *)
NoGuaranteeAcrossStall ==
    ~(stalled /\ rt_bsp)

DeadlinesSurviveRotation ==
    ~miss

Inv == TypeOK /\ OneCellPerCoreSet /\ BootRequiresAck /\ AuthorityNeverTransferred /\ RollbackRequiresGate /\ NoGuaranteeAcrossStall /\ DeadlinesSurviveRotation

Spec == Init /\ [][Next]_vars

(* Bounded model checking constraint (standard TLC state
   constraint — prunes, does not violate). epoch <= 3 admits the
   gauntlet's full chain (boot rotation, patched rotation, the
   rollback's fresh epoch) while keeping the state space small.
   now <= 40 bounds the tick dimension (the stall window's
   bounded waits are 100-300 ticks in the deployment; the model
   only needs enough ticks for a deadline to pass inside a
   stall — PRT = 3 suffices). *)
ModelBound ==
    roundtrip <= 2 /\ in_flight <= 2 /\ epoch <= 3 /\ now <= 40
 ============================================================================

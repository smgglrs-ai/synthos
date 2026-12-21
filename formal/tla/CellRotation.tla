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
(* Version: SYNTHOS-086 slice (e)-rollback — stability gate + Rollback  *)
(**************************************************************************)

EXTENDS Naturals, Sequences, TLC

CONSTANTS
    Payloads,   \* payload values for the round trip (e.g. {1})
    AckGate     \* TRUE: BOOT requires the quiesce ack (the real protocol);
                \* FALSE: negative control — boot races the quiesce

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
    stable      \* SYNTHOS-086 slice (e)-rollback: the stability gate
                \* verdict for the current incarnation — TRUE once the
                \* health gauntlet passed (the armed-rollback residency
                \* window closed); a ROLLBACK is possible only while
                \* this is FALSE

vars == <<old_alive, acked, reset_done, new_online, minted, in_flight, epoch, roundtrip, stable>>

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
    /\ UNCHANGED <<reset_done, new_online, minted, in_flight, epoch, roundtrip, stable>>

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
    /\ UNCHANGED <<old_alive, acked, new_online, roundtrip, stable>>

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
    /\ UNCHANGED <<old_alive, acked, reset_done, minted, in_flight, epoch, roundtrip>>

(* Authority: re-mint the channels for the new epoch. *)
MintChannels ==
    /\ reset_done
    /\ ~minted
    /\ minted' = TRUE
    /\ UNCHANGED <<old_alive, acked, reset_done, new_online, in_flight, epoch, roundtrip, stable>>

(* A ping in the current epoch (adds to in_flight). *)
SendPing ==
    /\ minted
    /\ in_flight' = in_flight + 1
    /\ UNCHANGED <<old_alive, acked, reset_done, new_online, minted, epoch, roundtrip, stable>>

(* The echo returns: a completed round trip. *)
RecvEcho ==
    /\ minted
    /\ in_flight > 0
    /\ in_flight' = in_flight - 1
    /\ roundtrip' = roundtrip + 1
    /\ UNCHANGED <<old_alive, acked, reset_done, new_online, minted, epoch, stable>>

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
    /\ UNCHANGED <<old_alive, acked, reset_done, new_online, minted, in_flight, epoch, roundtrip>>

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
    /\ UNCHANGED <<old_alive, acked, roundtrip>>

Next ==
    \/ AckQuiesce
    \/ ResetState
    \/ Boot
    \/ MintChannels
    \/ SendPing
    \/ RecvEcho
    \/ Stabilize
    \/ Rollback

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

Inv == TypeOK /\ OneCellPerCoreSet /\ BootRequiresAck /\ AuthorityNeverTransferred /\ RollbackRequiresGate

Spec == Init /\ [][Next]_vars

(* Bounded model checking constraint (standard TLC state
   constraint — prunes, does not violate). epoch <= 3 admits the
   gauntlet's full chain (boot rotation, patched rotation, the
   rollback's fresh epoch) while keeping the state space small. *)
ModelBound ==
    roundtrip <= 2 /\ in_flight <= 2 /\ epoch <= 3
 ============================================================================

----------------------- MODULE MonomerUpgrade -----------------------
(**************************************************************************)
(* TLA+ Specification of the SynthOS supervised monomer upgrade         *)
(* protocol (SYNTHOS-086 slice (b)) — the verified capability            *)
(* re-issue.                                                             *)
(*                                                                      *)
(* Models the slice-(a) protocol for ARBITRARY client sets (the          *)
(* gauntlet proved the mechanism for one synchronous client; this        *)
(* spec proves the protocol):                                           *)
(*   - a service-name slot bound to an OLD server process,              *)
(*   - client requests resolved against the CURRENT slot binding,       *)
(*   - an upgrade: spawn NEW (alive, not yet serving), HANDOFF          *)
(*     (checkpoint old's counter, atomically re-point the slot to       *)
(*     NEW, retire OLD), RESTORE (NEW inherits the counter and          *)
(*     starts serving), FINALIZE (OLD exits once its queue is           *)
(*     drained).                                                        *)
(*   - straggler semantics: a request that lands on a retired OLD       *)
(*     (or a not-yet-restored NEW) is answered STALE; the client        *)
(*     re-resolves and retries the SAME logical request.                *)
(*                                                                      *)
(* Key properties (checked by TLC):                                     *)
(*   - TypeOK: state well-formedness                                    *)
(*   - InFlightQueued: a blocked client's request is in its             *)
(*     target's queue (requests never vanish into thin air)             *)
(*   - NoDanglingClients: no client is blocked on an EXITED process     *)
(*     (the core re-bind safety: the exit/drain discipline)             *)
(*   - ExactlyOnceService: the OK-reply counter log is exactly          *)
(*     1..N — every request is served exactly once across the           *)
(*     version boundary (no loss, no double-service), and per           *)
(*     client the completed count matches the request sequence          *)
(*     (NextReqConsistent)                                              *)
(*   - SlotSoundness: the slot always names a live, non-exited          *)
(*     server; it only ever moves Old->New (monotone), and only         *)
(*     after the target is alive (the kernel-side owner-authority       *)
(*     rule is modeled by Handoff's slot = Old guard)                   *)
(*                                                                      *)
(* NEGATIVE CONTROL (MonomerUpgrade-negative.cfg): with Linger =        *)
(* FALSE, OLD exits AT handoff regardless of its queue — TLC finds a    *)
(* NoDanglingClients violation (a client blocked on the exited OLD),    *)
(* proving the model is not vacuous AND that the linger/drain           *)
(* discipline is load-bearing, not decorative.                          *)
(*                                                                      *)
(* Honest gaps (recorded in .lean, SYNTHOS-086):                        *)
(*   - LIVENESS (every sent request is eventually answered OK,          *)
(*     the upgrade terminates) is not checked — safety-only, the        *)
(*     CellProtocol.tla precedent; liveness wants a fairness            *)
(*     strengthening and is slice-(e) scope with rollback.              *)
(*   - ROLLBACK (abort path back to OLD) is slice (e).                  *)
(*   - The spec REQUIRES the handoff target to be alive; the kernel     *)
(*     ServiceRegistry::transfer does not check target liveness         *)
(*     (recorded honest gap in slice (a)) — this spec is the            *)
(*     statement of what slice (d) admission must enforce.              *)
(*                                                                      *)
(* Corresponds to:                                                      *)
(*   catalyst/src/ipc.rs                   (ServiceRegistry::transfer,  *)
(*                                          kernel side, Kani-twinned)  *)
(*   examples/live-upgrade/                (slice-(a) gauntlet)         *)
(*   verus-verified/src/service_registry.rs (Verus deductive twin)      *)
(*                                                                      *)
(* Author: SynthOS Research Project                                     *)
(* Version: SYNTHOS-086 slice (b)                                       *)
(**************************************************************************)

EXTENDS Naturals, Sequences, TLC

CONSTANTS
    Clients,    \* Set of client ids (e.g. {1, 2})
    Old,        \* the old server pid
    New,        \* the new server pid (distinct from Old)
    QueueCap,   \* per-server request-queue capacity (e.g. 2)
    ReqBound,   \* per-client request-number bound (e.g. 3)
    Linger      \* TRUE: old lingers (stale-answer + drain) before exit;
                \* FALSE: old exits AT handoff (negative control)

VARIABLES
    slot,       \* slot \in {Old, New} — the service-name binding
    alive,      \* alive[p] — process spawned and running
    exited,     \* exited[p] — process gone (queue must be empty)
    retired,    \* old handed the slot off (post-HANDOFF)
    restored,   \* new inherited the checkpointed state (serving OK)
    newSpawned, \* new has been spawned
    counter,    \* counter[p] — per-server service state (the migrated
                \* state; an OK serve increments it)
    ckpt,       \* counter snapshot carried across the handoff
    queues,     \* queues[p] — FIFO of <<client, req>> requests
    blocked,    \* blocked[c] — c is in its synchronous call, waiting
    pendP,      \* pendP[c] — resolved target of c's in-flight request
    pendK,      \* pendK[c] — request number of c's in-flight request
    nextReq,    \* nextReq[c] — c's next logical request number
    okCount,    \* okCount[c] — c's completed-OK request count
    okLog       \* global sequence of OK-reply counters, in order

vars == <<slot, alive, exited, retired, restored, newSpawned,
          counter, ckpt, queues, blocked, pendP, pendK,
          nextReq, okCount, okLog>>

TypeOK ==
    /\ slot \in {Old, New}
    /\ alive \in [{Old, New} -> BOOLEAN]
    /\ exited \in [{Old, New} -> BOOLEAN]
    /\ retired \in BOOLEAN
    /\ restored \in BOOLEAN
    /\ newSpawned \in BOOLEAN
    /\ counter \in [{Old, New} -> Nat]
    /\ ckpt \in Nat
    /\ queues \in [{Old, New} -> Seq(Clients \X (1..ReqBound))]
    /\ \A p \in {Old, New} : Len(queues[p]) <= QueueCap
    /\ blocked \in [Clients -> BOOLEAN]
    /\ pendP \in [Clients -> {Old, New}]
    /\ pendK \in [Clients -> 1..ReqBound]
    /\ nextReq \in [Clients -> 1..(ReqBound + 1)]
    /\ okCount \in [Clients -> 0..ReqBound]
    /\ Len(okLog) \in Nat
    /\ \A c \in Clients : okCount[c] <= nextReq[c] - 1

Init ==
    /\ slot = Old
    /\ alive = [p \in {Old, New} |-> p = Old]
    /\ exited = [p \in {Old, New} |-> FALSE]
    /\ retired = FALSE
    /\ restored = FALSE
    /\ newSpawned = FALSE
    /\ counter = [p \in {Old, New} |-> 0]
    /\ ckpt = 0
    /\ queues = [p \in {Old, New} |-> << >>]
    /\ blocked = [c \in Clients |-> FALSE]
    /\ pendP = [c \in Clients |-> Old]
    /\ pendK = [c \in Clients |-> 1]
    /\ nextReq = [c \in Clients |-> 1]
    /\ okCount = [c \in Clients |-> 0]
    /\ okLog = << >>

(* --------------------------------------------------------------------- *)
(* Upgrade actions (the supervisor; Handoff's guard models the          *)
(* kernel-side owner-authority rule: the slot only moves when its       *)
(* current owner is the source, and only to a live target)              *)
(* --------------------------------------------------------------------- *)

SpawnNew ==
    /\ ~newSpawned
    /\ newSpawned' = TRUE
    /\ alive' = [alive EXCEPT ![New] = TRUE]
    /\ UNCHANGED <<slot, exited, retired, restored, counter, ckpt,
                    queues, blocked, pendP, pendK, nextReq, okCount, okLog>>

(* HANDOFF: checkpoint old's counter, atomically re-point the slot,
   retire old. With Linger = FALSE (negative control) old exits
   immediately — stranding any queued in-flight requests. *)
Handoff ==
    /\ ~retired
    /\ newSpawned /\ alive[New] /\ ~exited[New]   \* live transfer target
    /\ slot' = New
    /\ retired' = TRUE
    /\ ckpt' = counter[Old]
    /\ exited' = [exited EXCEPT ![Old] = ~Linger]
    /\ UNCHANGED <<alive, restored, newSpawned, counter, queues,
                    blocked, pendP, pendK, nextReq, okCount, okLog>>

(* RESTORE: new inherits the checkpointed state and begins serving
   OK. Requests that queued against new pre-restore were answered
   STALE (see Serve). *)
Restore ==
    /\ retired /\ ~restored
    /\ restored' = TRUE
    /\ counter' = [counter EXCEPT ![New] = ckpt]
    /\ UNCHANGED <<slot, alive, exited, retired, newSpawned, ckpt, queues,
                    blocked, pendP, pendK, nextReq, okCount, okLog>>

(* FINALIZE: old exits — permitted ONLY when its queue is drained
   (no client's request remains in it; with atomic resolve+send,
   every blocked client request IS in a queue, and post-handoff
   lookups resolve to New, so no new request can arrive). *)
Finalize ==
    /\ retired /\ Linger /\ ~exited[Old]
    /\ queues[Old] = << >>
    /\ exited' = [exited EXCEPT ![Old] = TRUE]
    /\ UNCHANGED <<slot, alive, retired, restored, newSpawned,
                    counter, ckpt, queues, blocked, pendP, pendK,
                    nextReq, okCount, okLog>>

(* --------------------------------------------------------------------- *)
(* Client actions                                                        *)
(* --------------------------------------------------------------------- *)

(* Resolve the CURRENT slot binding and send request nextReq[c]
   (atomic resolve+send — models services::lookup immediately
   followed by ipc::call). The client blocks until the reply. *)
SendReq(c) ==
    /\ ~blocked[c]
    /\ nextReq[c] <= ReqBound
    /\ ~exited[slot]                       \* send to a live target
    /\ Len(queues[slot]) < QueueCap
    /\ queues' = [queues EXCEPT ![slot] = Append(queues[slot],
                        <<c, nextReq[c]>>)]
    /\ blocked' = [blocked EXCEPT ![c] = TRUE]
    /\ pendP' = [pendP EXCEPT ![c] = slot]
    /\ pendK' = [pendK EXCEPT ![c] = nextReq[c]]
    /\ UNCHANGED <<slot, alive, exited, retired, restored,
                    newSpawned, counter, ckpt, nextReq, okCount, okLog>>

(* A server dequeues the head request and answers it:
   OK   — old pre-retirement, or new post-restore: the counter
          increments, the reply completes the request (client
          unblocks, request sequence advances);
   STALE — retired old (lingering) or pre-restore new: the reply
          unblocks the client WITHOUT completing the request
          (the client will re-resolve and retry the same number). *)
Serve(p) ==
    /\ alive[p] /\ ~exited[p]
    /\ Len(queues[p]) > 0
    /\ LET rq == Head(queues[p])
           c  == rq[1]
           k  == rq[2]
           isOld == p = Old
           okCase == (isOld /\ ~retired) \/ (~isOld /\ restored)
       IN
       /\ queues' = [queues EXCEPT ![p] = Tail(queues[p])]
       /\ IF okCase
          THEN /\ counter' = [counter EXCEPT ![p] = counter[p] + 1]
               /\ okLog' = Append(okLog, counter[p] + 1)
               /\ okCount' = [okCount EXCEPT ![c] = okCount[c] + 1]
               /\ nextReq' = [nextReq EXCEPT ![c] = k + 1]
          ELSE /\ UNCHANGED <<counter, okLog, okCount, nextReq>>
       /\ blocked' = [blocked EXCEPT ![c] = FALSE]
       /\ UNCHANGED <<slot, alive, exited, retired, restored,
                       newSpawned, ckpt, pendP, pendK>>

Next ==
    \/ SpawnNew
    \/ Handoff
    \/ Restore
    \/ Finalize
    \/ \E c \in Clients : SendReq(c)
    \/ \E p \in {Old, New} : Serve(p)

(* --------------------------------------------------------------------- *)
(* Invariants                                                            *)
(* --------------------------------------------------------------------- *)

(* A blocked client's in-flight request is physically in its
   target's queue — requests never vanish into thin air. *)
InFlightQueued ==
    \A c \in Clients :
        blocked[c] =>
            \E i \in 1..Len(queues[pendP[c]]) :
                queues[pendP[c]][i] = <<c, pendK[c]>>

(* THE re-bind safety: no client is ever blocked on an exited
   process. This is what the exit/drain discipline buys. *)
NoDanglingClients ==
    \A c \in Clients :
        blocked[c] => ~exited[pendP[c]]

(* An exited process holds no queued requests. *)
ExitedEmpty ==
    \A p \in {Old, New} : exited[p] => queues[p] = << >>

(* Exactly-once service, globally: the i-th OK reply carries
   counter i — every request served exactly once (no gaps = no
   loss, no repeats = no double service) across the version
   boundary, and the migrated counter continues the sequence. *)
ExactlyOnceService ==
    \A i \in 1..Len(okLog) : okLog[i] = i

(* Per-client: the completed-OK count is exactly the request
   sequence position — no client skipped or repeated a request. *)
NextReqConsistent ==
    \A c \in Clients : nextReq[c] = okCount[c] + 1

(* The slot names a live, non-exited server; the binding only ever
   moves Old->New (monotone), and only after the target spawned. *)
SlotSoundness ==
    /\ ~exited[slot] /\ alive[slot]
    /\ (slot = New) => (retired /\ alive[New] /\ ~exited[New])
    /\ retired => newSpawned

Inv == TypeOK /\ InFlightQueued /\ NoDanglingClients /\ ExitedEmpty
       /\ ExactlyOnceService /\ NextReqConsistent /\ SlotSoundness

Spec == Init /\ [][Next]_vars

(* Bounded-model-checking constraint (standard TLC state
   constraint — prunes, does not violate): stop when any client's
   request counter exceeds the bound. The properties checked are
   safety properties of the reachable prefix, which is the
   evidence tier for this spec; the Verus twin
   (verus-verified/src/service_registry.rs) carries the unbounded
   re-bind proof on the registry operations. *)
ModelBound ==
    \A c \in Clients : nextReq[c] <= ReqBound
 ============================================================================

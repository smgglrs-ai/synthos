-------------------------------- MODULE RTScheduler ----------------------------
(*
 * Formal specification of the SynthOS hard real-time scheduler
 * (SYNTHOS-082 slice (c)): uniprocessor, fully preemptive EDF with
 * utilization-based admission control and WCET-overrun demotion.
 *
 * SYNTHOS-088 COMPOSITION NOTE (the multi-CPU theorem shape):
 * this model is the PER-CPU theorem and is UNCHANGED by 088's
 * partitioned per-CPU EDF — that is the point. The deployed
 * scheduler instantiates exactly this model once per CPU
 * (per-CPU rt_queue / rt_utilization_fp / rt_admitted_count;
 * schedule() pops only the calling CPU's queue; wake routing
 * inserts only into the owner's queue; RT tasks never migrate),
 * so every CPU's EDF admission/demission behavior is an
 * independent instance of this spec. The end-to-end guarantee
 * composes in two steps and NO new global proof is added:
 *   (1) WITHIN a cell: each CPU's instance guarantees
 *       NoHonestMiss for its own admitted tasks in isolation;
 *       partitioning (no migration, per-CPU budgets) makes the
 *       instances non-interfering — a lying task can only
 *       spend its own CPU's budget (its WCET overrun demotes it
 *       there). The cross-CPU interference channels (lock
 *       convoy, tick latency) are bounded outside the model and
 *       covered by the admission margin + the gauntlet
 *       (docs/AP_SCHEDULING_AUDIT.md §10.3).
 *   (2) ACROSS cells: SYNTHOS-085's structural temporal
 *       isolation (disjoint memory grants, per-cell lock
 *       instances, the inter-cell channel protocol) — a
 *       rotation/stall in one cell cannot perturb another
 *       cell's admission or deadlines (asserted in the cells
 *       gauntlet: cell-0 RT workers meet deadlines through
 *       cell-1 rotations).
 * Honest gaps: QEMU/TCG does not truly parallelize CPUs
 * (gauntlet-only coverage of the interleavings until 071
 * hardware); first-fit admission can reject admissible sets
 * (bin-packing availability loss); no load balancing.
 *
 * THE THEOREM (checked by TLC as invariant NoHonestMiss / temporal
 * property AlwaysNoHonestMiss): every admitted, NON-DEMOTED task
 * completes each of its jobs by that job's absolute deadline.
 * A task that exceeds its declared WCET is demoted for the rest of
 * the period and vacuously satisfies its guarantee (DemotionVacuity).
 *
 * UTILIZATION SCALING: the deployed kernel tracks utilization in
 * Q32.32 fixed point with ceiling U_MAX = floor(19/20 * 2^32) = 0.95
 * (catalyst/src/rt.rs). This model scales utilization by 1/100
 * instead: UMax == 95 == the deployed 0.95. Per-task shares are
 * floor(100 * wcet / period), mirroring the deployed per-task
 * floor. The model constants below are chosen so every share is an
 * exact multiple of 1/100 (no floor drift in the checked instances);
 * with <= 3 tasks the residual drift is bounded by 3/100 anyway,
 * keeping the true utilization below 1 (see SCHEDULER notes in
 * .lean/items/SYNTHOS-082.yml).
 *
 * MODELING DECISIONS (each maps to deployed code):
 *   - Tick-quantized scheduling: `CurrentTask` is a DERIVED variable
 *     (the EDF minimum over ready jobs, tie-break lower task id ==
 *     deployed lower-PID tie-break in EdfQueue::insert). The
 *     deployed scheduler re-evaluates EDF order every tick.
 *   - OverrunDemote is folded INTO Tick, matching scheduler.rs: the
 *     budget increment and the demotion decision execute in the same
 *     tick() call (atomic w.r.t. scheduling). Modeling it as a
 *     separately-delayed action would allow an overrunner to keep
 *     stealing ticks after passing wcet+1, which the deployed code
 *     cannot do.
 *   - Demoted tasks consume no CPU in this model (they compete in
 *     round-robin only when the EDF queue is empty in the deployed
 *     system; the preemption latency that costs honest tasks is the
 *     recorded PREEMPTION GRANULARITY honest gap, covered by the 5%
 *     admission margin). This is the optimistic direction for the
 *     honest-task guarantee; the margin question is a code-level gap,
 *     not a model-level one.
 *   - JobRelease enforces the sporadic discipline rel[t] >= last
 *     release + period, modeling the honest sleep-loop periodic
 *     pattern (wake at period boundaries). FINDING (recorded in the
 *     item's honest-gap ledger): the deployed wake path
 *     (scheduler.rs fresh-release-on-unblock) does NOT enforce this
 *     discipline for RT tasks -- a lying task can sleep(0)-cycle to
 *     escape demotion early and consume up to (wcet+1)/(wcet+2) of
 *     the CPU. The theorem here holds under the modeled discipline.
 *
 * BOUNDED CHECKING: TLC explores this model under the state
 * CONSTRAINT (now <= Cutoff), set in RTScheduler.cfg. This is
 * bounded checking of a finite prefix, not exhaustive unbounded
 * coverage (SYNTHOS-080 convention). Cutoff must equal the constant
 * below -- the temporal property uses it to remain well-defined on
 * truncated behaviors.
 *
 * Author: SynthOS Project (SYNTHOS-082 slice (c))
 * Date: November 29, 2026
 *)

EXTENDS Naturals, TLC

CONSTANTS
    Task,      \* Set of task ids (natural numbers; the id IS the EDF
               \* tie-break rank, mirroring the deployed lower-PID tie-break)
    P1, P2, P3,   \* Periods of tasks 1..3 (ticks == relative deadlines)
    W1, W2, W3,   \* Declared WCETs of tasks 1..3 (ticks, REFERENCE speed)
    SpeedNum,     \* SYNTHOS-083: speed-class numerator — the CPU runs at
                  \* SpeedNum/SpeedDen of the reference speed (1/1 = the
                  \* fastest class; 2/1 = a 0.5x class)
    SpeedDen,     \* SYNTHOS-083: speed-class denominator (> 0)
    AllowRelease, \* SYNTHOS-083 slice (b): model the deployed
                  \* sys_rt_release (the release-and-readmit boundary)?
                  \* FALSE = the 082 monotone-admission view (base cfgs:
                  \* byte-identical regressions); TRUE = the boundary
                  \* semantics (RTScheduler-migrate.cfg).
    SporadicGuard \* SYNTHOS-083 slice (b): the SPORADIC COOLDOWN on
                  \* re-admission (deployed scheduler.rs rt_sporadic_
                  \* until: no re-admit before the released job's
                  \* deadline). TRUE = the deployed clamp; FALSE =
                  \* the negative control (the release+readmit
                  \* cycling attack must then break NoHonestMiss,
                  \* proving the clamp load-bearing).

Period(t) == IF t = 1 THEN P1 ELSE IF t = 2 THEN P2 ELSE P3
Wcet(t) == IF t = 1 THEN W1 ELSE IF t = 2 THEN W2 ELSE W3

(* SYNTHOS-083 slice (a) — PER-CLASS SPEED. The declared WCET is
   at the FASTEST class's reference speed; a CPU of a class
   running at SpeedNum/SpeedDen of that speed executes the same
   work in EffWcet(t) ticks — the CEILING of Wcet * SpeedNum /
   SpeedDen, mirroring the deployed rt::wcet_effective (the sound
   rounding direction: never under-estimates demand). With
   SpeedNum = SpeedDen = 1 this is EXACTLY the pre-083 model —
   the base configs are unchanged regressions. The deadline
   theorem below is the PER-CLASS theorem: the deployed scheduler
   instantiates this spec once per CPU with its class's
   SpeedNum/SpeedDen, and RT tasks NEVER migrate between classes
   (pin-to-class, catalyst/src/topology.rs) — a class migration
   would invalidate the arithmetic, so none may span a
   migration. The 088 composition note extends unchanged:
   per-CPU instances are non-interfering within a cell and across
   cells. Honest bounds: capacities are calibration, not
   theorems (enforced assumptions, like WCET itself). *)
EffWcet(t) == (Wcet(t) * SpeedNum + SpeedDen - 1) \div SpeedDen

(* SYNTHOS-083 slice (b) — THE MIGRATION DECISION (pin-to-class,
   confirmed) and the RELEASE-AND-READMIT BOUNDARY. The deployed
   migration policy is the user-space syscall pair
   sys_rt_release + sys_rt_admit(new_mask): Release below models
   the first half, and the Admit guard (SporadicGuard => rel[t]
   <= now) models the deployed SPORADIC COOLDOWN that keeps the
   pair from beating the sporadic discipline. What is promised
   across the transition: NOTHING — the in-flight job's remaining
   guarantee is forfeit at the release (after it, the task is not
   admitted anywhere, so no promised deadline spans the
   boundary), and the fresh admission is a fresh sporadic
   release. The pin-to-class theorem itself is unchanged from
   slice (a): the per-class NoHonestMiss (this spec, instantiated
   per CPU with its class speed) composed through the 088 note.
   Witness configs: RTScheduler-migrate.cfg (GREEN with the
   cooldown armed; the base configs keep AllowRelease = FALSE
   and are byte-identical regressions) and
   RTScheduler-migrate-negative.cfg (the unclamped cycling
   attack violates NoHonestMiss with the SAME constants). *)

VARIABLES
    now,        \* Tick counter (bounded by CONSTRAINT now <= Cutoff)
    admitted,   \* Set of admitted tasks
    demoted,    \* Set of currently-demoted admitted tasks
    U,          \* Utilization accumulator, units of 1/100
    job_active, \* [Task -> BOOLEAN] current job released and incomplete
    budget,     \* [Task -> 0..EffWcet(t)+1] execution consumed by current job
    deadline,   \* [Task -> Nat] absolute deadline of current job
    rel         \* [Task -> Nat] earliest next release (sporadic discipline)

vars == <<now, admitted, demoted, U, job_active, budget, deadline, rel>>

(* SYNTHOS-083 slice (a): rejection WITNESS for the heterogeneous
   instance (RTScheduler-hetero.cfg only — NOT an invariant of the
   general model): at 0.5x class speed, task 2's class-normalized
   share (20) on top of task 1's (80) breaks the ceiling
   (100 > 95), so the class-scaled admission must reject it in
   EVERY state. At full speed the same task set is admittable
   (40 + 10 = 50 <= 95), so this check is non-vacuous: a model
   that forgot the EffWcet normalization admits task 2 and
   violates it. *)
HeteroAdmissionRejection == 2 \notin admitted

-----------------------------------------------------------------------------
(* Deployed-constant mirrors (see scaling note above) *)

UtilScale == 100        \* Q32.32 scaled down to 1/100
UMax == 95              \* deployed U_MAX_DEFAULT = 0.95
Cutoff == 15            \* MUST equal the CONSTRAINT bound in RTScheduler.cfg

MaxDeadline == Cutoff + 11  \* now + max period; +1 because TLC invariant-checks
                           \* the one-past-cutoff successor before the
                           \* constraint prunes it from the queue

\* State bound for bounded checking (referenced by CONSTRAINT in the
\* .cfg; CellProtocol convention). MUST stay equal to Cutoff.
ModelBound == now <= Cutoff

\* Per-task utilization share, floor-scaled like the deployed
\* task_utilization_fp (a single task above the ceiling is rejected).
Share(t) == (UtilScale * EffWcet(t)) \div Period(t)

RECURSIVE ShareSum(_)
ShareSum(S) ==
    IF S = {} THEN 0
    ELSE LET t == CHOOSE x \in S : TRUE
         IN Share(t) + ShareSum(S \ {t})

\* A task's job is ready iff released, incomplete, and not demoted.
Ready(t) == t \in admitted /\ job_active[t] /\ t \notin demoted

\* The EDF choice: earliest deadline, tie-break lowest task id
\* (deployed: EdfQueue orders by (deadline, pid)). 0 = no RT job
\* ready (the tick goes to round-robin / idle = background).
CurrentTask ==
    LET R == {t \in Task : Ready(t)}
    IN IF R = {}
       THEN 0
       ELSE CHOOSE t \in R :
                \A s \in R : (deadline[t] < deadline[s])
                             \/ (deadline[t] = deadline[s] /\ t <= s)

-----------------------------------------------------------------------------
(* TYPE INVARIANT *)

TypeOK ==
    /\ now \in Nat
    /\ admitted \subseteq Task
    /\ demoted \subseteq admitted
    /\ U \in 0..UMax
    /\ job_active \in [Task -> BOOLEAN]
    /\ \A t \in Task : (t \notin admitted => ~job_active[t])
    /\ \A t \in Task : budget[t] \in 0..(EffWcet(t) + 1)
    /\ deadline \in [Task -> 0..MaxDeadline]
    /\ rel \in [Task -> 0..MaxDeadline]

-----------------------------------------------------------------------------
(* INITIAL STATE: no task admitted yet; admission is dynamic *)

Init ==
    /\ now = 0
    /\ admitted = {}
    /\ demoted = {}
    /\ U = 0
    /\ job_active = [t \in Task |-> FALSE]
    /\ budget = [t \in Task |-> 0]
    /\ deadline = [t \in Task |-> 0]
    /\ rel = [t \in Task |-> 0]

-----------------------------------------------------------------------------
(* ACTIONS *)

(* Admit(t): the utilization test. Mirrors rt_admit: reject when the
   existing utilization plus the task's (floor-scaled) share would
   exceed UMax, or when the task alone exceeds the ceiling. On
   admission the first job is released immediately with deadline
   now + period (deployed: rt_admit sets deadline = now + period;
   the task runs its first job on unblock).

   SYNTHOS-083 slice (b) — THE SPORADIC COOLDOWN: a task that was
   released (Release below) may not be re-admitted before its
   released job's deadline (rel[t] <= now; deployed
   rt_sporadic_until). Without the clamp, the release+readmit
   pair hands a cycling task fresh budgets + deadlines faster
   than its period — up to ~100% of EDF-priority CPU regardless
   of its admitted share (the 082 sleep(0)-escape family; the
   aaf0cbb wake-clamp closed the wake path, this closes the
   syscall path). With the clamp a re-admitting liar is bounded
   to its declared (wcet+1)/period per period — the 082 demotion
   cost model. The guard is VACUOUS without AllowRelease (a
   never-released task has rel[t] = 0), so the base configs are
   unchanged regressions; SporadicGuard = FALSE is the
   migrate-negative control. *)
Admit(t) ==
    /\ t \notin admitted
    /\ (SporadicGuard => rel[t] <= now)
    /\ U + Share(t) <= UMax
    /\ admitted' = admitted \union {t}
    /\ U' = U + Share(t)
    /\ job_active' = [job_active EXCEPT ![t] = TRUE]
    /\ budget' = [budget EXCEPT ![t] = 0]
    /\ deadline' = [deadline EXCEPT ![t] = now + Period(t)]
    /\ rel' = [rel EXCEPT ![t] = now + Period(t)]
    /\ UNCHANGED <<now, demoted>>

(* Tick: time advances one tick and the EDF-current job consumes it.
   Overrun demotion is folded into the tick, exactly as in the
   deployed tick(): the budget increment and the demotion decision
   are atomic. budget > wcet demotes the task for the rest of the
   period (vacuous deadline guarantee until rollover). *)
Tick ==
    /\ now' = now + 1
    /\ LET c == CurrentTask
           nb == IF c = 0
                 THEN budget
                 ELSE [budget EXCEPT ![c] = budget[c] + 1]
       IN
       /\ budget' = nb
       /\ demoted' = IF c # 0 /\ nb[c] > EffWcet(c)
                     THEN demoted \union {c}
                     ELSE demoted
       /\ UNCHANGED <<admitted, U, job_active, deadline, rel>>

(* Complete(t): the current job finished (possibly before consuming
   its full wcet -- actual execution may be less than declared). Only
   the EDF-current task can complete (jobs finish while executing),
   and only while within its declared wcet; a task that keeps running
   past wcet is demoted by Tick instead. *)
Complete(t) ==
    /\ CurrentTask = t
    /\ job_active[t]
    /\ t \notin demoted
    /\ budget[t] <= EffWcet(t)
    /\ job_active' = [job_active EXCEPT ![t] = FALSE]
    /\ UNCHANGED <<now, admitted, demoted, U, budget, deadline, rel>>

(* JobRelease(t): new job. Sporadic discipline: no release before the
   previous release + one period (the honest periodic sleep-loop; a
   late release only reduces demand, so <= is the faithful/lenient
   wake-time abstraction). Fresh deadline, budget reset. *)
JobRelease(t) ==
    /\ t \in admitted
    /\ t \notin demoted
    /\ ~job_active[t]
    /\ rel[t] <= now
    /\ job_active' = [job_active EXCEPT ![t] = TRUE]
    /\ budget' = [budget EXCEPT ![t] = 0]
    /\ deadline' = [deadline EXCEPT ![t] = now + Period(t)]
    /\ rel' = [rel EXCEPT ![t] = now + Period(t)]
    /\ UNCHANGED <<now, admitted, demoted, U>>

(* Rollover(t): a demoted task's deadline passed -- fresh release
   with demotion lifted (deployed: demotion-rollover re-releases
   into the EDF queue with deadline = now + period, budget reset). *)
Rollover(t) ==
    /\ t \in admitted
    /\ t \in demoted
    /\ now >= deadline[t]
    /\ job_active' = [job_active EXCEPT ![t] = TRUE]
    /\ budget' = [budget EXCEPT ![t] = 0]
    /\ deadline' = [deadline EXCEPT ![t] = now + Period(t)]
    /\ rel' = [rel EXCEPT ![t] = now + Period(t)]
    /\ demoted' = demoted \ {t}
    /\ UNCHANGED <<now, admitted, U>>

(* Release(t): the deployed sys_rt_release — the RELEASE-AND-
   READMIT BOUNDARY (SYNTHOS-083 slice (b); AllowRelease =
   FALSE leaves this action disabled, so the 082 monotone-
   admission base configs are unchanged regressions).

   What is promised across the transition: NOTHING. The in-flight
   job's remaining guarantee is FORFEIT (the task leaves
   `admitted` with its share returned atomically — U' = U -
   Share(t)); the task is no longer scheduled as RT until a fresh
   Admit, which is a FRESH sporadic release (new deadline = now +
   period, budget reset) clamped by the Admit guard rel[t] <= now
   (the sporadic cooldown: rel'[t] = deadline[t] = last release +
   period — the discipline the utilization test assumes, carried
   across the boundary). This is the formal half of the slice-(b)
   migration decision: PIN-TO-CLASS stands (no kernel migration
   API; "migration" = Release here + Admit with a constrained
   class mask — two per-CPU instances of this spec composed
   through the 088 note, with the task-global cooldown in the
   deployment, scheduler.rs rt_sporadic_until), and the pinned
   no-migration theorem is exactly slice (a)'s per-class
   NoHonestMiss — no deadline spans a release because after one
   the task is not admitted anywhere. *)
Release(t) ==
    /\ AllowRelease
    /\ t \in admitted
    /\ admitted' = admitted \ {t}
    /\ U' = U - Share(t)
    /\ demoted' = demoted \ {t}
    /\ job_active' = [job_active EXCEPT ![t] = FALSE]
    /\ rel' = [rel EXCEPT ![t] = deadline[t]]
    /\ UNCHANGED <<now, budget, deadline>>

Next ==
    \/ Tick
    \/ \E t \in Task : Admit(t)
    \/ \E t \in Task : Complete(t)
    \/ \E t \in Task : JobRelease(t)
    \/ \E t \in Task : Rollover(t)
    \/ \E t \in Task : Release(t)

-----------------------------------------------------------------------------
(* FAIRNESS: time progresses whenever the tick is enabled (the timer
   interrupt). No fairness on Complete -- a task that refuses to
   finish is (correctly) allowed to overrun and be demoted. *)

Fairness == WF_vars(Tick)

Spec == Init /\ [][Next]_vars /\ Fairness

-----------------------------------------------------------------------------
(* INVARIANTS *)

(* The admission ceiling always holds. *)
UtilizationBound == U <= UMax

(* The accumulator tracks exactly the admitted set (monotone
   bookkeeping: Admit adds Share(t), nothing else moves U). *)
UtilMatches == U = ShareSum(admitted)

(* THEOREM, safety form: no admitted, non-demoted task has an
   incomplete job at or past its absolute deadline. *)
NoHonestMiss ==
    \A t \in Task :
        (t \in admitted /\ t \notin demoted /\ job_active[t])
            => now < deadline[t]

(* Demoted tasks do not count as deadline misses (the vacuity clause
   that makes the theorem survive overruns). *)
DemotionVacuity ==
    \A t \in Task :
        (t \in admitted /\ job_active[t] /\ now >= deadline[t])
            => t \in demoted

(* EDF run order: whenever an RT job is current, no ready job has a
   strictly earlier deadline (current is the EDF minimum). *)
DeadlineOrder ==
    LET c == CurrentTask
    IN c = 0
       \/ \A s \in Task : Ready(s) => deadline[c] <= deadline[s]

(* Tick-atomic demotion: budget never exceeds wcet + 1 (the single
   overrun tick that triggers demotion). *)
BudgetBound ==
    \A t \in Task : budget[t] <= EffWcet(t) + 1

-----------------------------------------------------------------------------
(* TEMPORAL PROPERTIES *)

(* THE THEOREM, temporal form: at every state, no honest miss. *)
AlwaysNoHonestMiss == []NoHonestMiss

(* Progress: every honest active job eventually completes, is demoted
   (if it overruns), or the run is truncated by the checking cutoff.
   The cutoff disjunct keeps the property honest under the bounded
   CONSTRAINT -- jobs whose window extends past the cutoff are not
   claimed by this bounded check. *)
HonestJobProgress ==
    \A t \in Task :
        (job_active[t] /\ t \notin demoted)
            ~> (~job_active[t] \/ t \in demoted \/ now >= Cutoff)

-----------------------------------------------------------------------------
(* THEOREMS *)

THEOREM Spec => []TypeOK
THEOREM Spec => []UtilizationBound
THEOREM Spec => []UtilMatches
THEOREM Spec => AlwaysNoHonestMiss
THEOREM Spec => []DemotionVacuity
THEOREM Spec => []DeadlineOrder
THEOREM Spec => []BudgetBound
THEOREM Spec => HonestJobProgress

=============================================================================

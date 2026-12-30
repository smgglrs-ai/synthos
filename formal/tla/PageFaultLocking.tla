-------------------- MODULE PageFaultLocking --------------------
(**************************************************************************)
(* PlusCal Concurrency Spec: Page Fault Interrupt Lock Safety (OPP-4/5)  *)
(*                                                                        *)
(* Models the page fault handler's lock acquisition in interrupt context. *)
(* Checks for self-deadlock when a page fault interrupts code that holds  *)
(* SCHEDULER or FRAME_ALLOCATOR locks.                                    *)
(*                                                                        *)
(* Key insight: The page fault handler calls scheduler::current() which   *)
(* uses SCHEDULER.lock() (not try_lock). If the interrupted code holds   *)
(* SCHEDULER, this deadlocks on a single CPU.                            *)
(*                                                                        *)
(* In the real kernel, this is mitigated because:                         *)
(* - User-mode page faults reach scheduler::current(); kernel faults     *)
(*   take the panic path                                                  *)
(* - User-mode code never holds SCHEDULER                                *)
(* - But what about demand paging in interrupt context?                   *)
(*                                                                        *)
(* VINTAGE NOTE (2026-12-30 triage): this spec models the OPP-4-ERA      *)
(* fault path. The kernel has since moved again: interrupts.rs:641 now   *)
(* spins on scheduler::current() (SYNTHOS-078 — replaced the OPP-4       *)
(* try_lock skip because a user fault falling through to the kernel-     *)
(* fault panic killed the whole system), and LOCK_ORDER.md's interrupt-  *)
(* safety table ("try_lock (both)") is stale vs that code. The safety    *)
(* argument for the CURRENT kernel is "user-mode faults hold no kernel   *)
(* locks", not try_lock. The re-model of this spec against the current   *)
(* path is the recorded follow-up; the round entry carries the numbers.  *)
(*                                                                        *)
(* Corresponds to:                                                        *)
(*   catalyst/src/interrupts.rs:370    — scheduler::current() [lock]     *)
(*   catalyst/src/interrupts.rs:372    — vma::find_vma_try()  [try_lock] *)
(*   catalyst/src/interrupts.rs:422    — memory::allocate_frame() [lock] *)
(* (line numbers as of the spec's authoring; the current file layout     *)
(* differs — the fault handler is at interrupts.rs:597.)                  *)
(*                                                                        *)
(* Author: SynthOS Research Project                                      *)
(* Version: Phase 28 CONVEROS                                            *)
(**************************************************************************)

EXTENDS Naturals, TLC

(* --algorithm PageFaultLocking

variables
    sched_lock = "free",
    frame_lock = "free",
    vma_lock = "free",
    page_table_lock = "free",
    \* Track what the main thread is doing
    main_holds_sched = FALSE,
    main_holds_frame = FALSE,
    main_holds_vma = FALSE,
    main_holds_pt = FALSE,
    \* Track deadlock
    deadlocked = FALSE;

define
    NoDeadlock == ~deadlocked
end define;

\* ================================================================
\* MAIN — models the kernel thread executing various operations
\* Each operation acquires one or more locks
\* ================================================================

fair process main = "main"
begin
MainLoop:
    while TRUE do
        either
            \* Operation 1: scheduler::block() — holds SCHEDULER
            MainSchedAcq:
                await sched_lock = "free";
                sched_lock := "main";
                main_holds_sched := TRUE;
            MainSchedWork:
                skip;
            MainSchedRel:
                sched_lock := "free";
                main_holds_sched := FALSE;
        or
            \* Operation 2: memory::allocate_frame() — holds FRAME_ALLOCATOR
            MainFrameAcq:
                await frame_lock = "free";
                frame_lock := "main";
                main_holds_frame := TRUE;
            MainFrameWork:
                skip;
            MainFrameRel:
                frame_lock := "free";
                main_holds_frame := FALSE;
        or
            \* Operation 3: paging::map_page() — holds PAGE_TABLE then FRAME_ALLOCATOR
            MainPTAcq:
                await page_table_lock = "free";
                page_table_lock := "main";
                main_holds_pt := TRUE;
            MainPTFrameAcq:
                await frame_lock = "free";
                frame_lock := "main";
                main_holds_frame := TRUE;
            MainPTFrameRel:
                frame_lock := "free";
                main_holds_frame := FALSE;
            MainPTRel:
                page_table_lock := "free";
                main_holds_pt := FALSE;
        or
            \* Operation 4: VMA operations — holds VMA
            MainVmAcq:
                await vma_lock = "free";
                vma_lock := "main";
                main_holds_vma := TRUE;
            MainVmWork:
                skip;
            MainVmRel:
                vma_lock := "free";
                main_holds_vma := FALSE;
        end either;
    end while;
end process;

\* ================================================================
\* PAGE_FAULT — models page fault interrupting the main thread
\* Fires non-deterministically. Models the lock acquisition chain
\* in the page fault handler.
\*
\* The key question: does it self-deadlock?
\* ================================================================

fair process pagefault = "pf"
begin
PFLoop:
    while TRUE do
        \* Page fault fires — check if we would self-deadlock
        PFSchedCheck:
            \* scheduler::current() uses lock(), not try_lock
            if main_holds_sched then
                \* DEADLOCK: main holds SCHEDULER, page fault tries to lock it
                deadlocked := TRUE;
            else
                await sched_lock = "free";
                sched_lock := "pf";
            end if;
        PFSchedGot:
            if deadlocked then
                \* 2026-12-30 triage fix: release the scheduler lock if
                \* this pass acquired it. The old path jumped to PFLoop
                \* holding sched_lock="pf", so the next PFSchedCheck
                \* blocked on pf's OWN leaked lock while main waited for
                \* the same lock — the TLC deadlock the arc-sweep caught
                \* (pc = [MainSchedAcq, PFSchedCheck], sched_lock="pf",
                \* deadlocked=TRUE, nothing enabled).
                if sched_lock = "pf" then
                    sched_lock := "free";
                end if;
                goto PFLoop;
            end if;
        PFSchedRelease:
            \* Got scheduler lock — release it (we only need current PID)
            sched_lock := "free";
        PFVmaCheck:
            \* vma::find_vma_try() uses try_lock — safe
            if vma_lock # "free" then
                \* try_lock failed — no VMA found, skip demand paging
                goto PFDone;
            else
                vma_lock := "pf";
            end if;
        PFVmaGot:
            \* Read VMA info, release
            vma_lock := "free";
        PFDemandPage:
            \* demand_page() calls memory::allocate_frame() — lock()
            if main_holds_frame then
                \* DEADLOCK: main holds FRAME_ALLOCATOR, page fault tries to lock it
                deadlocked := TRUE;
                goto PFDone;
            else
                await frame_lock = "free";
                frame_lock := "pf";
            end if;
        PFFrameGot:
            \* Got frame — now need PAGE_TABLE to map it
            \* demand_page calls paging::map_page_current_cr3
            if main_holds_pt then
                \* DEADLOCK: main holds PAGE_TABLE, page fault tries to lock it
                deadlocked := TRUE;
                frame_lock := "free";
                goto PFDone;
            else
                await page_table_lock = "free";
                page_table_lock := "pf";
            end if;
        PFMapDone:
            page_table_lock := "free";
            frame_lock := "free";
        PFDone:
            skip;
    end while;
end process;

end algorithm; *)

\* BEGIN TRANSLATION (chksum(pcal) = "none")
VARIABLES pc, sched_lock, frame_lock, vma_lock, page_table_lock, 
          main_holds_sched, main_holds_frame, main_holds_vma, main_holds_pt, 
          deadlocked

(* define statement *)
NoDeadlock == ~deadlocked


vars == << pc, sched_lock, frame_lock, vma_lock, page_table_lock, 
           main_holds_sched, main_holds_frame, main_holds_vma, main_holds_pt, 
           deadlocked >>

ProcSet == {"main"} \cup {"pf"}

Init == (* Global variables *)
        /\ sched_lock = "free"
        /\ frame_lock = "free"
        /\ vma_lock = "free"
        /\ page_table_lock = "free"
        /\ main_holds_sched = FALSE
        /\ main_holds_frame = FALSE
        /\ main_holds_vma = FALSE
        /\ main_holds_pt = FALSE
        /\ deadlocked = FALSE
        /\ pc = [self \in ProcSet |-> CASE self = "main" -> "MainLoop"
                                        [] self = "pf" -> "PFLoop"]

MainLoop == /\ pc["main"] = "MainLoop"
            /\ \/ /\ pc' = [pc EXCEPT !["main"] = "MainSchedAcq"]
               \/ /\ pc' = [pc EXCEPT !["main"] = "MainFrameAcq"]
               \/ /\ pc' = [pc EXCEPT !["main"] = "MainPTAcq"]
               \/ /\ pc' = [pc EXCEPT !["main"] = "MainVmAcq"]
            /\ UNCHANGED << sched_lock, frame_lock, vma_lock, page_table_lock, 
                            main_holds_sched, main_holds_frame, main_holds_vma, 
                            main_holds_pt, deadlocked >>

MainSchedAcq == /\ pc["main"] = "MainSchedAcq"
                /\ sched_lock = "free"
                /\ sched_lock' = "main"
                /\ main_holds_sched' = TRUE
                /\ pc' = [pc EXCEPT !["main"] = "MainSchedWork"]
                /\ UNCHANGED << frame_lock, vma_lock, page_table_lock, 
                                main_holds_frame, main_holds_vma, 
                                main_holds_pt, deadlocked >>

MainSchedWork == /\ pc["main"] = "MainSchedWork"
                 /\ TRUE
                 /\ pc' = [pc EXCEPT !["main"] = "MainSchedRel"]
                 /\ UNCHANGED << sched_lock, frame_lock, vma_lock, 
                                 page_table_lock, main_holds_sched, 
                                 main_holds_frame, main_holds_vma, 
                                 main_holds_pt, deadlocked >>

MainSchedRel == /\ pc["main"] = "MainSchedRel"
                /\ sched_lock' = "free"
                /\ main_holds_sched' = FALSE
                /\ pc' = [pc EXCEPT !["main"] = "MainLoop"]
                /\ UNCHANGED << frame_lock, vma_lock, page_table_lock, 
                                main_holds_frame, main_holds_vma, 
                                main_holds_pt, deadlocked >>

MainFrameAcq == /\ pc["main"] = "MainFrameAcq"
                /\ frame_lock = "free"
                /\ frame_lock' = "main"
                /\ main_holds_frame' = TRUE
                /\ pc' = [pc EXCEPT !["main"] = "MainFrameWork"]
                /\ UNCHANGED << sched_lock, vma_lock, page_table_lock, 
                                main_holds_sched, main_holds_vma, 
                                main_holds_pt, deadlocked >>

MainFrameWork == /\ pc["main"] = "MainFrameWork"
                 /\ TRUE
                 /\ pc' = [pc EXCEPT !["main"] = "MainFrameRel"]
                 /\ UNCHANGED << sched_lock, frame_lock, vma_lock, 
                                 page_table_lock, main_holds_sched, 
                                 main_holds_frame, main_holds_vma, 
                                 main_holds_pt, deadlocked >>

MainFrameRel == /\ pc["main"] = "MainFrameRel"
                /\ frame_lock' = "free"
                /\ main_holds_frame' = FALSE
                /\ pc' = [pc EXCEPT !["main"] = "MainLoop"]
                /\ UNCHANGED << sched_lock, vma_lock, page_table_lock, 
                                main_holds_sched, main_holds_vma, 
                                main_holds_pt, deadlocked >>

MainPTAcq == /\ pc["main"] = "MainPTAcq"
             /\ page_table_lock = "free"
             /\ page_table_lock' = "main"
             /\ main_holds_pt' = TRUE
             /\ pc' = [pc EXCEPT !["main"] = "MainPTFrameAcq"]
             /\ UNCHANGED << sched_lock, frame_lock, vma_lock, 
                             main_holds_sched, main_holds_frame, 
                             main_holds_vma, deadlocked >>

MainPTFrameAcq == /\ pc["main"] = "MainPTFrameAcq"
                  /\ frame_lock = "free"
                  /\ frame_lock' = "main"
                  /\ main_holds_frame' = TRUE
                  /\ pc' = [pc EXCEPT !["main"] = "MainPTFrameRel"]
                  /\ UNCHANGED << sched_lock, vma_lock, page_table_lock, 
                                  main_holds_sched, main_holds_vma, 
                                  main_holds_pt, deadlocked >>

MainPTFrameRel == /\ pc["main"] = "MainPTFrameRel"
                  /\ frame_lock' = "free"
                  /\ main_holds_frame' = FALSE
                  /\ pc' = [pc EXCEPT !["main"] = "MainPTRel"]
                  /\ UNCHANGED << sched_lock, vma_lock, page_table_lock, 
                                  main_holds_sched, main_holds_vma, 
                                  main_holds_pt, deadlocked >>

MainPTRel == /\ pc["main"] = "MainPTRel"
             /\ page_table_lock' = "free"
             /\ main_holds_pt' = FALSE
             /\ pc' = [pc EXCEPT !["main"] = "MainLoop"]
             /\ UNCHANGED << sched_lock, frame_lock, vma_lock, 
                             main_holds_sched, main_holds_frame, 
                             main_holds_vma, deadlocked >>

MainVmAcq == /\ pc["main"] = "MainVmAcq"
             /\ vma_lock = "free"
             /\ vma_lock' = "main"
             /\ main_holds_vma' = TRUE
             /\ pc' = [pc EXCEPT !["main"] = "MainVmWork"]
             /\ UNCHANGED << sched_lock, frame_lock, page_table_lock, 
                             main_holds_sched, main_holds_frame, main_holds_pt, 
                             deadlocked >>

MainVmWork == /\ pc["main"] = "MainVmWork"
              /\ TRUE
              /\ pc' = [pc EXCEPT !["main"] = "MainVmRel"]
              /\ UNCHANGED << sched_lock, frame_lock, vma_lock, 
                              page_table_lock, main_holds_sched, 
                              main_holds_frame, main_holds_vma, main_holds_pt, 
                              deadlocked >>

MainVmRel == /\ pc["main"] = "MainVmRel"
             /\ vma_lock' = "free"
             /\ main_holds_vma' = FALSE
             /\ pc' = [pc EXCEPT !["main"] = "MainLoop"]
             /\ UNCHANGED << sched_lock, frame_lock, page_table_lock, 
                             main_holds_sched, main_holds_frame, main_holds_pt, 
                             deadlocked >>

main == MainLoop \/ MainSchedAcq \/ MainSchedWork \/ MainSchedRel
           \/ MainFrameAcq \/ MainFrameWork \/ MainFrameRel \/ MainPTAcq
           \/ MainPTFrameAcq \/ MainPTFrameRel \/ MainPTRel \/ MainVmAcq
           \/ MainVmWork \/ MainVmRel

PFLoop == /\ pc["pf"] = "PFLoop"
          /\ pc' = [pc EXCEPT !["pf"] = "PFSchedCheck"]
          /\ UNCHANGED << sched_lock, frame_lock, vma_lock, page_table_lock, 
                          main_holds_sched, main_holds_frame, main_holds_vma, 
                          main_holds_pt, deadlocked >>

PFSchedCheck == /\ pc["pf"] = "PFSchedCheck"
                /\ IF main_holds_sched
                      THEN /\ deadlocked' = TRUE
                           /\ UNCHANGED sched_lock
                      ELSE /\ sched_lock = "free"
                           /\ sched_lock' = "pf"
                           /\ UNCHANGED deadlocked
                /\ pc' = [pc EXCEPT !["pf"] = "PFSchedGot"]
                /\ UNCHANGED << frame_lock, vma_lock, page_table_lock, 
                                main_holds_sched, main_holds_frame, 
                                main_holds_vma, main_holds_pt >>

PFSchedGot == /\ pc["pf"] = "PFSchedGot"
              /\ IF deadlocked
                    THEN /\ IF sched_lock = "pf"
                               THEN /\ sched_lock' = "free"
                               ELSE /\ TRUE
                                    /\ UNCHANGED sched_lock
                         /\ pc' = [pc EXCEPT !["pf"] = "PFLoop"]
                    ELSE /\ pc' = [pc EXCEPT !["pf"] = "PFSchedRelease"]
                         /\ UNCHANGED sched_lock
              /\ UNCHANGED << frame_lock, vma_lock, page_table_lock, 
                              main_holds_sched, main_holds_frame, 
                              main_holds_vma, main_holds_pt, deadlocked >>

PFSchedRelease == /\ pc["pf"] = "PFSchedRelease"
                  /\ sched_lock' = "free"
                  /\ pc' = [pc EXCEPT !["pf"] = "PFVmaCheck"]
                  /\ UNCHANGED << frame_lock, vma_lock, page_table_lock, 
                                  main_holds_sched, main_holds_frame, 
                                  main_holds_vma, main_holds_pt, deadlocked >>

PFVmaCheck == /\ pc["pf"] = "PFVmaCheck"
              /\ IF vma_lock # "free"
                    THEN /\ pc' = [pc EXCEPT !["pf"] = "PFDone"]
                         /\ UNCHANGED vma_lock
                    ELSE /\ vma_lock' = "pf"
                         /\ pc' = [pc EXCEPT !["pf"] = "PFVmaGot"]
              /\ UNCHANGED << sched_lock, frame_lock, page_table_lock, 
                              main_holds_sched, main_holds_frame, 
                              main_holds_vma, main_holds_pt, deadlocked >>

PFVmaGot == /\ pc["pf"] = "PFVmaGot"
            /\ vma_lock' = "free"
            /\ pc' = [pc EXCEPT !["pf"] = "PFDemandPage"]
            /\ UNCHANGED << sched_lock, frame_lock, page_table_lock, 
                            main_holds_sched, main_holds_frame, main_holds_vma, 
                            main_holds_pt, deadlocked >>

PFDemandPage == /\ pc["pf"] = "PFDemandPage"
                /\ IF main_holds_frame
                      THEN /\ deadlocked' = TRUE
                           /\ pc' = [pc EXCEPT !["pf"] = "PFDone"]
                           /\ UNCHANGED frame_lock
                      ELSE /\ frame_lock = "free"
                           /\ frame_lock' = "pf"
                           /\ pc' = [pc EXCEPT !["pf"] = "PFFrameGot"]
                           /\ UNCHANGED deadlocked
                /\ UNCHANGED << sched_lock, vma_lock, page_table_lock, 
                                main_holds_sched, main_holds_frame, 
                                main_holds_vma, main_holds_pt >>

PFFrameGot == /\ pc["pf"] = "PFFrameGot"
              /\ IF main_holds_pt
                    THEN /\ deadlocked' = TRUE
                         /\ frame_lock' = "free"
                         /\ pc' = [pc EXCEPT !["pf"] = "PFDone"]
                         /\ UNCHANGED page_table_lock
                    ELSE /\ page_table_lock = "free"
                         /\ page_table_lock' = "pf"
                         /\ pc' = [pc EXCEPT !["pf"] = "PFMapDone"]
                         /\ UNCHANGED << frame_lock, deadlocked >>
              /\ UNCHANGED << sched_lock, vma_lock, main_holds_sched, 
                              main_holds_frame, main_holds_vma, main_holds_pt >>

PFMapDone == /\ pc["pf"] = "PFMapDone"
             /\ page_table_lock' = "free"
             /\ frame_lock' = "free"
             /\ pc' = [pc EXCEPT !["pf"] = "PFDone"]
             /\ UNCHANGED << sched_lock, vma_lock, main_holds_sched, 
                             main_holds_frame, main_holds_vma, main_holds_pt, 
                             deadlocked >>

PFDone == /\ pc["pf"] = "PFDone"
          /\ TRUE
          /\ pc' = [pc EXCEPT !["pf"] = "PFLoop"]
          /\ UNCHANGED << sched_lock, frame_lock, vma_lock, page_table_lock, 
                          main_holds_sched, main_holds_frame, main_holds_vma, 
                          main_holds_pt, deadlocked >>

pagefault == PFLoop \/ PFSchedCheck \/ PFSchedGot \/ PFSchedRelease
                \/ PFVmaCheck \/ PFVmaGot \/ PFDemandPage \/ PFFrameGot
                \/ PFMapDone \/ PFDone

Next == main \/ pagefault

Spec == /\ Init /\ [][Next]_vars
        /\ WF_vars(main)
        /\ WF_vars(pagefault)

\* END TRANSLATION

(***************************************************************************
 * INVARIANTS (2026-12-30 triage)
 *
 * The cfg was pcal.trans's empty template ("Add statements after
 * this line") — the arc-sweep's run checked NOTHING but the
 * deadlock: every invariant below was defined-but-unchecked, a
 * vacuous gap. These wire the model's own bookkeeping:
 ***************************************************************************)

TypeOK ==
    /\ sched_lock \in {"free", "main", "pf"}
    /\ frame_lock \in {"free", "main", "pf"}
    /\ vma_lock \in {"free", "main", "pf"}
    /\ page_table_lock \in {"free", "main", "pf"}
    /\ main_holds_sched \in BOOLEAN
    /\ main_holds_frame \in BOOLEAN
    /\ main_holds_vma \in BOOLEAN
    /\ main_holds_pt \in BOOLEAN
    /\ deadlocked \in BOOLEAN

\* main's holder flags track exactly main's lock ownership: every
\* acquire/release updates the lock and its flag in the same step
\* (MainSchedAcq/MainSchedRel etc.), and pf never writes the flags
\* nor assigns "main" to any lock. A violation here would mean the
\* model's lock bookkeeping drifted from its lock state — the
\* substrate every deadlock conclusion in this spec rests on.
LockHoldersConsistent ==
    /\ (sched_lock = "main") <=> main_holds_sched
    /\ (frame_lock = "main") <=> main_holds_frame
    /\ (vma_lock = "main") <=> main_holds_vma
    /\ (page_table_lock = "main") <=> main_holds_pt

\* NoDeadlock (== ~deadlocked) is DELIBERATELY NOT wired: the
\* deadlocked flag is this spec's DEMONSTRATION instrument — the
\* modeled OPP-4-era hazard (page fault fires while main holds
\* SCHEDULER/FRAME_ALLOCATOR/PAGE_TABLE; scheduler::current() used
\* lock(), not try_lock) is REACHABLE BY DESIGN, so the invariant
\* would be permanently red. The kernel-side disposition is recorded
\* with the 2026-12-30 round; the current-kernel re-model (SYNTHOS-
\* 078 spin semantics: current() spins, safe because the handler
\* holds no lock and user-mode faults hold no kernel locks) is the
\* follow-up round.

=============================================================================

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
(* Corresponds to:                                                        *)
(*   catalyst/src/interrupts.rs:370    — scheduler::current() [lock]     *)
(*   catalyst/src/interrupts.rs:372    — vma::find_vma_try()  [try_lock] *)
(*   catalyst/src/interrupts.rs:422    — memory::allocate_frame() [lock] *)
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
                    THEN /\ pc' = [pc EXCEPT !["pf"] = "PFLoop"]
                    ELSE /\ pc' = [pc EXCEPT !["pf"] = "PFSchedRelease"]
              /\ UNCHANGED << sched_lock, frame_lock, vma_lock, 
                              page_table_lock, main_holds_sched, 
                              main_holds_frame, main_holds_vma, main_holds_pt, 
                              deadlocked >>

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

=============================================================================

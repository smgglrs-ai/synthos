-------------------- MODULE PageFaultLocking --------------------
(**************************************************************************)
(* PlusCal Concurrency Spec: Page Fault Interrupt Lock Safety (078)      *)
(*                                                                        *)
(* Re-modeled 2026-12-31 against the SYNTHOS-078 kernel (issue #9, the   *)
(* owner's 2026-12-31 ruling: KERNEL IS TRUTH — the model reflects the   *)
(* code, not the aspiration). Supersedes the OPP-4-era model (try_lock   *)
(* + skip-on-contention + the sticky `deadlocked` flag; that vintage     *)
(* lives in git history at ac6d3d4).                                      *)
(*                                                                        *)
(* THE MODELED PATH — catalyst/src/interrupts.rs:597 page_fault_handler, *)
(* user-mode fault branch, at tip b05f6df:                                *)
(*                                                                        *)
(*   isr_enter (605)                       no lock (depth counter)        *)
(*   [debug-log] per_cpu::current_pid      NO lock (GS:[32] per-CPU read  *)
(*   (607-642)                             — FIXED by #10; pre-#10 this   *)
(*                                         site SPIN on SCHEDULER, before*)
(*                                         the from_user gate)           *)
(*   from_user = (cs & 3) == 3 (647-649)   the gate this spec's P1       *)
(*                                         premise is named after        *)
(*   scheduler::current() (664)            SPIN (scheduler.rs:1749-1751:  *)
(*                                         cell().scheduler.lock())      *)
(*   vma::find_vma (666)                   SPIN (vma.rs:186 .lock())     *)
(*   vma_type match (668-674)              Stack|Anonymous -> demand;    *)
(*                                         everything else -> kill tail  *)
(*   demand_page (758):                                                     *)
(*     translate_current_cr3 (770)         NO lock (paging.rs:703 CR3    *)
(*                                         walk)                         *)
(*     memory::allocate_frame (777)        SPIN (memory.rs:356-357       *)
(*                                         .lock(); guard dropped at     *)
(*                                         return — sequential w.r.t.    *)
(*                                         the map, not nested)          *)
(*     paging::map_page_current_cr3        NO PAGE_TABLE mutex (the      *)
(*                                         (796)                          function at paging.rs:717 walks  *)
(*                                         the active CR3; the only lock *)
(*                                         inside is PT_FRAME_ALLOCATOR  *)
(*                                         via CatalystFrameAllocator    *)
(*                                         (paging.rs:1052-1058 ->       *)
(*                                         memory.rs:901-906 .lock()))   *)
(*     vma::record_mapped_page (809)       SPIN (vma.rs:209 .lock())     *)
(*   success: isr_exit + IRET (670-672)    unfreezes the interrupted     *)
(*                                         context                       *)
(*   no-VMA / demand failure: kill tail    COARSENED — see below         *)
(*   (676-740)                                                               *)
(*   kernel-mode fault: panic (745-751)    absorbing halt                 *)
(*                                                                        *)
(* THE SAFETY PREMISES — the code's recorded argument, made explicit as  *)
(* model assumptions, each checkable:                                     *)
(*                                                                        *)
(*   P1 (the from_user gate): a user-mode fault (CS.RPL=3) interrupts    *)
(*      user-mode context, which holds no kernel locks. interrupts.rs:   *)
(*      652-663: "safe here — AFTER the from_user gate — because a      *)
(*      user-mode fault interrupts a context that holds no kernel locks  *)
(*      (P1), the handler holds no lock yet, and scheduler critical     *)
(*      sections are short leaf sections". On this CPU the spun locks    *)
(*      are necessarily free; cross-CPU holders are                      *)
(*      excluded by P2. CHECKED: UserModeHoldsNoLocks (the kernel never  *)
(*      irets to user holding a lock).                                    *)
(*                                                                        *)
(*   P2 (leaf sections): every lock the handler spins on is held only    *)
(*      across short, non-blocking critical sections — a sibling CPU's   *)
(*      holder always releases (vma.rs:171-177: "short, non-blocking     *)
(*      critical sections"; interrupts.rs:652-663: "scheduler critical   *)
(*      sections are short leaf sections"). MODELED: the othercpu runs    *)
(*      only the nesting shapes of LOCK_ORDER.md's map and never blocks   *)
(*      while holding any lock the handler spins on. CONSEQUENCE: every  *)
(*      terminates — CHECKED as the response property PFTerminates,      *)
(*      under SpecSF: the release follows from the leaf-section premise  *)
(*      (WF suffices — every hold window ends in an unconditional step), *)
(*      and the spinner winning a re-test is strong fairness — the       *)
(*      explicit fair-arbitration assumption.                            *)
(*                                                                        *)
(*   P3 (handler holds nothing across acquisitions): each spin site is   *)
(*      entered holding no lock — all Rust guards drop at function       *)
(*      return, so SCHEDULER is released before find_vma runs, FRAME_    *)
(*      ALLOCATOR before map_page_current_cr3, etc. (interrupts.rs:652-  *)
(*      663 "the handler holds no lock yet"; vma.rs:176-177 "holds no    *)
(*      other lock while acquiring this one"). CHECKED:                  *)
(*      PfAcquiresLockFree.                                               *)
(*                                                                        *)
(* THE FREEZE: the handler runs with IF=0 on IST1 — the interrupted      *)
(* context CANNOT take steps until the handler returns. The previous     *)
(* (OPP-4-era) spec let the interleaving run on, which masks exactly     *)
(* the self-deadlock hazard a spinning handler re-introduces: a spin     *)
(* against a lock held by the frozen context never terminates, on any   *)
(* CPU count. PFFire captures the interrupted context's identity in      *)
(* pf_active; every main action is freeze-guarded.                       *)
(*                                                                        *)
(* NEGATIVE CONTROLS (the SYNTHOS-087 house idiom, cf.                   *)
(* SchedulerIPC_LockOrder's Unguarded):                                   *)
(*                                                                        *)
(*   Unguarded = TRUE  — the from_user gate is deleted: the spin path    *)
(*   runs against kernel contexts too. TLC must violate                  *)
(*   NoFrozenHolderSpin (the frozen-holder spin witness): P1 is          *)
(*   load-bearing. PageFaultLocking-negative.cfg.                         *)
(*                                                                        *)
(*   DebugLog = TRUE   — the debug-log diagnostic (interrupts.rs:607-642)*)
(*   is compiled in. FIXED (#10): it reads the per-CPU current slot      *)
(*   (per_cpu::current_pid, GS:[32]) LOCK-FREE. The pre-#10 diagnostic   *)
(*   spun on the scheduler lock BEFORE the from_user gate — P1 does not  *)
(*   hold there — so a kernel fault interrupting a SCHEDULER holder      *)
(*   hung the machine instead of reaching the designed panic. A REAL     *)
(*   code finding (not a premise deletion):                              *)
(*   PageFaultLocking-debug-negative.cfg witnessed the NoFrozenHolderSpin*)
(*   violation at PFDebug (depth 6) and now runs green — the flip at     *)
(*   that site is the fix's proof, and the cfg is the standing           *)
(*   regression tripwire for the debug path.                             *)
(*                                                                        *)
(* COARSENING / ABSTRACTION (recorded, each with its code citation):     *)
(*                                                                        *)
(*   - The kill tail (interrupts.rs:676-740: four unregister_* leaf      *)
(*     calls, then the multi-CPU idle-stack pivot, then sys_exit_tail —  *)
(*     syscall/handler.rs:528-580) is one atomic step. Its lock sites    *)
(*     are sequential leaf acquisitions from a lock-free state plus one  *)
(*     same-direction IPC -> SCHEDULER nesting (ipc::send), the class    *)
(*     SchedulerIPC_LockOrder guards; the opposite-order waiter that     *)
(*     would make it a hazard was removed by the SYNTHOS-087 audit       *)
(*     (that spec's negative control is its witness). The tail never     *)
(*     returns (context switch); the model resumes main's loop as the    *)
(*     post-switch fresh context.                                        *)
(*   - demand_page's three failure exits (allocate_frame Err at 754-757, *)
(*     map Err at 780-782, record false at 786-788) all return with      *)
(*     every guard dropped; the kill tail then runs lock-free. Failure   *)
(*     is modeled by PFKill reachable from the vma match; the lock       *)
(*     protocol of a failing demand_page is identical to a succeeding    *)
(*     one up to the exit point.                                         *)
(*   - The sibling CPU's own interrupt paths are out of scope:           *)
(*     othercpu is a lock-holding adversary only (its pf/timer would     *)
(*     mirror this CPU's). The timer on THIS CPU is out of scope:        *)
(*     timer_interrupt (scheduler.rs:2472-2501) is a real try_lock with  *)
(*     PENDING_TICKS deferral (OPP-2/OPP-4), and try_drain_irq_wakeups   *)
(*     (scheduler.rs:1716-1721) likewise try_locks — neither spins.      *)
(*   - Allocation success/failure, page contents, and address arithmetic *)
(*     are abstracted (TLC's integer ceiling is 2^31-1 on every build in *)
(*     play — the 2026-12-30 round record).                              *)
(*                                                                        *)
(* THE VERDICT INSTRUMENT: TLC's structural deadlock check plus the      *)
(* PFTerminates response property (under SpecSF) decide the spin        *)
(* question; NoFrozenHolderSpin is the frozen-holder witness the        *)
(* negative controls must violate (non-vacuity proof for the green      *)
(* side).                                                                *)
(*                                                                        *)
(* Author: SynthOS Research Project                                      *)
(* Version: Phase 28 CONVEROS — SYNTHOS-078 re-model (issue #9)          *)
(**************************************************************************)

EXTENDS Naturals, TLC

CONSTANTS
    Unguarded,  \* SYNTHOS-087 negative control: TRUE deletes the from_user
                \* gate — the spin path runs against kernel contexts too.
    DebugLog    \* TRUE compiles in the debug-log diagnostic
                \* (interrupts.rs:607-642) that runs BEFORE the gate;
                \* #10 made it lock-free (per_cpu::current_pid,
                \* GS:[32]) — a no-op in the lock protocol now.

Ctx == {"main", "othercpu", "pf"}
LockHolders == Ctx \cup {"free"}

(* --algorithm PageFaultLocking

variables
    \* The four locks the handler spins on, plus the two it never takes
    \* (ipc_lock, page_table_lock) — held only by the kernel contexts,
    \* per LOCK_ORDER.md's nesting map.
    sched_lock = "free",
    vma_lock = "free",
    frame_lock = "free",
    pt_frame_lock = "free",
    ipc_lock = "free",
    page_table_lock = "free",
    \* Per-context hold bookkeeping (the substrate of HoldersConsistent)
    holds_sched = [c \in Ctx |-> FALSE],
    holds_vma = [c \in Ctx |-> FALSE],
    holds_frame = [c \in Ctx |-> FALSE],
    holds_pt = [c \in Ctx |-> FALSE],
    holds_ipc = [c \in Ctx |-> FALSE],
    holds_ptm = [c \in Ctx |-> FALSE],
    \* This CPU: what runs when no interrupt is active, and the freeze.
    cpu_mode = "kernel",
    pf_active = "none",
    halted = FALSE;

\* ================================================================
\* MAIN — this CPU's context: user phases and the kernel critical
\* sections a page fault can interrupt. Every action is freeze-
\* guarded (the interrupted context cannot take steps).
\* ================================================================

fair process main = "main"
begin
MainLoop:
    while TRUE do
        either
            \* ---- the user phase: IRET to user, user code, syscall entry.
            \* UserModeHoldsNoLocks checks the iret discipline (P1).
            UserIret:
                await pf_active = "none";
                cpu_mode := "user";
            UserRun:
                await pf_active = "none";
                skip;
                cpu_mode := "kernel";
        or
            \* ---- scheduler critical section (SCHEDULER leaf)
            SchedAcq:
                await pf_active = "none";
                await sched_lock = "free";
                sched_lock := "main";
                holds_sched["main"] := TRUE;
            SchedWork:
                await pf_active = "none";
                skip;
            SchedRel:
                await pf_active = "none";
                sched_lock := "free";
                holds_sched["main"] := FALSE;
        or
            \* ---- VMA_TABLE leaf (add/cleanup/record)
            VmaAcq:
                await pf_active = "none";
                await vma_lock = "free";
                vma_lock := "main";
                holds_vma["main"] := TRUE;
            VmaWork:
                await pf_active = "none";
                skip;
            VmaRel:
                await pf_active = "none";
                vma_lock := "free";
                holds_vma["main"] := FALSE;
        or
            \* ---- ipc::share_memory: IPC -> FRAME_ALLOCATOR (nested,
            \* LOCK_ORDER.md nesting map)
            IpcAcq:
                await pf_active = "none";
                await ipc_lock = "free";
                ipc_lock := "main";
                holds_ipc["main"] := TRUE;
            IpcFrameAcq:
                await pf_active = "none";
                await frame_lock = "free";
                frame_lock := "main";
                holds_frame["main"] := TRUE;
            IpcFrameWork:
                await pf_active = "none";
                skip;
            IpcFrameRel:
                await pf_active = "none";
                frame_lock := "free";
                holds_frame["main"] := FALSE;
            IpcRel:
                await pf_active = "none";
                ipc_lock := "free";
                holds_ipc["main"] := FALSE;
        or
            \* ---- paging::map_page: PAGE_TABLE -> PT_FRAME_ALLOCATOR
            \* (nested, LOCK_ORDER.md nesting map)
            PtAcq:
                await pf_active = "none";
                await page_table_lock = "free";
                page_table_lock := "main";
                holds_ptm["main"] := TRUE;
            PtFrameAcq:
                await pf_active = "none";
                await pt_frame_lock = "free";
                pt_frame_lock := "main";
                holds_pt["main"] := TRUE;
            PtFrameWork:
                await pf_active = "none";
                skip;
            PtFrameRel:
                await pf_active = "none";
                pt_frame_lock := "free";
                holds_pt["main"] := FALSE;
            PtRel:
                await pf_active = "none";
                page_table_lock := "free";
                holds_ptm["main"] := FALSE;
        end either;
    end while;
end process;

\* ================================================================
\* OTHERCPU — the sibling CPU: the P2 counterpart. Never frozen
\* (this CPU's pf cannot interrupt it). Runs only the nesting
\* shapes of LOCK_ORDER.md's map: its SCHEDULER/VMA sections are
\* leaves, and the only holds-across-a-wait are IPC (awaiting
\* FRAME) and PAGE_TABLE (awaiting PT_FRAME) — neither of which
\* the handler ever spins on, so no holder-across-a-block can
\* delay a handler spin.
\* ================================================================

fair process othercpu = "othercpu"
begin
OtherLoop:
    while TRUE do
        either
            OSchedAcq:
                await sched_lock = "free";
                sched_lock := "othercpu";
                holds_sched["othercpu"] := TRUE;
            OSchedWork:
                skip;
            OSchedRel:
                sched_lock := "free";
                holds_sched["othercpu"] := FALSE;
        or
            OVmaAcq:
                await vma_lock = "free";
                vma_lock := "othercpu";
                holds_vma["othercpu"] := TRUE;
            OVmaWork:
                skip;
            OVmaRel:
                vma_lock := "free";
                holds_vma["othercpu"] := FALSE;
        or
            OIpcAcq:
                await ipc_lock = "free";
                ipc_lock := "othercpu";
                holds_ipc["othercpu"] := TRUE;
            OIpcFrameAcq:
                await frame_lock = "free";
                frame_lock := "othercpu";
                holds_frame["othercpu"] := TRUE;
            OIpcFrameWork:
                skip;
            OIpcFrameRel:
                frame_lock := "free";
                holds_frame["othercpu"] := FALSE;
            OIpcRel:
                ipc_lock := "free";
                holds_ipc["othercpu"] := FALSE;
        or
            OPtAcq:
                await page_table_lock = "free";
                page_table_lock := "othercpu";
                holds_ptm["othercpu"] := TRUE;
            OPtFrameAcq:
                await pt_frame_lock = "free";
                pt_frame_lock := "othercpu";
                holds_pt["othercpu"] := TRUE;
            OPtFrameWork:
                skip;
            OPtFrameRel:
                pt_frame_lock := "free";
                holds_pt["othercpu"] := FALSE;
            OPtRel:
                page_table_lock := "free";
                holds_ptm["othercpu"] := FALSE;
        end either;
    end while;
end process;

\* ================================================================
\* PAGE_FAULT — the interrupt on this CPU. Fires, freezes the
\* interrupted context (IF=0 on IST1), runs the SYNTHOS-078
\* handler chain, unfreezes (IRET) or diverges (kill tail) or
\* halts (kernel-fault panic).
\* ================================================================

fair process pagefault = "pf"
begin
PFLoop:
    while TRUE do
        \* The fault fires: freezes the current context; from_user is
        \* its identity (interrupts.rs:647-649). The await models
        \* IF=0-in-handler: no nested faults on this CPU.
        PFFire:
            await pf_active = "none";
            pf_active := cpu_mode;
        \* interrupts.rs:607-642 — the debug-log diagnostic, LOCK-FREE
        \* since #10: it reads the per-CPU current slot
        \* (per_cpu::current_pid, GS:[32]; maintained at the single
        \* switch-in funnel perform_context_switch, scheduler.rs:2714)
        \* instead of spinning on the scheduler lock — the lock
        \* protects the struct, not this CPU's slot, so a plain read
        \* cannot face a frozen holder. PRE-#10 this site spun on
        \* try_current() BEFORE the from_user gate; the
        \* PageFaultLocking-debug-negative.cfg witness VIOLATED
        \* NoFrozenHolderSpin here (depth 6) and now runs green —
        \* the violation clearing at THIS site is the fix's proof.
        \* The steps remain (the diagnostic is compiled in and runs
        \* under DebugLog=TRUE) but touch no lock: both builds are
        \* lock-protocol-identical now, which IS the fix's semantic
        \* content. If a future change makes the pre-gate
        \* diagnostic take a lock again, re-model the acquisition
        \* here and re-add the PFDebug disjunct to FrozenSpinHazard
        \* — the witness cfg reddens at this site again.
        PFDebug:
            if DebugLog then
                skip;
            end if;
        PFDebugRel:
            if DebugLog then
                skip;
            end if;
        \* interrupts.rs:651 — the gate. kernel-mode fault: panic
        \* (absorbing halt, interrupts.rs:745-751). Unguarded deletes
        \* the gate and runs the spin path against kernel contexts.
        PFModeGate:
            if pf_active # "user" then
                if Unguarded then
                    goto PFSchedAcq;
                else
                    halted := TRUE;
                    goto PFHalt;
                end if;
            end if;
        \* interrupts.rs:664 — scheduler::current() spins.
        PFSchedAcq:
            await sched_lock = "free";
            sched_lock := "pf";
            holds_sched["pf"] := TRUE;
        PFSchedHeld:
            skip;
        PFSchedRel:
            sched_lock := "free";
            holds_sched["pf"] := FALSE;
        \* interrupts.rs:666 / vma.rs:186 — find_vma spins.
        PFVmaAcq:
            await vma_lock = "free";
            vma_lock := "pf";
            holds_vma["pf"] := TRUE;
        PFVmaHeld:
            skip;
        PFVmaRel:
            vma_lock := "free";
            holds_vma["pf"] := FALSE;
        \* interrupts.rs:668-674 — the vma_type match: Stack|Anonymous
        \* demand-pages; no VMA or another type takes the kill tail.
        PFVmaMatch:
            either
                PFFrameAcq:
                    \* interrupts.rs:777 / memory.rs:356 — allocate_frame
                    \* spins; the guard drops at return (sequential
                    \* w.r.t. the map — NOT nested).
                    await frame_lock = "free";
                    frame_lock := "pf";
                    holds_frame["pf"] := TRUE;
                PFFrameHeld:
                    skip;
                PFFrameRel:
                    frame_lock := "free";
                    holds_frame["pf"] := FALSE;
                PFMapAcq:
                    \* interrupts.rs:796 -> CatalystFrameAllocator ->
                    \* memory.rs:901 allocate_pt_frame spins. The only
                    \* lock inside map_page_current_cr3 — the PAGE_TABLE
                    \* mutex is never taken on this path (paging.rs:717
                    \* walks the active CR3).
                    await pt_frame_lock = "free";
                    pt_frame_lock := "pf";
                    holds_pt["pf"] := TRUE;
                PFMapHeld:
                    skip;
                PFMapRel:
                    pt_frame_lock := "free";
                    holds_pt["pf"] := FALSE;
                PFRecordAcq:
                    \* interrupts.rs:809 / vma.rs:209 — record_mapped_page
                    \* spins (second VMA_TABLE acquisition).
                    await vma_lock = "free";
                    vma_lock := "pf";
                    holds_vma["pf"] := TRUE;
                PFRecordHeld:
                    skip;
                PFRecordRel:
                    vma_lock := "free";
                    holds_vma["pf"] := FALSE;
                PFIret:
                    \* interrupts.rs:670-672 — isr_exit + IRET: unfreeze.
                    \* (demand_page failure exits coarsened here too —
                    \* they reach the kill tail lock-free, same as
                    \* PFKill below.)
                    pf_active := "none";
            or
                PFKill:
                    \* The kill tail (coarsened): interrupts.rs:676-740.
                    \* Never returns in the code (context switch); the
                    \* model resumes main's loop as the fresh context.
                    pf_active := "none";
            end either;
    end while;
PFHalt:
    \* The kernel-fault panic (interrupts.rs:751) — absorbing stutter.
    while TRUE do
        HaltStep:
            skip;
    end while;
end process;

end algorithm; *)

\* BEGIN TRANSLATION (chksum(pcal) = "none")
VARIABLES pc, sched_lock, vma_lock, frame_lock, pt_frame_lock, ipc_lock, 
          page_table_lock, holds_sched, holds_vma, holds_frame, holds_pt, 
          holds_ipc, holds_ptm, cpu_mode, pf_active, halted

vars == << pc, sched_lock, vma_lock, frame_lock, pt_frame_lock, ipc_lock, 
           page_table_lock, holds_sched, holds_vma, holds_frame, holds_pt, 
           holds_ipc, holds_ptm, cpu_mode, pf_active, halted >>

ProcSet == {"main"} \cup {"othercpu"} \cup {"pf"}

Init == (* Global variables *)
        /\ sched_lock = "free"
        /\ vma_lock = "free"
        /\ frame_lock = "free"
        /\ pt_frame_lock = "free"
        /\ ipc_lock = "free"
        /\ page_table_lock = "free"
        /\ holds_sched = [c \in Ctx |-> FALSE]
        /\ holds_vma = [c \in Ctx |-> FALSE]
        /\ holds_frame = [c \in Ctx |-> FALSE]
        /\ holds_pt = [c \in Ctx |-> FALSE]
        /\ holds_ipc = [c \in Ctx |-> FALSE]
        /\ holds_ptm = [c \in Ctx |-> FALSE]
        /\ cpu_mode = "kernel"
        /\ pf_active = "none"
        /\ halted = FALSE
        /\ pc = [self \in ProcSet |-> CASE self = "main" -> "MainLoop"
                                        [] self = "othercpu" -> "OtherLoop"
                                        [] self = "pf" -> "PFLoop"]

MainLoop == /\ pc["main"] = "MainLoop"
            /\ \/ /\ pc' = [pc EXCEPT !["main"] = "UserIret"]
               \/ /\ pc' = [pc EXCEPT !["main"] = "SchedAcq"]
               \/ /\ pc' = [pc EXCEPT !["main"] = "VmaAcq"]
               \/ /\ pc' = [pc EXCEPT !["main"] = "IpcAcq"]
               \/ /\ pc' = [pc EXCEPT !["main"] = "PtAcq"]
            /\ UNCHANGED << sched_lock, vma_lock, frame_lock, pt_frame_lock, 
                            ipc_lock, page_table_lock, holds_sched, holds_vma, 
                            holds_frame, holds_pt, holds_ipc, holds_ptm, 
                            cpu_mode, pf_active, halted >>

UserIret == /\ pc["main"] = "UserIret"
            /\ pf_active = "none"
            /\ cpu_mode' = "user"
            /\ pc' = [pc EXCEPT !["main"] = "UserRun"]
            /\ UNCHANGED << sched_lock, vma_lock, frame_lock, pt_frame_lock, 
                            ipc_lock, page_table_lock, holds_sched, holds_vma, 
                            holds_frame, holds_pt, holds_ipc, holds_ptm, 
                            pf_active, halted >>

UserRun == /\ pc["main"] = "UserRun"
           /\ pf_active = "none"
           /\ TRUE
           /\ cpu_mode' = "kernel"
           /\ pc' = [pc EXCEPT !["main"] = "MainLoop"]
           /\ UNCHANGED << sched_lock, vma_lock, frame_lock, pt_frame_lock, 
                           ipc_lock, page_table_lock, holds_sched, holds_vma, 
                           holds_frame, holds_pt, holds_ipc, holds_ptm, 
                           pf_active, halted >>

SchedAcq == /\ pc["main"] = "SchedAcq"
            /\ pf_active = "none"
            /\ sched_lock = "free"
            /\ sched_lock' = "main"
            /\ holds_sched' = [holds_sched EXCEPT !["main"] = TRUE]
            /\ pc' = [pc EXCEPT !["main"] = "SchedWork"]
            /\ UNCHANGED << vma_lock, frame_lock, pt_frame_lock, ipc_lock, 
                            page_table_lock, holds_vma, holds_frame, holds_pt, 
                            holds_ipc, holds_ptm, cpu_mode, pf_active, halted >>

SchedWork == /\ pc["main"] = "SchedWork"
             /\ pf_active = "none"
             /\ TRUE
             /\ pc' = [pc EXCEPT !["main"] = "SchedRel"]
             /\ UNCHANGED << sched_lock, vma_lock, frame_lock, pt_frame_lock, 
                             ipc_lock, page_table_lock, holds_sched, holds_vma, 
                             holds_frame, holds_pt, holds_ipc, holds_ptm, 
                             cpu_mode, pf_active, halted >>

SchedRel == /\ pc["main"] = "SchedRel"
            /\ pf_active = "none"
            /\ sched_lock' = "free"
            /\ holds_sched' = [holds_sched EXCEPT !["main"] = FALSE]
            /\ pc' = [pc EXCEPT !["main"] = "MainLoop"]
            /\ UNCHANGED << vma_lock, frame_lock, pt_frame_lock, ipc_lock, 
                            page_table_lock, holds_vma, holds_frame, holds_pt, 
                            holds_ipc, holds_ptm, cpu_mode, pf_active, halted >>

VmaAcq == /\ pc["main"] = "VmaAcq"
          /\ pf_active = "none"
          /\ vma_lock = "free"
          /\ vma_lock' = "main"
          /\ holds_vma' = [holds_vma EXCEPT !["main"] = TRUE]
          /\ pc' = [pc EXCEPT !["main"] = "VmaWork"]
          /\ UNCHANGED << sched_lock, frame_lock, pt_frame_lock, ipc_lock, 
                          page_table_lock, holds_sched, holds_frame, holds_pt, 
                          holds_ipc, holds_ptm, cpu_mode, pf_active, halted >>

VmaWork == /\ pc["main"] = "VmaWork"
           /\ pf_active = "none"
           /\ TRUE
           /\ pc' = [pc EXCEPT !["main"] = "VmaRel"]
           /\ UNCHANGED << sched_lock, vma_lock, frame_lock, pt_frame_lock, 
                           ipc_lock, page_table_lock, holds_sched, holds_vma, 
                           holds_frame, holds_pt, holds_ipc, holds_ptm, 
                           cpu_mode, pf_active, halted >>

VmaRel == /\ pc["main"] = "VmaRel"
          /\ pf_active = "none"
          /\ vma_lock' = "free"
          /\ holds_vma' = [holds_vma EXCEPT !["main"] = FALSE]
          /\ pc' = [pc EXCEPT !["main"] = "MainLoop"]
          /\ UNCHANGED << sched_lock, frame_lock, pt_frame_lock, ipc_lock, 
                          page_table_lock, holds_sched, holds_frame, holds_pt, 
                          holds_ipc, holds_ptm, cpu_mode, pf_active, halted >>

IpcAcq == /\ pc["main"] = "IpcAcq"
          /\ pf_active = "none"
          /\ ipc_lock = "free"
          /\ ipc_lock' = "main"
          /\ holds_ipc' = [holds_ipc EXCEPT !["main"] = TRUE]
          /\ pc' = [pc EXCEPT !["main"] = "IpcFrameAcq"]
          /\ UNCHANGED << sched_lock, vma_lock, frame_lock, pt_frame_lock, 
                          page_table_lock, holds_sched, holds_vma, holds_frame, 
                          holds_pt, holds_ptm, cpu_mode, pf_active, halted >>

IpcFrameAcq == /\ pc["main"] = "IpcFrameAcq"
               /\ pf_active = "none"
               /\ frame_lock = "free"
               /\ frame_lock' = "main"
               /\ holds_frame' = [holds_frame EXCEPT !["main"] = TRUE]
               /\ pc' = [pc EXCEPT !["main"] = "IpcFrameWork"]
               /\ UNCHANGED << sched_lock, vma_lock, pt_frame_lock, ipc_lock, 
                               page_table_lock, holds_sched, holds_vma, 
                               holds_pt, holds_ipc, holds_ptm, cpu_mode, 
                               pf_active, halted >>

IpcFrameWork == /\ pc["main"] = "IpcFrameWork"
                /\ pf_active = "none"
                /\ TRUE
                /\ pc' = [pc EXCEPT !["main"] = "IpcFrameRel"]
                /\ UNCHANGED << sched_lock, vma_lock, frame_lock, 
                                pt_frame_lock, ipc_lock, page_table_lock, 
                                holds_sched, holds_vma, holds_frame, holds_pt, 
                                holds_ipc, holds_ptm, cpu_mode, pf_active, 
                                halted >>

IpcFrameRel == /\ pc["main"] = "IpcFrameRel"
               /\ pf_active = "none"
               /\ frame_lock' = "free"
               /\ holds_frame' = [holds_frame EXCEPT !["main"] = FALSE]
               /\ pc' = [pc EXCEPT !["main"] = "IpcRel"]
               /\ UNCHANGED << sched_lock, vma_lock, pt_frame_lock, ipc_lock, 
                               page_table_lock, holds_sched, holds_vma, 
                               holds_pt, holds_ipc, holds_ptm, cpu_mode, 
                               pf_active, halted >>

IpcRel == /\ pc["main"] = "IpcRel"
          /\ pf_active = "none"
          /\ ipc_lock' = "free"
          /\ holds_ipc' = [holds_ipc EXCEPT !["main"] = FALSE]
          /\ pc' = [pc EXCEPT !["main"] = "MainLoop"]
          /\ UNCHANGED << sched_lock, vma_lock, frame_lock, pt_frame_lock, 
                          page_table_lock, holds_sched, holds_vma, holds_frame, 
                          holds_pt, holds_ptm, cpu_mode, pf_active, halted >>

PtAcq == /\ pc["main"] = "PtAcq"
         /\ pf_active = "none"
         /\ page_table_lock = "free"
         /\ page_table_lock' = "main"
         /\ holds_ptm' = [holds_ptm EXCEPT !["main"] = TRUE]
         /\ pc' = [pc EXCEPT !["main"] = "PtFrameAcq"]
         /\ UNCHANGED << sched_lock, vma_lock, frame_lock, pt_frame_lock, 
                         ipc_lock, holds_sched, holds_vma, holds_frame, 
                         holds_pt, holds_ipc, cpu_mode, pf_active, halted >>

PtFrameAcq == /\ pc["main"] = "PtFrameAcq"
              /\ pf_active = "none"
              /\ pt_frame_lock = "free"
              /\ pt_frame_lock' = "main"
              /\ holds_pt' = [holds_pt EXCEPT !["main"] = TRUE]
              /\ pc' = [pc EXCEPT !["main"] = "PtFrameWork"]
              /\ UNCHANGED << sched_lock, vma_lock, frame_lock, ipc_lock, 
                              page_table_lock, holds_sched, holds_vma, 
                              holds_frame, holds_ipc, holds_ptm, cpu_mode, 
                              pf_active, halted >>

PtFrameWork == /\ pc["main"] = "PtFrameWork"
               /\ pf_active = "none"
               /\ TRUE
               /\ pc' = [pc EXCEPT !["main"] = "PtFrameRel"]
               /\ UNCHANGED << sched_lock, vma_lock, frame_lock, pt_frame_lock, 
                               ipc_lock, page_table_lock, holds_sched, 
                               holds_vma, holds_frame, holds_pt, holds_ipc, 
                               holds_ptm, cpu_mode, pf_active, halted >>

PtFrameRel == /\ pc["main"] = "PtFrameRel"
              /\ pf_active = "none"
              /\ pt_frame_lock' = "free"
              /\ holds_pt' = [holds_pt EXCEPT !["main"] = FALSE]
              /\ pc' = [pc EXCEPT !["main"] = "PtRel"]
              /\ UNCHANGED << sched_lock, vma_lock, frame_lock, ipc_lock, 
                              page_table_lock, holds_sched, holds_vma, 
                              holds_frame, holds_ipc, holds_ptm, cpu_mode, 
                              pf_active, halted >>

PtRel == /\ pc["main"] = "PtRel"
         /\ pf_active = "none"
         /\ page_table_lock' = "free"
         /\ holds_ptm' = [holds_ptm EXCEPT !["main"] = FALSE]
         /\ pc' = [pc EXCEPT !["main"] = "MainLoop"]
         /\ UNCHANGED << sched_lock, vma_lock, frame_lock, pt_frame_lock, 
                         ipc_lock, holds_sched, holds_vma, holds_frame, 
                         holds_pt, holds_ipc, cpu_mode, pf_active, halted >>

main == MainLoop \/ UserIret \/ UserRun \/ SchedAcq \/ SchedWork
           \/ SchedRel \/ VmaAcq \/ VmaWork \/ VmaRel \/ IpcAcq
           \/ IpcFrameAcq \/ IpcFrameWork \/ IpcFrameRel \/ IpcRel \/ PtAcq
           \/ PtFrameAcq \/ PtFrameWork \/ PtFrameRel \/ PtRel

OtherLoop == /\ pc["othercpu"] = "OtherLoop"
             /\ \/ /\ pc' = [pc EXCEPT !["othercpu"] = "OSchedAcq"]
                \/ /\ pc' = [pc EXCEPT !["othercpu"] = "OVmaAcq"]
                \/ /\ pc' = [pc EXCEPT !["othercpu"] = "OIpcAcq"]
                \/ /\ pc' = [pc EXCEPT !["othercpu"] = "OPtAcq"]
             /\ UNCHANGED << sched_lock, vma_lock, frame_lock, pt_frame_lock, 
                             ipc_lock, page_table_lock, holds_sched, holds_vma, 
                             holds_frame, holds_pt, holds_ipc, holds_ptm, 
                             cpu_mode, pf_active, halted >>

OSchedAcq == /\ pc["othercpu"] = "OSchedAcq"
             /\ sched_lock = "free"
             /\ sched_lock' = "othercpu"
             /\ holds_sched' = [holds_sched EXCEPT !["othercpu"] = TRUE]
             /\ pc' = [pc EXCEPT !["othercpu"] = "OSchedWork"]
             /\ UNCHANGED << vma_lock, frame_lock, pt_frame_lock, ipc_lock, 
                             page_table_lock, holds_vma, holds_frame, holds_pt, 
                             holds_ipc, holds_ptm, cpu_mode, pf_active, halted >>

OSchedWork == /\ pc["othercpu"] = "OSchedWork"
              /\ TRUE
              /\ pc' = [pc EXCEPT !["othercpu"] = "OSchedRel"]
              /\ UNCHANGED << sched_lock, vma_lock, frame_lock, pt_frame_lock, 
                              ipc_lock, page_table_lock, holds_sched, 
                              holds_vma, holds_frame, holds_pt, holds_ipc, 
                              holds_ptm, cpu_mode, pf_active, halted >>

OSchedRel == /\ pc["othercpu"] = "OSchedRel"
             /\ sched_lock' = "free"
             /\ holds_sched' = [holds_sched EXCEPT !["othercpu"] = FALSE]
             /\ pc' = [pc EXCEPT !["othercpu"] = "OtherLoop"]
             /\ UNCHANGED << vma_lock, frame_lock, pt_frame_lock, ipc_lock, 
                             page_table_lock, holds_vma, holds_frame, holds_pt, 
                             holds_ipc, holds_ptm, cpu_mode, pf_active, halted >>

OVmaAcq == /\ pc["othercpu"] = "OVmaAcq"
           /\ vma_lock = "free"
           /\ vma_lock' = "othercpu"
           /\ holds_vma' = [holds_vma EXCEPT !["othercpu"] = TRUE]
           /\ pc' = [pc EXCEPT !["othercpu"] = "OVmaWork"]
           /\ UNCHANGED << sched_lock, frame_lock, pt_frame_lock, ipc_lock, 
                           page_table_lock, holds_sched, holds_frame, holds_pt, 
                           holds_ipc, holds_ptm, cpu_mode, pf_active, halted >>

OVmaWork == /\ pc["othercpu"] = "OVmaWork"
            /\ TRUE
            /\ pc' = [pc EXCEPT !["othercpu"] = "OVmaRel"]
            /\ UNCHANGED << sched_lock, vma_lock, frame_lock, pt_frame_lock, 
                            ipc_lock, page_table_lock, holds_sched, holds_vma, 
                            holds_frame, holds_pt, holds_ipc, holds_ptm, 
                            cpu_mode, pf_active, halted >>

OVmaRel == /\ pc["othercpu"] = "OVmaRel"
           /\ vma_lock' = "free"
           /\ holds_vma' = [holds_vma EXCEPT !["othercpu"] = FALSE]
           /\ pc' = [pc EXCEPT !["othercpu"] = "OtherLoop"]
           /\ UNCHANGED << sched_lock, frame_lock, pt_frame_lock, ipc_lock, 
                           page_table_lock, holds_sched, holds_frame, holds_pt, 
                           holds_ipc, holds_ptm, cpu_mode, pf_active, halted >>

OIpcAcq == /\ pc["othercpu"] = "OIpcAcq"
           /\ ipc_lock = "free"
           /\ ipc_lock' = "othercpu"
           /\ holds_ipc' = [holds_ipc EXCEPT !["othercpu"] = TRUE]
           /\ pc' = [pc EXCEPT !["othercpu"] = "OIpcFrameAcq"]
           /\ UNCHANGED << sched_lock, vma_lock, frame_lock, pt_frame_lock, 
                           page_table_lock, holds_sched, holds_vma, 
                           holds_frame, holds_pt, holds_ptm, cpu_mode, 
                           pf_active, halted >>

OIpcFrameAcq == /\ pc["othercpu"] = "OIpcFrameAcq"
                /\ frame_lock = "free"
                /\ frame_lock' = "othercpu"
                /\ holds_frame' = [holds_frame EXCEPT !["othercpu"] = TRUE]
                /\ pc' = [pc EXCEPT !["othercpu"] = "OIpcFrameWork"]
                /\ UNCHANGED << sched_lock, vma_lock, pt_frame_lock, ipc_lock, 
                                page_table_lock, holds_sched, holds_vma, 
                                holds_pt, holds_ipc, holds_ptm, cpu_mode, 
                                pf_active, halted >>

OIpcFrameWork == /\ pc["othercpu"] = "OIpcFrameWork"
                 /\ TRUE
                 /\ pc' = [pc EXCEPT !["othercpu"] = "OIpcFrameRel"]
                 /\ UNCHANGED << sched_lock, vma_lock, frame_lock, 
                                 pt_frame_lock, ipc_lock, page_table_lock, 
                                 holds_sched, holds_vma, holds_frame, holds_pt, 
                                 holds_ipc, holds_ptm, cpu_mode, pf_active, 
                                 halted >>

OIpcFrameRel == /\ pc["othercpu"] = "OIpcFrameRel"
                /\ frame_lock' = "free"
                /\ holds_frame' = [holds_frame EXCEPT !["othercpu"] = FALSE]
                /\ pc' = [pc EXCEPT !["othercpu"] = "OIpcRel"]
                /\ UNCHANGED << sched_lock, vma_lock, pt_frame_lock, ipc_lock, 
                                page_table_lock, holds_sched, holds_vma, 
                                holds_pt, holds_ipc, holds_ptm, cpu_mode, 
                                pf_active, halted >>

OIpcRel == /\ pc["othercpu"] = "OIpcRel"
           /\ ipc_lock' = "free"
           /\ holds_ipc' = [holds_ipc EXCEPT !["othercpu"] = FALSE]
           /\ pc' = [pc EXCEPT !["othercpu"] = "OtherLoop"]
           /\ UNCHANGED << sched_lock, vma_lock, frame_lock, pt_frame_lock, 
                           page_table_lock, holds_sched, holds_vma, 
                           holds_frame, holds_pt, holds_ptm, cpu_mode, 
                           pf_active, halted >>

OPtAcq == /\ pc["othercpu"] = "OPtAcq"
          /\ page_table_lock = "free"
          /\ page_table_lock' = "othercpu"
          /\ holds_ptm' = [holds_ptm EXCEPT !["othercpu"] = TRUE]
          /\ pc' = [pc EXCEPT !["othercpu"] = "OPtFrameAcq"]
          /\ UNCHANGED << sched_lock, vma_lock, frame_lock, pt_frame_lock, 
                          ipc_lock, holds_sched, holds_vma, holds_frame, 
                          holds_pt, holds_ipc, cpu_mode, pf_active, halted >>

OPtFrameAcq == /\ pc["othercpu"] = "OPtFrameAcq"
               /\ pt_frame_lock = "free"
               /\ pt_frame_lock' = "othercpu"
               /\ holds_pt' = [holds_pt EXCEPT !["othercpu"] = TRUE]
               /\ pc' = [pc EXCEPT !["othercpu"] = "OPtFrameWork"]
               /\ UNCHANGED << sched_lock, vma_lock, frame_lock, ipc_lock, 
                               page_table_lock, holds_sched, holds_vma, 
                               holds_frame, holds_ipc, holds_ptm, cpu_mode, 
                               pf_active, halted >>

OPtFrameWork == /\ pc["othercpu"] = "OPtFrameWork"
                /\ TRUE
                /\ pc' = [pc EXCEPT !["othercpu"] = "OPtFrameRel"]
                /\ UNCHANGED << sched_lock, vma_lock, frame_lock, 
                                pt_frame_lock, ipc_lock, page_table_lock, 
                                holds_sched, holds_vma, holds_frame, holds_pt, 
                                holds_ipc, holds_ptm, cpu_mode, pf_active, 
                                halted >>

OPtFrameRel == /\ pc["othercpu"] = "OPtFrameRel"
               /\ pt_frame_lock' = "free"
               /\ holds_pt' = [holds_pt EXCEPT !["othercpu"] = FALSE]
               /\ pc' = [pc EXCEPT !["othercpu"] = "OPtRel"]
               /\ UNCHANGED << sched_lock, vma_lock, frame_lock, ipc_lock, 
                               page_table_lock, holds_sched, holds_vma, 
                               holds_frame, holds_ipc, holds_ptm, cpu_mode, 
                               pf_active, halted >>

OPtRel == /\ pc["othercpu"] = "OPtRel"
          /\ page_table_lock' = "free"
          /\ holds_ptm' = [holds_ptm EXCEPT !["othercpu"] = FALSE]
          /\ pc' = [pc EXCEPT !["othercpu"] = "OtherLoop"]
          /\ UNCHANGED << sched_lock, vma_lock, frame_lock, pt_frame_lock, 
                          ipc_lock, holds_sched, holds_vma, holds_frame, 
                          holds_pt, holds_ipc, cpu_mode, pf_active, halted >>

othercpu == OtherLoop \/ OSchedAcq \/ OSchedWork \/ OSchedRel \/ OVmaAcq
               \/ OVmaWork \/ OVmaRel \/ OIpcAcq \/ OIpcFrameAcq
               \/ OIpcFrameWork \/ OIpcFrameRel \/ OIpcRel \/ OPtAcq
               \/ OPtFrameAcq \/ OPtFrameWork \/ OPtFrameRel \/ OPtRel

PFLoop == /\ pc["pf"] = "PFLoop"
          /\ pc' = [pc EXCEPT !["pf"] = "PFFire"]
          /\ UNCHANGED << sched_lock, vma_lock, frame_lock, pt_frame_lock, 
                          ipc_lock, page_table_lock, holds_sched, holds_vma, 
                          holds_frame, holds_pt, holds_ipc, holds_ptm, 
                          cpu_mode, pf_active, halted >>

PFFire == /\ pc["pf"] = "PFFire"
          /\ pf_active = "none"
          /\ pf_active' = cpu_mode
          /\ pc' = [pc EXCEPT !["pf"] = "PFDebug"]
          /\ UNCHANGED << sched_lock, vma_lock, frame_lock, pt_frame_lock, 
                          ipc_lock, page_table_lock, holds_sched, holds_vma, 
                          holds_frame, holds_pt, holds_ipc, holds_ptm, 
                          cpu_mode, halted >>

PFDebug == /\ pc["pf"] = "PFDebug"
           /\ IF DebugLog
                 THEN /\ TRUE
                 ELSE /\ TRUE
           /\ pc' = [pc EXCEPT !["pf"] = "PFDebugRel"]
           /\ UNCHANGED << sched_lock, vma_lock, frame_lock, pt_frame_lock, 
                           ipc_lock, page_table_lock, holds_sched, holds_vma, 
                           holds_frame, holds_pt, holds_ipc, holds_ptm, 
                           cpu_mode, pf_active, halted >>

PFDebugRel == /\ pc["pf"] = "PFDebugRel"
              /\ IF DebugLog
                    THEN /\ TRUE
                    ELSE /\ TRUE
              /\ pc' = [pc EXCEPT !["pf"] = "PFModeGate"]
              /\ UNCHANGED << sched_lock, vma_lock, frame_lock, pt_frame_lock, 
                              ipc_lock, page_table_lock, holds_sched, 
                              holds_vma, holds_frame, holds_pt, holds_ipc, 
                              holds_ptm, cpu_mode, pf_active, halted >>

PFModeGate == /\ pc["pf"] = "PFModeGate"
              /\ IF pf_active # "user"
                    THEN /\ IF Unguarded
                               THEN /\ pc' = [pc EXCEPT !["pf"] = "PFSchedAcq"]
                                    /\ UNCHANGED halted
                               ELSE /\ halted' = TRUE
                                    /\ pc' = [pc EXCEPT !["pf"] = "PFHalt"]
                    ELSE /\ pc' = [pc EXCEPT !["pf"] = "PFSchedAcq"]
                         /\ UNCHANGED halted
              /\ UNCHANGED << sched_lock, vma_lock, frame_lock, pt_frame_lock, 
                              ipc_lock, page_table_lock, holds_sched, 
                              holds_vma, holds_frame, holds_pt, holds_ipc, 
                              holds_ptm, cpu_mode, pf_active >>

PFSchedAcq == /\ pc["pf"] = "PFSchedAcq"
              /\ sched_lock = "free"
              /\ sched_lock' = "pf"
              /\ holds_sched' = [holds_sched EXCEPT !["pf"] = TRUE]
              /\ pc' = [pc EXCEPT !["pf"] = "PFSchedHeld"]
              /\ UNCHANGED << vma_lock, frame_lock, pt_frame_lock, ipc_lock, 
                              page_table_lock, holds_vma, holds_frame, 
                              holds_pt, holds_ipc, holds_ptm, cpu_mode, 
                              pf_active, halted >>

PFSchedHeld == /\ pc["pf"] = "PFSchedHeld"
               /\ TRUE
               /\ pc' = [pc EXCEPT !["pf"] = "PFSchedRel"]
               /\ UNCHANGED << sched_lock, vma_lock, frame_lock, pt_frame_lock, 
                               ipc_lock, page_table_lock, holds_sched, 
                               holds_vma, holds_frame, holds_pt, holds_ipc, 
                               holds_ptm, cpu_mode, pf_active, halted >>

PFSchedRel == /\ pc["pf"] = "PFSchedRel"
              /\ sched_lock' = "free"
              /\ holds_sched' = [holds_sched EXCEPT !["pf"] = FALSE]
              /\ pc' = [pc EXCEPT !["pf"] = "PFVmaAcq"]
              /\ UNCHANGED << vma_lock, frame_lock, pt_frame_lock, ipc_lock, 
                              page_table_lock, holds_vma, holds_frame, 
                              holds_pt, holds_ipc, holds_ptm, cpu_mode, 
                              pf_active, halted >>

PFVmaAcq == /\ pc["pf"] = "PFVmaAcq"
            /\ vma_lock = "free"
            /\ vma_lock' = "pf"
            /\ holds_vma' = [holds_vma EXCEPT !["pf"] = TRUE]
            /\ pc' = [pc EXCEPT !["pf"] = "PFVmaHeld"]
            /\ UNCHANGED << sched_lock, frame_lock, pt_frame_lock, ipc_lock, 
                            page_table_lock, holds_sched, holds_frame, 
                            holds_pt, holds_ipc, holds_ptm, cpu_mode, 
                            pf_active, halted >>

PFVmaHeld == /\ pc["pf"] = "PFVmaHeld"
             /\ TRUE
             /\ pc' = [pc EXCEPT !["pf"] = "PFVmaRel"]
             /\ UNCHANGED << sched_lock, vma_lock, frame_lock, pt_frame_lock, 
                             ipc_lock, page_table_lock, holds_sched, holds_vma, 
                             holds_frame, holds_pt, holds_ipc, holds_ptm, 
                             cpu_mode, pf_active, halted >>

PFVmaRel == /\ pc["pf"] = "PFVmaRel"
            /\ vma_lock' = "free"
            /\ holds_vma' = [holds_vma EXCEPT !["pf"] = FALSE]
            /\ pc' = [pc EXCEPT !["pf"] = "PFVmaMatch"]
            /\ UNCHANGED << sched_lock, frame_lock, pt_frame_lock, ipc_lock, 
                            page_table_lock, holds_sched, holds_frame, 
                            holds_pt, holds_ipc, holds_ptm, cpu_mode, 
                            pf_active, halted >>

PFVmaMatch == /\ pc["pf"] = "PFVmaMatch"
              /\ \/ /\ pc' = [pc EXCEPT !["pf"] = "PFFrameAcq"]
                 \/ /\ pc' = [pc EXCEPT !["pf"] = "PFKill"]
              /\ UNCHANGED << sched_lock, vma_lock, frame_lock, pt_frame_lock, 
                              ipc_lock, page_table_lock, holds_sched, 
                              holds_vma, holds_frame, holds_pt, holds_ipc, 
                              holds_ptm, cpu_mode, pf_active, halted >>

PFFrameAcq == /\ pc["pf"] = "PFFrameAcq"
              /\ frame_lock = "free"
              /\ frame_lock' = "pf"
              /\ holds_frame' = [holds_frame EXCEPT !["pf"] = TRUE]
              /\ pc' = [pc EXCEPT !["pf"] = "PFFrameHeld"]
              /\ UNCHANGED << sched_lock, vma_lock, pt_frame_lock, ipc_lock, 
                              page_table_lock, holds_sched, holds_vma, 
                              holds_pt, holds_ipc, holds_ptm, cpu_mode, 
                              pf_active, halted >>

PFFrameHeld == /\ pc["pf"] = "PFFrameHeld"
               /\ TRUE
               /\ pc' = [pc EXCEPT !["pf"] = "PFFrameRel"]
               /\ UNCHANGED << sched_lock, vma_lock, frame_lock, pt_frame_lock, 
                               ipc_lock, page_table_lock, holds_sched, 
                               holds_vma, holds_frame, holds_pt, holds_ipc, 
                               holds_ptm, cpu_mode, pf_active, halted >>

PFFrameRel == /\ pc["pf"] = "PFFrameRel"
              /\ frame_lock' = "free"
              /\ holds_frame' = [holds_frame EXCEPT !["pf"] = FALSE]
              /\ pc' = [pc EXCEPT !["pf"] = "PFMapAcq"]
              /\ UNCHANGED << sched_lock, vma_lock, pt_frame_lock, ipc_lock, 
                              page_table_lock, holds_sched, holds_vma, 
                              holds_pt, holds_ipc, holds_ptm, cpu_mode, 
                              pf_active, halted >>

PFMapAcq == /\ pc["pf"] = "PFMapAcq"
            /\ pt_frame_lock = "free"
            /\ pt_frame_lock' = "pf"
            /\ holds_pt' = [holds_pt EXCEPT !["pf"] = TRUE]
            /\ pc' = [pc EXCEPT !["pf"] = "PFMapHeld"]
            /\ UNCHANGED << sched_lock, vma_lock, frame_lock, ipc_lock, 
                            page_table_lock, holds_sched, holds_vma, 
                            holds_frame, holds_ipc, holds_ptm, cpu_mode, 
                            pf_active, halted >>

PFMapHeld == /\ pc["pf"] = "PFMapHeld"
             /\ TRUE
             /\ pc' = [pc EXCEPT !["pf"] = "PFMapRel"]
             /\ UNCHANGED << sched_lock, vma_lock, frame_lock, pt_frame_lock, 
                             ipc_lock, page_table_lock, holds_sched, holds_vma, 
                             holds_frame, holds_pt, holds_ipc, holds_ptm, 
                             cpu_mode, pf_active, halted >>

PFMapRel == /\ pc["pf"] = "PFMapRel"
            /\ pt_frame_lock' = "free"
            /\ holds_pt' = [holds_pt EXCEPT !["pf"] = FALSE]
            /\ pc' = [pc EXCEPT !["pf"] = "PFRecordAcq"]
            /\ UNCHANGED << sched_lock, vma_lock, frame_lock, ipc_lock, 
                            page_table_lock, holds_sched, holds_vma, 
                            holds_frame, holds_ipc, holds_ptm, cpu_mode, 
                            pf_active, halted >>

PFRecordAcq == /\ pc["pf"] = "PFRecordAcq"
               /\ vma_lock = "free"
               /\ vma_lock' = "pf"
               /\ holds_vma' = [holds_vma EXCEPT !["pf"] = TRUE]
               /\ pc' = [pc EXCEPT !["pf"] = "PFRecordHeld"]
               /\ UNCHANGED << sched_lock, frame_lock, pt_frame_lock, ipc_lock, 
                               page_table_lock, holds_sched, holds_frame, 
                               holds_pt, holds_ipc, holds_ptm, cpu_mode, 
                               pf_active, halted >>

PFRecordHeld == /\ pc["pf"] = "PFRecordHeld"
                /\ TRUE
                /\ pc' = [pc EXCEPT !["pf"] = "PFRecordRel"]
                /\ UNCHANGED << sched_lock, vma_lock, frame_lock, 
                                pt_frame_lock, ipc_lock, page_table_lock, 
                                holds_sched, holds_vma, holds_frame, holds_pt, 
                                holds_ipc, holds_ptm, cpu_mode, pf_active, 
                                halted >>

PFRecordRel == /\ pc["pf"] = "PFRecordRel"
               /\ vma_lock' = "free"
               /\ holds_vma' = [holds_vma EXCEPT !["pf"] = FALSE]
               /\ pc' = [pc EXCEPT !["pf"] = "PFIret"]
               /\ UNCHANGED << sched_lock, frame_lock, pt_frame_lock, ipc_lock, 
                               page_table_lock, holds_sched, holds_frame, 
                               holds_pt, holds_ipc, holds_ptm, cpu_mode, 
                               pf_active, halted >>

PFIret == /\ pc["pf"] = "PFIret"
          /\ pf_active' = "none"
          /\ pc' = [pc EXCEPT !["pf"] = "PFLoop"]
          /\ UNCHANGED << sched_lock, vma_lock, frame_lock, pt_frame_lock, 
                          ipc_lock, page_table_lock, holds_sched, holds_vma, 
                          holds_frame, holds_pt, holds_ipc, holds_ptm, 
                          cpu_mode, halted >>

PFKill == /\ pc["pf"] = "PFKill"
          /\ pf_active' = "none"
          /\ pc' = [pc EXCEPT !["pf"] = "PFLoop"]
          /\ UNCHANGED << sched_lock, vma_lock, frame_lock, pt_frame_lock, 
                          ipc_lock, page_table_lock, holds_sched, holds_vma, 
                          holds_frame, holds_pt, holds_ipc, holds_ptm, 
                          cpu_mode, halted >>

PFHalt == /\ pc["pf"] = "PFHalt"
          /\ pc' = [pc EXCEPT !["pf"] = "HaltStep"]
          /\ UNCHANGED << sched_lock, vma_lock, frame_lock, pt_frame_lock, 
                          ipc_lock, page_table_lock, holds_sched, holds_vma, 
                          holds_frame, holds_pt, holds_ipc, holds_ptm, 
                          cpu_mode, pf_active, halted >>

HaltStep == /\ pc["pf"] = "HaltStep"
            /\ TRUE
            /\ pc' = [pc EXCEPT !["pf"] = "PFHalt"]
            /\ UNCHANGED << sched_lock, vma_lock, frame_lock, pt_frame_lock, 
                            ipc_lock, page_table_lock, holds_sched, holds_vma, 
                            holds_frame, holds_pt, holds_ipc, holds_ptm, 
                            cpu_mode, pf_active, halted >>

pagefault == PFLoop \/ PFFire \/ PFDebug \/ PFDebugRel \/ PFModeGate
                \/ PFSchedAcq \/ PFSchedHeld \/ PFSchedRel \/ PFVmaAcq
                \/ PFVmaHeld \/ PFVmaRel \/ PFVmaMatch \/ PFFrameAcq
                \/ PFFrameHeld \/ PFFrameRel \/ PFMapAcq \/ PFMapHeld
                \/ PFMapRel \/ PFRecordAcq \/ PFRecordHeld \/ PFRecordRel
                \/ PFIret \/ PFKill \/ PFHalt \/ HaltStep

Next == main \/ othercpu \/ pagefault

Spec == /\ Init /\ [][Next]_vars
        /\ WF_vars(main)
        /\ WF_vars(othercpu)
        /\ WF_vars(pagefault)

\* END TRANSLATION

(***************************************************************************
 * SPEC OF RECORD — SpecSF.
 *
 * TLC's first liveness run found the flicker-starvation lasso: the
 * sibling can release-and-reacquire a spun lock forever, so the
 * handler's action is only INTERMITTENTLY enabled — weak fairness
 * (the PlusCal `fair process` default, WF_vars(pagefault)) does not
 * exclude a behavior where the spinner never wins a re-test. Spin
 * semantics — the handler keeps re-testing the lock until it wins —
 * is STRONG fairness: []<>ENABLED => <> action. That is the second
 * half of P2's consequence and an explicit model assumption about
 * the interconnect/sibling arbitration (the kernel's comment claims
 * "short leaf sections" guarantee release; the spinner winning a
 * re-test is the fairness rider). WF remains sufficient for main
 * and othercpu: every hold window the handler depends on ends in
 * an UNCONDITIONAL step, which weak fairness does force.
 *
 * The generated Spec (WF for all three processes) stays untouched
 * above; SpecSF is the derived spec the cfgs check.
 ***************************************************************************)

SpecSF == /\ Init /\ [][Next]_vars
          /\ WF_vars(main)
          /\ WF_vars(othercpu)
          /\ SF_vars(pagefault)

(***************************************************************************
 * INVARIANTS AND PROPERTIES — the premises made checkable.
 ***************************************************************************)

TypeOK ==
    /\ sched_lock \in LockHolders
    /\ vma_lock \in LockHolders
    /\ frame_lock \in LockHolders
    /\ pt_frame_lock \in LockHolders
    /\ ipc_lock \in {"free", "main", "othercpu"}
    /\ page_table_lock \in {"free", "main", "othercpu"}
    /\ cpu_mode \in {"user", "kernel"}
    /\ pf_active \in {"none", "user", "kernel"}
    /\ halted \in BOOLEAN
    /\ \A c \in Ctx :
          /\ holds_sched[c] \in BOOLEAN
          /\ holds_vma[c] \in BOOLEAN
          /\ holds_frame[c] \in BOOLEAN
          /\ holds_pt[c] \in BOOLEAN
          /\ holds_ipc[c] \in BOOLEAN
          /\ holds_ptm[c] \in BOOLEAN

\* The per-context hold flags track exactly that context's lock
\* ownership: every acquire/release updates the lock and its flag
\* in the same step. A violation means the model's bookkeeping
\* drifted from its lock state — the substrate every conclusion
\* below rests on (the 2026-12-30 round's PFSchedGot leak was
\* exactly this class of drift, in the OPP-4-era model).
HoldersConsistent ==
    \A c \in Ctx :
        /\ (sched_lock = c) <=> holds_sched[c]
        /\ (vma_lock = c) <=> holds_vma[c]
        /\ (frame_lock = c) <=> holds_frame[c]
        /\ (pt_frame_lock = c) <=> holds_pt[c]
        /\ (ipc_lock = c) <=> holds_ipc[c]
        /\ (page_table_lock = c) <=> holds_ptm[c]

\* P1's substrate: the kernel never returns to user mode holding a
\* lock. When cpu_mode = "user" the frozen-able context owns nothing,
\* so a user-mode fault's spins can only ever face cross-CPU holders
\* (P2's bounded ones) — this is the premise that makes the
\* SYNTHOS-078 spin sound on a single CPU.
UserModeHoldsNoLocks ==
    cpu_mode = "user"
        => /\ holds_sched["main"] = FALSE
           /\ holds_vma["main"] = FALSE
           /\ holds_frame["main"] = FALSE
           /\ holds_pt["main"] = FALSE
           /\ holds_ipc["main"] = FALSE
           /\ holds_ptm["main"] = FALSE

\* P3: the handler enters every acquisition site holding no lock
\* (all Rust guards drop at function return). A violation would be
\* a handler-side leak — the class that could turn a cross-lock
\* spin into a cycle.
PfHoldsNothing ==
    /\ holds_sched["pf"] = FALSE
    /\ holds_vma["pf"] = FALSE
    /\ holds_frame["pf"] = FALSE
    /\ holds_pt["pf"] = FALSE
    /\ holds_ipc["pf"] = FALSE
    /\ holds_ptm["pf"] = FALSE

\* PFDebug stays in the acquisition-site set post-#10: the
\* diagnostic is lock-free, so the property holds there trivially —
\* and the site stays under P3's eye if it ever acquires again.
PfAcquiresLockFree ==
    pc["pf"] \in {"PFDebug", "PFSchedAcq", "PFVmaAcq",
                  "PFFrameAcq", "PFMapAcq", "PFRecordAcq"}
        => PfHoldsNothing

\* The frozen-holder spin witness — THE hazard the premises exclude:
\* the handler spinning on a lock held by the interrupted (frozen)
\* context, which can never release it. The green cfg must satisfy
\* NoFrozenHolderSpin; the negative cfg must VIOLATE it (proving
\* the check bites and the premises are load-bearing). The PFDebug
\* disjunct is GONE WITH THE FIX (#10): the pre-gate diagnostic is
\* a lock-free per-CPU read now, so being at that label while the
\* frozen holder owns SCHEDULER is SAFE — pf needs no lock there,
\* and both build modes are lock-protocol-identical. The Unguarded
\* negative control still violates at PFSchedAcq: the check bites,
\* P1 is load-bearing. If a future change re-adds a lock to the
\* pre-gate diagnostic, re-model the spin at PFDebug and put this
\* disjunct back (with its DebugLog conjunct) — the debug-negative
\* cfg, now the fix's flip witness, reddens at that site again.
FrozenSpinHazard ==
    \/ /\ pc["pf"] = "PFSchedAcq"  /\ sched_lock = "main"
    \/ /\ pc["pf"] = "PFVmaAcq"    /\ vma_lock = "main"
    \/ /\ pc["pf"] = "PFFrameAcq"  /\ frame_lock = "main"
    \/ /\ pc["pf"] = "PFMapAcq"    /\ pt_frame_lock = "main"
    \/ /\ pc["pf"] = "PFRecordAcq" /\ vma_lock = "main"

NoFrozenHolderSpin == ~FrozenSpinHazard

\* P2's consequence, as a response property under the fair spec:
\* every handler firing either returns to the interrupted context
\* or halts the machine — a spin, once started, always terminates.
\* (The halt disjunct absorbs the kernel-fault panic branch, which
\* legitimately never returns.)
PFTerminates ==
    [] ( (pf_active # "none" /\ ~halted)
             => <>(pf_active = "none" \/ halted) )

=============================================================================

--------------------- MODULE PreemptionRace ---------------------
(**************************************************************************)
(* PlusCal Concurrency Spec: Preemption Window Race (OPP-3)              *)
(*                                                                        *)
(* Models the race window in timer_interrupt() between dropping the       *)
(* scheduler lock and calling preempt_current(). Another CPU can modify   *)
(* scheduler state during this window.                                    *)
(*                                                                        *)
(* Corresponds to:                                                        *)
(*   catalyst/src/scheduler.rs:704-709                                   *)
(*     drop(sched);  // CRITICAL: Release lock before context switch      *)
(*     preempt_current();                                                 *)
(*                                                                        *)
(* Author: SynthOS Research Project                                      *)
(* Version: Phase 28 CONVEROS                                            *)
(**************************************************************************)

EXTENDS Naturals, FiniteSets, TLC

CONSTANTS
    Procs       \* Set of process IDs (e.g. {1, 2, 3})

(* --algorithm PreemptionRace

variables
    sched_lock = "free",
    proc_state = [p \in Procs |-> "idle"],
    current_cpu = [c \in {"cpu1", "cpu2"} |-> 0],
    quantum = [p \in Procs |-> 0],
    MaxQuantum = 2,
    \* Track the process CPU1's timer decided to preempt
    preempt_target = 0;

define
    TypeOK ==
        /\ sched_lock \in {"free", "cpu1", "cpu2", "timer1", "timer2"}
        /\ proc_state \in [Procs -> {"idle", "running", "blocked"}]
        /\ \A c \in {"cpu1", "cpu2"} : current_cpu[c] \in Procs \cup {0}
        /\ preempt_target \in Procs \cup {0}

    NoDoubleSchedule ==
        \A p \in Procs :
            Cardinality({c \in {"cpu1", "cpu2"} : current_cpu[c] = p}) <= 1

    RunningConsistency ==
        \A c \in {"cpu1", "cpu2"} :
            current_cpu[c] # 0 => proc_state[current_cpu[c]] = "running"
end define;

macro acquire_sched(who) begin
    await sched_lock = "free";
    sched_lock := who;
end macro;

macro release_sched() begin
    sched_lock := "free";
end macro;

\* ================================================================
\* CPU2 — models normal scheduling operations on the other CPU
\* ================================================================

fair process cpu2proc = "cpu2"
begin
Cpu2Loop:
    while TRUE do
        either
            \* Schedule an idle process
            C2SchedAcq:
                acquire_sched("cpu2");
            C2SchedPick:
                with p \in Procs do
                    if proc_state[p] = "idle" /\ current_cpu["cpu2"] = 0 then
                        proc_state[p] := "running";
                        current_cpu["cpu2"] := p;
                        quantum[p] := MaxQuantum;
                    end if;
                end with;
            C2SchedRel:
                release_sched();
        or
            \* Yield current process
            C2YieldAcq:
                if current_cpu["cpu2"] # 0 then
                    acquire_sched("cpu2");
                else
                    goto Cpu2Loop;
                end if;
            C2YieldDo:
                if current_cpu["cpu2"] # 0 then
                    proc_state[current_cpu["cpu2"]] := "idle";
                    current_cpu["cpu2"] := 0;
                end if;
            C2YieldRel:
                release_sched();
        or
            \* Block current process
            C2BlockAcq:
                if current_cpu["cpu2"] # 0 then
                    acquire_sched("cpu2");
                else
                    goto Cpu2Loop;
                end if;
            C2BlockDo:
                if current_cpu["cpu2"] # 0 then
                    proc_state[current_cpu["cpu2"]] := "blocked";
                    current_cpu["cpu2"] := 0;
                end if;
            C2BlockRel:
                release_sched();
        or
            \* Unblock a blocked process
            C2UnblockAcq:
                acquire_sched("cpu2");
            C2UnblockDo:
                with p \in Procs do
                    if proc_state[p] = "blocked" then
                        proc_state[p] := "idle";
                    end if;
                end with;
            C2UnblockRel:
                release_sched();
        end either;
    end while;
end process;

\* ================================================================
\* TIMER1 — models timer interrupt on CPU1
\* This is the critical process: it drops the lock, then preempts.
\* The window between drop and preempt is the race.
\* ================================================================

fair process timer1proc = "timer1"
variables
    should_preempt = FALSE,
    victim = 0;
begin
Timer1Loop:
    while TRUE do
        Timer1TryLock:
            if sched_lock = "free" then
                sched_lock := "timer1";
            else
                goto Timer1Loop;
            end if;
        Timer1Tick:
            \* Decrement quantum for CPU1's current process
            if current_cpu["cpu1"] # 0 then
                if quantum[current_cpu["cpu1"]] > 0 then
                    quantum[current_cpu["cpu1"]] := quantum[current_cpu["cpu1"]] - 1;
                end if;
            end if;
        Timer1CheckYield:
            \* Decide if we should preempt
            if current_cpu["cpu1"] # 0 /\ quantum[current_cpu["cpu1"]] = 0 then
                should_preempt := TRUE;
                victim := current_cpu["cpu1"];
            else
                should_preempt := FALSE;
                victim := 0;
            end if;
        Timer1DropLock:
            \* CRITICAL: Release lock BEFORE context switch
            \* This is the race window — between here and Timer1Preempt,
            \* CPU2 can modify scheduler state
            release_sched();
        Timer1Preempt:
            \* Now do the actual preemption (without the lock)
            \* In the real kernel, preempt_current() re-acquires the lock
            \* internally via perform_context_switch -> SCHEDULER.lock()
            if should_preempt /\ victim # 0 then
                acquire_sched("timer1");
            else
                should_preempt := FALSE;
                goto Timer1Loop;
            end if;
        Timer1DoPreempt:
            \* Re-check: is our victim still running on CPU1?
            \* (CPU2 might have stolen it during the window)
            if current_cpu["cpu1"] = victim /\ proc_state[victim] = "running" then
                proc_state[victim] := "idle";
                current_cpu["cpu1"] := 0;
            end if;
            should_preempt := FALSE;
            victim := 0;
        Timer1PreemptRel:
            release_sched();
    end while;
end process;

\* ================================================================
\* TIMER2 — models timer interrupt on CPU2 (simplified)
\* ================================================================

fair process timer2proc = "timer2"
begin
Timer2Loop:
    while TRUE do
        Timer2TryLock:
            if sched_lock = "free" then
                sched_lock := "timer2";
            else
                goto Timer2Loop;
            end if;
        Timer2Tick:
            if current_cpu["cpu2"] # 0 then
                if quantum[current_cpu["cpu2"]] > 0 then
                    quantum[current_cpu["cpu2"]] := quantum[current_cpu["cpu2"]] - 1;
                end if;
                if quantum[current_cpu["cpu2"]] = 0 then
                    proc_state[current_cpu["cpu2"]] := "idle";
                    current_cpu["cpu2"] := 0;
                end if;
            end if;
        Timer2Rel:
            release_sched();
    end while;
end process;

\* ================================================================
\* CPU1_SCHED — models CPU1 scheduling after preemption
\* ================================================================

fair process cpu1sched = "cpu1"
begin
Cpu1Loop:
    while TRUE do
        Cpu1SchedAcq:
            if current_cpu["cpu1"] = 0 then
                acquire_sched("cpu1");
            else
                goto Cpu1Loop;
            end if;
        Cpu1SchedPick:
            with p \in Procs do
                if proc_state[p] = "idle" /\ current_cpu["cpu1"] = 0 then
                    proc_state[p] := "running";
                    current_cpu["cpu1"] := p;
                    quantum[p] := MaxQuantum;
                end if;
            end with;
        Cpu1SchedRel:
            release_sched();
    end while;
end process;

end algorithm; *)

\* BEGIN TRANSLATION (chksum(pcal) = "none")
VARIABLES pc, sched_lock, proc_state, current_cpu, quantum, MaxQuantum, 
          preempt_target

(* define statement *)
TypeOK ==
    /\ sched_lock \in {"free", "cpu1", "cpu2", "timer1", "timer2"}
    /\ proc_state \in [Procs -> {"idle", "running", "blocked"}]
    /\ \A c \in {"cpu1", "cpu2"} : current_cpu[c] \in Procs \cup {0}
    /\ preempt_target \in Procs \cup {0}

NoDoubleSchedule ==
    \A p \in Procs :
        Cardinality({c \in {"cpu1", "cpu2"} : current_cpu[c] = p}) <= 1

RunningConsistency ==
    \A c \in {"cpu1", "cpu2"} :
        current_cpu[c] # 0 => proc_state[current_cpu[c]] = "running"

VARIABLES should_preempt, victim

vars == << pc, sched_lock, proc_state, current_cpu, quantum, MaxQuantum, 
           preempt_target, should_preempt, victim >>

ProcSet == {"cpu2"} \cup {"timer1"} \cup {"timer2"} \cup {"cpu1"}

Init == (* Global variables *)
        /\ sched_lock = "free"
        /\ proc_state = [p \in Procs |-> "idle"]
        /\ current_cpu = [c \in {"cpu1", "cpu2"} |-> 0]
        /\ quantum = [p \in Procs |-> 0]
        /\ MaxQuantum = 2
        /\ preempt_target = 0
        (* Process timer1proc *)
        /\ should_preempt = FALSE
        /\ victim = 0
        /\ pc = [self \in ProcSet |-> CASE self = "cpu2" -> "Cpu2Loop"
                                        [] self = "timer1" -> "Timer1Loop"
                                        [] self = "timer2" -> "Timer2Loop"
                                        [] self = "cpu1" -> "Cpu1Loop"]

Cpu2Loop == /\ pc["cpu2"] = "Cpu2Loop"
            /\ \/ /\ pc' = [pc EXCEPT !["cpu2"] = "C2SchedAcq"]
               \/ /\ pc' = [pc EXCEPT !["cpu2"] = "C2YieldAcq"]
               \/ /\ pc' = [pc EXCEPT !["cpu2"] = "C2BlockAcq"]
               \/ /\ pc' = [pc EXCEPT !["cpu2"] = "C2UnblockAcq"]
            /\ UNCHANGED << sched_lock, proc_state, current_cpu, quantum, 
                            MaxQuantum, preempt_target, should_preempt, victim >>

C2SchedAcq == /\ pc["cpu2"] = "C2SchedAcq"
              /\ sched_lock = "free"
              /\ sched_lock' = "cpu2"
              /\ pc' = [pc EXCEPT !["cpu2"] = "C2SchedPick"]
              /\ UNCHANGED << proc_state, current_cpu, quantum, MaxQuantum, 
                              preempt_target, should_preempt, victim >>

C2SchedPick == /\ pc["cpu2"] = "C2SchedPick"
               /\ \E p \in Procs:
                    IF proc_state[p] = "idle" /\ current_cpu["cpu2"] = 0
                       THEN /\ proc_state' = [proc_state EXCEPT ![p] = "running"]
                            /\ current_cpu' = [current_cpu EXCEPT !["cpu2"] = p]
                            /\ quantum' = [quantum EXCEPT ![p] = MaxQuantum]
                       ELSE /\ TRUE
                            /\ UNCHANGED << proc_state, current_cpu, quantum >>
               /\ pc' = [pc EXCEPT !["cpu2"] = "C2SchedRel"]
               /\ UNCHANGED << sched_lock, MaxQuantum, preempt_target, 
                               should_preempt, victim >>

C2SchedRel == /\ pc["cpu2"] = "C2SchedRel"
              /\ sched_lock' = "free"
              /\ pc' = [pc EXCEPT !["cpu2"] = "Cpu2Loop"]
              /\ UNCHANGED << proc_state, current_cpu, quantum, MaxQuantum, 
                              preempt_target, should_preempt, victim >>

C2YieldAcq == /\ pc["cpu2"] = "C2YieldAcq"
              /\ IF current_cpu["cpu2"] # 0
                    THEN /\ sched_lock = "free"
                         /\ sched_lock' = "cpu2"
                         /\ pc' = [pc EXCEPT !["cpu2"] = "C2YieldDo"]
                    ELSE /\ pc' = [pc EXCEPT !["cpu2"] = "Cpu2Loop"]
                         /\ UNCHANGED sched_lock
              /\ UNCHANGED << proc_state, current_cpu, quantum, MaxQuantum, 
                              preempt_target, should_preempt, victim >>

C2YieldDo == /\ pc["cpu2"] = "C2YieldDo"
             /\ IF current_cpu["cpu2"] # 0
                   THEN /\ proc_state' = [proc_state EXCEPT ![current_cpu["cpu2"]] = "idle"]
                        /\ current_cpu' = [current_cpu EXCEPT !["cpu2"] = 0]
                   ELSE /\ TRUE
                        /\ UNCHANGED << proc_state, current_cpu >>
             /\ pc' = [pc EXCEPT !["cpu2"] = "C2YieldRel"]
             /\ UNCHANGED << sched_lock, quantum, MaxQuantum, preempt_target, 
                             should_preempt, victim >>

C2YieldRel == /\ pc["cpu2"] = "C2YieldRel"
              /\ sched_lock' = "free"
              /\ pc' = [pc EXCEPT !["cpu2"] = "Cpu2Loop"]
              /\ UNCHANGED << proc_state, current_cpu, quantum, MaxQuantum, 
                              preempt_target, should_preempt, victim >>

C2BlockAcq == /\ pc["cpu2"] = "C2BlockAcq"
              /\ IF current_cpu["cpu2"] # 0
                    THEN /\ sched_lock = "free"
                         /\ sched_lock' = "cpu2"
                         /\ pc' = [pc EXCEPT !["cpu2"] = "C2BlockDo"]
                    ELSE /\ pc' = [pc EXCEPT !["cpu2"] = "Cpu2Loop"]
                         /\ UNCHANGED sched_lock
              /\ UNCHANGED << proc_state, current_cpu, quantum, MaxQuantum, 
                              preempt_target, should_preempt, victim >>

C2BlockDo == /\ pc["cpu2"] = "C2BlockDo"
             /\ IF current_cpu["cpu2"] # 0
                   THEN /\ proc_state' = [proc_state EXCEPT ![current_cpu["cpu2"]] = "blocked"]
                        /\ current_cpu' = [current_cpu EXCEPT !["cpu2"] = 0]
                   ELSE /\ TRUE
                        /\ UNCHANGED << proc_state, current_cpu >>
             /\ pc' = [pc EXCEPT !["cpu2"] = "C2BlockRel"]
             /\ UNCHANGED << sched_lock, quantum, MaxQuantum, preempt_target, 
                             should_preempt, victim >>

C2BlockRel == /\ pc["cpu2"] = "C2BlockRel"
              /\ sched_lock' = "free"
              /\ pc' = [pc EXCEPT !["cpu2"] = "Cpu2Loop"]
              /\ UNCHANGED << proc_state, current_cpu, quantum, MaxQuantum, 
                              preempt_target, should_preempt, victim >>

C2UnblockAcq == /\ pc["cpu2"] = "C2UnblockAcq"
                /\ sched_lock = "free"
                /\ sched_lock' = "cpu2"
                /\ pc' = [pc EXCEPT !["cpu2"] = "C2UnblockDo"]
                /\ UNCHANGED << proc_state, current_cpu, quantum, MaxQuantum, 
                                preempt_target, should_preempt, victim >>

C2UnblockDo == /\ pc["cpu2"] = "C2UnblockDo"
               /\ \E p \in Procs:
                    IF proc_state[p] = "blocked"
                       THEN /\ proc_state' = [proc_state EXCEPT ![p] = "idle"]
                       ELSE /\ TRUE
                            /\ UNCHANGED proc_state
               /\ pc' = [pc EXCEPT !["cpu2"] = "C2UnblockRel"]
               /\ UNCHANGED << sched_lock, current_cpu, quantum, MaxQuantum, 
                               preempt_target, should_preempt, victim >>

C2UnblockRel == /\ pc["cpu2"] = "C2UnblockRel"
                /\ sched_lock' = "free"
                /\ pc' = [pc EXCEPT !["cpu2"] = "Cpu2Loop"]
                /\ UNCHANGED << proc_state, current_cpu, quantum, MaxQuantum, 
                                preempt_target, should_preempt, victim >>

cpu2proc == Cpu2Loop \/ C2SchedAcq \/ C2SchedPick \/ C2SchedRel
               \/ C2YieldAcq \/ C2YieldDo \/ C2YieldRel \/ C2BlockAcq
               \/ C2BlockDo \/ C2BlockRel \/ C2UnblockAcq \/ C2UnblockDo
               \/ C2UnblockRel

Timer1Loop == /\ pc["timer1"] = "Timer1Loop"
              /\ pc' = [pc EXCEPT !["timer1"] = "Timer1TryLock"]
              /\ UNCHANGED << sched_lock, proc_state, current_cpu, quantum, 
                              MaxQuantum, preempt_target, should_preempt, 
                              victim >>

Timer1TryLock == /\ pc["timer1"] = "Timer1TryLock"
                 /\ IF sched_lock = "free"
                       THEN /\ sched_lock' = "timer1"
                            /\ pc' = [pc EXCEPT !["timer1"] = "Timer1Tick"]
                       ELSE /\ pc' = [pc EXCEPT !["timer1"] = "Timer1Loop"]
                            /\ UNCHANGED sched_lock
                 /\ UNCHANGED << proc_state, current_cpu, quantum, MaxQuantum, 
                                 preempt_target, should_preempt, victim >>

Timer1Tick == /\ pc["timer1"] = "Timer1Tick"
              /\ IF current_cpu["cpu1"] # 0
                    THEN /\ IF quantum[current_cpu["cpu1"]] > 0
                               THEN /\ quantum' = [quantum EXCEPT ![current_cpu["cpu1"]] = quantum[current_cpu["cpu1"]] - 1]
                               ELSE /\ TRUE
                                    /\ UNCHANGED quantum
                    ELSE /\ TRUE
                         /\ UNCHANGED quantum
              /\ pc' = [pc EXCEPT !["timer1"] = "Timer1CheckYield"]
              /\ UNCHANGED << sched_lock, proc_state, current_cpu, MaxQuantum, 
                              preempt_target, should_preempt, victim >>

Timer1CheckYield == /\ pc["timer1"] = "Timer1CheckYield"
                    /\ IF current_cpu["cpu1"] # 0 /\ quantum[current_cpu["cpu1"]] = 0
                          THEN /\ should_preempt' = TRUE
                               /\ victim' = current_cpu["cpu1"]
                          ELSE /\ should_preempt' = FALSE
                               /\ victim' = 0
                    /\ pc' = [pc EXCEPT !["timer1"] = "Timer1DropLock"]
                    /\ UNCHANGED << sched_lock, proc_state, current_cpu, 
                                    quantum, MaxQuantum, preempt_target >>

Timer1DropLock == /\ pc["timer1"] = "Timer1DropLock"
                  /\ sched_lock' = "free"
                  /\ pc' = [pc EXCEPT !["timer1"] = "Timer1Preempt"]
                  /\ UNCHANGED << proc_state, current_cpu, quantum, MaxQuantum, 
                                  preempt_target, should_preempt, victim >>

Timer1Preempt == /\ pc["timer1"] = "Timer1Preempt"
                 /\ IF should_preempt /\ victim # 0
                       THEN /\ sched_lock = "free"
                            /\ sched_lock' = "timer1"
                            /\ pc' = [pc EXCEPT !["timer1"] = "Timer1DoPreempt"]
                            /\ UNCHANGED should_preempt
                       ELSE /\ should_preempt' = FALSE
                            /\ pc' = [pc EXCEPT !["timer1"] = "Timer1Loop"]
                            /\ UNCHANGED sched_lock
                 /\ UNCHANGED << proc_state, current_cpu, quantum, MaxQuantum, 
                                 preempt_target, victim >>

Timer1DoPreempt == /\ pc["timer1"] = "Timer1DoPreempt"
                   /\ IF current_cpu["cpu1"] = victim /\ proc_state[victim] = "running"
                         THEN /\ proc_state' = [proc_state EXCEPT ![victim] = "idle"]
                              /\ current_cpu' = [current_cpu EXCEPT !["cpu1"] = 0]
                         ELSE /\ TRUE
                              /\ UNCHANGED << proc_state, current_cpu >>
                   /\ should_preempt' = FALSE
                   /\ victim' = 0
                   /\ pc' = [pc EXCEPT !["timer1"] = "Timer1PreemptRel"]
                   /\ UNCHANGED << sched_lock, quantum, MaxQuantum, 
                                   preempt_target >>

Timer1PreemptRel == /\ pc["timer1"] = "Timer1PreemptRel"
                    /\ sched_lock' = "free"
                    /\ pc' = [pc EXCEPT !["timer1"] = "Timer1Loop"]
                    /\ UNCHANGED << proc_state, current_cpu, quantum, 
                                    MaxQuantum, preempt_target, should_preempt, 
                                    victim >>

timer1proc == Timer1Loop \/ Timer1TryLock \/ Timer1Tick \/ Timer1CheckYield
                 \/ Timer1DropLock \/ Timer1Preempt \/ Timer1DoPreempt
                 \/ Timer1PreemptRel

Timer2Loop == /\ pc["timer2"] = "Timer2Loop"
              /\ pc' = [pc EXCEPT !["timer2"] = "Timer2TryLock"]
              /\ UNCHANGED << sched_lock, proc_state, current_cpu, quantum, 
                              MaxQuantum, preempt_target, should_preempt, 
                              victim >>

Timer2TryLock == /\ pc["timer2"] = "Timer2TryLock"
                 /\ IF sched_lock = "free"
                       THEN /\ sched_lock' = "timer2"
                            /\ pc' = [pc EXCEPT !["timer2"] = "Timer2Tick"]
                       ELSE /\ pc' = [pc EXCEPT !["timer2"] = "Timer2Loop"]
                            /\ UNCHANGED sched_lock
                 /\ UNCHANGED << proc_state, current_cpu, quantum, MaxQuantum, 
                                 preempt_target, should_preempt, victim >>

Timer2Tick == /\ pc["timer2"] = "Timer2Tick"
              /\ IF current_cpu["cpu2"] # 0
                    THEN /\ IF quantum[current_cpu["cpu2"]] > 0
                               THEN /\ quantum' = [quantum EXCEPT ![current_cpu["cpu2"]] = quantum[current_cpu["cpu2"]] - 1]
                               ELSE /\ TRUE
                                    /\ UNCHANGED quantum
                         /\ IF quantum'[current_cpu["cpu2"]] = 0
                               THEN /\ proc_state' = [proc_state EXCEPT ![current_cpu["cpu2"]] = "idle"]
                                    /\ current_cpu' = [current_cpu EXCEPT !["cpu2"] = 0]
                               ELSE /\ TRUE
                                    /\ UNCHANGED << proc_state, current_cpu >>
                    ELSE /\ TRUE
                         /\ UNCHANGED << proc_state, current_cpu, quantum >>
              /\ pc' = [pc EXCEPT !["timer2"] = "Timer2Rel"]
              /\ UNCHANGED << sched_lock, MaxQuantum, preempt_target, 
                              should_preempt, victim >>

Timer2Rel == /\ pc["timer2"] = "Timer2Rel"
             /\ sched_lock' = "free"
             /\ pc' = [pc EXCEPT !["timer2"] = "Timer2Loop"]
             /\ UNCHANGED << proc_state, current_cpu, quantum, MaxQuantum, 
                             preempt_target, should_preempt, victim >>

timer2proc == Timer2Loop \/ Timer2TryLock \/ Timer2Tick \/ Timer2Rel

Cpu1Loop == /\ pc["cpu1"] = "Cpu1Loop"
            /\ pc' = [pc EXCEPT !["cpu1"] = "Cpu1SchedAcq"]
            /\ UNCHANGED << sched_lock, proc_state, current_cpu, quantum, 
                            MaxQuantum, preempt_target, should_preempt, victim >>

Cpu1SchedAcq == /\ pc["cpu1"] = "Cpu1SchedAcq"
                /\ IF current_cpu["cpu1"] = 0
                      THEN /\ sched_lock = "free"
                           /\ sched_lock' = "cpu1"
                           /\ pc' = [pc EXCEPT !["cpu1"] = "Cpu1SchedPick"]
                      ELSE /\ pc' = [pc EXCEPT !["cpu1"] = "Cpu1Loop"]
                           /\ UNCHANGED sched_lock
                /\ UNCHANGED << proc_state, current_cpu, quantum, MaxQuantum, 
                                preempt_target, should_preempt, victim >>

Cpu1SchedPick == /\ pc["cpu1"] = "Cpu1SchedPick"
                 /\ \E p \in Procs:
                      IF proc_state[p] = "idle" /\ current_cpu["cpu1"] = 0
                         THEN /\ proc_state' = [proc_state EXCEPT ![p] = "running"]
                              /\ current_cpu' = [current_cpu EXCEPT !["cpu1"] = p]
                              /\ quantum' = [quantum EXCEPT ![p] = MaxQuantum]
                         ELSE /\ TRUE
                              /\ UNCHANGED << proc_state, current_cpu, quantum >>
                 /\ pc' = [pc EXCEPT !["cpu1"] = "Cpu1SchedRel"]
                 /\ UNCHANGED << sched_lock, MaxQuantum, preempt_target, 
                                 should_preempt, victim >>

Cpu1SchedRel == /\ pc["cpu1"] = "Cpu1SchedRel"
                /\ sched_lock' = "free"
                /\ pc' = [pc EXCEPT !["cpu1"] = "Cpu1Loop"]
                /\ UNCHANGED << proc_state, current_cpu, quantum, MaxQuantum, 
                                preempt_target, should_preempt, victim >>

cpu1sched == Cpu1Loop \/ Cpu1SchedAcq \/ Cpu1SchedPick \/ Cpu1SchedRel

Next == cpu2proc \/ timer1proc \/ timer2proc \/ cpu1sched

Spec == /\ Init /\ [][Next]_vars
        /\ WF_vars(cpu2proc)
        /\ WF_vars(timer1proc)
        /\ WF_vars(timer2proc)
        /\ WF_vars(cpu1sched)

\* END TRANSLATION

=============================================================================

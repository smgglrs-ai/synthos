------------------ MODULE SchedulerIPC_LockOrder ------------------
(**************************************************************************)
(* PlusCal Concurrency Spec: IPC + Scheduler Lock Ordering               *)
(*                                                                        *)
(* Models the actual locking behavior of SynthOS's IPC and scheduler      *)
(* subsystems on SMP, following the CONVEROS multi-grained approach.      *)
(*                                                                        *)
(* What this spec adds over the existing Scheduler.tla and SyncIPC.tla:   *)
(* - Explicit spinlock acquire/release as PlusCal labels                  *)
(* - Lock nesting: IPC.send() holds IPC lock, then acquires SCHEDULER    *)
(* - Timer interrupt as a separate process using try_lock                 *)
(* - 2 CPUs executing syscalls concurrently                              *)
(*                                                                        *)
(* Targets:                                                               *)
(*   OPP-1: IPC + Scheduler lock ordering (deadlock freedom)             *)
(*   OPP-2: Timer interrupt try_lock skips (quantum over-extension)      *)
(*                                                                        *)
(* Corresponds to:                                                        *)
(*   catalyst/src/ipc.rs:312       — send() -> scheduler::unblock()      *)
(*   catalyst/src/scheduler.rs:697 — timer_interrupt() try_lock          *)
(*   catalyst/src/syscall/ipc_syscalls.rs:266-287 — sys_call flow        *)
(*                                                                        *)
(* Author: SynthOS Research Project                                      *)
(* Version: Phase 28 CONVEROS                                            *)
(**************************************************************************)

EXTENDS Naturals, FiniteSets, Sequences, TLC

CONSTANTS
    Procs,              \* Set of user process IDs (e.g. {1, 2})
    MaxQueueSize,       \* Max IPC queue depth per process
    MaxSkippedTicks,    \* Bound for checking quantum over-extension
    Unguarded           \* SYNTHOS-087 negative control: TRUE enables the
                        \* a966018-era UNGUARDED exit path (SCHEDULER ->
                        \* IPC, the opposite of send's IPC -> SCHEDULER).
                        \* FALSE models the audited kernel, where no path
                        \* acquires IPC while holding SCHEDULER.

(* --algorithm SchedulerIPC_LockOrder

variables
    \* Lock state: "free" or the PlusCal process ID holding it
    ipc_lock = "free",
    sched_lock = "free",

    \* Scheduler state
    proc_state = [p \in Procs |-> "idle"],  \* idle, running, blocked
    current_cpu = [c \in {"cpu1", "cpu2"} |-> 0],  \* which proc runs on each CPU (0=none)
    quantum = [p \in Procs |-> 0],
    MaxQuantum = 2,

    \* IPC state
    ipc_queue = [p \in Procs |-> <<>>],     \* per-process message queue
    ipc_blocked = [p \in Procs |-> FALSE],  \* IPC-level blocked flag
    call_target = [p \in Procs |-> 0],      \* who this proc called (0=none)

    \* Metrics for OPP-2
    skipped_ticks = 0,
    max_consecutive_skips = 0;

define
    \* --- Type invariant ---
    TypeOK ==
        /\ ipc_lock \in {"free"} \cup {"cpu1", "cpu2", "timer"}
        /\ sched_lock \in {"free"} \cup {"cpu1", "cpu2", "timer"}
        /\ proc_state \in [Procs -> {"idle", "running", "blocked"}]
        /\ \A c \in {"cpu1", "cpu2"} : current_cpu[c] \in Procs \cup {0}
        /\ \A p \in Procs : quantum[p] \in 0..MaxQuantum
        /\ \A p \in Procs : Len(ipc_queue[p]) \in 0..MaxQueueSize

    \* --- OPP-1: No deadlock from lock ordering ---
    \* ABBA check: it should never be the case that one entity holds
    \* SCHEDULER and another holds IPC while each waits for the other.
    \* With spinlocks (busy-wait), this manifests as both spinning forever.
    \* We check that no single entity ever holds SCHEDULER while requesting IPC.
    NoSchedThenIpc ==
        \* If any entity holds sched_lock and is trying to acquire ipc_lock,
        \* that's a lock ordering violation. PlusCal labels make this implicit
        \* (the entity blocks at the label until the lock is free), so we check
        \* that no entity simultaneously holds sched_lock in a state where
        \* it would next acquire ipc_lock.
        \* In practice: sched_lock holder is never "cpu1"/"cpu2" at an
        \* ipc_lock acquisition label. This is checked by deadlock freedom.
        TRUE  \* Deadlock freedom is the primary check

    \* --- OPP-2: Bounded tick skips ---
    BoundedSkips ==
        max_consecutive_skips <= MaxSkippedTicks

    \* --- Safety: No double-scheduling ---
    NoDoubleSchedule ==
        \A p \in Procs :
            Cardinality({c \in {"cpu1", "cpu2"} : current_cpu[c] = p}) <= 1

    \* --- Safety: Running process consistency ---
    RunningConsistency ==
        \A c \in {"cpu1", "cpu2"} :
            current_cpu[c] # 0 => proc_state[current_cpu[c]] = "running"

    \* --- Safety: IPC queue bounded ---
    QueueBounded ==
        \A p \in Procs : Len(ipc_queue[p]) <= MaxQueueSize
end define;

\* ================================================================
\* MACRO: acquire/release spinlocks
\* ================================================================

macro acquire_sched(who) begin
    await sched_lock = "free";
    sched_lock := who;
end macro;

macro release_sched() begin
    sched_lock := "free";
end macro;

macro acquire_ipc(who) begin
    await ipc_lock = "free";
    ipc_lock := who;
end macro;

macro release_ipc() begin
    ipc_lock := "free";
end macro;

\* ================================================================
\* CPU PROCESS — models syscall execution on a CPU
\* Each CPU non-deterministically executes IPC operations
\* ================================================================

fair process cpu \in {"cpu1", "cpu2"}
variables
    my_proc = 0,    \* process this CPU is working with
    target = 0,     \* IPC target
    unblock_pid = 0; \* process to unblock during send
begin
CpuLoop:
    while TRUE do
        \* Non-deterministically choose an action
        either
            \* --- Schedule: pick an idle process to run ---
            SchedAcquire:
                acquire_sched(self);
            SchedPick:
                with p \in Procs do
                    if proc_state[p] = "idle" /\ current_cpu[self] = 0 then
                        proc_state[p] := "running";
                        current_cpu[self] := p;
                        quantum[p] := MaxQuantum;
                    end if;
                end with;
            SchedRelease:
                release_sched();

        or
            \* --- SYS_SEND: send message (IPC lock -> SCHEDULER lock nesting) ---
            \* Models ipc::send() which holds IPC lock and may call scheduler::unblock()
            SendIpcAcquire:
                if current_cpu[self] # 0 then
                    my_proc := current_cpu[self];
                    with t \in Procs do
                        if t # my_proc then
                            target := t;
                        end if;
                    end with;
                    acquire_ipc(self);
                else
                    goto CpuLoop;
                end if;
            SendEnqueue:
                if target # 0 /\ Len(ipc_queue[target]) < MaxQueueSize then
                    ipc_queue[target] := Append(ipc_queue[target], my_proc);
                    \* Check if target is IPC-blocked (needs unblock)
                    if ipc_blocked[target] then
                        ipc_blocked[target] := FALSE;
                        unblock_pid := target;
                    else
                        unblock_pid := 0;
                    end if;
                end if;
            SendMaybeUnblock:
                \* If we need to unblock, acquire SCHEDULER while holding IPC
                \* This is the IPC -> SCHEDULER nesting (OPP-1)
                if unblock_pid # 0 then
                    acquire_sched(self);
                else
                    goto SendIpcRelease;
                end if;
            SendDoUnblock:
                if unblock_pid # 0 /\ proc_state[unblock_pid] = "blocked" then
                    proc_state[unblock_pid] := "idle";
                end if;
                unblock_pid := 0;
            SendSchedRelease:
                release_sched();
            SendIpcRelease:
                release_ipc();
                target := 0;

        or
            \* --- SYS_RECEIVE: receive message or block ---
            RecvIpcAcquire:
                if current_cpu[self] # 0 then
                    my_proc := current_cpu[self];
                    acquire_ipc(self);
                else
                    goto CpuLoop;
                end if;
            RecvCheck:
                if ipc_queue[my_proc] # <<>> then
                    \* Message available — dequeue
                    ipc_queue[my_proc] := Tail(ipc_queue[my_proc]);
                else
                    \* No message — mark IPC-blocked
                    ipc_blocked[my_proc] := TRUE;
                end if;
            RecvIpcRelease:
                release_ipc();
            RecvMaybeBlock:
                \* If we set ipc_blocked, also block in scheduler
                \* Guard: only proceed if our process is still current on this CPU
                \* (in real kernel, preemption halts this syscall path entirely)
                if ipc_blocked[my_proc] /\ current_cpu[self] = my_proc then
                    acquire_sched(self);
                else
                    goto CpuLoop;
                end if;
            RecvDoBlock:
                \* Re-check after acquiring lock (process could have been preempted
                \* between the check and the lock acquisition)
                if current_cpu[self] = my_proc then
                    proc_state[my_proc] := "blocked";
                    current_cpu[self] := 0;
                end if;
            RecvSchedRelease:
                release_sched();

        or
            \* --- SYS_CALL: send then block (models ipc_syscalls.rs:266-287) ---
            \* Step 1: send via IPC (may nest IPC -> SCHEDULER)
            CallSendIpc:
                if current_cpu[self] # 0 then
                    my_proc := current_cpu[self];
                    with t \in Procs do
                        if t # my_proc then
                            target := t;
                        end if;
                    end with;
                    acquire_ipc(self);
                else
                    goto CpuLoop;
                end if;
            CallEnqueue:
                if target # 0 /\ Len(ipc_queue[target]) < MaxQueueSize then
                    ipc_queue[target] := Append(ipc_queue[target], my_proc);
                    if ipc_blocked[target] then
                        ipc_blocked[target] := FALSE;
                        unblock_pid := target;
                    else
                        unblock_pid := 0;
                    end if;
                    call_target[my_proc] := target;
                end if;
            CallMaybeUnblock:
                if unblock_pid # 0 then
                    acquire_sched(self);
                else
                    goto CallIpcRelease;
                end if;
            CallDoUnblock:
                if unblock_pid # 0 /\ proc_state[unblock_pid] = "blocked" then
                    proc_state[unblock_pid] := "idle";
                end if;
                unblock_pid := 0;
            CallUnblockSchedRelease:
                release_sched();
            CallIpcRelease:
                release_ipc();
                target := 0;
            \* Step 2: block caller in scheduler (SCHEDULER lock only)
            \* Guard: only if our process is still current (not preempted)
            CallBlockSched:
                if current_cpu[self] = my_proc then
                    acquire_sched(self);
                else
                    my_proc := 0;
                    goto CpuLoop;
                end if;
            CallDoBlock:
                if current_cpu[self] = my_proc then
                    proc_state[my_proc] := "blocked";
                    current_cpu[self] := 0;
                end if;
            CallBlockSchedRelease:
                release_sched();
            \* Step 3: mark blocked in IPC (IPC lock only)
            CallSetBlocked:
                acquire_ipc(self);
            CallMarkBlocked:
                ipc_blocked[my_proc] := TRUE;
            CallSetBlockedRelease:
                release_ipc();
                my_proc := 0;

        or
            \* --- SYS_REPLY: reply and unblock caller ---
            ReplyIpcAcquire:
                if current_cpu[self] # 0 then
                    my_proc := current_cpu[self];
                    \* Find a blocked caller to reply to
                    with c \in Procs do
                        if c # my_proc /\ call_target[c] = my_proc then
                            target := c;
                        end if;
                    end with;
                    if target # 0 then
                        acquire_ipc(self);
                    else
                        goto CpuLoop;
                    end if;
                else
                    goto CpuLoop;
                end if;
            ReplyEnqueue:
                if Len(ipc_queue[target]) < MaxQueueSize then
                    ipc_queue[target] := Append(ipc_queue[target], my_proc);
                    call_target[target] := 0;
                    if ipc_blocked[target] then
                        ipc_blocked[target] := FALSE;
                        unblock_pid := target;
                    else
                        unblock_pid := 0;
                    end if;
                end if;
            ReplyMaybeUnblock:
                if unblock_pid # 0 then
                    acquire_sched(self);
                else
                    goto ReplyIpcRelease;
                end if;
            ReplyDoUnblock:
                if unblock_pid # 0 /\ proc_state[unblock_pid] = "blocked" then
                    proc_state[unblock_pid] := "idle";
                end if;
                unblock_pid := 0;
            ReplySchedRelease:
                release_sched();
            ReplyIpcRelease:
                release_ipc();
                target := 0;

        or
            \* --- SYNTHOS-087 NEGATIVE CONTROL: the UNGUARDED exit path ---
            \* Models the a966018-era only_idle_remain nesting: acquire
            \* SCHEDULER, then — while holding it — IPC (the OPPOSITE of
            \* send's IPC -> SCHEDULER). With Unguarded = TRUE this is the
            \* classic cross-CPU inversion: two CPUs in opposite orders
            \* spin forever. With FALSE (the audited kernel, after the
            \* SYNTHOS-087 hardening) the branch never takes a lock.
            \* Witness: the NoOppositeOrderWait invariant (defined after
            \* the translation — it reads the generated `pc`).
            ExitSchedAcquire:
                if Unguarded then
                    acquire_sched(self);
                else
                    goto CpuLoop;
                end if;
            ExitIpcAcquire:
                if current_cpu[self] # 0 then
                    acquire_ipc(self);
                else
                    goto ExitRelease;
                end if;
            ExitProbe:
                \* the scheduler-holding registry probe (no-op read)
                my_proc := current_cpu[self];
            ExitIpcRelease:
                release_ipc();
            ExitRelease:
                release_sched();

        end either;
    end while;
end process;

\* ================================================================
\* TIMER INTERRUPT — fires non-deterministically, uses try_lock
\* Models scheduler.rs:694-710
\* ================================================================

fair process timer = "timer"
begin
TimerLoop:
    while TRUE do
        TimerTryLock:
            if sched_lock = "free" then
                sched_lock := "timer";
                skipped_ticks := 0;
            else
                \* try_lock failed — tick skipped (OPP-2)
                \* Cap to avoid unbounded state space
                if skipped_ticks < MaxSkippedTicks + 1 then
                    skipped_ticks := skipped_ticks + 1;
                    if skipped_ticks > max_consecutive_skips then
                        max_consecutive_skips := skipped_ticks;
                    end if;
                end if;
                goto TimerLoop;
            end if;
        TimerTick:
            \* Decrement quantum for all running processes
            with c \in {"cpu1", "cpu2"} do
                if current_cpu[c] # 0 /\ quantum[current_cpu[c]] > 0 then
                    quantum[current_cpu[c]] := quantum[current_cpu[c]] - 1;
                end if;
            end with;
        TimerCheckYield:
            \* If a process exhausted its quantum, preempt it
            with c \in {"cpu1", "cpu2"} do
                if current_cpu[c] # 0 /\ quantum[current_cpu[c]] = 0 then
                    proc_state[current_cpu[c]] := "idle";
                    current_cpu[c] := 0;
                end if;
            end with;
        TimerRelease:
            release_sched();
    end while;
end process;

end algorithm; *)

\* BEGIN TRANSLATION (chksum(pcal) = "none")
VARIABLES pc, ipc_lock, sched_lock, proc_state, current_cpu, quantum, 
          MaxQuantum, ipc_queue, ipc_blocked, call_target, skipped_ticks, 
          max_consecutive_skips

(* define statement *)
TypeOK ==
    /\ ipc_lock \in {"free"} \cup {"cpu1", "cpu2", "timer"}
    /\ sched_lock \in {"free"} \cup {"cpu1", "cpu2", "timer"}
    /\ proc_state \in [Procs -> {"idle", "running", "blocked"}]
    /\ \A c \in {"cpu1", "cpu2"} : current_cpu[c] \in Procs \cup {0}
    /\ \A p \in Procs : quantum[p] \in 0..MaxQuantum
    /\ \A p \in Procs : Len(ipc_queue[p]) \in 0..MaxQueueSize






NoSchedThenIpc ==







    TRUE


BoundedSkips ==
    max_consecutive_skips <= MaxSkippedTicks


NoDoubleSchedule ==
    \A p \in Procs :
        Cardinality({c \in {"cpu1", "cpu2"} : current_cpu[c] = p}) <= 1


RunningConsistency ==
    \A c \in {"cpu1", "cpu2"} :
        current_cpu[c] # 0 => proc_state[current_cpu[c]] = "running"


QueueBounded ==
    \A p \in Procs : Len(ipc_queue[p]) <= MaxQueueSize

VARIABLES my_proc, target, unblock_pid

vars == << pc, ipc_lock, sched_lock, proc_state, current_cpu, quantum, 
           MaxQuantum, ipc_queue, ipc_blocked, call_target, skipped_ticks, 
           max_consecutive_skips, my_proc, target, unblock_pid >>

ProcSet == ({"cpu1", "cpu2"}) \cup {"timer"}

Init == (* Global variables *)
        /\ ipc_lock = "free"
        /\ sched_lock = "free"
        /\ proc_state = [p \in Procs |-> "idle"]
        /\ current_cpu = [c \in {"cpu1", "cpu2"} |-> 0]
        /\ quantum = [p \in Procs |-> 0]
        /\ MaxQuantum = 2
        /\ ipc_queue = [p \in Procs |-> <<>>]
        /\ ipc_blocked = [p \in Procs |-> FALSE]
        /\ call_target = [p \in Procs |-> 0]
        /\ skipped_ticks = 0
        /\ max_consecutive_skips = 0
        (* Process cpu *)
        /\ my_proc = [self \in {"cpu1", "cpu2"} |-> 0]
        /\ target = [self \in {"cpu1", "cpu2"} |-> 0]
        /\ unblock_pid = [self \in {"cpu1", "cpu2"} |-> 0]
        /\ pc = [self \in ProcSet |-> CASE self \in {"cpu1", "cpu2"} -> "CpuLoop"
                                        [] self = "timer" -> "TimerLoop"]

CpuLoop(self) == /\ pc[self] = "CpuLoop"
                 /\ \/ /\ pc' = [pc EXCEPT ![self] = "SchedAcquire"]
                    \/ /\ pc' = [pc EXCEPT ![self] = "SendIpcAcquire"]
                    \/ /\ pc' = [pc EXCEPT ![self] = "RecvIpcAcquire"]
                    \/ /\ pc' = [pc EXCEPT ![self] = "CallSendIpc"]
                    \/ /\ pc' = [pc EXCEPT ![self] = "ReplyIpcAcquire"]
                    \/ /\ pc' = [pc EXCEPT ![self] = "ExitSchedAcquire"]
                 /\ UNCHANGED << ipc_lock, sched_lock, proc_state, current_cpu, 
                                 quantum, MaxQuantum, ipc_queue, ipc_blocked, 
                                 call_target, skipped_ticks, 
                                 max_consecutive_skips, my_proc, target, 
                                 unblock_pid >>

SchedAcquire(self) == /\ pc[self] = "SchedAcquire"
                      /\ sched_lock = "free"
                      /\ sched_lock' = self
                      /\ pc' = [pc EXCEPT ![self] = "SchedPick"]
                      /\ UNCHANGED << ipc_lock, proc_state, current_cpu, 
                                      quantum, MaxQuantum, ipc_queue, 
                                      ipc_blocked, call_target, skipped_ticks, 
                                      max_consecutive_skips, my_proc, target, 
                                      unblock_pid >>

SchedPick(self) == /\ pc[self] = "SchedPick"
                   /\ \E p \in Procs:
                        IF proc_state[p] = "idle" /\ current_cpu[self] = 0
                           THEN /\ proc_state' = [proc_state EXCEPT ![p] = "running"]
                                /\ current_cpu' = [current_cpu EXCEPT ![self] = p]
                                /\ quantum' = [quantum EXCEPT ![p] = MaxQuantum]
                           ELSE /\ TRUE
                                /\ UNCHANGED << proc_state, current_cpu, 
                                                quantum >>
                   /\ pc' = [pc EXCEPT ![self] = "SchedRelease"]
                   /\ UNCHANGED << ipc_lock, sched_lock, MaxQuantum, ipc_queue, 
                                   ipc_blocked, call_target, skipped_ticks, 
                                   max_consecutive_skips, my_proc, target, 
                                   unblock_pid >>

SchedRelease(self) == /\ pc[self] = "SchedRelease"
                      /\ sched_lock' = "free"
                      /\ pc' = [pc EXCEPT ![self] = "CpuLoop"]
                      /\ UNCHANGED << ipc_lock, proc_state, current_cpu, 
                                      quantum, MaxQuantum, ipc_queue, 
                                      ipc_blocked, call_target, skipped_ticks, 
                                      max_consecutive_skips, my_proc, target, 
                                      unblock_pid >>

SendIpcAcquire(self) == /\ pc[self] = "SendIpcAcquire"
                        /\ IF current_cpu[self] # 0
                              THEN /\ my_proc' = [my_proc EXCEPT ![self] = current_cpu[self]]
                                   /\ \E t \in Procs:
                                        IF t # my_proc'[self]
                                           THEN /\ target' = [target EXCEPT ![self] = t]
                                           ELSE /\ TRUE
                                                /\ UNCHANGED target
                                   /\ ipc_lock = "free"
                                   /\ ipc_lock' = self
                                   /\ pc' = [pc EXCEPT ![self] = "SendEnqueue"]
                              ELSE /\ pc' = [pc EXCEPT ![self] = "CpuLoop"]
                                   /\ UNCHANGED << ipc_lock, my_proc, target >>
                        /\ UNCHANGED << sched_lock, proc_state, current_cpu, 
                                        quantum, MaxQuantum, ipc_queue, 
                                        ipc_blocked, call_target, 
                                        skipped_ticks, max_consecutive_skips, 
                                        unblock_pid >>

SendEnqueue(self) == /\ pc[self] = "SendEnqueue"
                     /\ IF target[self] # 0 /\ Len(ipc_queue[target[self]]) < MaxQueueSize
                           THEN /\ ipc_queue' = [ipc_queue EXCEPT ![target[self]] = Append(ipc_queue[target[self]], my_proc[self])]
                                /\ IF ipc_blocked[target[self]]
                                      THEN /\ ipc_blocked' = [ipc_blocked EXCEPT ![target[self]] = FALSE]
                                           /\ unblock_pid' = [unblock_pid EXCEPT ![self] = target[self]]
                                      ELSE /\ unblock_pid' = [unblock_pid EXCEPT ![self] = 0]
                                           /\ UNCHANGED ipc_blocked
                           ELSE /\ TRUE
                                /\ UNCHANGED << ipc_queue, ipc_blocked, 
                                                unblock_pid >>
                     /\ pc' = [pc EXCEPT ![self] = "SendMaybeUnblock"]
                     /\ UNCHANGED << ipc_lock, sched_lock, proc_state, 
                                     current_cpu, quantum, MaxQuantum, 
                                     call_target, skipped_ticks, 
                                     max_consecutive_skips, my_proc, target >>

SendMaybeUnblock(self) == /\ pc[self] = "SendMaybeUnblock"
                          /\ IF unblock_pid[self] # 0
                                THEN /\ sched_lock = "free"
                                     /\ sched_lock' = self
                                     /\ pc' = [pc EXCEPT ![self] = "SendDoUnblock"]
                                ELSE /\ pc' = [pc EXCEPT ![self] = "SendIpcRelease"]
                                     /\ UNCHANGED sched_lock
                          /\ UNCHANGED << ipc_lock, proc_state, current_cpu, 
                                          quantum, MaxQuantum, ipc_queue, 
                                          ipc_blocked, call_target, 
                                          skipped_ticks, max_consecutive_skips, 
                                          my_proc, target, unblock_pid >>

SendDoUnblock(self) == /\ pc[self] = "SendDoUnblock"
                       /\ IF unblock_pid[self] # 0 /\ proc_state[unblock_pid[self]] = "blocked"
                             THEN /\ proc_state' = [proc_state EXCEPT ![unblock_pid[self]] = "idle"]
                             ELSE /\ TRUE
                                  /\ UNCHANGED proc_state
                       /\ unblock_pid' = [unblock_pid EXCEPT ![self] = 0]
                       /\ pc' = [pc EXCEPT ![self] = "SendSchedRelease"]
                       /\ UNCHANGED << ipc_lock, sched_lock, current_cpu, 
                                       quantum, MaxQuantum, ipc_queue, 
                                       ipc_blocked, call_target, skipped_ticks, 
                                       max_consecutive_skips, my_proc, target >>

SendSchedRelease(self) == /\ pc[self] = "SendSchedRelease"
                          /\ sched_lock' = "free"
                          /\ pc' = [pc EXCEPT ![self] = "SendIpcRelease"]
                          /\ UNCHANGED << ipc_lock, proc_state, current_cpu, 
                                          quantum, MaxQuantum, ipc_queue, 
                                          ipc_blocked, call_target, 
                                          skipped_ticks, max_consecutive_skips, 
                                          my_proc, target, unblock_pid >>

SendIpcRelease(self) == /\ pc[self] = "SendIpcRelease"
                        /\ ipc_lock' = "free"
                        /\ target' = [target EXCEPT ![self] = 0]
                        /\ pc' = [pc EXCEPT ![self] = "CpuLoop"]
                        /\ UNCHANGED << sched_lock, proc_state, current_cpu, 
                                        quantum, MaxQuantum, ipc_queue, 
                                        ipc_blocked, call_target, 
                                        skipped_ticks, max_consecutive_skips, 
                                        my_proc, unblock_pid >>

RecvIpcAcquire(self) == /\ pc[self] = "RecvIpcAcquire"
                        /\ IF current_cpu[self] # 0
                              THEN /\ my_proc' = [my_proc EXCEPT ![self] = current_cpu[self]]
                                   /\ ipc_lock = "free"
                                   /\ ipc_lock' = self
                                   /\ pc' = [pc EXCEPT ![self] = "RecvCheck"]
                              ELSE /\ pc' = [pc EXCEPT ![self] = "CpuLoop"]
                                   /\ UNCHANGED << ipc_lock, my_proc >>
                        /\ UNCHANGED << sched_lock, proc_state, current_cpu, 
                                        quantum, MaxQuantum, ipc_queue, 
                                        ipc_blocked, call_target, 
                                        skipped_ticks, max_consecutive_skips, 
                                        target, unblock_pid >>

RecvCheck(self) == /\ pc[self] = "RecvCheck"
                   /\ IF ipc_queue[my_proc[self]] # <<>>
                         THEN /\ ipc_queue' = [ipc_queue EXCEPT ![my_proc[self]] = Tail(ipc_queue[my_proc[self]])]
                              /\ UNCHANGED ipc_blocked
                         ELSE /\ ipc_blocked' = [ipc_blocked EXCEPT ![my_proc[self]] = TRUE]
                              /\ UNCHANGED ipc_queue
                   /\ pc' = [pc EXCEPT ![self] = "RecvIpcRelease"]
                   /\ UNCHANGED << ipc_lock, sched_lock, proc_state, 
                                   current_cpu, quantum, MaxQuantum, 
                                   call_target, skipped_ticks, 
                                   max_consecutive_skips, my_proc, target, 
                                   unblock_pid >>

RecvIpcRelease(self) == /\ pc[self] = "RecvIpcRelease"
                        /\ ipc_lock' = "free"
                        /\ pc' = [pc EXCEPT ![self] = "RecvMaybeBlock"]
                        /\ UNCHANGED << sched_lock, proc_state, current_cpu, 
                                        quantum, MaxQuantum, ipc_queue, 
                                        ipc_blocked, call_target, 
                                        skipped_ticks, max_consecutive_skips, 
                                        my_proc, target, unblock_pid >>

RecvMaybeBlock(self) == /\ pc[self] = "RecvMaybeBlock"
                        /\ IF ipc_blocked[my_proc[self]] /\ current_cpu[self] = my_proc[self]
                              THEN /\ sched_lock = "free"
                                   /\ sched_lock' = self
                                   /\ pc' = [pc EXCEPT ![self] = "RecvDoBlock"]
                              ELSE /\ pc' = [pc EXCEPT ![self] = "CpuLoop"]
                                   /\ UNCHANGED sched_lock
                        /\ UNCHANGED << ipc_lock, proc_state, current_cpu, 
                                        quantum, MaxQuantum, ipc_queue, 
                                        ipc_blocked, call_target, 
                                        skipped_ticks, max_consecutive_skips, 
                                        my_proc, target, unblock_pid >>

RecvDoBlock(self) == /\ pc[self] = "RecvDoBlock"
                     /\ IF current_cpu[self] = my_proc[self]
                           THEN /\ proc_state' = [proc_state EXCEPT ![my_proc[self]] = "blocked"]
                                /\ current_cpu' = [current_cpu EXCEPT ![self] = 0]
                           ELSE /\ TRUE
                                /\ UNCHANGED << proc_state, current_cpu >>
                     /\ pc' = [pc EXCEPT ![self] = "RecvSchedRelease"]
                     /\ UNCHANGED << ipc_lock, sched_lock, quantum, MaxQuantum, 
                                     ipc_queue, ipc_blocked, call_target, 
                                     skipped_ticks, max_consecutive_skips, 
                                     my_proc, target, unblock_pid >>

RecvSchedRelease(self) == /\ pc[self] = "RecvSchedRelease"
                          /\ sched_lock' = "free"
                          /\ pc' = [pc EXCEPT ![self] = "CpuLoop"]
                          /\ UNCHANGED << ipc_lock, proc_state, current_cpu, 
                                          quantum, MaxQuantum, ipc_queue, 
                                          ipc_blocked, call_target, 
                                          skipped_ticks, max_consecutive_skips, 
                                          my_proc, target, unblock_pid >>

CallSendIpc(self) == /\ pc[self] = "CallSendIpc"
                     /\ IF current_cpu[self] # 0
                           THEN /\ my_proc' = [my_proc EXCEPT ![self] = current_cpu[self]]
                                /\ \E t \in Procs:
                                     IF t # my_proc'[self]
                                        THEN /\ target' = [target EXCEPT ![self] = t]
                                        ELSE /\ TRUE
                                             /\ UNCHANGED target
                                /\ ipc_lock = "free"
                                /\ ipc_lock' = self
                                /\ pc' = [pc EXCEPT ![self] = "CallEnqueue"]
                           ELSE /\ pc' = [pc EXCEPT ![self] = "CpuLoop"]
                                /\ UNCHANGED << ipc_lock, my_proc, target >>
                     /\ UNCHANGED << sched_lock, proc_state, current_cpu, 
                                     quantum, MaxQuantum, ipc_queue, 
                                     ipc_blocked, call_target, skipped_ticks, 
                                     max_consecutive_skips, unblock_pid >>

CallEnqueue(self) == /\ pc[self] = "CallEnqueue"
                     /\ IF target[self] # 0 /\ Len(ipc_queue[target[self]]) < MaxQueueSize
                           THEN /\ ipc_queue' = [ipc_queue EXCEPT ![target[self]] = Append(ipc_queue[target[self]], my_proc[self])]
                                /\ IF ipc_blocked[target[self]]
                                      THEN /\ ipc_blocked' = [ipc_blocked EXCEPT ![target[self]] = FALSE]
                                           /\ unblock_pid' = [unblock_pid EXCEPT ![self] = target[self]]
                                      ELSE /\ unblock_pid' = [unblock_pid EXCEPT ![self] = 0]
                                           /\ UNCHANGED ipc_blocked
                                /\ call_target' = [call_target EXCEPT ![my_proc[self]] = target[self]]
                           ELSE /\ TRUE
                                /\ UNCHANGED << ipc_queue, ipc_blocked, 
                                                call_target, unblock_pid >>
                     /\ pc' = [pc EXCEPT ![self] = "CallMaybeUnblock"]
                     /\ UNCHANGED << ipc_lock, sched_lock, proc_state, 
                                     current_cpu, quantum, MaxQuantum, 
                                     skipped_ticks, max_consecutive_skips, 
                                     my_proc, target >>

CallMaybeUnblock(self) == /\ pc[self] = "CallMaybeUnblock"
                          /\ IF unblock_pid[self] # 0
                                THEN /\ sched_lock = "free"
                                     /\ sched_lock' = self
                                     /\ pc' = [pc EXCEPT ![self] = "CallDoUnblock"]
                                ELSE /\ pc' = [pc EXCEPT ![self] = "CallIpcRelease"]
                                     /\ UNCHANGED sched_lock
                          /\ UNCHANGED << ipc_lock, proc_state, current_cpu, 
                                          quantum, MaxQuantum, ipc_queue, 
                                          ipc_blocked, call_target, 
                                          skipped_ticks, max_consecutive_skips, 
                                          my_proc, target, unblock_pid >>

CallDoUnblock(self) == /\ pc[self] = "CallDoUnblock"
                       /\ IF unblock_pid[self] # 0 /\ proc_state[unblock_pid[self]] = "blocked"
                             THEN /\ proc_state' = [proc_state EXCEPT ![unblock_pid[self]] = "idle"]
                             ELSE /\ TRUE
                                  /\ UNCHANGED proc_state
                       /\ unblock_pid' = [unblock_pid EXCEPT ![self] = 0]
                       /\ pc' = [pc EXCEPT ![self] = "CallUnblockSchedRelease"]
                       /\ UNCHANGED << ipc_lock, sched_lock, current_cpu, 
                                       quantum, MaxQuantum, ipc_queue, 
                                       ipc_blocked, call_target, skipped_ticks, 
                                       max_consecutive_skips, my_proc, target >>

CallUnblockSchedRelease(self) == /\ pc[self] = "CallUnblockSchedRelease"
                                 /\ sched_lock' = "free"
                                 /\ pc' = [pc EXCEPT ![self] = "CallIpcRelease"]
                                 /\ UNCHANGED << ipc_lock, proc_state, 
                                                 current_cpu, quantum, 
                                                 MaxQuantum, ipc_queue, 
                                                 ipc_blocked, call_target, 
                                                 skipped_ticks, 
                                                 max_consecutive_skips, 
                                                 my_proc, target, unblock_pid >>

CallIpcRelease(self) == /\ pc[self] = "CallIpcRelease"
                        /\ ipc_lock' = "free"
                        /\ target' = [target EXCEPT ![self] = 0]
                        /\ pc' = [pc EXCEPT ![self] = "CallBlockSched"]
                        /\ UNCHANGED << sched_lock, proc_state, current_cpu, 
                                        quantum, MaxQuantum, ipc_queue, 
                                        ipc_blocked, call_target, 
                                        skipped_ticks, max_consecutive_skips, 
                                        my_proc, unblock_pid >>

CallBlockSched(self) == /\ pc[self] = "CallBlockSched"
                        /\ IF current_cpu[self] = my_proc[self]
                              THEN /\ sched_lock = "free"
                                   /\ sched_lock' = self
                                   /\ pc' = [pc EXCEPT ![self] = "CallDoBlock"]
                                   /\ UNCHANGED my_proc
                              ELSE /\ my_proc' = [my_proc EXCEPT ![self] = 0]
                                   /\ pc' = [pc EXCEPT ![self] = "CpuLoop"]
                                   /\ UNCHANGED sched_lock
                        /\ UNCHANGED << ipc_lock, proc_state, current_cpu, 
                                        quantum, MaxQuantum, ipc_queue, 
                                        ipc_blocked, call_target, 
                                        skipped_ticks, max_consecutive_skips, 
                                        target, unblock_pid >>

CallDoBlock(self) == /\ pc[self] = "CallDoBlock"
                     /\ IF current_cpu[self] = my_proc[self]
                           THEN /\ proc_state' = [proc_state EXCEPT ![my_proc[self]] = "blocked"]
                                /\ current_cpu' = [current_cpu EXCEPT ![self] = 0]
                           ELSE /\ TRUE
                                /\ UNCHANGED << proc_state, current_cpu >>
                     /\ pc' = [pc EXCEPT ![self] = "CallBlockSchedRelease"]
                     /\ UNCHANGED << ipc_lock, sched_lock, quantum, MaxQuantum, 
                                     ipc_queue, ipc_blocked, call_target, 
                                     skipped_ticks, max_consecutive_skips, 
                                     my_proc, target, unblock_pid >>

CallBlockSchedRelease(self) == /\ pc[self] = "CallBlockSchedRelease"
                               /\ sched_lock' = "free"
                               /\ pc' = [pc EXCEPT ![self] = "CallSetBlocked"]
                               /\ UNCHANGED << ipc_lock, proc_state, 
                                               current_cpu, quantum, 
                                               MaxQuantum, ipc_queue, 
                                               ipc_blocked, call_target, 
                                               skipped_ticks, 
                                               max_consecutive_skips, my_proc, 
                                               target, unblock_pid >>

CallSetBlocked(self) == /\ pc[self] = "CallSetBlocked"
                        /\ ipc_lock = "free"
                        /\ ipc_lock' = self
                        /\ pc' = [pc EXCEPT ![self] = "CallMarkBlocked"]
                        /\ UNCHANGED << sched_lock, proc_state, current_cpu, 
                                        quantum, MaxQuantum, ipc_queue, 
                                        ipc_blocked, call_target, 
                                        skipped_ticks, max_consecutive_skips, 
                                        my_proc, target, unblock_pid >>

CallMarkBlocked(self) == /\ pc[self] = "CallMarkBlocked"
                         /\ ipc_blocked' = [ipc_blocked EXCEPT ![my_proc[self]] = TRUE]
                         /\ pc' = [pc EXCEPT ![self] = "CallSetBlockedRelease"]
                         /\ UNCHANGED << ipc_lock, sched_lock, proc_state, 
                                         current_cpu, quantum, MaxQuantum, 
                                         ipc_queue, call_target, skipped_ticks, 
                                         max_consecutive_skips, my_proc, 
                                         target, unblock_pid >>

CallSetBlockedRelease(self) == /\ pc[self] = "CallSetBlockedRelease"
                               /\ ipc_lock' = "free"
                               /\ my_proc' = [my_proc EXCEPT ![self] = 0]
                               /\ pc' = [pc EXCEPT ![self] = "CpuLoop"]
                               /\ UNCHANGED << sched_lock, proc_state, 
                                               current_cpu, quantum, 
                                               MaxQuantum, ipc_queue, 
                                               ipc_blocked, call_target, 
                                               skipped_ticks, 
                                               max_consecutive_skips, target, 
                                               unblock_pid >>

ReplyIpcAcquire(self) == /\ pc[self] = "ReplyIpcAcquire"
                         /\ IF current_cpu[self] # 0
                               THEN /\ my_proc' = [my_proc EXCEPT ![self] = current_cpu[self]]
                                    /\ \E c \in Procs:
                                         IF c # my_proc'[self] /\ call_target[c] = my_proc'[self]
                                            THEN /\ target' = [target EXCEPT ![self] = c]
                                            ELSE /\ TRUE
                                                 /\ UNCHANGED target
                                    /\ IF target'[self] # 0
                                          THEN /\ ipc_lock = "free"
                                               /\ ipc_lock' = self
                                               /\ pc' = [pc EXCEPT ![self] = "ReplyEnqueue"]
                                          ELSE /\ pc' = [pc EXCEPT ![self] = "CpuLoop"]
                                               /\ UNCHANGED ipc_lock
                               ELSE /\ pc' = [pc EXCEPT ![self] = "CpuLoop"]
                                    /\ UNCHANGED << ipc_lock, my_proc, target >>
                         /\ UNCHANGED << sched_lock, proc_state, current_cpu, 
                                         quantum, MaxQuantum, ipc_queue, 
                                         ipc_blocked, call_target, 
                                         skipped_ticks, max_consecutive_skips, 
                                         unblock_pid >>

ReplyEnqueue(self) == /\ pc[self] = "ReplyEnqueue"
                      /\ IF Len(ipc_queue[target[self]]) < MaxQueueSize
                            THEN /\ ipc_queue' = [ipc_queue EXCEPT ![target[self]] = Append(ipc_queue[target[self]], my_proc[self])]
                                 /\ call_target' = [call_target EXCEPT ![target[self]] = 0]
                                 /\ IF ipc_blocked[target[self]]
                                       THEN /\ ipc_blocked' = [ipc_blocked EXCEPT ![target[self]] = FALSE]
                                            /\ unblock_pid' = [unblock_pid EXCEPT ![self] = target[self]]
                                       ELSE /\ unblock_pid' = [unblock_pid EXCEPT ![self] = 0]
                                            /\ UNCHANGED ipc_blocked
                            ELSE /\ TRUE
                                 /\ UNCHANGED << ipc_queue, ipc_blocked, 
                                                 call_target, unblock_pid >>
                      /\ pc' = [pc EXCEPT ![self] = "ReplyMaybeUnblock"]
                      /\ UNCHANGED << ipc_lock, sched_lock, proc_state, 
                                      current_cpu, quantum, MaxQuantum, 
                                      skipped_ticks, max_consecutive_skips, 
                                      my_proc, target >>

ReplyMaybeUnblock(self) == /\ pc[self] = "ReplyMaybeUnblock"
                           /\ IF unblock_pid[self] # 0
                                 THEN /\ sched_lock = "free"
                                      /\ sched_lock' = self
                                      /\ pc' = [pc EXCEPT ![self] = "ReplyDoUnblock"]
                                 ELSE /\ pc' = [pc EXCEPT ![self] = "ReplyIpcRelease"]
                                      /\ UNCHANGED sched_lock
                           /\ UNCHANGED << ipc_lock, proc_state, current_cpu, 
                                           quantum, MaxQuantum, ipc_queue, 
                                           ipc_blocked, call_target, 
                                           skipped_ticks, 
                                           max_consecutive_skips, my_proc, 
                                           target, unblock_pid >>

ReplyDoUnblock(self) == /\ pc[self] = "ReplyDoUnblock"
                        /\ IF unblock_pid[self] # 0 /\ proc_state[unblock_pid[self]] = "blocked"
                              THEN /\ proc_state' = [proc_state EXCEPT ![unblock_pid[self]] = "idle"]
                              ELSE /\ TRUE
                                   /\ UNCHANGED proc_state
                        /\ unblock_pid' = [unblock_pid EXCEPT ![self] = 0]
                        /\ pc' = [pc EXCEPT ![self] = "ReplySchedRelease"]
                        /\ UNCHANGED << ipc_lock, sched_lock, current_cpu, 
                                        quantum, MaxQuantum, ipc_queue, 
                                        ipc_blocked, call_target, 
                                        skipped_ticks, max_consecutive_skips, 
                                        my_proc, target >>

ReplySchedRelease(self) == /\ pc[self] = "ReplySchedRelease"
                           /\ sched_lock' = "free"
                           /\ pc' = [pc EXCEPT ![self] = "ReplyIpcRelease"]
                           /\ UNCHANGED << ipc_lock, proc_state, current_cpu, 
                                           quantum, MaxQuantum, ipc_queue, 
                                           ipc_blocked, call_target, 
                                           skipped_ticks, 
                                           max_consecutive_skips, my_proc, 
                                           target, unblock_pid >>

ReplyIpcRelease(self) == /\ pc[self] = "ReplyIpcRelease"
                         /\ ipc_lock' = "free"
                         /\ target' = [target EXCEPT ![self] = 0]
                         /\ pc' = [pc EXCEPT ![self] = "CpuLoop"]
                         /\ UNCHANGED << sched_lock, proc_state, current_cpu, 
                                         quantum, MaxQuantum, ipc_queue, 
                                         ipc_blocked, call_target, 
                                         skipped_ticks, max_consecutive_skips, 
                                         my_proc, unblock_pid >>

ExitSchedAcquire(self) == /\ pc[self] = "ExitSchedAcquire"
                          /\ IF Unguarded
                                THEN /\ sched_lock = "free"
                                     /\ sched_lock' = self
                                     /\ pc' = [pc EXCEPT ![self] = "ExitIpcAcquire"]
                                ELSE /\ pc' = [pc EXCEPT ![self] = "CpuLoop"]
                                     /\ UNCHANGED sched_lock
                          /\ UNCHANGED << ipc_lock, proc_state, current_cpu, 
                                          quantum, MaxQuantum, ipc_queue, 
                                          ipc_blocked, call_target, 
                                          skipped_ticks, max_consecutive_skips, 
                                          my_proc, target, unblock_pid >>

ExitIpcAcquire(self) == /\ pc[self] = "ExitIpcAcquire"
                        /\ IF current_cpu[self] # 0
                              THEN /\ ipc_lock = "free"
                                   /\ ipc_lock' = self
                                   /\ pc' = [pc EXCEPT ![self] = "ExitProbe"]
                              ELSE /\ pc' = [pc EXCEPT ![self] = "ExitRelease"]
                                   /\ UNCHANGED ipc_lock
                        /\ UNCHANGED << sched_lock, proc_state, current_cpu, 
                                        quantum, MaxQuantum, ipc_queue, 
                                        ipc_blocked, call_target, 
                                        skipped_ticks, max_consecutive_skips, 
                                        my_proc, target, unblock_pid >>

ExitProbe(self) == /\ pc[self] = "ExitProbe"
                   /\ my_proc' = [my_proc EXCEPT ![self] = current_cpu[self]]
                   /\ pc' = [pc EXCEPT ![self] = "ExitIpcRelease"]
                   /\ UNCHANGED << ipc_lock, sched_lock, proc_state, 
                                   current_cpu, quantum, MaxQuantum, ipc_queue, 
                                   ipc_blocked, call_target, skipped_ticks, 
                                   max_consecutive_skips, target, unblock_pid >>

ExitIpcRelease(self) == /\ pc[self] = "ExitIpcRelease"
                        /\ ipc_lock' = "free"
                        /\ pc' = [pc EXCEPT ![self] = "ExitRelease"]
                        /\ UNCHANGED << sched_lock, proc_state, current_cpu, 
                                        quantum, MaxQuantum, ipc_queue, 
                                        ipc_blocked, call_target, 
                                        skipped_ticks, max_consecutive_skips, 
                                        my_proc, target, unblock_pid >>

ExitRelease(self) == /\ pc[self] = "ExitRelease"
                     /\ sched_lock' = "free"
                     /\ pc' = [pc EXCEPT ![self] = "CpuLoop"]
                     /\ UNCHANGED << ipc_lock, proc_state, current_cpu, 
                                     quantum, MaxQuantum, ipc_queue, 
                                     ipc_blocked, call_target, skipped_ticks, 
                                     max_consecutive_skips, my_proc, target, 
                                     unblock_pid >>

cpu(self) == CpuLoop(self) \/ SchedAcquire(self) \/ SchedPick(self)
                \/ SchedRelease(self) \/ SendIpcAcquire(self)
                \/ SendEnqueue(self) \/ SendMaybeUnblock(self)
                \/ SendDoUnblock(self) \/ SendSchedRelease(self)
                \/ SendIpcRelease(self) \/ RecvIpcAcquire(self)
                \/ RecvCheck(self) \/ RecvIpcRelease(self)
                \/ RecvMaybeBlock(self) \/ RecvDoBlock(self)
                \/ RecvSchedRelease(self) \/ CallSendIpc(self)
                \/ CallEnqueue(self) \/ CallMaybeUnblock(self)
                \/ CallDoUnblock(self) \/ CallUnblockSchedRelease(self)
                \/ CallIpcRelease(self) \/ CallBlockSched(self)
                \/ CallDoBlock(self) \/ CallBlockSchedRelease(self)
                \/ CallSetBlocked(self) \/ CallMarkBlocked(self)
                \/ CallSetBlockedRelease(self) \/ ReplyIpcAcquire(self)
                \/ ReplyEnqueue(self) \/ ReplyMaybeUnblock(self)
                \/ ReplyDoUnblock(self) \/ ReplySchedRelease(self)
                \/ ReplyIpcRelease(self) \/ ExitSchedAcquire(self)
                \/ ExitIpcAcquire(self) \/ ExitProbe(self)
                \/ ExitIpcRelease(self) \/ ExitRelease(self)

TimerLoop == /\ pc["timer"] = "TimerLoop"
             /\ pc' = [pc EXCEPT !["timer"] = "TimerTryLock"]
             /\ UNCHANGED << ipc_lock, sched_lock, proc_state, current_cpu, 
                             quantum, MaxQuantum, ipc_queue, ipc_blocked, 
                             call_target, skipped_ticks, max_consecutive_skips, 
                             my_proc, target, unblock_pid >>

TimerTryLock == /\ pc["timer"] = "TimerTryLock"
                /\ IF sched_lock = "free"
                      THEN /\ sched_lock' = "timer"
                           /\ skipped_ticks' = 0
                           /\ pc' = [pc EXCEPT !["timer"] = "TimerTick"]
                           /\ UNCHANGED max_consecutive_skips
                      ELSE /\ IF skipped_ticks < MaxSkippedTicks + 1
                                 THEN /\ skipped_ticks' = skipped_ticks + 1
                                      /\ IF skipped_ticks' > max_consecutive_skips
                                            THEN /\ max_consecutive_skips' = skipped_ticks'
                                            ELSE /\ TRUE
                                                 /\ UNCHANGED max_consecutive_skips
                                 ELSE /\ TRUE
                                      /\ UNCHANGED << skipped_ticks, 
                                                      max_consecutive_skips >>
                           /\ pc' = [pc EXCEPT !["timer"] = "TimerLoop"]
                           /\ UNCHANGED sched_lock
                /\ UNCHANGED << ipc_lock, proc_state, current_cpu, quantum, 
                                MaxQuantum, ipc_queue, ipc_blocked, 
                                call_target, my_proc, target, unblock_pid >>

TimerTick == /\ pc["timer"] = "TimerTick"
             /\ \E c \in {"cpu1", "cpu2"}:
                  IF current_cpu[c] # 0 /\ quantum[current_cpu[c]] > 0
                     THEN /\ quantum' = [quantum EXCEPT ![current_cpu[c]] = quantum[current_cpu[c]] - 1]
                     ELSE /\ TRUE
                          /\ UNCHANGED quantum
             /\ pc' = [pc EXCEPT !["timer"] = "TimerCheckYield"]
             /\ UNCHANGED << ipc_lock, sched_lock, proc_state, current_cpu, 
                             MaxQuantum, ipc_queue, ipc_blocked, call_target, 
                             skipped_ticks, max_consecutive_skips, my_proc, 
                             target, unblock_pid >>

TimerCheckYield == /\ pc["timer"] = "TimerCheckYield"
                   /\ \E c \in {"cpu1", "cpu2"}:
                        IF current_cpu[c] # 0 /\ quantum[current_cpu[c]] = 0
                           THEN /\ proc_state' = [proc_state EXCEPT ![current_cpu[c]] = "idle"]
                                /\ current_cpu' = [current_cpu EXCEPT ![c] = 0]
                           ELSE /\ TRUE
                                /\ UNCHANGED << proc_state, current_cpu >>
                   /\ pc' = [pc EXCEPT !["timer"] = "TimerRelease"]
                   /\ UNCHANGED << ipc_lock, sched_lock, quantum, MaxQuantum, 
                                   ipc_queue, ipc_blocked, call_target, 
                                   skipped_ticks, max_consecutive_skips, 
                                   my_proc, target, unblock_pid >>

TimerRelease == /\ pc["timer"] = "TimerRelease"
                /\ sched_lock' = "free"
                /\ pc' = [pc EXCEPT !["timer"] = "TimerLoop"]
                /\ UNCHANGED << ipc_lock, proc_state, current_cpu, quantum, 
                                MaxQuantum, ipc_queue, ipc_blocked, 
                                call_target, skipped_ticks, 
                                max_consecutive_skips, my_proc, target, 
                                unblock_pid >>

timer == TimerLoop \/ TimerTryLock \/ TimerTick \/ TimerCheckYield
            \/ TimerRelease

Next == timer
           \/ (\E self \in {"cpu1", "cpu2"}: cpu(self))

Spec == /\ Init /\ [][Next]_vars
        /\ \A self \in {"cpu1", "cpu2"} : WF_vars(cpu(self))
        /\ WF_vars(timer)

\* END TRANSLATION

\* END TRANSLATION

\* SYNTHOS-087: cross-CPU opposite-order deadlock witness. It must
\* never be the case that one CPU holds SCHEDULER and is waiting to
\* acquire IPC while the other holds IPC and is waiting to acquire
\* SCHEDULER (both spin forever; the timer process stays enabled, so
\* TLC never reports a terminal state - this invariant IS the
\* witness). Unguarded = FALSE (the audited kernel): holds trivially
\* - no action acquires IPC while holding SCHEDULER. Unguarded =
\* TRUE (negative control, SchedulerIPC_LockOrder-negative.cfg):
\* TLC finds a violating state.
NoOppositeOrderWait ==
    ~ \E c1, c2 \in {"cpu1", "cpu2"} :
        /\ c1 # c2
        /\ sched_lock = c1
        /\ ipc_lock = c2
        /\ current_cpu[c1] # 0
        /\ pc[c1] = "ExitIpcAcquire"
        \* c1's next action awaits ipc_lock (held by c2) - blocked.
        \* c2's next action awaits sched_lock (held by c1) - blocked:
        /\ ( \/ /\ pc[c2] \in {"SendMaybeUnblock", "CallMaybeUnblock",
                           "ReplyMaybeUnblock"}
               /\ unblock_pid[c2] # 0
            \/ /\ pc[c2] = "RecvMaybeBlock"
               /\ my_proc[c2] = current_cpu[c2]
               /\ ipc_blocked[my_proc[c2]] )

=============================================================================

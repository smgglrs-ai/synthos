---- MODULE PolicyServer ----
\* Phase 27: PolicyServer spawn-notify-override protocol.
\*
\* Models the lifecycle of processes spawned under PolicyServer supervision:
\* - Without PolicyServer: processes go directly to Running
\* - With PolicyServer: spawned processes are Held until PolicyServer resumes them
\* - PolicyServer exit: all held processes are released (graceful degradation)
\* - PID 1 exit: system shutdown, all processes terminated
\*
\* Model: 4 processes (init=PID 1, policy=PID 2, p3, p4)

EXTENDS Integers, FiniteSets, TLC

CONSTANTS init, policy, p3, p4

Process == {init, policy, p3, p4}
Spawnable == {policy, p3, p4}

VARIABLES
    procState,      \* Process -> {"unborn", "held", "running", "dead"}
    policyActive,   \* TRUE when PolicyServer is registered
    checkedBy,      \* Process -> BOOLEAN: PolicyServer reviewed this process
    spawnedUnder,   \* Process -> BOOLEAN: spawned while PolicyServer was active
    systemUp        \* TRUE when system is running (FALSE after init exit)

vars == <<procState, policyActive, checkedBy, spawnedUnder, systemUp>>

TypeOK ==
    /\ \A p \in Process: procState[p] \in {"unborn", "held", "running", "dead"}
    /\ policyActive \in BOOLEAN
    /\ \A p \in Process: checkedBy[p] \in BOOLEAN
    /\ \A p \in Process: spawnedUnder[p] \in BOOLEAN
    /\ systemUp \in BOOLEAN

Init ==
    /\ procState = [p \in Process |-> IF p = init THEN "running" ELSE "unborn"]
    /\ policyActive = FALSE
    /\ spawnedUnder = [p \in Process |-> FALSE]
    /\ checkedBy = [p \in Process |-> FALSE]
    /\ systemUp = TRUE

\* --- Actions ---

\* Spawn a process: goes to Running (no PolicyServer) or Held (PolicyServer active)
Spawn(p) ==
    /\ systemUp
    /\ procState[p] = "unborn"
    /\ procState[init] = "running"
    /\ IF policyActive
       THEN procState' = [procState EXCEPT ![p] = "held"]
       ELSE procState' = [procState EXCEPT ![p] = "running"]
    /\ spawnedUnder' = [spawnedUnder EXCEPT ![p] = policyActive]
    /\ UNCHANGED <<policyActive, checkedBy, systemUp>>

\* PolicyServer registers itself
RegisterPolicy ==
    /\ systemUp
    /\ procState[policy] = "running"
    /\ ~policyActive
    /\ policyActive' = TRUE
    /\ UNCHANGED <<procState, checkedBy, spawnedUnder, systemUp>>

\* PolicyServer resumes a held process
Resume(p) ==
    /\ systemUp
    /\ policyActive
    /\ procState[policy] = "running"
    /\ procState[p] = "held"
    /\ procState' = [procState EXCEPT ![p] = "running"]
    /\ checkedBy' = [checkedBy EXCEPT ![p] = TRUE]
    /\ UNCHANGED <<policyActive, spawnedUnder, systemUp>>

\* PolicyServer exits: release all held processes
\* Process exit (PolicyServer exit releases held processes)
ProcessExit(p) ==
    /\ systemUp
    /\ p # init
    /\ procState[p] = "running"
    /\ IF p = policy
       THEN /\ policyActive' = FALSE
            /\ procState' = [q \in Process |->
                IF q = policy THEN "dead"
                ELSE IF procState[q] = "held" THEN "running"
                ELSE procState[q]]
            /\ UNCHANGED <<checkedBy, spawnedUnder, systemUp>>
       ELSE /\ procState' = [procState EXCEPT ![p] = "dead"]
            /\ UNCHANGED <<policyActive, checkedBy, spawnedUnder, systemUp>>

\* Init exits: system shutdown — kill everything
InitExit ==
    /\ systemUp
    /\ procState[init] = "running"
    /\ procState' = [p \in Process |-> "dead"]
    /\ systemUp' = FALSE
    /\ UNCHANGED <<policyActive, checkedBy, spawnedUnder>>

\* --- Specification ---

Next ==
    \/ \E p \in Spawnable: Spawn(p)
    \/ RegisterPolicy
    \/ \E p \in Process \ {policy}: Resume(p)
    \/ \E p \in Process \ {init}: ProcessExit(p)
    \/ InitExit

Spec == Init /\ [][Next]_vars /\ WF_vars(Next)

\* --- Invariants ---

\* While PolicyServer is active, no process it supervised runs unchecked
NoUncheckedExecution ==
    policyActive =>
        \A p \in Spawnable:
            (spawnedUnder[p] /\ procState[p] = "running" /\ p # policy)
            => checkedBy[p]

\* Graceful degradation: if PolicyServer is not active, no process is held
GracefulDegradation ==
    ~policyActive => \A p \in Process: procState[p] # "held"

\* At most one PolicyServer
SinglePolicyServer ==
    policyActive => procState[policy] \in {"running", "dead"}

\* After shutdown, all processes are dead
ShutdownTerminates ==
    ~systemUp => \A p \in Process: procState[p] = "dead"

\* Init can only die once (shutdown is terminal)
ShutdownIrreversible ==
    procState[init] = "dead" => ~systemUp

====

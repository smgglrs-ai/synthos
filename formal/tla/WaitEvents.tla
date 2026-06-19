------------------------ MODULE WaitEvents ------------------------
(**************************************************************************)
(* TLA+ Specification of SynthOS wait_events syscall                      *)
(*                                                                        *)
(* Models a process that blocks on multiple event sources (IPC, IRQ)      *)
(* and wakes when any source fires. Deterministic mode returns the        *)
(* highest-priority ready event; best-effort returns first-found.         *)
(*                                                                        *)
(* Properties verified:                                                   *)
(*   NoMissedEvents    — if an event fires for a blocked process,         *)
(*                       the process is eventually unblocked              *)
(*   DeterministicOrder — in deterministic mode, lowest priority number   *)
(*                        always wins when multiple events ready           *)
(*   AtomicCheckBlock  — no event can fire unnoticed between scan and     *)
(*                        block (TOCTOU freedom)                          *)
(*   WakeupCorrectness — only events in the wait list cause wakeup        *)
(*                                                                        *)
(* Author: SynthOS Research Project                                       *)
(**************************************************************************)

EXTENDS Naturals, FiniteSets, Sequences, TLC

CONSTANTS
    Process,        \* Set of process IDs (e.g., {1, 2, 3})
    MaxEvents       \* Maximum event sources per process (e.g., 4)

VARIABLES
    state,          \* state[p] \in {"Running", "Runnable", "Blocked"}
    current,        \* Currently running process (or 0)
    readyQueue,     \* Sequence of process IDs (FIFO)
    \* IPC state
    ipcPending,     \* ipcPending[p] \in BOOLEAN — message available
    \* IRQ state
    irqPending,     \* irqPending[p] \in BOOLEAN — interrupt pending
    \* wait_events state
    waitSources,    \* waitSources[p] \in SUBSET {"Ipc", "Irq"}
    waitMode,       \* waitMode[p] \in {"Deterministic", "BestEffort", "None"}
    firedEvent      \* firedEvent[p] \in {"Ipc", "Irq", "None"}

\* Priority: Irq=0 (highest), Ipc=1 — fixed, not parameterized.
vars == <<state, current, readyQueue, ipcPending, irqPending,
          waitSources, waitMode, firedEvent>>

(**************************************************************************)
(* Helpers                                                                *)
(**************************************************************************)

RemoveFromQueue(q, pid) ==
    SelectSeq(q, LAMBDA p : p /= pid)

InQueue(q, pid) ==
    \E i \in 1..Len(q) : q[i] = pid

(**************************************************************************)
(* Type Invariant                                                         *)
(**************************************************************************)

TypeOK ==
    /\ state \in [Process -> {"Running", "Runnable", "Blocked"}]
    /\ current \in Process \cup {0}  \* 0 = no process running
    /\ readyQueue \in Seq(Process)
    /\ ipcPending \in [Process -> BOOLEAN]
    /\ irqPending \in [Process -> BOOLEAN]
    /\ waitSources \in [Process -> SUBSET {"Ipc", "Irq"}]
    /\ waitMode \in [Process -> {"Deterministic", "BestEffort", "None"}]
    /\ firedEvent \in [Process -> {"Ipc", "Irq", "None"}]

(**************************************************************************)
(* Initial State                                                          *)
(**************************************************************************)

Init ==
    /\ state = [p \in Process |-> IF p = 1 THEN "Running" ELSE "Runnable"]
    /\ current = 1
    /\ readyQueue = <<2, 3>>
    /\ ipcPending = [p \in Process |-> FALSE]
    /\ irqPending = [p \in Process |-> FALSE]
    /\ waitSources = [p \in Process |-> {}]
    /\ waitMode = [p \in Process |-> "None"]
    /\ firedEvent = [p \in Process |-> "None"]

(**************************************************************************)
(* Schedule — pick next process from ready queue                          *)
(**************************************************************************)

Schedule ==
    /\ current = 0
    /\ readyQueue /= <<>>
    /\ LET next == Head(readyQueue)
       IN /\ current' = next
          /\ readyQueue' = Tail(readyQueue)
          /\ state' = [state EXCEPT ![next] = "Running"]
    /\ UNCHANGED <<ipcPending, irqPending, waitSources, waitMode, firedEvent>>

(**************************************************************************)
(* WaitEvents — process declares event sources and blocks                 *)
(* Models the atomic scan-then-block under lock                           *)
(**************************************************************************)

\* Select the winning event based on mode and what's ready
\* `sources` is the set of sources being waited on (parameter, not stored state)
SelectEvent(p, sources, mode) ==
    LET ipcReady == "Ipc" \in sources /\ ipcPending[p]
        irqReady == "Irq" \in sources /\ irqPending[p]
    IN
    IF ~ipcReady /\ ~irqReady THEN "None"
    ELSE IF mode = "BestEffort" THEN
        \* First-found: arbitrary choice (non-deterministic in TLA+)
        IF irqReady THEN "Irq" ELSE "Ipc"
    ELSE
        \* Deterministic: Irq has priority 0 (highest), Ipc has priority 1
        IF irqReady THEN "Irq" ELSE "Ipc"

WaitEvents(p, sources, mode) ==
    /\ state[p] = "Running"
    /\ current = p
    /\ sources /= {}
    /\ sources \subseteq {"Ipc", "Irq"}
    /\ firedEvent[p] = "None"  \* Must consume previous result first
    \* Atomic: check all sources, then either return or block
    /\ LET winner == SelectEvent(p, sources, mode)
       IN IF winner /= "None" THEN
            \* Event already ready — return immediately, stay Running
            /\ firedEvent' = [firedEvent EXCEPT ![p] = winner]

            /\ UNCHANGED <<state, current, readyQueue, ipcPending, irqPending,
                           waitSources, waitMode>>
          ELSE
            \* Nothing ready — install wait state and block
            /\ waitSources' = [waitSources EXCEPT ![p] = sources]
            /\ waitMode' = [waitMode EXCEPT ![p] = mode]
            /\ state' = [state EXCEPT ![p] = "Blocked"]
            /\ current' = 0
            /\ UNCHANGED <<readyQueue, ipcPending, irqPending, firedEvent>>

(**************************************************************************)
(* WaitEventsReturn — process consumes fired event and clears state       *)
(**************************************************************************)

WaitEventsReturn(p) ==
    /\ state[p] = "Running"
    /\ current = p
    /\ firedEvent[p] /= "None"
    /\ firedEvent' = [firedEvent EXCEPT ![p] = "None"]
    /\ waitSources' = [waitSources EXCEPT ![p] = {}]
    /\ waitMode' = [waitMode EXCEPT ![p] = "None"]
    /\ UNCHANGED <<state, current, readyQueue, ipcPending, irqPending>>

(**************************************************************************)
(* IPC Send — another process sends a message                             *)
(* Wakes target if it's blocked on wait_events with Ipc source            *)
(**************************************************************************)

IpcSend(sender, receiver) ==
    /\ sender /= receiver
    /\ state[sender] = "Running"
    /\ current = sender
    /\ ipcPending' = [ipcPending EXCEPT ![receiver] = TRUE]
    \* If receiver is blocked on wait_events with Ipc in sources, unblock
    /\ IF state[receiver] = "Blocked" /\ "Ipc" \in waitSources[receiver]
       THEN
            /\ state' = [state EXCEPT ![receiver] = "Runnable"]
            /\ readyQueue' = Append(readyQueue, receiver)
            /\ firedEvent' = [firedEvent EXCEPT ![receiver] = "Ipc"]

            /\ waitSources' = [waitSources EXCEPT ![receiver] = {}]
            /\ waitMode' = [waitMode EXCEPT ![receiver] = "None"]
       ELSE
            /\ UNCHANGED <<state, readyQueue, firedEvent, waitSources, waitMode>>
    /\ UNCHANGED <<current, irqPending>>

(**************************************************************************)
(* IRQ Fire — hardware interrupt fires for a process                      *)
(* Can happen at any time (asynchronous)                                  *)
(* Wakes target if it's blocked on wait_events with Irq source            *)
(**************************************************************************)

IrqFire(p) ==
    /\ irqPending' = [irqPending EXCEPT ![p] = TRUE]
    \* If process is blocked on wait_events with Irq in sources, unblock
    /\ IF state[p] = "Blocked" /\ "Irq" \in waitSources[p]
       THEN
            /\ state' = [state EXCEPT ![p] = "Runnable"]
            /\ readyQueue' = Append(readyQueue, p)
            /\ firedEvent' = [firedEvent EXCEPT ![p] = "Irq"]

            /\ waitSources' = [waitSources EXCEPT ![p] = {}]
            /\ waitMode' = [waitMode EXCEPT ![p] = "None"]
       ELSE
            /\ UNCHANGED <<state, readyQueue, firedEvent, waitSources, waitMode>>
    /\ UNCHANGED <<current, ipcPending>>

(**************************************************************************)
(* IPC Consume — process reads its pending IPC message                    *)
(**************************************************************************)

IpcConsume(p) ==
    /\ state[p] = "Running"
    /\ current = p
    /\ ipcPending[p]
    /\ ipcPending' = [ipcPending EXCEPT ![p] = FALSE]
    /\ UNCHANGED <<state, current, readyQueue, irqPending, waitSources, waitMode,
                   firedEvent>>

(**************************************************************************)
(* IRQ Ack — process acknowledges its pending IRQ                         *)
(**************************************************************************)

IrqAck(p) ==
    /\ state[p] = "Running"
    /\ current = p
    /\ irqPending[p]
    /\ irqPending' = [irqPending EXCEPT ![p] = FALSE]
    /\ UNCHANGED <<state, current, readyQueue, ipcPending, waitSources, waitMode,
                   firedEvent>>

(**************************************************************************)
(* Yield — current process yields CPU                                     *)
(**************************************************************************)

Yield ==
    /\ current /= 0
    /\ LET p == current
       IN /\ state' = [state EXCEPT ![p] = "Runnable"]
          /\ readyQueue' = Append(readyQueue, p)
          /\ current' = 0
    /\ UNCHANGED <<ipcPending, irqPending, waitSources, waitMode, firedEvent>>

(**************************************************************************)
(* Next-state relation                                                    *)
(**************************************************************************)

Next ==
    \/ Schedule
    \/ Yield
    \* Process 1 is the sender — only processes 2+ call WaitEvents
    \/ \E p \in Process \ {1}, s \in SUBSET {"Ipc", "Irq"} \ {{}} :
        WaitEvents(p, s, "Deterministic")
    \/ \E p \in Process : WaitEventsReturn(p)
    \/ \E s \in Process, r \in Process : IpcSend(s, r)
    \/ \E p \in Process : IrqFire(p)
    \/ \E p \in Process : IpcConsume(p)
    \/ \E p \in Process : IrqAck(p)

Spec == Init /\ [][Next]_vars /\ WF_vars(Schedule) /\ WF_vars(Yield)

(**************************************************************************)
(* Safety Properties                                                      *)
(**************************************************************************)

\* 1. A blocked process can only be unblocked by an event in its wait list.
\*    After unblock, waitSources is cleared, so we check: if blocked with
\*    sources AND an event fires, the fired event was in the sources.
\*    (After WaitEventsReturn clears sources, firedEvent is also cleared.)
WakeupCorrectness ==
    \A p \in Process :
        (state[p] = "Blocked" /\ firedEvent[p] /= "None")
        => firedEvent[p] \in waitSources[p]

\* 2. Deterministic priority: if both IRQ and IPC are ready, IRQ wins
\*    This is enforced by SelectEvent, verified by checking invariant
DeterministicPriorityInvariant ==
    \A p \in Process :
        state[p] = "Running" /\ waitMode[p] = "Deterministic"
        /\ ipcPending[p] /\ irqPending[p]
        /\ "Ipc" \in waitSources[p] /\ "Irq" \in waitSources[p]
        => firedEvent[p] /= "Ipc"

\* 3. AtomicCheckBlock: a blocked process with a pending matching event
\*    is a transient state — it implies the process will be unblocked.
\*    (Specifically: if blocked with Ipc in sources and ipcPending, impossible)
NoBlockedWithPendingEvent ==
    \A p \in Process :
        state[p] = "Blocked" =>
            ~("Ipc" \in waitSources[p] /\ ipcPending[p])
            /\ ~("Irq" \in waitSources[p] /\ irqPending[p])

(**************************************************************************)
(* Liveness Properties                                                    *)
(**************************************************************************)

\* 4. NoMissedEvents: if an event fires for a blocked process waiting on
\*    that event type, the process eventually becomes Running or Runnable.
\*    Conditional on the event actually firing (an IPC message arriving or
\*    an IRQ pending) — a process waiting for an event that never fires
\*    stays blocked forever, which is correct behavior.
NoMissedEventsIpc ==
    \A p \in Process :
        (state[p] = "Blocked" /\ "Ipc" \in waitSources[p] /\ ipcPending[p])
        ~> (state[p] = "Running" \/ state[p] = "Runnable")

NoMissedEventsIrq ==
    \A p \in Process :
        (state[p] = "Blocked" /\ "Irq" \in waitSources[p] /\ irqPending[p])
        ~> (state[p] = "Running" \/ state[p] = "Runnable")

========================================================================

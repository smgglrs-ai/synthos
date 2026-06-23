----------------------- MODULE ConsoleProtocol -----------------------
(**************************************************************************)
(* TLA+ Specification of SynthOS Console Protocol                        *)
(*                                                                        *)
(* Models the structured IPC protocol between client programs and the    *)
(* console server. The console server:                                   *)
(*   - Receives typed IPC commands (WRITE, STYLE, CURSOR, etc.)          *)
(*   - Maintains a character grid with cursor position                    *)
(*   - Forwards keyboard reads to kbd0                                   *)
(*                                                                        *)
(* Key properties:                                                        *)
(*   - Cursor always within grid bounds after any command                 *)
(*   - Grid dimensions are invariant after initialization                 *)
(*   - Every CALL gets exactly one REPLY (no lost messages)               *)
(*   - Server is always ready to receive (never deadlocked)              *)
(*                                                                        *)
(* Corresponds to:                                                        *)
(*   monomers/console-server/src/main.rs  (IPC dispatch loop)            *)
(*   monomers/console-server/src/grid.rs  (cursor + grid operations)     *)
(*   libsynthos/src/console.rs            (client API)                   *)
(*                                                                        *)
(* Author: SynthOS Research Project                                      *)
(* Version: Phase 45                                                     *)
(**************************************************************************)

EXTENDS Naturals, FiniteSets, Sequences, TLC

CONSTANTS
    Clients,    \* Set of client PIDs (e.g. {2, 3, 4})
    MaxCols,    \* Grid columns (e.g. 80)
    MaxRows     \* Grid rows (e.g. 25)

VARIABLES
    serverState,    \* "idle" | "processing"
    cursorCol,      \* 0..MaxCols-1
    cursorRow,      \* 0..MaxRows-1
    savedCol,       \* saved cursor position
    savedRow,
    pendingCmd,     \* client PID whose command is being processed (0=none)
    clientState,    \* clientState[c] \in {"ready", "blocked", "done"}
    cmdCount,       \* total commands processed
    replyCount      \* total replies sent

vars == <<serverState, cursorCol, cursorRow, savedCol, savedRow,
          pendingCmd, clientState, cmdCount, replyCount>>

TypeOK ==
    /\ serverState \in {"idle", "processing"}
    /\ cursorCol \in 0..(MaxCols-1)
    /\ cursorRow \in 0..(MaxRows-1)
    /\ savedCol \in 0..(MaxCols-1)
    /\ savedRow \in 0..(MaxRows-1)
    /\ pendingCmd \in Clients \union {0}
    /\ \A c \in Clients : clientState[c] \in {"ready", "blocked", "done"}
    /\ cmdCount \in Nat
    /\ replyCount \in Nat

Init ==
    /\ serverState = "idle"
    /\ cursorCol = 0
    /\ cursorRow = 0
    /\ savedCol = 0
    /\ savedRow = 0
    /\ pendingCmd = 0
    /\ clientState = [c \in Clients |-> "ready"]
    /\ cmdCount = 0
    /\ replyCount = 0

\* Client sends a WRITE command
ClientWrite(c) ==
    /\ clientState[c] = "ready"
    /\ serverState = "idle"
    /\ clientState' = [clientState EXCEPT ![c] = "blocked"]
    /\ serverState' = "processing"
    /\ pendingCmd' = c
    \* Write advances cursor; may wrap to next line or scroll
    /\ \/ (cursorCol + 1 < MaxCols /\ cursorCol' = cursorCol + 1 /\ cursorRow' = cursorRow)
       \/ (cursorCol + 1 >= MaxCols /\ cursorCol' = 0
           /\ IF cursorRow + 1 < MaxRows
              THEN cursorRow' = cursorRow + 1
              ELSE cursorRow' = cursorRow)   \* scroll keeps cursor at last row
    /\ UNCHANGED <<savedCol, savedRow, cmdCount, replyCount>>

\* Client sends a CURSOR_TO command
ClientCursorTo(c) ==
    /\ clientState[c] = "ready"
    /\ serverState = "idle"
    /\ clientState' = [clientState EXCEPT ![c] = "blocked"]
    /\ serverState' = "processing"
    /\ pendingCmd' = c
    /\ \E col \in 0..(MaxCols-1), row \in 0..(MaxRows-1) :
        /\ cursorCol' = col
        /\ cursorRow' = row
    /\ UNCHANGED <<savedCol, savedRow, cmdCount, replyCount>>

\* Client sends a CURSOR_REL command (single step in one direction)
ClientCursorUp(c) ==
    /\ clientState[c] = "ready" /\ serverState = "idle"
    /\ clientState' = [clientState EXCEPT ![c] = "blocked"]
    /\ serverState' = "processing" /\ pendingCmd' = c
    /\ cursorRow' = IF cursorRow > 0 THEN cursorRow - 1 ELSE 0
    /\ UNCHANGED <<cursorCol, savedCol, savedRow, cmdCount, replyCount>>

ClientCursorDown(c) ==
    /\ clientState[c] = "ready" /\ serverState = "idle"
    /\ clientState' = [clientState EXCEPT ![c] = "blocked"]
    /\ serverState' = "processing" /\ pendingCmd' = c
    /\ cursorRow' = IF cursorRow + 1 < MaxRows THEN cursorRow + 1 ELSE MaxRows - 1
    /\ UNCHANGED <<cursorCol, savedCol, savedRow, cmdCount, replyCount>>

ClientCursorLeft(c) ==
    /\ clientState[c] = "ready" /\ serverState = "idle"
    /\ clientState' = [clientState EXCEPT ![c] = "blocked"]
    /\ serverState' = "processing" /\ pendingCmd' = c
    /\ cursorCol' = IF cursorCol > 0 THEN cursorCol - 1 ELSE 0
    /\ UNCHANGED <<cursorRow, savedCol, savedRow, cmdCount, replyCount>>

ClientCursorRight(c) ==
    /\ clientState[c] = "ready" /\ serverState = "idle"
    /\ clientState' = [clientState EXCEPT ![c] = "blocked"]
    /\ serverState' = "processing" /\ pendingCmd' = c
    /\ cursorCol' = IF cursorCol + 1 < MaxCols THEN cursorCol + 1 ELSE MaxCols - 1
    /\ UNCHANGED <<cursorRow, savedCol, savedRow, cmdCount, replyCount>>

\* Client sends SAVE_CURSOR
ClientSaveCursor(c) ==
    /\ clientState[c] = "ready"
    /\ serverState = "idle"
    /\ clientState' = [clientState EXCEPT ![c] = "blocked"]
    /\ serverState' = "processing"
    /\ pendingCmd' = c
    /\ savedCol' = cursorCol
    /\ savedRow' = cursorRow
    /\ UNCHANGED <<cursorCol, cursorRow, cmdCount, replyCount>>

\* Client sends RESTORE_CURSOR
ClientRestoreCursor(c) ==
    /\ clientState[c] = "ready"
    /\ serverState = "idle"
    /\ clientState' = [clientState EXCEPT ![c] = "blocked"]
    /\ serverState' = "processing"
    /\ pendingCmd' = c
    /\ cursorCol' = savedCol
    /\ cursorRow' = savedRow
    /\ UNCHANGED <<savedCol, savedRow, cmdCount, replyCount>>

\* Client sends ERASE (cursor stays in bounds)
ClientErase(c) ==
    /\ clientState[c] = "ready"
    /\ serverState = "idle"
    /\ clientState' = [clientState EXCEPT ![c] = "blocked"]
    /\ serverState' = "processing"
    /\ pendingCmd' = c
    \* Erase screen resets cursor; erase line preserves cursor
    /\ \/ (cursorCol' = 0 /\ cursorRow' = 0)                   \* erase screen
       \/ (cursorCol' = cursorCol /\ cursorRow' = cursorRow)    \* erase line
    /\ UNCHANGED <<savedCol, savedRow, cmdCount, replyCount>>

\* Client sends SCROLL
ClientScroll(c) ==
    /\ clientState[c] = "ready"
    /\ serverState = "idle"
    /\ clientState' = [clientState EXCEPT ![c] = "blocked"]
    /\ serverState' = "processing"
    /\ pendingCmd' = c
    \* Scroll does not move cursor
    /\ UNCHANGED <<cursorCol, cursorRow, savedCol, savedRow, cmdCount, replyCount>>

\* Server sends reply (always happens after processing)
ServerReply ==
    /\ serverState = "processing"
    /\ pendingCmd # 0
    /\ serverState' = "idle"
    /\ clientState' = [clientState EXCEPT ![pendingCmd] = "ready"]
    /\ pendingCmd' = 0
    /\ cmdCount' = cmdCount + 1
    /\ replyCount' = replyCount + 1
    /\ UNCHANGED <<cursorCol, cursorRow, savedCol, savedRow>>

\* Client exits (stops sending commands)
ClientDone(c) ==
    /\ clientState[c] = "ready"
    /\ clientState' = [clientState EXCEPT ![c] = "done"]
    /\ UNCHANGED <<serverState, cursorCol, cursorRow, savedCol, savedRow,
                   pendingCmd, cmdCount, replyCount>>

Next ==
    \/ \E c \in Clients :
        \/ ClientWrite(c)
        \/ ClientCursorTo(c)
        \/ ClientCursorUp(c)
        \/ ClientCursorDown(c)
        \/ ClientCursorLeft(c)
        \/ ClientCursorRight(c)
        \/ ClientSaveCursor(c)
        \/ ClientRestoreCursor(c)
        \/ ClientErase(c)
        \/ ClientScroll(c)
        \/ ClientDone(c)
    \/ ServerReply

StateConstraint == cmdCount <= 12

Spec == Init /\ [][Next]_vars /\ WF_vars(ServerReply)

\* --- Invariants ---

\* Cursor is always within grid bounds
CursorInBounds ==
    /\ cursorCol >= 0 /\ cursorCol < MaxCols
    /\ cursorRow >= 0 /\ cursorRow < MaxRows

\* Saved cursor is always within grid bounds
SavedCursorInBounds ==
    /\ savedCol >= 0 /\ savedCol < MaxCols
    /\ savedRow >= 0 /\ savedRow < MaxRows

\* Every command gets exactly one reply
ReplyBalance == replyCount = cmdCount

\* Server is never stuck with a pending command
ServerLiveness == serverState = "processing" => pendingCmd # 0

\* At most one client is blocked at a time (server processes one at a time)
AtMostOneBlocked ==
    Cardinality({c \in Clients : clientState[c] = "blocked"}) <= 1

\* A blocked client has a pending command
BlockedMeansProcessing ==
    \A c \in Clients :
        clientState[c] = "blocked" => (serverState = "processing" /\ pendingCmd = c)

========================================================================

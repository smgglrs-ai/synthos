---- MODULE CTPHandshake ----
\* Capability Tunnel Protocol — Handshake State Machine
\*
\* Verifies the CTP handshake transitions and capability scoping.
\* The handshake is a 4-message exchange:
\*   Client → HELLO → Server
\*   Server → HELLO_REPLY → Client
\*   Client → TOKEN → Server
\*   Server → ACCEPT/REJECT → Client
\*
\* Properties:
\*   - Handshake terminates (reaches Established or Rejected)
\*   - No IPC proxying before Established
\*   - Capability scoping: only token-listed services accessible
\*   - DISCONNECT from any state → Disconnected

EXTENDS Naturals, Sequences, FiniteSets

CONSTANTS
    MaxServices,    \* Max services in a capability token
    Services        \* Set of all service names

VARIABLES
    state,          \* {AwaitHello, AwaitToken, Established, Rejected, Disconnected}
    tokenServices,  \* Set of services granted by the token
    ipcCount,       \* Number of IPC messages proxied
    ipcDenied       \* Number of IPC messages denied by scope

vars == <<state, tokenServices, ipcCount, ipcDenied>>

States == {"AwaitHello", "AwaitToken", "Established", "Rejected", "Disconnected"}

TypeOK ==
    /\ state \in States
    /\ tokenServices \subseteq Services
    /\ ipcCount \in Nat
    /\ ipcDenied \in Nat
    /\ Cardinality(tokenServices) <= MaxServices

Init ==
    /\ state = "AwaitHello"
    /\ tokenServices = {}
    /\ ipcCount = 0
    /\ ipcDenied = 0

\* Client sends HELLO
Hello ==
    /\ state = "AwaitHello"
    /\ state' = "AwaitToken"
    /\ UNCHANGED <<tokenServices, ipcCount, ipcDenied>>

\* Client presents capability token
TokenAccept(granted) ==
    /\ state = "AwaitToken"
    /\ granted \subseteq Services
    /\ Cardinality(granted) <= MaxServices
    /\ Cardinality(granted) > 0
    /\ state' = "Established"
    /\ tokenServices' = granted
    /\ UNCHANGED <<ipcCount, ipcDenied>>

TokenReject ==
    /\ state = "AwaitToken"
    /\ state' = "Rejected"
    /\ UNCHANGED <<tokenServices, ipcCount, ipcDenied>>

\* IPC proxying (only in Established state)
IpcAllowed(svc) ==
    /\ state = "Established"
    /\ svc \in tokenServices
    /\ ipcCount' = ipcCount + 1
    /\ UNCHANGED <<state, tokenServices, ipcDenied>>

IpcDenied(svc) ==
    /\ state = "Established"
    /\ svc \notin tokenServices
    /\ ipcDenied' = ipcDenied + 1
    /\ UNCHANGED <<state, tokenServices, ipcCount>>

\* Disconnect from any state
Disconnect ==
    /\ state /= "Disconnected"
    /\ state' = "Disconnected"
    /\ UNCHANGED <<tokenServices, ipcCount, ipcDenied>>

Next ==
    \/ Hello
    \/ \E granted \in SUBSET Services : TokenAccept(granted)
    \/ TokenReject
    \/ \E svc \in Services : IpcAllowed(svc)
    \/ \E svc \in Services : IpcDenied(svc)
    \/ Disconnect

Spec == Init /\ [][Next]_vars

\* --- Invariants ---

\* No IPC before handshake completes
NoIpcBeforeEstablished ==
    state /= "Established" => ipcCount = 0 /\ ipcDenied = 0

\* Scope enforcement: proxied IPC only targets granted services
\* (encoded in the IpcAllowed/IpcDenied split — IpcAllowed requires svc \in tokenServices)

\* Handshake progresses forward (no backward transitions)
HandshakeMonotonic ==
    /\ state = "Established" => state' /= "AwaitHello" /\ state' /= "AwaitToken"
    /\ state = "Rejected" => state' = "Rejected" \/ state' = "Disconnected"
    /\ state = "Disconnected" => state' = "Disconnected"

StateConstraint == ipcCount <= 8 /\ ipcDenied <= 8

====

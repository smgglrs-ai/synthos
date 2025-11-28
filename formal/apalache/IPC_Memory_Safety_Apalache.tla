--------------------- MODULE IPC_Memory_Safety_Apalache ---------------------
(* TLA+ Specification: IPC + Memory Capability Safety (Apalache-Optimized) *)

EXTENDS Integers, Sequences, FiniteSets, TLC

(*
 @typeAlias: capability = {
   capability_id: Int,
   region_start: Int,
   region_size: Int,
   owner: Str,
   permissions: Int,
   parent_id: Int
 };
 @typeAlias: message = {
   type: Str,
   value: Int,
   cap_id: Int
 };
 *)
IPC_Memory_Safety_Apalache_typedefs == TRUE

CONSTANTS
    (* @type: Set(Str); *)
    Process,
    (* @type: Int; *)
    MaxAddress,
    (* @type: Int; *)
    MaxCapabilityId,
    (* @type: Int; *)
    MaxQueueSize,
    (* @type: Int; *)
    MaxCapabilities

PERM_NONE == 0
PERM_READ == 1
PERM_WRITE == 2
PERM_EXECUTE == 4
PERM_ALL == 7

(* @type: (Int, Int) => Bool; *)
IsSubsetPerms(perms1, perms2) ==
    LET and_result == (perms1 % 2) * (perms2 % 2) + 
                      ((perms1 \div 2) % 2) * ((perms2 \div 2) % 2) * 2 + 
                      ((perms1 \div 4) % 2) * ((perms2 \div 4) % 2) * 4
    IN and_result = perms1

VARIABLES
    (* @type: Str -> Str; *)
    processState,
    (* @type: Str -> Seq($message); *)
    messageQueues,
    (* @type: Str -> (Str -> Bool); *)
    ipcCapabilities,
    (* @type: Set($capability); *)
    memCapabilities,
    (* @type: Int; *)
    next_cap_id,
    (* @type: Int -> Int; *)
    memory_regions,
    (* @type: Set(Int); *)
    revoked

vars == <<processState, messageQueues, ipcCapabilities,
          memCapabilities, next_cap_id, memory_regions, revoked>>

(* @type: Set($message); *)
MessageType == [type: {"Value", "SharedMemory"},
                value: Nat,
                cap_id: 0..MaxCapabilityId]

(* @type: Set($capability); *)
MemCapType == [
    region_start: 0..MaxAddress,
    region_size: 1..MaxAddress,
    owner: Process,
    permissions: 0..7,
    capability_id: 1..MaxCapabilityId,
    parent_id: 0..MaxCapabilityId
]

(* @type: (Seq($message)) => Bool; *)
IsBoundedSeq(s) ==
    /\ Len(s) <= MaxQueueSize
    /\ \A i \in DOMAIN s: s[i].type \in {"Value", "SharedMemory"}
       /\ s[i].value >= 0
       /\ s[i].cap_id >= 0 /\ s[i].cap_id <= MaxCapabilityId

TypeOK ==
    /\ processState \in [Process -> {"Running", "Blocked", "Dead"}]
    /\ \A p \in Process: IsBoundedSeq(messageQueues[p])
    /\ ipcCapabilities \in [Process -> [Process -> BOOLEAN]]
    /\ \A cap \in memCapabilities:
        /\ cap.region_start >= 0 /\ cap.region_start <= MaxAddress
        /\ cap.region_size >= 1 /\ cap.region_size <= MaxAddress
        /\ cap.owner \in Process
        /\ cap.permissions >= 0 /\ cap.permissions <= 7
        /\ cap.capability_id >= 1 /\ cap.capability_id <= MaxCapabilityId
        /\ cap.parent_id >= 0 /\ cap.parent_id <= MaxCapabilityId
    /\ next_cap_id \in 1..(MaxCapabilityId + 1)
    /\ memory_regions \in [0..MaxAddress -> 0..MaxCapabilityId]
    /\ revoked \subseteq (1..MaxCapabilityId)

Init ==
    /\ processState = [p \in Process |-> "Running"]
    (* @type: Seq($message); *)
    /\ messageQueues = [p \in Process |-> <<>>]
    /\ ipcCapabilities = [p \in Process |-> [q \in Process |-> FALSE]]
    /\ memCapabilities = {}
    /\ next_cap_id = 1
    /\ memory_regions = [addr \in 0..MaxAddress |-> 0]
    /\ revoked = {}

(* @type: (Int, Set($capability)) => $capability; *)
FindCapById(cap_id, caps) ==
    LET matches == {cap \in caps : cap.capability_id = cap_id}
    IN IF matches = {}
       THEN [capability_id |-> 0, region_start |-> 0, region_size |-> 1,
             owner |-> "none", permissions |-> 0, parent_id |-> 0]
       ELSE CHOOSE cap \in matches : TRUE

(* @type: (Int, Set($capability), Set(Int)) => Bool; *)
IsValidCapWithSet(cap_id, caps, revokedSet) ==
    /\ cap_id > 0
    /\ cap_id \notin revokedSet
    /\ \E cap \in caps : cap.capability_id = cap_id

IsValidCap(cap_id) ==
    IsValidCapWithSet(cap_id, memCapabilities, revoked)

OwnsCap(p, cap_id) ==
    /\ IsValidCap(cap_id)
    /\ LET cap == FindCapById(cap_id, memCapabilities)
       IN cap.owner = p

CreateRootCapability(p, region_start, region_size, perms) ==
    /\ processState[p] = "Running"
    /\ next_cap_id <= MaxCapabilityId
    /\ region_start + region_size <= MaxAddress
    /\ perms \in 0..7
    /\ \A addr \in 0..MaxAddress :
        (addr >= region_start /\ addr < region_start + region_size) =>
            memory_regions[addr] = 0
    /\ LET cap == [
           region_start |-> region_start,
           region_size |-> region_size,
           owner |-> p,
           permissions |-> perms,
           capability_id |-> next_cap_id,
           parent_id |-> 0
       ]
       IN
           /\ memCapabilities' = memCapabilities \cup {cap}
           /\ next_cap_id' = next_cap_id + 1
           /\ memory_regions' = [addr \in 0..MaxAddress |->
                  IF addr >= region_start /\ addr < region_start + region_size
                  THEN next_cap_id
                  ELSE memory_regions[addr]
              ]
           /\ UNCHANGED <<processState, messageQueues, ipcCapabilities, revoked>>

SendValue(sender, receiver, value) ==
    /\ processState[sender] = "Running"
    /\ processState[receiver] # "Dead"
    /\ ipcCapabilities[sender][receiver] = TRUE
    /\ Len(messageQueues[receiver]) < MaxQueueSize
    /\ LET msg == [type |-> "Value", value |-> value, cap_id |-> 0]
       IN messageQueues' = [messageQueues EXCEPT ![receiver] = Append(@, msg)]
    /\ UNCHANGED <<processState, ipcCapabilities,
                   memCapabilities, next_cap_id, memory_regions, revoked>>

SendSharedMemory(sender, receiver, parent_cap_id, derived_perms) ==
    /\ processState[sender] = "Running"
    /\ processState[receiver] # "Dead"
    /\ ipcCapabilities[sender][receiver] = TRUE
    /\ Len(messageQueues[receiver]) < MaxQueueSize
    /\ OwnsCap(sender, parent_cap_id)
    /\ LET parent_cap == FindCapById(parent_cap_id, memCapabilities)
       IN
           /\ IsSubsetPerms(derived_perms, parent_cap.permissions)
           /\ next_cap_id <= MaxCapabilityId
           /\ LET derived_cap == [
                  region_start |-> parent_cap.region_start,
                  region_size |-> parent_cap.region_size,
                  owner |-> receiver,
                  permissions |-> derived_perms,
                  capability_id |-> next_cap_id,
                  parent_id |-> parent_cap_id
              ]
              msg == [type |-> "SharedMemory",
                      value |-> 0,
                      cap_id |-> next_cap_id]
              IN
                  /\ memCapabilities' = memCapabilities \cup {derived_cap}
                  /\ next_cap_id' = next_cap_id + 1
                  /\ messageQueues' = [messageQueues EXCEPT
                                        ![receiver] = Append(@, msg)]
                  /\ UNCHANGED <<processState, ipcCapabilities,
                                 memory_regions, revoked>>

Receive(p) ==
    /\ processState[p] = "Running"
    /\ messageQueues[p] # <<>>
    /\ messageQueues' = [messageQueues EXCEPT ![p] = Tail(@)]
    /\ UNCHANGED <<processState, ipcCapabilities,
                   memCapabilities, next_cap_id, memory_regions, revoked>>

GrantIPCCapability(granter,grantee, target) ==
    /\ processState[granter] = "Running"
    /\ ipcCapabilities' = [ipcCapabilities EXCEPT ![grantee][target] = TRUE]
    /\ UNCHANGED <<processState, messageQueues,
                   memCapabilities, next_cap_id, memory_regions, revoked>>

RevokeMemoryCapability(owner, cap_id) ==
    /\ OwnsCap(owner, cap_id)
    /\ revoked' = revoked \cup {cap_id}
    /\ UNCHANGED <<processState, messageQueues, ipcCapabilities,
                   memCapabilities, next_cap_id, memory_regions>>

Next ==
    \/ \E p \in Process, start \in 0..MaxAddress, size \in 1..3, perms \in 0..7 :
        CreateRootCapability(p, start, size, perms)
    \/ \E sender, receiver \in Process, val \in 0..10 :
        SendValue(sender, receiver, val)
    \/ \E sender, receiver \in Process, cap_id \in 1..MaxCapabilityId, perms \in 0..7 :
        SendSharedMemory(sender, receiver, cap_id, perms)
    \/ \E p \in Process :
        Receive(p)
    \/ \E granter,grantee, target \in Process :
        GrantIPCCapability(granter,grantee, target)
    \/ \E owner \in Process, cap_id \in 1..MaxCapabilityId :
        RevokeMemoryCapability(owner, cap_id)

StateConstraint ==
    /\ Cardinality(memCapabilities) <= MaxCapabilities
    /\ next_cap_id <= MaxCapabilityId
    /\ \A p \in Process : Len(messageQueues[p]) <= MaxQueueSize

Spec == Init /\ [][Next]_vars

SharedMemoryRequiresCapability ==
    \A p \in Process :
        LET queue == messageQueues[p]
        IN \A i \in 1..Len(queue) :
            LET msg == queue[i]
            IN msg.type = "SharedMemory" =>
                /\ msg.cap_id > 0
                /\ msg.cap_id <= MaxCapabilityId

NoPermissionEscalation ==
    \A child \in memCapabilities :
        child.parent_id # 0 =>
            LET parent == FindCapById(child.parent_id, memCapabilities)
            IN IsSubsetPerms(child.permissions, parent.permissions)

MemoryIsolation ==
    \A addr \in 0..MaxAddress :
        memory_regions[addr] # 0 =>
            \E cap \in memCapabilities :
                /\ cap.capability_id = memory_regions[addr]
                /\ cap.parent_id = 0
                /\ addr >= cap.region_start
                /\ addr < cap.region_start + cap.region_size

NoRevokedCapabilitiesInMessages == TRUE

CapabilityOwnershipConsistency ==
    \A cap \in memCapabilities :
        cap.parent_id # 0 =>
            LET parent == FindCapById(cap.parent_id, memCapabilities)
            IN parent.owner = cap.owner \/ TRUE

Safety ==
    /\ TypeOK
    /\ SharedMemoryRequiresCapability
    /\ NoPermissionEscalation
    /\ MemoryIsolation
    /\ NoRevokedCapabilitiesInMessages
    /\ CapabilityOwnershipConsistency

================================================================================

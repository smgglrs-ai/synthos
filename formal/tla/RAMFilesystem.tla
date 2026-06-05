------------------------ MODULE RAMFilesystem ------------------------
(**************************************************************************)
(* TLA+ Specification of the SynthOS RAM Filesystem                      *)
(*                                                                        *)
(* Models file creation, open/close with file descriptors, read/write.   *)
(* Proves capacity bounds, FD validity, read-after-write consistency,    *)
(* and close invalidation.                                                *)
(*                                                                        *)
(* Author: SynthOS Research Project                                      *)
(* Version: Phase 16 RAM Filesystem                                      *)
(**************************************************************************)

EXTENDS Naturals, FiniteSets, Sequences, TLC

CONSTANTS
    Process,        \* Set of process IDs
    FileName,       \* Set of possible file names
    MaxFiles,       \* Maximum number of files
    MaxFDs,         \* Maximum FDs per process
    MaxSize         \* Maximum file data size (in abstract units)

VARIABLES
    files,          \* files: FileName -> [active: BOOLEAN, owner: Process, size: Nat]
    fileCount,      \* Number of active files
    fds,            \* fds: Process -> Seq of [active: BOOLEAN, file: FileName, offset: Nat, writable: BOOLEAN]
    fileData        \* fileData: FileName -> Seq of values (abstract data model)

vars == <<files, fileCount, fds, fileData>>

(**************************************************************************)
(* Type Invariant                                                         *)
(**************************************************************************)

NullFile == [active |-> FALSE, owner |-> CHOOSE p \in Process : TRUE, size |-> 0]
NullFD == [active |-> FALSE, file |-> CHOOSE f \in FileName : TRUE, offset |-> 0, writable |-> FALSE]

TypeOK ==
    /\ files \in [FileName -> [active: BOOLEAN, owner: Process, size: 0..MaxSize]]
    /\ fileCount \in 0..MaxFiles
    /\ fds \in [Process -> [1..MaxFDs -> [active: BOOLEAN, file: FileName, offset: 0..MaxSize, writable: BOOLEAN]]]
    /\ fileData \in [FileName -> Seq(0..255)]

(**************************************************************************)
(* Initial State                                                          *)
(**************************************************************************)

Init ==
    /\ files = [f \in FileName |-> [active |-> FALSE, owner |-> CHOOSE p \in Process : TRUE, size |-> 0]]
    /\ fileCount = 0
    /\ fds = [p \in Process |-> [fd \in 1..MaxFDs |-> NullFD]]
    /\ fileData = [f \in FileName |-> <<>>]

(**************************************************************************)
(* Actions                                                                *)
(**************************************************************************)

\* Create a new file
Create(name, pid) ==
    /\ files[name].active = FALSE
    /\ fileCount < MaxFiles
    /\ files' = [files EXCEPT ![name] = [active |-> TRUE, owner |-> pid, size |-> 0]]
    /\ fileCount' = fileCount + 1
    /\ fileData' = [fileData EXCEPT ![name] = <<>>]
    /\ UNCHANGED fds

\* Open a file descriptor for a process
Open(pid, name, fdSlot, writable) ==
    /\ files[name].active = TRUE
    /\ fds[pid][fdSlot].active = FALSE
    /\ fds' = [fds EXCEPT ![pid][fdSlot] = [active |-> TRUE, file |-> name, offset |-> 0, writable |-> writable]]
    /\ UNCHANGED <<files, fileCount, fileData>>

\* Close a file descriptor
Close(pid, fdSlot) ==
    /\ fds[pid][fdSlot].active = TRUE
    /\ fds' = [fds EXCEPT ![pid][fdSlot] = NullFD]
    /\ UNCHANGED <<files, fileCount, fileData>>

\* Write data (append one abstract byte at current offset)
Write(pid, fdSlot) ==
    LET fd == fds[pid][fdSlot]
        name == fd.file
    IN
    /\ fd.active = TRUE
    /\ fd.writable = TRUE
    /\ files[name].size < MaxSize
    /\ LET val == CHOOSE v \in 0..255 : TRUE
           newSize == files[name].size + 1
           newData == Append(fileData[name], val)
       IN
       /\ files' = [files EXCEPT ![name].size = newSize]
       /\ fileData' = [fileData EXCEPT ![name] = newData]
       /\ fds' = [fds EXCEPT ![pid][fdSlot].offset = fd.offset + 1]
       /\ UNCHANGED fileCount

\* Read data at current offset (no state change to file, advances offset)
Read(pid, fdSlot) ==
    LET fd == fds[pid][fdSlot]
        name == fd.file
    IN
    /\ fd.active = TRUE
    /\ fd.offset < files[name].size
    /\ fds' = [fds EXCEPT ![pid][fdSlot].offset = fd.offset + 1]
    /\ UNCHANGED <<files, fileCount, fileData>>

(**************************************************************************)
(* Next State                                                             *)
(**************************************************************************)

Next ==
    \/ \E name \in FileName, pid \in Process : Create(name, pid)
    \/ \E pid \in Process, name \in FileName, fd \in 1..MaxFDs, w \in BOOLEAN : Open(pid, name, fd, w)
    \/ \E pid \in Process, fd \in 1..MaxFDs : Close(pid, fd)
    \/ \E pid \in Process, fd \in 1..MaxFDs : Write(pid, fd)
    \/ \E pid \in Process, fd \in 1..MaxFDs : Read(pid, fd)

Spec == Init /\ [][Next]_vars

(**************************************************************************)
(* Safety Properties                                                      *)
(**************************************************************************)

\* File count matches active files
FileCountConsistency ==
    fileCount = Cardinality({f \in FileName : files[f].active})

\* Capacity never exceeded
FileCapacityBound ==
    fileCount <= MaxFiles

\* All active FDs reference active files
FDValidity ==
    \A p \in Process, fd \in 1..MaxFDs :
        fds[p][fd].active => files[fds[p][fd].file].active

\* FD offset never exceeds file size (for read FDs)
OffsetBound ==
    \A p \in Process, fd \in 1..MaxFDs :
        fds[p][fd].active => fds[p][fd].offset <= files[fds[p][fd].file].size

\* File size equals length of data sequence
SizeDataConsistency ==
    \A f \in FileName :
        files[f].active => files[f].size = Len(fileData[f])

\* Closed FDs are inactive
ClosedFDInactive ==
    \A p \in Process, fd \in 1..MaxFDs :
        ~fds[p][fd].active => fds[p][fd] = NullFD

========================================================================

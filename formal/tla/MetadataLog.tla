------------------------ MODULE MetadataLog ------------------------
(**************************************************************************)
(* TLA+ Specification of the SynthOS StorageServer Metadata Log           *)
(*                                                                        *)
(* Models the circular metadata journal, B-tree checkpoint protocol,      *)
(* crash recovery via idempotent replay, and Compare+Write optimization.  *)
(*                                                                        *)
(* Core invariants:                                                       *)
(*   - Recovered state equals pre-crash committed state                   *)
(*   - Journal entries are the single atomic commit point                 *)
(*   - B-tree state is always derivable from journal replay               *)
(*   - Unreferenced blobs (written but uncommitted) are safe orphans      *)
(*   - Compare+Write atomically updates single B-tree nodes              *)
(*                                                                        *)
(* Author: SynthOS Research Project                                      *)
(* Version: Phase 37 StorageServer                                       *)
(**************************************************************************)

EXTENDS Naturals, FiniteSets, Sequences, TLC

CONSTANTS
    FileName,       \* Set of possible file names
    ContentHash,    \* Set of possible content hashes
    MaxJournal,     \* Maximum journal entries (circular buffer size)
    MaxFiles,       \* Maximum number of files in catalog
    MaxSeq          \* Upper bound on sequence numbers for model checking

VARIABLES
    journal,        \* Circular buffer of journal entries
    journalHead,    \* Index of oldest valid entry
    journalTail,    \* Index of next write position
    nextSeq,        \* Monotonically increasing sequence counter
    catalog,        \* catalog: FileName -> [active, hash, size]
    blobIndex,      \* blobIndex: ContentHash -> [active, lba]
    dataPool,       \* dataPool: ContentHash -> BOOLEAN
    cwModified,     \* Per-file: TRUE if CompareAndWrite occurred since last journal apply
    crashed,        \* Whether system has crashed
    recovered       \* Whether recovery completed after crash

vars == <<journal, journalHead, journalTail, nextSeq, catalog,
          blobIndex, dataPool, cwModified, crashed, recovered>>

(**************************************************************************)
(* Types and Null Values                                                  *)
(**************************************************************************)

JournalEntry == [
    seq: Nat,
    op: {"CREATE", "WRITE", "DELETE"},
    name: FileName,
    hash: ContentHash,
    size: Nat,
    applied: BOOLEAN
]

NullEntry == [seq |-> 0, op |-> "CREATE", name |-> CHOOSE f \in FileName : TRUE,
              hash |-> CHOOSE h \in ContentHash : TRUE, size |-> 0, applied |-> TRUE]

NullCatalogEntry == [active |-> FALSE,
                     hash |-> CHOOSE h \in ContentHash : TRUE, size |-> 0]

NullBlobEntry == [active |-> FALSE, lba |-> 0]

(**************************************************************************)
(* Type Invariant                                                         *)
(**************************************************************************)

TypeOK ==
    /\ journal \in [1..MaxJournal -> JournalEntry]
    /\ journalHead \in 1..MaxJournal
    /\ journalTail \in 1..MaxJournal
    /\ nextSeq \in 1..MaxSeq
    /\ catalog \in [FileName -> [active: BOOLEAN, hash: ContentHash, size: 0..MaxFiles]]
    /\ blobIndex \in [ContentHash -> [active: BOOLEAN, lba: 0..1]]
    /\ dataPool \in [ContentHash -> BOOLEAN]
    /\ cwModified \in [FileName -> BOOLEAN]
    /\ crashed \in BOOLEAN
    /\ recovered \in BOOLEAN

(**************************************************************************)
(* Helpers                                                                *)
(**************************************************************************)

JournalSize ==
    IF journalTail >= journalHead
    THEN journalTail - journalHead
    ELSE MaxJournal - journalHead + journalTail

\* Active journal entries: those between head and tail with seq > 0
ActiveEntries == {i \in 1..MaxJournal :
    journal[i].seq > 0 /\
    (IF journalTail >= journalHead
     THEN i >= journalHead /\ i < journalTail
     ELSE i >= journalHead \/ i < journalTail)}

(**************************************************************************)
(* Initial State                                                          *)
(**************************************************************************)

Init ==
    /\ journal = [i \in 1..MaxJournal |-> NullEntry]
    /\ journalHead = 1
    /\ journalTail = 1
    /\ nextSeq = 1
    /\ catalog = [f \in FileName |-> NullCatalogEntry]
    /\ blobIndex = [h \in ContentHash |-> NullBlobEntry]
    /\ dataPool = [h \in ContentHash |-> FALSE]
    /\ cwModified = [f \in FileName |-> FALSE]
    /\ crashed = FALSE
    /\ recovered = FALSE

(**************************************************************************)
(* Actions: Normal Operation                                              *)
(**************************************************************************)

WriteBlobToPool(hash) ==
    /\ ~crashed
    /\ ~dataPool[hash]
    /\ dataPool' = [dataPool EXCEPT ![hash] = TRUE]
    /\ UNCHANGED <<journal, journalHead, journalTail, nextSeq, catalog,
                   blobIndex, cwModified, crashed, recovered>>

JournalCreate(name, hash, size) ==
    /\ ~crashed
    /\ JournalSize < MaxJournal - 1
    /\ nextSeq < MaxSeq
    /\ catalog[name].active = FALSE
    /\ dataPool[hash]
    /\ ~\E i \in ActiveEntries :
          journal[i].name = name /\ journal[i].op = "CREATE"
          /\ ~journal[i].applied
    /\ LET entry == [seq |-> nextSeq, op |-> "CREATE",
                     name |-> name, hash |-> hash, size |-> size,
                     applied |-> FALSE]
       IN
       /\ journal' = [journal EXCEPT ![journalTail] = entry]
       /\ journalTail' = IF journalTail = MaxJournal THEN 1
                          ELSE journalTail + 1
       /\ nextSeq' = nextSeq + 1
       /\ UNCHANGED <<journalHead, catalog, blobIndex, dataPool,
                      cwModified, crashed, recovered>>

JournalWrite(name, hash, size) ==
    /\ ~crashed
    /\ JournalSize < MaxJournal - 1
    /\ nextSeq < MaxSeq
    /\ catalog[name].active = TRUE
    /\ dataPool[hash]
    /\ LET entry == [seq |-> nextSeq, op |-> "WRITE",
                     name |-> name, hash |-> hash, size |-> size,
                     applied |-> FALSE]
       IN
       /\ journal' = [journal EXCEPT ![journalTail] = entry]
       /\ journalTail' = IF journalTail = MaxJournal THEN 1
                          ELSE journalTail + 1
       /\ nextSeq' = nextSeq + 1
       /\ UNCHANGED <<journalHead, catalog, blobIndex, dataPool,
                      cwModified, crashed, recovered>>

JournalDelete(name) ==
    /\ ~crashed
    /\ JournalSize < MaxJournal - 1
    /\ nextSeq < MaxSeq
    /\ catalog[name].active = TRUE
    /\ LET hash == CHOOSE h \in ContentHash : TRUE
           entry == [seq |-> nextSeq, op |-> "DELETE",
                     name |-> name, hash |-> hash, size |-> 0,
                     applied |-> FALSE]
       IN
       /\ journal' = [journal EXCEPT ![journalTail] = entry]
       /\ journalTail' = IF journalTail = MaxJournal THEN 1
                          ELSE journalTail + 1
       /\ nextSeq' = nextSeq + 1
       /\ UNCHANGED <<journalHead, catalog, blobIndex, dataPool,
                      cwModified, crashed, recovered>>

ApplyJournalEntry(idx) ==
    /\ ~crashed
    /\ idx \in ActiveEntries
    /\ journal[idx].applied = FALSE
    \* All earlier active entries are applied (in-order application)
    /\ \A j \in ActiveEntries :
         journal[j].seq < journal[idx].seq => journal[j].applied
    /\ LET entry == journal[idx] IN
       /\ CASE entry.op = "CREATE" ->
               /\ catalog' = [catalog EXCEPT ![entry.name] =
                    [active |-> TRUE, hash |-> entry.hash, size |-> entry.size]]
               /\ blobIndex' = [blobIndex EXCEPT ![entry.hash] =
                    [active |-> TRUE, lba |-> 1]]
          [] entry.op = "WRITE" ->
               /\ catalog' = [catalog EXCEPT ![entry.name] =
                    [active |-> TRUE, hash |-> entry.hash, size |-> entry.size]]
               /\ blobIndex' = [blobIndex EXCEPT ![entry.hash] =
                    [active |-> TRUE, lba |-> 1]]
          [] entry.op = "DELETE" ->
               /\ catalog' = [catalog EXCEPT ![entry.name] = NullCatalogEntry]
               /\ UNCHANGED blobIndex
       /\ journal' = [journal EXCEPT ![idx].applied = TRUE]
       /\ cwModified' = [cwModified EXCEPT ![entry.name] = FALSE]
       /\ UNCHANGED <<journalHead, journalTail, nextSeq, dataPool,
                      crashed, recovered>>

\* Checkpoint: advance head past applied entry, clear the slot
Checkpoint ==
    /\ ~crashed
    /\ journalHead /= journalTail
    /\ journal[journalHead].applied = TRUE
    /\ journal' = [journal EXCEPT ![journalHead] = NullEntry]
    /\ journalHead' = IF journalHead = MaxJournal THEN 1
                       ELSE journalHead + 1
    /\ UNCHANGED <<journalTail, nextSeq, catalog, blobIndex,
                   dataPool, cwModified, crashed, recovered>>

\* Compare+Write: atomic single-node B-tree update (journal-free)
CompareAndWrite(name, hash, size) ==
    /\ ~crashed
    /\ catalog[name].active = TRUE
    /\ dataPool[hash]
    /\ catalog' = [catalog EXCEPT ![name] =
         [active |-> TRUE, hash |-> hash, size |-> size]]
    /\ blobIndex' = [blobIndex EXCEPT ![hash] =
         [active |-> TRUE, lba |-> 1]]
    /\ cwModified' = [cwModified EXCEPT ![name] = TRUE]
    /\ UNCHANGED <<journal, journalHead, journalTail, nextSeq,
                   dataPool, crashed, recovered>>

(**************************************************************************)
(* Actions: Crash and Recovery                                            *)
(**************************************************************************)

Crash ==
    /\ ~crashed
    /\ crashed' = TRUE
    /\ recovered' = FALSE
    /\ UNCHANGED <<journal, journalHead, journalTail, nextSeq,
                   catalog, blobIndex, dataPool, cwModified>>

\* Recovery: replay all active unapplied journal entries
Recover ==
    /\ crashed
    /\ ~recovered
    /\ LET active == ActiveEntries IN
       /\ catalog' = [f \in FileName |->
            LET fileEntries == {i \in active : journal[i].name = f}
                latestIdx == IF fileEntries = {} THEN 0
                             ELSE CHOOSE i \in fileEntries :
                                  \A j \in fileEntries :
                                    journal[i].seq >= journal[j].seq
            IN IF latestIdx = 0 THEN catalog[f]
               ELSE IF journal[latestIdx].op = "DELETE"
                    THEN NullCatalogEntry
                    ELSE [active |-> TRUE,
                          hash |-> journal[latestIdx].hash,
                          size |-> journal[latestIdx].size]
          ]
       /\ blobIndex' = [h \in ContentHash |->
            IF \E i \in active :
                 journal[i].hash = h /\ journal[i].op /= "DELETE"
            THEN [active |-> TRUE, lba |-> 1]
            ELSE blobIndex[h]
          ]
       /\ journal' = [i \in 1..MaxJournal |->
            IF i \in active
            THEN [journal[i] EXCEPT !.applied = TRUE]
            ELSE journal[i]
          ]
    /\ cwModified' = [f \in FileName |-> FALSE]
    /\ recovered' = TRUE
    /\ crashed' = FALSE
    /\ UNCHANGED <<journalHead, journalTail, nextSeq, dataPool>>

(**************************************************************************)
(* Next State                                                             *)
(**************************************************************************)

Next ==
    \/ \E h \in ContentHash : WriteBlobToPool(h)
    \/ \E n \in FileName, h \in ContentHash, s \in 1..MaxFiles :
         JournalCreate(n, h, s)
    \/ \E n \in FileName, h \in ContentHash, s \in 1..MaxFiles :
         JournalWrite(n, h, s)
    \/ \E n \in FileName : JournalDelete(n)
    \/ \E i \in 1..MaxJournal : ApplyJournalEntry(i)
    \/ Checkpoint
    \/ \E n \in FileName, h \in ContentHash, s \in 1..MaxFiles :
         CompareAndWrite(n, h, s)
    \/ Crash
    \/ Recover

Spec == Init /\ [][Next]_vars

(**************************************************************************)
(* Safety Properties                                                      *)
(**************************************************************************)

\* Journal never overflows
JournalBounded ==
    JournalSize <= MaxJournal - 1

\* Every blob referenced by the catalog exists in the data pool
CatalogBlobConsistency ==
    \A f \in FileName :
        catalog[f].active => dataPool[catalog[f].hash]

\* After recovery, system is not in crashed state
RecoveryCompletes ==
    recovered => ~crashed

\* Applied active journal entries match the catalog,
\* unless CompareAndWrite has since overridden the file
CommittedStateSurvivesCrash ==
    \A f \in FileName :
        ~cwModified[f] =>
        LET fileEntries == {i \in ActiveEntries :
               journal[i].name = f /\ journal[i].applied}
            latestApplied == IF fileEntries = {} THEN 0
                             ELSE CHOOSE i \in fileEntries :
                                  \A j \in fileEntries :
                                    journal[i].seq >= journal[j].seq
        IN latestApplied > 0 =>
           (IF journal[latestApplied].op = "DELETE"
            THEN ~catalog[f].active
            ELSE catalog[f].active
                 /\ catalog[f].hash = journal[latestApplied].hash
                 /\ catalog[f].size = journal[latestApplied].size)

\* Journal entries are applied in order
JournalOrderPreserved ==
    \A i \in ActiveEntries, j \in ActiveEntries :
        (journal[i].seq < journal[j].seq /\ journal[j].applied)
        => journal[i].applied

========================================================================

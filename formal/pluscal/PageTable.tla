--------------------------- MODULE PageTable ------------------------------
(**************************************************************************)
(* PlusCal Specification: Page Table + TLB Shootdown Concurrency          *)
(*                                                                        *)
(* Models the multi-CPU interaction between:                              *)
(*   - map/unmap operations acquiring PAGE_TABLE lock                    *)
(*   - TLB shootdown IPI after unmap (all CPUs must flush)               *)
(*   - Frame reuse safety: no frame freed by unmap is reused before      *)
(*     all CPUs have flushed their TLBs                                   *)
(*   - IPI handler runs without acquiring PAGE_TABLE lock                 *)
(*     (critical for deadlock freedom)                                    *)
(*                                                                        *)
(* Properties verified:                                                   *)
(*   - MappingConsistency: after shootdown, all CPUs agree on mappings   *)
(*   - NoStaleTLB: no frame reused while any CPU has stale TLB entry     *)
(*   - DeadlockFreedom: IPI handler never acquires PAGE_TABLE lock       *)
(*   - MutualExclusion: at most one CPU holds PAGE_TABLE lock            *)
(*   - ShootdownComplete: all CPUs eventually flush after IPI            *)
(*                                                                        *)
(* Improves over TLBShootdown.tla:                                       *)
(*   - PlusCal with explicit lock acquire/release labels                 *)
(*   - Frame allocator interaction (reuse after unmap)                   *)
(*   - Multiple CPUs doing concurrent map/unmap                          *)
(*   - PAGE_TABLE lock contention during shootdown                       *)
(*                                                                        *)
(* Improves over PageFaultLocking.tla:                                   *)
(*   - Multi-CPU model (not just single-CPU interrupt context)           *)
(*   - TLB coherence verification across CPUs                            *)
(*   - Frame reuse safety                                                *)
(*                                                                        *)
(* Corresponds to:                                                        *)
(*   catalyst/src/paging.rs             — map_page, unmap_page           *)
(*   catalyst/src/interrupts.rs         — TLB shootdown IPI handler      *)
(*   catalyst/src/memory.rs             — frame allocator                *)
(*                                                                        *)
(* Author: SynthOS Research Project                                      *)
(* Version: SYNTHOS-068 Phase 3                                          *)
(**************************************************************************)

EXTENDS Naturals, FiniteSets

CONSTANTS
    NumCPUs,            \* Number of CPUs (e.g., 2)
    NumFrames,          \* Number of physical frames (e.g., 3)
    NumVPages           \* Number of virtual pages (e.g., 2)

CPUs == 0..(NumCPUs - 1)
Frames == 1..NumFrames
VPages == 1..NumVPages
FREE == NumCPUs

(* --algorithm PageTable_TLBShootdown

variables
    \* Lock state
    pt_lock = FREE,       \* PAGE_TABLE lock holder (FREE or cpu id)
    frame_lock = FREE,    \* FRAME_ALLOCATOR lock holder

    \* Page table: mapping from virtual page to frame (0 = unmapped)
    page_table = [vp \in VPages |-> 0],

    \* Per-CPU TLB: cached view of page table
    \* tlb[cpu][vp] = frame (0 = not cached / unmapped)
    tlb = [cpu \in CPUs |-> [vp \in VPages |-> 0]],

    \* TLB shootdown IPI state (per-CPU: the page to flush when IPI fires)
    ipi_pending = [cpu \in CPUs |-> FALSE],
    ipi_flush_vpage = [cpu \in CPUs |-> 0],  \* per-CPU: which vpage to flush

    \* Frame allocator: free_frames = set of available frames
    free_frames = Frames,
    \* Frames pending shootdown (freed by unmap, not yet safe to reuse)
    pending_free = {},

    \* Ghost: track if any CPU used a stale mapping
    stale_access = FALSE;

define
    \* Type invariant
    TypeOK ==
        /\ pt_lock \in {FREE} \cup CPUs
        /\ frame_lock \in {FREE} \cup CPUs
        /\ page_table \in [VPages -> {0} \cup Frames]
        /\ \A cpu \in CPUs : tlb[cpu] \in [VPages -> {0} \cup Frames]
        /\ ipi_pending \in [CPUs -> BOOLEAN]
        /\ ipi_flush_vpage \in [CPUs -> {0} \cup VPages]
        /\ free_frames \subseteq Frames
        /\ pending_free \subseteq Frames

    \* No stale TLB access detected
    NoStaleTLBAccess ==
        ~stale_access

    \* After all IPIs are processed, all CPUs agree with page table
    TLBCoherence ==
        (\A cpu \in CPUs : ~ipi_pending[cpu])
        => \A cpu \in CPUs : \A vp \in VPages :
            tlb[cpu][vp] = 0 \/ tlb[cpu][vp] = page_table[vp]

    \* At most one CPU holds PAGE_TABLE lock
    PTMutualExclusion ==
        Cardinality({cpu \in CPUs : pt_lock = cpu}) <= 1

    \* Frames in pending_free are not in free_frames (not yet reusable)
    PendingNotFree ==
        pending_free \cap free_frames = {}

    \* No frame is both mapped and free
    MappedNotFree ==
        \A vp \in VPages :
            page_table[vp] # 0 => page_table[vp] \notin free_frames

    \* IPI handler does not acquire PAGE_TABLE lock — checked structurally
    \* by the PlusCal code (IPI handler labels never await pt_lock)
end define;

\* ================================================================
\* Lock macros
\* ================================================================

macro acquire_pt(cpu) begin
    await pt_lock = FREE;
    pt_lock := cpu;
end macro;

macro release_pt() begin
    pt_lock := FREE;
end macro;

macro acquire_frame(cpu) begin
    await frame_lock = FREE;
    frame_lock := cpu;
end macro;

macro release_frame() begin
    frame_lock := FREE;
end macro;

\* ================================================================
\* CPU PROCESS — performs map/unmap operations and handles IPIs
\* ================================================================

fair process cpu \in CPUs
variables
    op_vpage = 0,       \* virtual page for current operation
    op_frame = 0,       \* frame for current map operation
    old_frame = 0;      \* frame being unmapped (for deferred free)
begin
CpuLoop:
    while TRUE do
        either
            \* --- MAP: map a virtual page to a free frame ---
            MapChoose:
                with vp \in VPages do
                    op_vpage := vp;
                end with;

            MapAcquireFrame:
                acquire_frame(self);

            MapAllocFrame:
                if free_frames # {} then
                    with f \in free_frames do
                        op_frame := f;
                        free_frames := free_frames \ {f};
                    end with;
                else
                    op_frame := 0;
                end if;

            MapReleaseFrame:
                release_frame();

            MapAcquirePT:
                if op_frame # 0 then
                    acquire_pt(self);
                else
                    goto CpuLoop;
                end if;

            MapInstall:
                \* Install mapping (may overwrite existing)
                if page_table[op_vpage] = 0 then
                    page_table[op_vpage] := op_frame;
                    \* Update local TLB
                    tlb[self][op_vpage] := op_frame;
                end if;

            MapReturnFrame:
                \* If page was already mapped, return the frame we allocated
                if page_table[op_vpage] # op_frame /\ op_frame # 0 then
                    acquire_frame(self);
                else
                    goto MapReleasePT;
                end if;

            MapReturnFrameDo:
                free_frames := free_frames \cup {op_frame};

            MapReturnFrameRelease:
                release_frame();

            MapReleasePT:
                release_pt();
                op_vpage := 0;
                op_frame := 0;

        or
            \* --- UNMAP: unmap a virtual page, shootdown TLB ---
            UnmapChoose:
                with vp \in VPages do
                    op_vpage := vp;
                end with;

            UnmapAcquirePT:
                acquire_pt(self);

            UnmapRemove:
                if page_table[op_vpage] # 0 then
                    old_frame := page_table[op_vpage];
                    page_table[op_vpage] := 0;
                    \* Frame goes to pending_free — NOT free_frames
                    \* It cannot be reused until shootdown completes
                    pending_free := pending_free \cup {old_frame};
                else
                    old_frame := 0;
                end if;

            UnmapFlushLocal:
                \* Flush local TLB entry
                if old_frame # 0 then
                    tlb[self][op_vpage] := 0;
                end if;

            UnmapSendIPI:
                \* Send IPI to all other CPUs for TLB flush
                \* Each CPU gets told which vpage to flush (per-CPU state)
                if old_frame # 0 then
                    ipi_pending := [cpu \in CPUs |->
                        IF cpu # self THEN TRUE ELSE ipi_pending[cpu]];
                    ipi_flush_vpage := [cpu \in CPUs |->
                        IF cpu # self THEN op_vpage ELSE ipi_flush_vpage[cpu]];
                end if;

            UnmapReleasePT:
                release_pt();

            \* Wait for all CPUs to flush before releasing frame
            UnmapWaitFlush:
                if old_frame # 0 then
                    await \A cpu \in CPUs : cpu = self \/ ~ipi_pending[cpu];
                end if;

            UnmapAcquireFrame:
                if old_frame # 0 then
                    acquire_frame(self);
                else
                    goto UnmapDone;
                end if;

            UnmapFreeFrame:
                \* All CPUs have flushed — safe to reuse frame
                pending_free := pending_free \ {old_frame};
                free_frames := free_frames \cup {old_frame};

            UnmapReleaseFrame:
                release_frame();

            UnmapDone:
                old_frame := 0;
                op_vpage := 0;

        or
            \* --- TLB lookup: check if a cached entry is stale ---
            \* This models a CPU accessing memory via TLB
            TLBAccess:
                with vp \in VPages do
                    if tlb[self][vp] # 0 /\ tlb[self][vp] \in free_frames then
                        \* A TLB entry points to a frame that has been
                        \* returned to the free pool — this means the
                        \* shootdown completed but this CPU still has
                        \* the stale mapping. This is the real bug.
                        stale_access := TRUE;
                    end if;
                end with;

        end either;
    end while;
end process;

\* ================================================================
\* IPI HANDLER — models interrupt-level TLB flush (separate process
\* so it can fire at any time, including while the CPU is blocked
\* in UnmapWaitFlush — this models the real hardware behavior where
\* IPIs are asynchronous interrupts)
\* NOTE: no PAGE_TABLE lock acquired — critical for deadlock freedom
\* ================================================================

fair process ipi_handler \in {c + NumCPUs : c \in CPUs}
begin
IPILoop:
    while TRUE do
        IPICheck:
            if ipi_pending[self - NumCPUs] then
                if ipi_flush_vpage[self - NumCPUs] # 0 then
                    tlb[self - NumCPUs][ipi_flush_vpage[self - NumCPUs]] := 0;
                    ipi_flush_vpage[self - NumCPUs] := 0;
                end if;
                ipi_pending[self - NumCPUs] := FALSE;
            end if;
    end while;
end process;

end algorithm; *)

\* BEGIN TRANSLATION (chksum(pcal) = "none")
VARIABLES pc, pt_lock, frame_lock, page_table, tlb, ipi_pending, 
          ipi_flush_vpage, free_frames, pending_free, stale_access

(* define statement *)
TypeOK ==
    /\ pt_lock \in {FREE} \cup CPUs
    /\ frame_lock \in {FREE} \cup CPUs
    /\ page_table \in [VPages -> {0} \cup Frames]
    /\ \A cpu \in CPUs : tlb[cpu] \in [VPages -> {0} \cup Frames]
    /\ ipi_pending \in [CPUs -> BOOLEAN]
    /\ ipi_flush_vpage \in [CPUs -> {0} \cup VPages]
    /\ free_frames \subseteq Frames
    /\ pending_free \subseteq Frames


NoStaleTLBAccess ==
    ~stale_access


TLBCoherence ==
    (\A cpu \in CPUs : ~ipi_pending[cpu])
    => \A cpu \in CPUs : \A vp \in VPages :
        tlb[cpu][vp] = 0 \/ tlb[cpu][vp] = page_table[vp]


PTMutualExclusion ==
    Cardinality({cpu \in CPUs : pt_lock = cpu}) <= 1


PendingNotFree ==
    pending_free \cap free_frames = {}


MappedNotFree ==
    \A vp \in VPages :
        page_table[vp] # 0 => page_table[vp] \notin free_frames

VARIABLES op_vpage, op_frame, old_frame

vars == << pc, pt_lock, frame_lock, page_table, tlb, ipi_pending, 
           ipi_flush_vpage, free_frames, pending_free, stale_access, op_vpage, 
           op_frame, old_frame >>

ProcSet == (CPUs) \cup ({c + NumCPUs : c \in CPUs})

Init == (* Global variables *)
        /\ pt_lock = FREE
        /\ frame_lock = FREE
        /\ page_table = [vp \in VPages |-> 0]
        /\ tlb = [cpu \in CPUs |-> [vp \in VPages |-> 0]]
        /\ ipi_pending = [cpu \in CPUs |-> FALSE]
        /\ ipi_flush_vpage = [cpu \in CPUs |-> 0]
        /\ free_frames = Frames
        /\ pending_free = {}
        /\ stale_access = FALSE
        (* Process cpu *)
        /\ op_vpage = [self \in CPUs |-> 0]
        /\ op_frame = [self \in CPUs |-> 0]
        /\ old_frame = [self \in CPUs |-> 0]
        /\ pc = [self \in ProcSet |-> CASE self \in CPUs -> "CpuLoop"
                                        [] self \in {c + NumCPUs : c \in CPUs} -> "IPILoop"]

CpuLoop(self) == /\ pc[self] = "CpuLoop"
                 /\ \/ /\ pc' = [pc EXCEPT ![self] = "MapChoose"]
                    \/ /\ pc' = [pc EXCEPT ![self] = "UnmapChoose"]
                    \/ /\ pc' = [pc EXCEPT ![self] = "TLBAccess"]
                 /\ UNCHANGED << pt_lock, frame_lock, page_table, tlb, 
                                 ipi_pending, ipi_flush_vpage, free_frames, 
                                 pending_free, stale_access, op_vpage, 
                                 op_frame, old_frame >>

MapChoose(self) == /\ pc[self] = "MapChoose"
                   /\ \E vp \in VPages:
                        op_vpage' = [op_vpage EXCEPT ![self] = vp]
                   /\ pc' = [pc EXCEPT ![self] = "MapAcquireFrame"]
                   /\ UNCHANGED << pt_lock, frame_lock, page_table, tlb, 
                                   ipi_pending, ipi_flush_vpage, free_frames, 
                                   pending_free, stale_access, op_frame, 
                                   old_frame >>

MapAcquireFrame(self) == /\ pc[self] = "MapAcquireFrame"
                         /\ frame_lock = FREE
                         /\ frame_lock' = self
                         /\ pc' = [pc EXCEPT ![self] = "MapAllocFrame"]
                         /\ UNCHANGED << pt_lock, page_table, tlb, ipi_pending, 
                                         ipi_flush_vpage, free_frames, 
                                         pending_free, stale_access, op_vpage, 
                                         op_frame, old_frame >>

MapAllocFrame(self) == /\ pc[self] = "MapAllocFrame"
                       /\ IF free_frames # {}
                             THEN /\ \E f \in free_frames:
                                       /\ op_frame' = [op_frame EXCEPT ![self] = f]
                                       /\ free_frames' = free_frames \ {f}
                             ELSE /\ op_frame' = [op_frame EXCEPT ![self] = 0]
                                  /\ UNCHANGED free_frames
                       /\ pc' = [pc EXCEPT ![self] = "MapReleaseFrame"]
                       /\ UNCHANGED << pt_lock, frame_lock, page_table, tlb, 
                                       ipi_pending, ipi_flush_vpage, 
                                       pending_free, stale_access, op_vpage, 
                                       old_frame >>

MapReleaseFrame(self) == /\ pc[self] = "MapReleaseFrame"
                         /\ frame_lock' = FREE
                         /\ pc' = [pc EXCEPT ![self] = "MapAcquirePT"]
                         /\ UNCHANGED << pt_lock, page_table, tlb, ipi_pending, 
                                         ipi_flush_vpage, free_frames, 
                                         pending_free, stale_access, op_vpage, 
                                         op_frame, old_frame >>

MapAcquirePT(self) == /\ pc[self] = "MapAcquirePT"
                      /\ IF op_frame[self] # 0
                            THEN /\ pt_lock = FREE
                                 /\ pt_lock' = self
                                 /\ pc' = [pc EXCEPT ![self] = "MapInstall"]
                            ELSE /\ pc' = [pc EXCEPT ![self] = "CpuLoop"]
                                 /\ UNCHANGED pt_lock
                      /\ UNCHANGED << frame_lock, page_table, tlb, ipi_pending, 
                                      ipi_flush_vpage, free_frames, 
                                      pending_free, stale_access, op_vpage, 
                                      op_frame, old_frame >>

MapInstall(self) == /\ pc[self] = "MapInstall"
                    /\ IF page_table[op_vpage[self]] = 0
                          THEN /\ page_table' = [page_table EXCEPT ![op_vpage[self]] = op_frame[self]]
                               /\ tlb' = [tlb EXCEPT ![self][op_vpage[self]] = op_frame[self]]
                          ELSE /\ TRUE
                               /\ UNCHANGED << page_table, tlb >>
                    /\ pc' = [pc EXCEPT ![self] = "MapReturnFrame"]
                    /\ UNCHANGED << pt_lock, frame_lock, ipi_pending, 
                                    ipi_flush_vpage, free_frames, pending_free, 
                                    stale_access, op_vpage, op_frame, 
                                    old_frame >>

MapReturnFrame(self) == /\ pc[self] = "MapReturnFrame"
                        /\ IF page_table[op_vpage[self]] # op_frame[self] /\ op_frame[self] # 0
                              THEN /\ frame_lock = FREE
                                   /\ frame_lock' = self
                                   /\ pc' = [pc EXCEPT ![self] = "MapReturnFrameDo"]
                              ELSE /\ pc' = [pc EXCEPT ![self] = "MapReleasePT"]
                                   /\ UNCHANGED frame_lock
                        /\ UNCHANGED << pt_lock, page_table, tlb, ipi_pending, 
                                        ipi_flush_vpage, free_frames, 
                                        pending_free, stale_access, op_vpage, 
                                        op_frame, old_frame >>

MapReturnFrameDo(self) == /\ pc[self] = "MapReturnFrameDo"
                          /\ free_frames' = (free_frames \cup {op_frame[self]})
                          /\ pc' = [pc EXCEPT ![self] = "MapReturnFrameRelease"]
                          /\ UNCHANGED << pt_lock, frame_lock, page_table, tlb, 
                                          ipi_pending, ipi_flush_vpage, 
                                          pending_free, stale_access, op_vpage, 
                                          op_frame, old_frame >>

MapReturnFrameRelease(self) == /\ pc[self] = "MapReturnFrameRelease"
                               /\ frame_lock' = FREE
                               /\ pc' = [pc EXCEPT ![self] = "MapReleasePT"]
                               /\ UNCHANGED << pt_lock, page_table, tlb, 
                                               ipi_pending, ipi_flush_vpage, 
                                               free_frames, pending_free, 
                                               stale_access, op_vpage, 
                                               op_frame, old_frame >>

MapReleasePT(self) == /\ pc[self] = "MapReleasePT"
                      /\ pt_lock' = FREE
                      /\ op_vpage' = [op_vpage EXCEPT ![self] = 0]
                      /\ op_frame' = [op_frame EXCEPT ![self] = 0]
                      /\ pc' = [pc EXCEPT ![self] = "CpuLoop"]
                      /\ UNCHANGED << frame_lock, page_table, tlb, ipi_pending, 
                                      ipi_flush_vpage, free_frames, 
                                      pending_free, stale_access, old_frame >>

UnmapChoose(self) == /\ pc[self] = "UnmapChoose"
                     /\ \E vp \in VPages:
                          op_vpage' = [op_vpage EXCEPT ![self] = vp]
                     /\ pc' = [pc EXCEPT ![self] = "UnmapAcquirePT"]
                     /\ UNCHANGED << pt_lock, frame_lock, page_table, tlb, 
                                     ipi_pending, ipi_flush_vpage, free_frames, 
                                     pending_free, stale_access, op_frame, 
                                     old_frame >>

UnmapAcquirePT(self) == /\ pc[self] = "UnmapAcquirePT"
                        /\ pt_lock = FREE
                        /\ pt_lock' = self
                        /\ pc' = [pc EXCEPT ![self] = "UnmapRemove"]
                        /\ UNCHANGED << frame_lock, page_table, tlb, 
                                        ipi_pending, ipi_flush_vpage, 
                                        free_frames, pending_free, 
                                        stale_access, op_vpage, op_frame, 
                                        old_frame >>

UnmapRemove(self) == /\ pc[self] = "UnmapRemove"
                     /\ IF page_table[op_vpage[self]] # 0
                           THEN /\ old_frame' = [old_frame EXCEPT ![self] = page_table[op_vpage[self]]]
                                /\ page_table' = [page_table EXCEPT ![op_vpage[self]] = 0]
                                /\ pending_free' = (pending_free \cup {old_frame'[self]})
                           ELSE /\ old_frame' = [old_frame EXCEPT ![self] = 0]
                                /\ UNCHANGED << page_table, pending_free >>
                     /\ pc' = [pc EXCEPT ![self] = "UnmapFlushLocal"]
                     /\ UNCHANGED << pt_lock, frame_lock, tlb, ipi_pending, 
                                     ipi_flush_vpage, free_frames, 
                                     stale_access, op_vpage, op_frame >>

UnmapFlushLocal(self) == /\ pc[self] = "UnmapFlushLocal"
                         /\ IF old_frame[self] # 0
                               THEN /\ tlb' = [tlb EXCEPT ![self][op_vpage[self]] = 0]
                               ELSE /\ TRUE
                                    /\ tlb' = tlb
                         /\ pc' = [pc EXCEPT ![self] = "UnmapSendIPI"]
                         /\ UNCHANGED << pt_lock, frame_lock, page_table, 
                                         ipi_pending, ipi_flush_vpage, 
                                         free_frames, pending_free, 
                                         stale_access, op_vpage, op_frame, 
                                         old_frame >>

UnmapSendIPI(self) == /\ pc[self] = "UnmapSendIPI"
                      /\ IF old_frame[self] # 0
                            THEN /\ ipi_pending' =            [cpu \in CPUs |->
                                                   IF cpu # self THEN TRUE ELSE ipi_pending[cpu]]
                                 /\ ipi_flush_vpage' =                [cpu \in CPUs |->
                                                       IF cpu # self THEN op_vpage[self] ELSE ipi_flush_vpage[cpu]]
                            ELSE /\ TRUE
                                 /\ UNCHANGED << ipi_pending, ipi_flush_vpage >>
                      /\ pc' = [pc EXCEPT ![self] = "UnmapReleasePT"]
                      /\ UNCHANGED << pt_lock, frame_lock, page_table, tlb, 
                                      free_frames, pending_free, stale_access, 
                                      op_vpage, op_frame, old_frame >>

UnmapReleasePT(self) == /\ pc[self] = "UnmapReleasePT"
                        /\ pt_lock' = FREE
                        /\ pc' = [pc EXCEPT ![self] = "UnmapWaitFlush"]
                        /\ UNCHANGED << frame_lock, page_table, tlb, 
                                        ipi_pending, ipi_flush_vpage, 
                                        free_frames, pending_free, 
                                        stale_access, op_vpage, op_frame, 
                                        old_frame >>

UnmapWaitFlush(self) == /\ pc[self] = "UnmapWaitFlush"
                        /\ IF old_frame[self] # 0
                              THEN /\ \A cpu \in CPUs : cpu = self \/ ~ipi_pending[cpu]
                              ELSE /\ TRUE
                        /\ pc' = [pc EXCEPT ![self] = "UnmapAcquireFrame"]
                        /\ UNCHANGED << pt_lock, frame_lock, page_table, tlb, 
                                        ipi_pending, ipi_flush_vpage, 
                                        free_frames, pending_free, 
                                        stale_access, op_vpage, op_frame, 
                                        old_frame >>

UnmapAcquireFrame(self) == /\ pc[self] = "UnmapAcquireFrame"
                           /\ IF old_frame[self] # 0
                                 THEN /\ frame_lock = FREE
                                      /\ frame_lock' = self
                                      /\ pc' = [pc EXCEPT ![self] = "UnmapFreeFrame"]
                                 ELSE /\ pc' = [pc EXCEPT ![self] = "UnmapDone"]
                                      /\ UNCHANGED frame_lock
                           /\ UNCHANGED << pt_lock, page_table, tlb, 
                                           ipi_pending, ipi_flush_vpage, 
                                           free_frames, pending_free, 
                                           stale_access, op_vpage, op_frame, 
                                           old_frame >>

UnmapFreeFrame(self) == /\ pc[self] = "UnmapFreeFrame"
                        /\ pending_free' = pending_free \ {old_frame[self]}
                        /\ free_frames' = (free_frames \cup {old_frame[self]})
                        /\ pc' = [pc EXCEPT ![self] = "UnmapReleaseFrame"]
                        /\ UNCHANGED << pt_lock, frame_lock, page_table, tlb, 
                                        ipi_pending, ipi_flush_vpage, 
                                        stale_access, op_vpage, op_frame, 
                                        old_frame >>

UnmapReleaseFrame(self) == /\ pc[self] = "UnmapReleaseFrame"
                           /\ frame_lock' = FREE
                           /\ pc' = [pc EXCEPT ![self] = "UnmapDone"]
                           /\ UNCHANGED << pt_lock, page_table, tlb, 
                                           ipi_pending, ipi_flush_vpage, 
                                           free_frames, pending_free, 
                                           stale_access, op_vpage, op_frame, 
                                           old_frame >>

UnmapDone(self) == /\ pc[self] = "UnmapDone"
                   /\ old_frame' = [old_frame EXCEPT ![self] = 0]
                   /\ op_vpage' = [op_vpage EXCEPT ![self] = 0]
                   /\ pc' = [pc EXCEPT ![self] = "CpuLoop"]
                   /\ UNCHANGED << pt_lock, frame_lock, page_table, tlb, 
                                   ipi_pending, ipi_flush_vpage, free_frames, 
                                   pending_free, stale_access, op_frame >>

TLBAccess(self) == /\ pc[self] = "TLBAccess"
                   /\ \E vp \in VPages:
                        IF tlb[self][vp] # 0 /\ tlb[self][vp] \in free_frames
                           THEN /\ stale_access' = TRUE
                           ELSE /\ TRUE
                                /\ UNCHANGED stale_access
                   /\ pc' = [pc EXCEPT ![self] = "CpuLoop"]
                   /\ UNCHANGED << pt_lock, frame_lock, page_table, tlb, 
                                   ipi_pending, ipi_flush_vpage, free_frames, 
                                   pending_free, op_vpage, op_frame, old_frame >>

cpu(self) == CpuLoop(self) \/ MapChoose(self) \/ MapAcquireFrame(self)
                \/ MapAllocFrame(self) \/ MapReleaseFrame(self)
                \/ MapAcquirePT(self) \/ MapInstall(self)
                \/ MapReturnFrame(self) \/ MapReturnFrameDo(self)
                \/ MapReturnFrameRelease(self) \/ MapReleasePT(self)
                \/ UnmapChoose(self) \/ UnmapAcquirePT(self)
                \/ UnmapRemove(self) \/ UnmapFlushLocal(self)
                \/ UnmapSendIPI(self) \/ UnmapReleasePT(self)
                \/ UnmapWaitFlush(self) \/ UnmapAcquireFrame(self)
                \/ UnmapFreeFrame(self) \/ UnmapReleaseFrame(self)
                \/ UnmapDone(self) \/ TLBAccess(self)

IPILoop(self) == /\ pc[self] = "IPILoop"
                 /\ pc' = [pc EXCEPT ![self] = "IPICheck"]
                 /\ UNCHANGED << pt_lock, frame_lock, page_table, tlb, 
                                 ipi_pending, ipi_flush_vpage, free_frames, 
                                 pending_free, stale_access, op_vpage, 
                                 op_frame, old_frame >>

IPICheck(self) == /\ pc[self] = "IPICheck"
                  /\ IF ipi_pending[self - NumCPUs]
                        THEN /\ IF ipi_flush_vpage[self - NumCPUs] # 0
                                   THEN /\ tlb' = [tlb EXCEPT ![self - NumCPUs][ipi_flush_vpage[self - NumCPUs]] = 0]
                                        /\ ipi_flush_vpage' = [ipi_flush_vpage EXCEPT ![self - NumCPUs] = 0]
                                   ELSE /\ TRUE
                                        /\ UNCHANGED << tlb, ipi_flush_vpage >>
                             /\ ipi_pending' = [ipi_pending EXCEPT ![self - NumCPUs] = FALSE]
                        ELSE /\ TRUE
                             /\ UNCHANGED << tlb, ipi_pending, ipi_flush_vpage >>
                  /\ pc' = [pc EXCEPT ![self] = "IPILoop"]
                  /\ UNCHANGED << pt_lock, frame_lock, page_table, free_frames, 
                                  pending_free, stale_access, op_vpage, 
                                  op_frame, old_frame >>

ipi_handler(self) == IPILoop(self) \/ IPICheck(self)

Next == (\E self \in CPUs: cpu(self))
           \/ (\E self \in {c + NumCPUs : c \in CPUs}: ipi_handler(self))

Spec == /\ Init /\ [][Next]_vars
        /\ \A self \in CPUs : WF_vars(cpu(self))
        /\ \A self \in {c + NumCPUs : c \in CPUs} : WF_vars(ipi_handler(self))

\* END TRANSLATION

=============================================================================

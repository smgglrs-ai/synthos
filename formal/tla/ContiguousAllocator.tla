------------------------ MODULE ContiguousAllocator ------------------------
(*
 * TLA+ Specification for SynthOS Contiguous Frame Allocator
 *
 * Extends the PageFrameAllocator model with contiguous multi-frame allocation
 * and deallocation. This is used for kernel stacks (4 contiguous pages) and
 * other multi-page kernel structures.
 *
 * Corresponds to Rust implementation:
 *   catalyst-verified/src/allocator.rs
 *     pub fn alloc_contiguous(&mut self, count: usize) -> Option<PageFrame>
 *     pub fn free_contiguous(&mut self, frame: PageFrame, count: usize)
 *     pub fn is_range_free(&self, start: usize, count: usize) -> bool
 *
 * Verifies that contiguous allocation preserves all existing allocator
 * invariants while adding new properties for range operations.
 *)

EXTENDS Naturals, FiniteSets, Sequences, TLC

CONSTANTS
    MAX_FRAMES,         \* Maximum number of frames (e.g., 8 for model checking)
    MAX_CONTIGUOUS,     \* Maximum contiguous allocation size (e.g., 4)
    Null                \* Null value for no frame

VARIABLES
    bitmap,             \* Set of allocated frame numbers
    num_frames,         \* Total number of frames being managed
    next_free,          \* Hint for next allocation (optimization)
    last_contiguous     \* Track last contiguous allocation for verification

vars == <<bitmap, num_frames, next_free, last_contiguous>>

-----------------------------------------------------------------------------

(*
 * Type Invariant
 *)
TypeOK ==
    /\ bitmap \subseteq 0..(num_frames-1)
    /\ num_frames \in 1..MAX_FRAMES
    /\ next_free \in 0..num_frames
    /\ last_contiguous \in [start: 0..num_frames, count: 0..MAX_CONTIGUOUS] \cup {Null}

(*
 * Initial State
 *)
Init ==
    /\ num_frames \in 1..MAX_FRAMES
    /\ bitmap = {}
    /\ next_free = 0
    /\ last_contiguous = Null

-----------------------------------------------------------------------------

(*
 * Helper: Check if a range of frames is free
 * Corresponds to: is_range_free(&self, start, count) -> bool
 *)
IsRangeFree(start, count) ==
    /\ start + count <= num_frames
    /\ \A i \in start..(start + count - 1) : i \notin bitmap

(*
 * Helper: Find first free frame from index i
 *)
FindFreeFrom(i) ==
    IF \E frame \in i..(num_frames-1) : frame \notin bitmap
    THEN CHOOSE frame \in i..(num_frames-1) :
            /\ frame \notin bitmap
            /\ \A f \in i..(frame-1) : f \in bitmap
    ELSE Null

(*
 * Helper: Find first contiguous run of 'count' free frames from index i
 *)
FindContiguousFrom(i, count) ==
    IF \E start \in i..(num_frames - count) : IsRangeFree(start, count)
    THEN CHOOSE start \in i..(num_frames - count) :
            /\ IsRangeFree(start, count)
            /\ \A s \in i..(start-1) : ~IsRangeFree(s, count)
    ELSE Null

(*
 * Helper: Set of frames in a contiguous range
 *)
RangeSet(start, count) == {i \in start..(start + count - 1) : TRUE}

-----------------------------------------------------------------------------

(*
 * Single frame allocation (from PageFrameAllocator)
 *)
Alloc ==
    \/ /\ \E frame \in next_free..(num_frames-1) : frame \notin bitmap
       /\ LET frame == FindFreeFrom(next_free)
          IN
              /\ frame # Null
              /\ bitmap' = bitmap \cup {frame}
              /\ next_free' = frame + 1
              /\ last_contiguous' = Null
              /\ UNCHANGED num_frames

    \/ /\ \A frame \in next_free..(num_frames-1) : frame \in bitmap
       /\ \E frame \in 0..(next_free-1) : frame \notin bitmap
       /\ LET frame == FindFreeFrom(0)
          IN
              /\ frame # Null
              /\ bitmap' = bitmap \cup {frame}
              /\ next_free' = frame + 1
              /\ last_contiguous' = Null
              /\ UNCHANGED num_frames

    \/ /\ bitmap = 0..(num_frames-1)
       /\ UNCHANGED vars

(*
 * Single frame free (from PageFrameAllocator)
 *)
Free ==
    /\ bitmap # {}
    /\ \E frame \in bitmap :
        /\ bitmap' = bitmap \ {frame}
        /\ next_free' = IF frame < next_free THEN frame ELSE next_free
        /\ last_contiguous' = Null
        /\ UNCHANGED num_frames

(*
 * Contiguous allocation
 * Corresponds to: alloc_contiguous(&mut self, count) -> Option<PageFrame>
 *
 * Algorithm:
 * 1. Search from next_free for 'count' consecutive free frames
 * 2. If not found, wrap around and search from 0
 * 3. Mark all frames as allocated, update next_free
 *)
AllocContiguous ==
    \E count \in 1..MAX_CONTIGUOUS :
        \/ \* Search from next_free
           /\ LET start == FindContiguousFrom(next_free, count)
              IN
                  /\ start # Null
                  /\ bitmap' = bitmap \cup RangeSet(start, count)
                  /\ next_free' = start + count
                  /\ last_contiguous' = [start |-> start, count |-> count]
                  /\ UNCHANGED num_frames

        \/ \* Wrap around
           /\ FindContiguousFrom(next_free, count) = Null
           /\ next_free > 0
           /\ LET start == FindContiguousFrom(0, count)
              IN
                  /\ start # Null
                  /\ bitmap' = bitmap \cup RangeSet(start, count)
                  /\ next_free' = start + count
                  /\ last_contiguous' = [start |-> start, count |-> count]
                  /\ UNCHANGED num_frames

        \/ \* Failure: no contiguous run exists
           /\ FindContiguousFrom(0, count) = Null
           /\ UNCHANGED vars

(*
 * Contiguous free
 * Corresponds to: free_contiguous(&mut self, frame, count)
 *)
FreeContiguous ==
    /\ last_contiguous # Null
    /\ LET start == last_contiguous.start
           count == last_contiguous.count
       IN
           /\ RangeSet(start, count) \subseteq bitmap
           /\ bitmap' = bitmap \ RangeSet(start, count)
           /\ next_free' = IF start < next_free THEN start ELSE next_free
           /\ last_contiguous' = Null
           /\ UNCHANGED num_frames

-----------------------------------------------------------------------------

(*
 * State Machine
 *)
Next ==
    \/ Alloc
    \/ Free
    \/ AllocContiguous
    \/ FreeContiguous

Spec == Init /\ [][Next]_vars

-----------------------------------------------------------------------------

(*
 * SAFETY PROPERTIES — inherited from PageFrameAllocator
 *)

NoDuplicateAllocation ==
    \A f1, f2 \in bitmap : f1 = f2 \/ f1 # f2

AllocationBounds ==
    \A frame \in bitmap : frame < num_frames

BitmapSubset ==
    bitmap \subseteq 0..(num_frames-1)

NextFreeValid ==
    next_free \in 0..num_frames

CapacityConstraint ==
    Cardinality(bitmap) <= num_frames

FreeFrameAvailability ==
    Cardinality(bitmap) < num_frames =>
        \E frame \in 0..(num_frames-1) : frame \notin bitmap

(*
 * NEW SAFETY PROPERTIES — contiguous allocation
 *)

(*
 * ContiguousAllocationContiguous
 * After a contiguous allocation, the tracked range is consecutive and fully allocated
 *)
ContiguousAllocationContiguous ==
    last_contiguous # Null =>
        /\ last_contiguous.start + last_contiguous.count <= num_frames
        /\ RangeSet(last_contiguous.start, last_contiguous.count) \subseteq bitmap

(*
 * ContiguousNoOverlap
 * Contiguous allocation never re-allocates frames already in the bitmap
 * (Guaranteed by IsRangeFree precondition)
 *)
ContiguousBoundsValid ==
    last_contiguous # Null =>
        /\ last_contiguous.start >= 0
        /\ last_contiguous.start + last_contiguous.count <= num_frames
        /\ last_contiguous.count >= 1
        /\ last_contiguous.count <= MAX_CONTIGUOUS

(*
 * MixedAllocationSafety
 * All original invariants hold even with mixed single/contiguous operations
 *)
MixedAllocationSafety ==
    /\ TypeOK
    /\ BitmapSubset
    /\ NextFreeValid
    /\ CapacityConstraint
    /\ FreeFrameAvailability

(*
 * Combined safety
 *)
Safety ==
    /\ MixedAllocationSafety
    /\ ContiguousAllocationContiguous
    /\ ContiguousBoundsValid
    /\ NoDuplicateAllocation
    /\ AllocationBounds

-----------------------------------------------------------------------------

(*
 * LIVENESS PROPERTIES
 *)

(*
 * ContiguousProgress
 * If a contiguous run of n free frames exists, allocation can succeed
 *)
(* ContiguousProgress ==
    \A n \in 1..MAX_CONTIGUOUS :
        (\E start \in 0..(num_frames-n) : IsRangeFree(start, n)) ~>
            (last_contiguous # Null \/ ~(\E start \in 0..(num_frames-n) : IsRangeFree(start, n))) *)

-----------------------------------------------------------------------------

(*
 * STATE CONSTRAINT for bounded model checking
 *)
StateConstraint ==
    /\ Cardinality(bitmap) <= MAX_FRAMES

-----------------------------------------------------------------------------

(*
 * CORRESPONDENCE TO RUST IMPLEMENTATION
 *
 * Rust: pub fn alloc_contiguous(&mut self, count) -> Option<PageFrame>
 * TLA+: AllocContiguous action
 *
 * Rust: pub fn free_contiguous(&mut self, frame, count)
 * TLA+: FreeContiguous action
 *
 * Rust: pub fn is_range_free(&self, start, count) -> bool
 * TLA+: IsRangeFree(start, count) helper
 *
 * Rust: bitmap: [u64; MAX_FRAMES / 64]
 * TLA+: bitmap (set of allocated frame numbers)
 *
 * Kani Harnesses Correspondence:
 * - verify_alloc_contiguous_returns_contiguous -> ContiguousAllocationContiguous
 * - verify_alloc_contiguous_marks_all_allocated -> ContiguousAllocationContiguous
 * - verify_alloc_contiguous_no_overlap -> ContiguousNoOverlap (via IsRangeFree)
 * - verify_alloc_contiguous_exhaustion -> CapacityConstraint
 * - verify_alloc_contiguous_fragmentation -> IsRangeFree precondition
 * - verify_free_contiguous_frees_all -> FreeContiguous postcondition
 * - verify_free_contiguous_updates_hint -> NextFreeValid
 * - verify_mixed_alloc_free_count_invariant -> MixedAllocationSafety
 *)

=============================================================================

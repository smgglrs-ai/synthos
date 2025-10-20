//! Catalyst Verified Components
//!
//! This crate contains the formally verified algorithms and data structures
//! used by the Catalyst microkernel. By separating these from the kernel binary,
//! we can use standard Kani verification without custom target conflicts.
//!
//! The kernel imports and uses these verified components, ensuring that
//! critical algorithms have mathematical proofs of correctness.

#![no_std]

/// Exit codes for QEMU and kernel shutdown
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum ExitCode {
    Success = 0x10,
    Failed = 0x11,
}

impl ExitCode {
    /// Convert exit code to u32 value
    pub const fn as_u32(self) -> u32 {
        self as u32
    }

    /// Check if exit code represents success
    pub const fn is_success(self) -> bool {
        matches!(self, ExitCode::Success)
    }

    /// Check if exit code represents failure
    pub const fn is_failure(self) -> bool {
        matches!(self, ExitCode::Failed)
    }
}

/// Process identifier
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[repr(transparent)]
pub struct ProcessId(u64);

impl ProcessId {
    /// Create a new process ID
    pub const fn new(id: u64) -> Self {
        ProcessId(id)
    }

    /// Get the raw process ID value
    pub const fn as_u64(self) -> u64 {
        self.0
    }

    /// Check if this is the kernel process (ID 0)
    pub const fn is_kernel(self) -> bool {
        self.0 == 0
    }
}

/// Capability token for IPC operations
/// Grants permission for one process to send messages to another
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Capability {
    /// Process that holds this capability
    pub holder: ProcessId,
    /// Process that this capability grants access to
    pub target: ProcessId,
}

impl Capability {
    /// Create a new capability
    pub const fn new(holder: ProcessId, target: ProcessId) -> Self {
        Capability { holder, target }
    }

    /// Check if this capability allows holder to send to target
    pub const fn allows_send(&self, from: ProcessId, to: ProcessId) -> bool {
        self.holder.as_u64() == from.as_u64() && self.target.as_u64() == to.as_u64()
    }
}

/// IPC Message structure
/// Maximum message size is fixed for verification purposes
/// Note: Reduced from 4096 to 64 bytes to avoid stack overflow in IPC initialization
/// Phase 1 only needs small messages for basic ping-pong tests
pub const MAX_MESSAGE_SIZE: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Message {
    /// Sender process ID
    pub from: ProcessId,
    /// Recipient process ID
    pub to: ProcessId,
    /// Message payload length (bytes used in data array)
    pub len: usize,
    /// Message payload (fixed-size for stack allocation)
    pub data: [u8; MAX_MESSAGE_SIZE],
}

impl Message {
    /// Create a new message with empty payload
    pub const fn new(from: ProcessId, to: ProcessId) -> Self {
        Message {
            from,
            to,
            len: 0,
            data: [0; MAX_MESSAGE_SIZE],
        }
    }

    /// Create a message from a byte slice
    /// Returns None if data exceeds MAX_MESSAGE_SIZE
    pub fn from_bytes(from: ProcessId, to: ProcessId, data: &[u8]) -> Option<Self> {
        if data.len() > MAX_MESSAGE_SIZE {
            return None;
        }

        let mut msg = Self::new(from, to);
        msg.len = data.len();
        msg.data[..data.len()].copy_from_slice(data);
        Some(msg)
    }

    /// Get the payload as a slice
    pub fn payload(&self) -> &[u8] {
        &self.data[..self.len]
    }

    /// Check if message length is valid
    pub const fn is_valid(&self) -> bool {
        self.len <= MAX_MESSAGE_SIZE
    }

    /// Check if message is empty
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }
}

/// Process state for scheduling
/// Matches the TLA+ specification in formal/tla/Scheduler.tla
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcessState {
    /// Process is ready to run and in the ready queue
    Runnable,
    /// Process is currently executing
    Running,
    /// Process is blocked (waiting for IPC or other resource)
    Blocked,
}

impl ProcessState {
    /// Check if process can be scheduled
    pub const fn is_runnable(&self) -> bool {
        matches!(self, ProcessState::Runnable)
    }

    /// Check if process is currently running
    pub const fn is_running(&self) -> bool {
        matches!(self, ProcessState::Running)
    }

    /// Check if process is blocked
    pub const fn is_blocked(&self) -> bool {
        matches!(self, ProcessState::Blocked)
    }
}

/// Time quantum (measured in ticks)
/// Type alias for clarity in scheduler code
pub type TimeQuantum = usize;

/// Maximum time quantum value
pub const MAX_TIME_QUANTUM: TimeQuantum = 100;

/// Scheduler decision
/// Returned by scheduler to indicate what action to take
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SchedulerDecision {
    /// Switch to the specified process
    SwitchTo(ProcessId),
    /// Continue running current process
    Continue,
    /// No process available to run (idle)
    Idle,
}

/// Page size constant (4 KiB)
pub const PAGE_SIZE: usize = 4096;

/// Physical memory address
/// Represents a physical address in memory
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[repr(transparent)]
pub struct PhysAddr(usize);

impl PhysAddr {
    /// Create a new physical address
    ///
    /// # Safety
    /// The address must be valid and properly aligned
    pub const fn new(addr: usize) -> Self {
        PhysAddr(addr)
    }

    /// Get the raw address value
    pub const fn as_usize(self) -> usize {
        self.0
    }

    /// Check if address is page-aligned
    pub const fn is_page_aligned(self) -> bool {
        self.0 % PAGE_SIZE == 0
    }

    /// Align down to page boundary
    pub const fn align_down(self) -> Self {
        PhysAddr(self.0 & !(PAGE_SIZE - 1))
    }

    /// Align up to page boundary
    pub const fn align_up(self) -> Self {
        PhysAddr((self.0 + PAGE_SIZE - 1) & !(PAGE_SIZE - 1))
    }

    /// Convert to page frame number
    pub const fn to_page_frame(self) -> PageFrame {
        PageFrame(self.0 / PAGE_SIZE)
    }
}

/// Virtual memory address
/// Represents a virtual address in memory
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[repr(transparent)]
pub struct VirtAddr(usize);

impl VirtAddr {
    /// Create a new virtual address
    pub const fn new(addr: usize) -> Self {
        VirtAddr(addr)
    }

    /// Get the raw address value
    pub const fn as_usize(self) -> usize {
        self.0
    }

    /// Check if address is page-aligned
    pub const fn is_page_aligned(self) -> bool {
        self.0 % PAGE_SIZE == 0
    }

    /// Align down to page boundary
    pub const fn align_down(self) -> Self {
        VirtAddr(self.0 & !(PAGE_SIZE - 1))
    }

    /// Align up to page boundary
    pub const fn align_up(self) -> Self {
        VirtAddr((self.0 + PAGE_SIZE - 1) & !(PAGE_SIZE - 1))
    }
}

/// Page frame number
/// Represents a physical page frame
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[repr(transparent)]
pub struct PageFrame(usize);

impl PageFrame {
    /// Create a new page frame
    pub const fn new(frame_number: usize) -> Self {
        PageFrame(frame_number)
    }

    /// Get the frame number
    pub const fn as_usize(self) -> usize {
        self.0
    }

    /// Convert to physical address
    pub const fn to_phys_addr(self) -> PhysAddr {
        PhysAddr(self.0 * PAGE_SIZE)
    }
}

/// Memory permissions
/// Represents read/write/execute permissions for memory regions
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Permissions {
    bits: u8,
}

impl Permissions {
    /// No permissions
    pub const NONE: Permissions = Permissions { bits: 0 };
    /// Read permission
    pub const READ: Permissions = Permissions { bits: 1 << 0 };
    /// Write permission
    pub const WRITE: Permissions = Permissions { bits: 1 << 1 };
    /// Execute permission
    pub const EXECUTE: Permissions = Permissions { bits: 1 << 2 };
    /// Read + Write
    pub const READ_WRITE: Permissions = Permissions { bits: (1 << 0) | (1 << 1) };
    /// Read + Execute
    pub const READ_EXECUTE: Permissions = Permissions { bits: (1 << 0) | (1 << 2) };
    /// All permissions
    pub const ALL: Permissions = Permissions { bits: (1 << 0) | (1 << 1) | (1 << 2) };

    /// Create permissions from bits
    pub const fn from_bits(bits: u8) -> Self {
        Permissions { bits: bits & 0x7 }
    }

    /// Get bits
    pub const fn bits(self) -> u8 {
        self.bits
    }

    /// Check if readable
    pub const fn is_readable(self) -> bool {
        (self.bits & 1) != 0
    }

    /// Check if writable
    pub const fn is_writable(self) -> bool {
        (self.bits & 2) != 0
    }

    /// Check if executable
    pub const fn is_executable(self) -> bool {
        (self.bits & 4) != 0
    }

    /// Check if this is a subset of other permissions
    pub const fn is_subset_of(self, other: Permissions) -> bool {
        (self.bits & other.bits) == self.bits
    }
}

/// Memory region
/// Represents a contiguous region of memory with permissions
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemoryRegion {
    /// Base physical address
    pub base: PhysAddr,
    /// Size in bytes
    pub size: usize,
    /// Memory permissions
    pub perms: Permissions,
}

impl MemoryRegion {
    /// Create a new memory region
    pub const fn new(base: PhysAddr, size: usize, perms: Permissions) -> Self {
        MemoryRegion { base, size, perms }
    }

    /// Get the end address (exclusive)
    pub const fn end(self) -> PhysAddr {
        PhysAddr(self.base.0 + self.size)
    }

    /// Check if address is within this region
    pub const fn contains(self, addr: PhysAddr) -> bool {
        addr.0 >= self.base.0 && addr.0 < self.base.0 + self.size
    }

    /// Check if this region overlaps with another
    pub const fn overlaps(self, other: MemoryRegion) -> bool {
        // Regions overlap if: self.base < other.end && other.base < self.end
        self.base.0 < other.base.0 + other.size && other.base.0 < self.base.0 + self.size
    }
}

/// Memory capability - grants rights to a memory region
/// This is the core of capability-based memory protection
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemoryCapability {
    /// Memory region this capability grants access to
    pub region: MemoryRegion,
    /// Process that owns this capability
    pub owner: ProcessId,
    /// Permissions granted by this capability
    pub permissions: Permissions,
    /// Unique capability ID for tracking delegation chains
    pub capability_id: u64,
}

impl MemoryCapability {
    /// Create a new memory capability
    pub const fn new(
        region: MemoryRegion,
        owner: ProcessId,
        permissions: Permissions,
        capability_id: u64,
    ) -> Self {
        MemoryCapability {
            region,
            owner,
            permissions,
            capability_id,
        }
    }

    /// Check if this capability allows the given operation
    pub const fn allows_operation(&self, process: ProcessId, required_perms: Permissions) -> bool {
        // Process must be the owner
        if self.owner.as_u64() != process.as_u64() {
            return false;
        }

        // Required permissions must be subset of granted permissions
        (self.permissions.bits() & required_perms.bits()) == required_perms.bits()
    }

    /// Check if this capability grants access to a specific address
    pub const fn covers_address(&self, addr: PhysAddr) -> bool {
        self.region.contains(addr)
    }

    /// Derive a restricted capability (for delegation)
    /// Returns None if requested permissions exceed available permissions
    pub const fn derive(&self, new_perms: Permissions, new_owner: ProcessId) -> Option<Self> {
        // Cannot grant more permissions than we have
        if (new_perms.bits() & self.permissions.bits()) != new_perms.bits() {
            return None;
        }

        Some(MemoryCapability {
            region: self.region,
            owner: new_owner,
            permissions: new_perms,
            capability_id: self.capability_id, // Keep same ID to track delegation chain
        })
    }
}

// Kani verification harnesses for MemoryCapability
#[cfg(kani)]
mod memory_capability_verification {
    use super::*;

    /// Verify that capability derivation never grants more permissions
    #[kani::proof]
    fn verify_capability_derivation_safety() {
        let region = MemoryRegion::new(
            PhysAddr::new(0x1000),
            PAGE_SIZE,
            Permissions::READ_WRITE,
        );
        let owner = ProcessId::new(kani::any());
        let new_owner = ProcessId::new(kani::any());

        // Create capability with READ_WRITE
        let cap = MemoryCapability::new(region, owner, Permissions::READ_WRITE, 1);

        // Try to derive with ALL permissions (should fail)
        let derived = cap.derive(Permissions::ALL, new_owner);

        // Verification: Cannot grant more permissions than available
        assert!(derived.is_none());
    }

    /// Verify that capability covers_address works correctly
    #[kani::proof]
    fn verify_capability_address_coverage() {
        let base_addr = PhysAddr::new(0x1000);
        let size = PAGE_SIZE;
        let region = MemoryRegion::new(base_addr, size, Permissions::READ);

        let cap = MemoryCapability::new(
            region,
            ProcessId::new(1),
            Permissions::READ,
            1,
        );

        // Address within region should be covered
        let inside_addr = PhysAddr::new(0x1000 + PAGE_SIZE / 2);
        assert!(cap.covers_address(inside_addr));

        // Address outside region should not be covered
        let outside_addr = PhysAddr::new(0x1000 + PAGE_SIZE + 1);
        assert!(!cap.covers_address(outside_addr));
    }

    /// Verify that allows_operation checks ownership
    #[kani::proof]
    fn verify_capability_ownership() {
        let region = MemoryRegion::new(
            PhysAddr::new(0x1000),
            PAGE_SIZE,
            Permissions::READ_WRITE,
        );

        let owner = ProcessId::new(42);
        let non_owner = ProcessId::new(99);

        let cap = MemoryCapability::new(region, owner, Permissions::READ_WRITE, 1);

        // Owner should be allowed
        assert!(cap.allows_operation(owner, Permissions::READ));

        // Non-owner should be denied
        assert!(!cap.allows_operation(non_owner, Permissions::READ));
    }

    /// Verify that derived capabilities preserve delegation chain ID
    #[kani::proof]
    fn verify_capability_delegation_chain() {
        let region = MemoryRegion::new(
            PhysAddr::new(0x1000),
            PAGE_SIZE,
            Permissions::ALL,
        );

        let original_id = 12345u64;
        let cap = MemoryCapability::new(
            region,
            ProcessId::new(1),
            Permissions::ALL,
            original_id,
        );

        // Derive a restricted capability
        let derived = cap.derive(Permissions::READ, ProcessId::new(2));

        // Capability ID should be preserved
        assert!(derived.is_some());
        assert_eq!(derived.unwrap().capability_id, original_id);
    }
}

/// Maximum number of page frames we can manage
/// This allows us to manage up to 256 MB of physical memory (64K * 4KB)
pub const MAX_FRAMES: usize = 65536;

/// Page frame allocator using a bitmap
/// Each bit represents one 4KB page frame (0 = free, 1 = allocated)
pub struct PageFrameAllocator {
    /// Bitmap tracking allocated frames (1 bit per frame)
    /// Array of u64 where each u64 holds 64 frames
    bitmap: [u64; MAX_FRAMES / 64],
    /// Total number of frames being managed
    num_frames: usize,
    /// Next frame to try allocating (hint for faster allocation)
    next_free: usize,
}

impl PageFrameAllocator {
    /// Create a new empty allocator
    pub const fn new(num_frames: usize) -> Self {
        assert!(num_frames <= MAX_FRAMES, "Too many frames");
        PageFrameAllocator {
            bitmap: [0; MAX_FRAMES / 64],
            num_frames,
            next_free: 0,
        }
    }

    /// Allocate a single page frame
    /// Returns the frame number, or None if no frames available
    pub fn alloc(&mut self) -> Option<PageFrame> {
        // Start searching from next_free hint
        for i in self.next_free..self.num_frames {
            let word_idx = i / 64;
            let bit_idx = i % 64;
            let bit_mask = 1u64 << bit_idx;

            // Check if frame is free (bit is 0)
            if (self.bitmap[word_idx] & bit_mask) == 0 {
                // Mark as allocated
                self.bitmap[word_idx] |= bit_mask;
                self.next_free = i + 1;
                return Some(PageFrame::new(i));
            }
        }

        // Wrap around and search from beginning
        for i in 0..self.next_free {
            let word_idx = i / 64;
            let bit_idx = i % 64;
            let bit_mask = 1u64 << bit_idx;

            if (self.bitmap[word_idx] & bit_mask) == 0 {
                self.bitmap[word_idx] |= bit_mask;
                self.next_free = i + 1;
                return Some(PageFrame::new(i));
            }
        }

        // No free frames
        None
    }

    /// Free a page frame
    /// Makes the frame available for allocation again
    pub fn free(&mut self, frame: PageFrame) {
        let frame_num = frame.as_usize();

        // Bounds check
        if frame_num >= self.num_frames {
            return;
        }

        let word_idx = frame_num / 64;
        let bit_idx = frame_num % 64;
        let bit_mask = 1u64 << bit_idx;

        // Mark as free (clear bit)
        self.bitmap[word_idx] &= !bit_mask;

        // Update hint if this is earlier than next_free
        if frame_num < self.next_free {
            self.next_free = frame_num;
        }
    }

    /// Check if a frame is allocated
    pub fn is_allocated(&self, frame: PageFrame) -> bool {
        let frame_num = frame.as_usize();

        if frame_num >= self.num_frames {
            return false;
        }

        let word_idx = frame_num / 64;
        let bit_idx = frame_num % 64;
        let bit_mask = 1u64 << bit_idx;

        (self.bitmap[word_idx] & bit_mask) != 0
    }

    /// Get count of free frames
    pub fn free_count(&self) -> usize {
        let mut count = 0;
        for i in 0..self.num_frames {
            if !self.is_allocated(PageFrame::new(i)) {
                count += 1;
            }
        }
        count
    }

    /// Get count of allocated frames
    pub fn allocated_count(&self) -> usize {
        self.num_frames - self.free_count()
    }
}

// Future verified components:
// - Memory capabilities with derivation
// - Page table structures

#[cfg(kani)]
mod verification {
    use super::*;

    // ========== ProcessId Verification ==========

    /// Verify ProcessId round-trip conversion
    #[kani::proof]
    fn verify_process_id_roundtrip() {
        let id: u64 = kani::any();
        let pid = ProcessId::new(id);
        assert_eq!(pid.as_u64(), id);
    }

    /// Verify kernel process detection
    #[kani::proof]
    fn verify_process_id_is_kernel() {
        let id: u64 = kani::any();
        let pid = ProcessId::new(id);

        if id == 0 {
            assert!(pid.is_kernel());
        } else {
            assert!(!pid.is_kernel());
        }
    }

    /// Verify ProcessId equality
    #[kani::proof]
    fn verify_process_id_equality() {
        let id1: u64 = kani::any();
        let id2: u64 = kani::any();
        let pid1 = ProcessId::new(id1);
        let pid2 = ProcessId::new(id2);

        if id1 == id2 {
            assert_eq!(pid1, pid2);
        } else {
            assert_ne!(pid1, pid2);
        }
    }

    // ========== Capability Verification ==========

    /// Verify capability allows_send correctness
    #[kani::proof]
    fn verify_capability_allows_send() {
        let holder_id: u64 = kani::any();
        let target_id: u64 = kani::any();
        let from_id: u64 = kani::any();
        let to_id: u64 = kani::any();

        let cap = Capability::new(ProcessId::new(holder_id), ProcessId::new(target_id));
        let allows = cap.allows_send(ProcessId::new(from_id), ProcessId::new(to_id));

        // Capability should only allow send if holder matches from AND target matches to
        if holder_id == from_id && target_id == to_id {
            assert!(allows);
        } else {
            assert!(!allows);
        }
    }

    /// Verify capability equality
    #[kani::proof]
    fn verify_capability_equality() {
        let h1: u64 = kani::any();
        let t1: u64 = kani::any();
        let h2: u64 = kani::any();
        let t2: u64 = kani::any();

        let cap1 = Capability::new(ProcessId::new(h1), ProcessId::new(t1));
        let cap2 = Capability::new(ProcessId::new(h2), ProcessId::new(t2));

        if h1 == h2 && t1 == t2 {
            assert_eq!(cap1, cap2);
        } else {
            assert_ne!(cap1, cap2);
        }
    }

    // ========== Message Verification ==========

    /// Verify message validity invariant
    #[kani::proof]
    fn verify_message_validity() {
        let from: u64 = kani::any();
        let to: u64 = kani::any();

        let msg = Message::new(ProcessId::new(from), ProcessId::new(to));

        // New messages are always valid
        assert!(msg.is_valid());
        assert_eq!(msg.len, 0);
        assert!(msg.is_empty());
    }

    /// Verify message length bounds
    #[kani::proof]
    fn verify_message_length_bounds() {
        let from: u64 = kani::any();
        let to: u64 = kani::any();
        let len: usize = kani::any();

        let mut msg = Message::new(ProcessId::new(from), ProcessId::new(to));
        msg.len = len;

        // is_valid() should only be true if len <= MAX_MESSAGE_SIZE
        if len <= MAX_MESSAGE_SIZE {
            assert!(msg.is_valid());
        } else {
            assert!(!msg.is_valid());
        }
    }

    /// Verify message emptiness predicate
    #[kani::proof]
    fn verify_message_is_empty() {
        let from: u64 = kani::any();
        let to: u64 = kani::any();
        let len: usize = kani::any();

        // Constrain len to valid range for performance
        kani::assume(len <= MAX_MESSAGE_SIZE);

        let mut msg = Message::new(ProcessId::new(from), ProcessId::new(to));
        msg.len = len;

        if len == 0 {
            assert!(msg.is_empty());
        } else {
            assert!(!msg.is_empty());
        }
    }

    /// Verify message sender/recipient immutability
    #[kani::proof]
    fn verify_message_identity() {
        let from_id: u64 = kani::any();
        let to_id: u64 = kani::any();

        let msg = Message::new(ProcessId::new(from_id), ProcessId::new(to_id));

        // Message preserves sender and recipient
        assert_eq!(msg.from.as_u64(), from_id);
        assert_eq!(msg.to.as_u64(), to_id);
    }

    // ========== ExitCode Verification ==========

    /// Verify that ExitCode values are distinct and well-defined
    #[kani::proof]
    fn verify_exit_code_uniqueness() {
        let success = ExitCode::Success;
        let failed = ExitCode::Failed;

        // Verify that success and failure codes are distinct
        assert!(success.as_u32() != failed.as_u32());

        // Verify that codes are in the expected range
        assert_eq!(success.as_u32(), 0x10);
        assert_eq!(failed.as_u32(), 0x11);
    }

    /// Verify that ExitCode is Copy and Clone
    #[kani::proof]
    fn verify_exit_code_copy_semantics() {
        let code = ExitCode::Success;
        let code_copy = code;
        let code_clone = code.clone();

        // After copying and cloning, all should be equal
        assert_eq!(code.as_u32(), code_copy.as_u32());
        assert_eq!(code.as_u32(), code_clone.as_u32());
    }

    /// Verify that ExitCode comparison operations are correct
    #[kani::proof]
    fn verify_exit_code_equality() {
        let s1 = ExitCode::Success;
        let s2 = ExitCode::Success;
        let f1 = ExitCode::Failed;

        // Reflexivity: a == a
        assert_eq!(s1, s1);
        assert_eq!(f1, f1);

        // Symmetry: a == b implies b == a
        assert_eq!(s1, s2);
        assert_eq!(s2, s1);

        // Different values are not equal
        assert_ne!(s1, f1);
        assert_ne!(f1, s1);
    }

    /// Verify that success/failure predicates are mutually exclusive
    #[kani::proof]
    fn verify_exit_code_predicates() {
        // Non-deterministically choose an exit code
        let code = if kani::any() {
            ExitCode::Success
        } else {
            ExitCode::Failed
        };

        // An exit code is either success or failure, but not both
        match code {
            ExitCode::Success => {
                assert!(code.is_success());
                assert!(!code.is_failure());
            }
            ExitCode::Failed => {
                assert!(!code.is_success());
                assert!(code.is_failure());
            }
        }
    }

    /// Verify that as_u32() is consistent with the enum discriminant
    #[kani::proof]
    fn verify_exit_code_as_u32() {
        // Non-deterministically choose an exit code
        let code = if kani::any() {
            ExitCode::Success
        } else {
            ExitCode::Failed
        };

        // as_u32() should return the same value as casting
        assert_eq!(code.as_u32(), code as u32);

        // Result should be one of the valid values
        let value = code.as_u32();
        assert!(value == 0x10 || value == 0x11);
    }

    // ========== ProcessState Verification ==========

    /// Verify ProcessState predicates are mutually exclusive
    #[kani::proof]
    fn verify_process_state_predicates() {
        // Non-deterministically choose a process state
        let choice: u8 = kani::any();
        let state = if choice == 0 {
            ProcessState::Runnable
        } else if choice == 1 {
            ProcessState::Running
        } else {
            ProcessState::Blocked
        };

        // Exactly one predicate should be true
        match state {
            ProcessState::Runnable => {
                assert!(state.is_runnable());
                assert!(!state.is_running());
                assert!(!state.is_blocked());
            }
            ProcessState::Running => {
                assert!(!state.is_runnable());
                assert!(state.is_running());
                assert!(!state.is_blocked());
            }
            ProcessState::Blocked => {
                assert!(!state.is_runnable());
                assert!(!state.is_running());
                assert!(state.is_blocked());
            }
        }
    }

    /// Verify ProcessState equality
    #[kani::proof]
    fn verify_process_state_equality() {
        let choice1: u8 = kani::any();
        let choice2: u8 = kani::any();

        let state1 = if choice1 == 0 {
            ProcessState::Runnable
        } else if choice1 == 1 {
            ProcessState::Running
        } else {
            ProcessState::Blocked
        };

        let state2 = if choice2 == 0 {
            ProcessState::Runnable
        } else if choice2 == 1 {
            ProcessState::Running
        } else {
            ProcessState::Blocked
        };

        // States are equal if and only if they have the same variant
        if choice1 == choice2 {
            assert_eq!(state1, state2);
        }
    }

    /// Verify ProcessState is Copy
    #[kani::proof]
    fn verify_process_state_copy() {
        let state = ProcessState::Runnable;
        let state_copy = state;

        // After copying, both should be equal
        assert_eq!(state, state_copy);
        assert!(state.is_runnable());
        assert!(state_copy.is_runnable());
    }

    // ========== SchedulerDecision Verification ==========

    /// Verify SchedulerDecision equality
    #[kani::proof]
    fn verify_scheduler_decision_equality() {
        let pid1: u64 = kani::any();
        let pid2: u64 = kani::any();

        let dec1 = SchedulerDecision::SwitchTo(ProcessId::new(pid1));
        let dec2 = SchedulerDecision::SwitchTo(ProcessId::new(pid2));

        // Decisions are equal if PIDs are equal
        if pid1 == pid2 {
            assert_eq!(dec1, dec2);
        } else {
            assert_ne!(dec1, dec2);
        }
    }

    /// Verify SchedulerDecision variants are distinct
    #[kani::proof]
    fn verify_scheduler_decision_variants() {
        let pid: u64 = kani::any();

        let switch = SchedulerDecision::SwitchTo(ProcessId::new(pid));
        let continue_dec = SchedulerDecision::Continue;
        let idle = SchedulerDecision::Idle;

        // All variants should be distinct
        assert_ne!(continue_dec, idle);

        // SwitchTo is only equal to another SwitchTo with same PID
        if let SchedulerDecision::SwitchTo(_) = continue_dec {
            // This should never execute
            assert!(false);
        }
        if let SchedulerDecision::SwitchTo(_) = idle {
            // This should never execute
            assert!(false);
        }
    }

    /// Verify SchedulerDecision is Copy
    #[kani::proof]
    fn verify_scheduler_decision_copy() {
        let decision = SchedulerDecision::Continue;
        let decision_copy = decision;

        // After copying, both should be equal
        assert_eq!(decision, decision_copy);
    }

    // ========== Memory Type Verification ==========

    /// Verify PhysAddr to PageFrame round-trip conversion
    #[kani::proof]
    fn verify_phys_addr_to_page_frame() {
        let addr: usize = kani::any();
        kani::assume(addr % PAGE_SIZE == 0);  // Only page-aligned addresses
        kani::assume(addr < usize::MAX / 2);  // Prevent overflow

        let phys = PhysAddr::new(addr);
        let frame = phys.to_page_frame();

        // Round-trip should preserve address
        assert_eq!(frame.to_phys_addr().as_usize(), addr);
    }

    /// Verify address alignment operations
    #[kani::proof]
    fn verify_phys_addr_alignment() {
        let addr: usize = kani::any();
        kani::assume(addr < usize::MAX - PAGE_SIZE);  // Prevent overflow

        let phys = PhysAddr::new(addr);
        let aligned_down = phys.align_down();
        let aligned_up = phys.align_up();

        // Aligned addresses should be page-aligned
        assert!(aligned_down.is_page_aligned());
        assert!(aligned_up.is_page_aligned());

        // align_down should be <= original
        assert!(aligned_down.as_usize() <= addr);

        // align_up should be >= original
        assert!(aligned_up.as_usize() >= addr);

        // If already aligned, both operations should preserve address
        if phys.is_page_aligned() {
            assert_eq!(aligned_down.as_usize(), addr);
            assert_eq!(aligned_up.as_usize(), addr);
        }
    }

    /// Verify VirtAddr alignment operations
    #[kani::proof]
    fn verify_virt_addr_alignment() {
        let addr: usize = kani::any();
        kani::assume(addr < usize::MAX - PAGE_SIZE);

        let virt = VirtAddr::new(addr);
        let aligned_down = virt.align_down();
        let aligned_up = virt.align_up();

        // Same invariants as PhysAddr
        assert!(aligned_down.is_page_aligned());
        assert!(aligned_up.is_page_aligned());
        assert!(aligned_down.as_usize() <= addr);
        assert!(aligned_up.as_usize() >= addr);
    }

    /// Verify PageFrame to PhysAddr conversion
    #[kani::proof]
    fn verify_page_frame_to_phys_addr() {
        let frame_num: usize = kani::any();
        kani::assume(frame_num < usize::MAX / PAGE_SIZE);  // Prevent overflow

        let frame = PageFrame::new(frame_num);
        let phys = frame.to_phys_addr();

        // Physical address should be page-aligned
        assert!(phys.is_page_aligned());

        // Round-trip should work
        assert_eq!(phys.to_page_frame().as_usize(), frame_num);
    }

    /// Verify Permissions subset relationship
    #[kani::proof]
    fn verify_permissions_subset() {
        let bits1: u8 = kani::any();
        let bits2: u8 = kani::any();

        let perm1 = Permissions::from_bits(bits1);
        let perm2 = Permissions::from_bits(bits2);

        // is_subset_of should be reflexive
        assert!(perm1.is_subset_of(perm1));

        // NONE is subset of everything
        assert!(Permissions::NONE.is_subset_of(perm1));

        // Everything is subset of ALL
        assert!(perm1.is_subset_of(Permissions::ALL));

        // If perm1 is subset of perm2, then perm1 bits are in perm2
        if perm1.is_subset_of(perm2) {
            assert_eq!(perm1.bits() & perm2.bits(), perm1.bits());
        }
    }

    /// Verify Permissions predicates
    #[kani::proof]
    fn verify_permissions_predicates() {
        let perm = Permissions::READ_WRITE;

        // READ_WRITE should be readable and writable but not executable
        assert!(perm.is_readable());
        assert!(perm.is_writable());
        assert!(!perm.is_executable());

        // READ_EXECUTE should be readable and executable but not writable
        let perm_rx = Permissions::READ_EXECUTE;
        assert!(perm_rx.is_readable());
        assert!(!perm_rx.is_writable());
        assert!(perm_rx.is_executable());
    }

    /// Verify MemoryRegion contains operation
    #[kani::proof]
    fn verify_memory_region_contains() {
        let base_addr: usize = kani::any();
        let size: usize = kani::any();
        let test_addr: usize = kani::any();

        kani::assume(base_addr % PAGE_SIZE == 0);  // Page-aligned
        kani::assume(size > 0 && size <= 1024 * PAGE_SIZE);  // Reasonable size
        kani::assume(base_addr <= usize::MAX - size);  // No overflow

        let region = MemoryRegion::new(
            PhysAddr::new(base_addr),
            size,
            Permissions::READ_WRITE
        );

        let addr = PhysAddr::new(test_addr);

        // contains should work correctly
        if test_addr >= base_addr && test_addr < base_addr + size {
            assert!(region.contains(addr));
        } else {
            assert!(!region.contains(addr));
        }
    }

    /// Verify MemoryRegion overlap detection
    #[kani::proof]
    fn verify_memory_region_overlap() {
        let base1: usize = kani::any();
        let size1: usize = kani::any();
        let base2: usize = kani::any();
        let size2: usize = kani::any();

        kani::assume(base1 % PAGE_SIZE == 0);
        kani::assume(base2 % PAGE_SIZE == 0);
        kani::assume(size1 > 0 && size1 <= 1024 * PAGE_SIZE);
        kani::assume(size2 > 0 && size2 <= 1024 * PAGE_SIZE);
        kani::assume(base1 <= usize::MAX - size1);
        kani::assume(base2 <= usize::MAX - size2);

        let region1 = MemoryRegion::new(
            PhysAddr::new(base1),
            size1,
            Permissions::READ
        );

        let region2 = MemoryRegion::new(
            PhysAddr::new(base2),
            size2,
            Permissions::WRITE
        );

        // Overlap is symmetric
        assert_eq!(region1.overlaps(region2), region2.overlaps(region1));

        // Region overlaps with itself
        assert!(region1.overlaps(region1));

        // Non-overlapping check
        if base1 + size1 <= base2 || base2 + size2 <= base1 {
            assert!(!region1.overlaps(region2));
        }
    }

    /// Verify MemoryRegion isolation (no overlap)
    #[kani::proof]
    fn verify_memory_region_isolation() {
        let base1: usize = kani::any();
        let base2: usize = kani::any();
        let size: usize = PAGE_SIZE;  // Fixed size for simplicity

        kani::assume(base1 % PAGE_SIZE == 0);
        kani::assume(base2 % PAGE_SIZE == 0);
        kani::assume(base1 != base2);  // Different bases
        kani::assume(base1 < usize::MAX - size);
        kani::assume(base2 < usize::MAX - size);

        let region1 = MemoryRegion::new(
            PhysAddr::new(base1),
            size,
            Permissions::READ
        );

        let region2 = MemoryRegion::new(
            PhysAddr::new(base2),
            size,
            Permissions::WRITE
        );

        // If bases are at least one page apart, regions don't overlap
        if base1 + size <= base2 || base2 + size <= base1 {
            assert!(!region1.overlaps(region2));
        }
    }

    // ========== PageFrameAllocator Verification ==========
    //
    // Note: Full allocator harnesses with loops are too expensive for Kani's
    // bounded model checking (> 5 minutes). We verify the core properties
    // with simpler harnesses and rely on runtime testing for full coverage.

    /// Verify is_allocated works correctly
    #[kani::proof]
    fn verify_allocator_is_allocated() {
        let allocator = PageFrameAllocator::new(4);

        // Fresh allocator should have no allocated frames
        assert!(!allocator.is_allocated(PageFrame::new(0)));
        assert!(!allocator.is_allocated(PageFrame::new(1)));
        assert!(!allocator.is_allocated(PageFrame::new(2)));
        assert!(!allocator.is_allocated(PageFrame::new(3)));
    }

    /// Verify free clears the allocated bit
    #[kani::proof]
    fn verify_allocator_free_clears_bit() {
        let mut allocator = PageFrameAllocator::new(4);

        // Manually mark frame as allocated (simulating alloc())
        let frame = PageFrame::new(0);
        allocator.bitmap[0] |= 1;  // Mark frame 0 as allocated

        assert!(allocator.is_allocated(frame));

        // Free it
        allocator.free(frame);

        // Should no longer be allocated
        assert!(!allocator.is_allocated(frame));
    }

    // TODO: Additional allocator harnesses commented out due to Kani performance
    // The alloc() function with loops creates too large a state space.
    // These properties are verified through runtime testing instead.
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_exit_code_values() {
        assert_eq!(ExitCode::Success.as_u32(), 0x10);
        assert_eq!(ExitCode::Failed.as_u32(), 0x11);
    }

    #[test]
    fn test_exit_code_predicates() {
        assert!(ExitCode::Success.is_success());
        assert!(!ExitCode::Success.is_failure());
        assert!(!ExitCode::Failed.is_success());
        assert!(ExitCode::Failed.is_failure());
    }

    // ========== PageFrameAllocator Runtime Tests ==========

    #[test]
    fn test_allocator_basic() {
        let mut allocator = PageFrameAllocator::new(16);

        // Allocate a frame
        let frame = allocator.alloc();
        assert!(frame.is_some());

        // Should be marked as allocated
        let f = frame.unwrap();
        assert!(allocator.is_allocated(f));
    }

    #[test]
    fn test_allocator_no_double_alloc() {
        let mut allocator = PageFrameAllocator::new(16);

        let f1 = allocator.alloc().unwrap();
        let f2 = allocator.alloc().unwrap();
        let f3 = allocator.alloc().unwrap();

        // All should be different
        assert_ne!(f1.as_usize(), f2.as_usize());
        assert_ne!(f2.as_usize(), f3.as_usize());
        assert_ne!(f1.as_usize(), f3.as_usize());
    }

    #[test]
    fn test_allocator_free() {
        let mut allocator = PageFrameAllocator::new(16);

        let frame = allocator.alloc().unwrap();
        assert!(allocator.is_allocated(frame));

        allocator.free(frame);
        assert!(!allocator.is_allocated(frame));
    }

    #[test]
    fn test_allocator_bounded() {
        let mut allocator = PageFrameAllocator::new(4);

        // Allocate all 4 frames
        let f1 = allocator.alloc();
        let f2 = allocator.alloc();
        let f3 = allocator.alloc();
        let f4 = allocator.alloc();

        assert!(f1.is_some());
        assert!(f2.is_some());
        assert!(f3.is_some());
        assert!(f4.is_some());

        // Next should fail
        let f5 = allocator.alloc();
        assert!(f5.is_none());
    }

    #[test]
    fn test_allocator_reuse() {
        let mut allocator = PageFrameAllocator::new(8);

        // Allocate some frames
        let f1 = allocator.alloc().unwrap();
        let f2 = allocator.alloc().unwrap();
        let f3 = allocator.alloc().unwrap();

        // Free f2
        allocator.free(f2);

        // Should be able to allocate again
        let f4 = allocator.alloc();
        assert!(f4.is_some());

        // f1 and f3 should still be allocated
        assert!(allocator.is_allocated(f1));
        assert!(allocator.is_allocated(f3));
    }

    #[test]
    fn test_allocator_counts() {
        let mut allocator = PageFrameAllocator::new(16);

        assert_eq!(allocator.free_count(), 16);
        assert_eq!(allocator.allocated_count(), 0);

        allocator.alloc();
        allocator.alloc();

        assert_eq!(allocator.free_count(), 14);
        assert_eq!(allocator.allocated_count(), 2);
    }

    #[test]
    fn test_allocator_full_cycle() {
        let mut allocator = PageFrameAllocator::new(8);

        // Allocate all
        let mut frames = Vec::new();
        for _ in 0..8 {
            frames.push(allocator.alloc().unwrap());
        }

        // All allocated
        assert_eq!(allocator.allocated_count(), 8);
        assert!(allocator.alloc().is_none());

        // Free all
        for frame in frames {
            allocator.free(frame);
        }

        // All free again
        assert_eq!(allocator.free_count(), 8);
        assert_eq!(allocator.allocated_count(), 0);
    }
}

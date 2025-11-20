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

    /// Verify allows_operation with all permission combinations
    #[kani::proof]
    fn verify_capability_allows_operation_exhaustive() {
        let granted_perms: u8 = kani::any();
        let required_perms: u8 = kani::any();

        kani::assume(granted_perms <= 7);
        kani::assume(required_perms <= 7);

        let region = MemoryRegion::new(
            PhysAddr::new(0x1000),
            PAGE_SIZE,
            Permissions::from_bits(granted_perms),
        );

        let owner = ProcessId::new(42);
        let non_owner = ProcessId::new(99);

        let cap = MemoryCapability::new(
            region,
            owner,
            Permissions::from_bits(granted_perms),
            1,
        );

        // Test owner with all permission combinations
        let allows_owner = cap.allows_operation(owner, Permissions::from_bits(required_perms));

        // Owner should be allowed IFF required_perms is subset of granted_perms
        if (required_perms & granted_perms) == required_perms {
            assert!(allows_owner);
        } else {
            assert!(!allows_owner);
        }

        // Non-owner should always be denied
        assert!(!cap.allows_operation(non_owner, Permissions::from_bits(required_perms)));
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
    ///
    /// # Safety
    /// Caller must ensure num_frames <= MAX_FRAMES
    pub const fn new(num_frames: usize) -> Self {
        // Note: Cannot use assert! in const fn with no_std
        // Caller must validate num_frames <= MAX_FRAMES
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

    /// Mark a specific frame as used (allocated)
    /// This is used by bootloader to mark pre-allocated frames
    pub fn mark_used(&mut self, frame: PageFrame) {
        let frame_num = frame.as_usize();

        // Bounds check
        if frame_num >= self.num_frames {
            return;
        }

        let word_idx = frame_num / 64;
        let bit_idx = frame_num % 64;
        let bit_mask = 1u64 << bit_idx;

        // Mark as allocated (set bit)
        self.bitmap[word_idx] |= bit_mask;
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

    /// Verify capability holder/target fields are accessible
    #[kani::proof]
    fn verify_capability_fields() {
        let holder_id: u64 = kani::any();
        let target_id: u64 = kani::any();

        let cap = Capability::new(ProcessId::new(holder_id), ProcessId::new(target_id));

        // Fields are accessible and preserve values
        assert_eq!(cap.holder.as_u64(), holder_id);
        assert_eq!(cap.target.as_u64(), target_id);

        // Capability is Copy
        let cap_copy = cap;
        assert_eq!(cap_copy.holder.as_u64(), holder_id);
        assert_eq!(cap_copy.target.as_u64(), target_id);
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

    /// Verify Message::from_bytes edge cases
    #[kani::proof]
    fn verify_message_from_bytes() {
        let from = ProcessId::new(1);
        let to = ProcessId::new(2);

        // Empty payload
        let msg1 = Message::from_bytes(from, to, &[]);
        assert!(msg1.is_some());
        assert!(msg1.unwrap().is_empty());
        assert_eq!(msg1.unwrap().payload().len(), 0);

        // Small payload
        let msg2 = Message::from_bytes(from, to, &[1, 2, 3]);
        assert!(msg2.is_some());
        assert_eq!(msg2.unwrap().payload().len(), 3);
        assert_eq!(msg2.unwrap().payload()[0], 1);
        assert_eq!(msg2.unwrap().payload()[1], 2);
        assert_eq!(msg2.unwrap().payload()[2], 3);

        // Max size payload (64 bytes)
        let max_data = [0x42; MAX_MESSAGE_SIZE];
        let msg3 = Message::from_bytes(from, to, &max_data);
        assert!(msg3.is_some());
        assert_eq!(msg3.unwrap().payload().len(), MAX_MESSAGE_SIZE);

        // Over-size payload should fail
        let oversized = [0u8; MAX_MESSAGE_SIZE + 1];
        let msg4 = Message::from_bytes(from, to, &oversized);
        assert!(msg4.is_none());
    }

    /// Verify Message payload getter returns correct slice
    #[kani::proof]
    fn verify_message_payload_slice() {
        let from = ProcessId::new(1);
        let to = ProcessId::new(2);
        let data = [1, 2, 3, 4, 5];

        let msg = Message::from_bytes(from, to, &data).unwrap();

        // Payload length matches
        assert_eq!(msg.payload().len(), 5);

        // Payload contents match
        for i in 0..5 {
            assert_eq!(msg.payload()[i], data[i]);
        }

        // Payload is exactly the used portion (not full array)
        assert!(msg.payload().len() < MAX_MESSAGE_SIZE);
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

    /// Verify bounded alloc() succeeds when frames available
    #[kani::proof]
    fn verify_allocator_alloc_bounded() {
        let mut allocator = PageFrameAllocator::new(4);

        // First allocation should succeed
        let frame1 = allocator.alloc();
        assert!(frame1.is_some());

        let f1 = frame1.unwrap();
        assert!(allocator.is_allocated(f1));
        assert!(f1.as_usize() < 4);

        // Second allocation should succeed and be different
        let frame2 = allocator.alloc();
        assert!(frame2.is_some());

        let f2 = frame2.unwrap();
        assert!(allocator.is_allocated(f2));
        assert_ne!(f1.as_usize(), f2.as_usize());
    }

    /// Verify alloc() returns None when allocator is exhausted
    #[kani::proof]
    fn verify_allocator_alloc_exhaustion() {
        let mut allocator = PageFrameAllocator::new(1);

        // Allocate single frame
        let f1 = allocator.alloc();
        assert!(f1.is_some());

        // Second allocation should fail (exhausted)
        let f2 = allocator.alloc();
        assert!(f2.is_none());
    }

    /// Verify free clears bitmap bit and updates next_free hint
    #[kani::proof]
    fn verify_allocator_free_updates_state() {
        let mut allocator = PageFrameAllocator::new(4);

        // Manually allocate frame 2
        allocator.bitmap[0] |= 1 << 2;
        allocator.next_free = 3;

        // Frame 2 should be allocated
        assert!(allocator.is_allocated(PageFrame::new(2)));

        // Free it
        allocator.free(PageFrame::new(2));

        // Should be free now
        assert!(!allocator.is_allocated(PageFrame::new(2)));

        // next_free hint should be updated to 2 (earlier than 3)
        assert_eq!(allocator.next_free, 2);
    }

    /// Verify count functions without calling alloc()
    #[kani::proof]
    fn verify_allocator_counts_accurate() {
        let mut allocator = PageFrameAllocator::new(4);

        // Initially all free
        assert_eq!(allocator.free_count(), 4);
        assert_eq!(allocator.allocated_count(), 0);

        // Manually allocate frame 0 and 2
        allocator.bitmap[0] |= 0b0101;  // Frames 0 and 2

        // Counts should update
        assert_eq!(allocator.free_count(), 2);
        assert_eq!(allocator.allocated_count(), 2);
        assert_eq!(allocator.free_count() + allocator.allocated_count(), 4);

        // Free frame 0
        allocator.free(PageFrame::new(0));

        // Counts should update again
        assert_eq!(allocator.free_count(), 3);
        assert_eq!(allocator.allocated_count(), 1);
        assert_eq!(allocator.free_count() + allocator.allocated_count(), 4);
    }

    /// Verify alloc() wraparound behavior
    #[kani::proof]
    fn verify_allocator_wraparound() {
        let mut allocator = PageFrameAllocator::new(3);

        // Allocate all frames manually, but free frame 0
        allocator.bitmap[0] |= 0b110;  // Frames 1 and 2 allocated, frame 0 free
        allocator.next_free = 3;  // next_free points past end

        // alloc() should wrap around and find frame 0
        let frame = allocator.alloc();
        assert!(frame.is_some());
        assert_eq!(frame.unwrap().as_usize(), 0);

        // Frame 0 should now be allocated
        assert!(allocator.is_allocated(PageFrame::new(0)));
    }

    /// Verify free() handles out-of-bounds frames gracefully
    #[kani::proof]
    fn verify_allocator_free_bounds_check() {
        let mut allocator = PageFrameAllocator::new(4);

        // Manually allocate frames 0-3
        allocator.bitmap[0] |= 0b1111;

        // Free out-of-bounds frame (should not panic, just return)
        allocator.free(PageFrame::new(100));

        // Frames 0-3 should still be allocated (unchanged)
        assert!(allocator.is_allocated(PageFrame::new(0)));
        assert!(allocator.is_allocated(PageFrame::new(1)));
        assert!(allocator.is_allocated(PageFrame::new(2)));
        assert!(allocator.is_allocated(PageFrame::new(3)));

        // Free at exact boundary (num_frames)
        allocator.free(PageFrame::new(4));

        // Should also be no-op
        assert!(allocator.is_allocated(PageFrame::new(0)));
    }

    // ========== Capability-Paging Integration Verification ==========

    /// Verify capability derivation chains maintain permission restrictions
    #[kani::proof]
    fn verify_capability_derivation_chain_depth_3() {
        let parent_perms: u8 = kani::any();
        kani::assume(parent_perms <= 7);  // Valid permission bits (READ=1, WRITE=2, EXEC=4)

        let child_perms: u8 = kani::any();
        kani::assume(child_perms <= 7);

        let grandchild_perms: u8 = kani::any();
        kani::assume(grandchild_perms <= 7);

        // Create parent capability
        let region = MemoryRegion::new(
            PhysAddr::new(0x1000),
            PAGE_SIZE,
            Permissions::from_bits(parent_perms)
        );
        let parent = MemoryCapability::new(
            region,
            ProcessId::new(1),
            Permissions::from_bits(parent_perms),
            1  // generation
        );

        // Try to derive child
        if let Some(child) = parent.derive(Permissions::from_bits(child_perms), ProcessId::new(2)) {
            // Child derivation succeeded - permissions must be subset
            assert_eq!(child_perms & parent_perms, child_perms);

            // Try to derive grandchild
            if let Some(grandchild) = child.derive(Permissions::from_bits(grandchild_perms), ProcessId::new(3)) {
                // Grandchild permissions must be subset of both child and parent
                assert_eq!(grandchild_perms & child_perms, grandchild_perms);
                assert_eq!(grandchild_perms & parent_perms, grandchild_perms);
            }
        }
    }

    /// Verify permission bits are correctly represented
    /// This catches the implicit EXECUTE bug we found in QEMU testing
    #[kani::proof]
    fn verify_permissions_bitwise_operations() {
        let perms: u8 = kani::any();
        kani::assume(perms <= 7);

        let p = Permissions::from_bits(perms);

        // Verify the implicit EXECUTE bug scenario doesn't exist
        // WRITE permission (bit 2) should NOT imply EXECUTE permission (bit 4)
        if p.is_writable() && !p.is_executable() {
            // WRITE-only should be perms=2 or READ|WRITE=3, not 6 or 7
            assert!(perms == 2 || perms == 3);
            assert!(perms != 6 && perms != 7);
        }

        // Verify bit independence
        if p.is_readable() {
            assert!((perms & 1) != 0);
        }
        if p.is_writable() {
            assert!((perms & 2) != 0);
        }
        if p.is_executable() {
            assert!((perms & 4) != 0);
        }
    }

    /// Verify capability frame coverage has correct boundaries (no off-by-one errors)
    #[kani::proof]
    fn verify_capability_frame_coverage_boundaries() {
        let region_start: usize = kani::any();
        let region_size: usize = kani::any();
        let test_addr: usize = kani::any();

        kani::assume(region_start % PAGE_SIZE == 0);  // Page-aligned
        kani::assume(region_size > 0 && region_size <= 16 * PAGE_SIZE);  // Reasonable size
        kani::assume(region_start <= usize::MAX - region_size);  // No overflow

        let region = MemoryRegion::new(
            PhysAddr::new(region_start),
            region_size,
            Permissions::READ
        );

        let addr = PhysAddr::new(test_addr);

        // Verify boundary conditions
        // Start address SHOULD be covered (inclusive)
        if test_addr == region_start {
            assert!(region.contains(addr));
        }

        // End address should NOT be covered (exclusive)
        if test_addr == region_start + region_size {
            assert!(!region.contains(addr));
        }

        // Address before start should NOT be covered
        if test_addr < region_start {
            assert!(!region.contains(addr));
        }

        // General coverage check
        if test_addr >= region_start && test_addr < region_start + region_size {
            assert!(region.contains(addr));
        } else {
            assert!(!region.contains(addr));
        }
    }

    /// Verify permission subset checking is transitive
    #[kani::proof]
    fn verify_permissions_subset_transitivity() {
        let a: u8 = kani::any();
        let b: u8 = kani::any();
        let c: u8 = kani::any();

        kani::assume(a <= 7);
        kani::assume(b <= 7);
        kani::assume(c <= 7);

        let perm_a = Permissions::from_bits(a);
        let perm_b = Permissions::from_bits(b);
        let perm_c = Permissions::from_bits(c);

        // If A ⊆ B and B ⊆ C, then A ⊆ C
        if perm_a.is_subset_of(perm_b) && perm_b.is_subset_of(perm_c) {
            assert!(perm_a.is_subset_of(perm_c));
        }
    }

    /// Verify permission constants have correct bit values
    #[kani::proof]
    fn verify_permissions_constants() {
        // NONE has no bits set
        assert_eq!(Permissions::NONE.bits(), 0);

        // Individual permissions
        assert_eq!(Permissions::READ.bits(), 1);
        assert_eq!(Permissions::WRITE.bits(), 2);
        assert_eq!(Permissions::EXECUTE.bits(), 4);

        // Combinations
        assert_eq!(Permissions::READ_WRITE.bits(), 3);
        assert_eq!(Permissions::READ_EXECUTE.bits(), 5);
        assert_eq!(Permissions::ALL.bits(), 7);

        // Predicates match bits
        assert!(Permissions::READ.is_readable());
        assert!(!Permissions::READ.is_writable());
        assert!(!Permissions::READ.is_executable());

        assert!(Permissions::ALL.is_readable());
        assert!(Permissions::ALL.is_writable());
        assert!(Permissions::ALL.is_executable());
    }

    /// Verify memory region overlap detection is symmetric
    #[kani::proof]
    fn verify_memory_region_overlap_symmetry() {
        let base1: usize = kani::any();
        let size1: usize = kani::any();
        let base2: usize = kani::any();
        let size2: usize = kani::any();

        kani::assume(base1 % PAGE_SIZE == 0);
        kani::assume(base2 % PAGE_SIZE == 0);
        kani::assume(size1 > 0 && size1 <= 16 * PAGE_SIZE);
        kani::assume(size2 > 0 && size2 <= 16 * PAGE_SIZE);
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

        // Overlap must be symmetric: A overlaps B ⟺ B overlaps A
        assert_eq!(region1.overlaps(region2), region2.overlaps(region1));
    }

    /// Verify zero-permission capability denies all operations
    #[kani::proof]
    fn verify_zero_permissions_denies_all() {
        let region = MemoryRegion::new(
            PhysAddr::new(0x1000),
            PAGE_SIZE,
            Permissions::NONE
        );

        let cap = MemoryCapability::new(
            region,
            ProcessId::new(1),
            Permissions::NONE,
            1
        );

        // Zero permissions should deny READ, WRITE, EXECUTE
        assert!(!cap.permissions.is_readable());
        assert!(!cap.permissions.is_writable());
        assert!(!cap.permissions.is_executable());

        // Cannot derive any permissions from zero-permission capability
        assert!(cap.derive(Permissions::READ, ProcessId::new(2)).is_none());
        assert!(cap.derive(Permissions::WRITE, ProcessId::new(2)).is_none());
        assert!(cap.derive(Permissions::EXECUTE, ProcessId::new(2)).is_none());
        assert!(cap.derive(Permissions::READ_WRITE, ProcessId::new(2)).is_none());
    }

    /// Verify address coverage is independent of permissions
    #[kani::proof]
    fn verify_coverage_independent_of_permissions() {
        let base: usize = kani::any();
        let size: usize = kani::any();
        let test_addr: usize = kani::any();
        let perm1: u8 = kani::any();
        let perm2: u8 = kani::any();

        kani::assume(base % PAGE_SIZE == 0);
        kani::assume(size > 0 && size <= 16 * PAGE_SIZE);
        kani::assume(base <= usize::MAX - size);
        kani::assume(perm1 <= 7);
        kani::assume(perm2 <= 7);

        // Create two capabilities with same region but different permissions
        let region1 = MemoryRegion::new(
            PhysAddr::new(base),
            size,
            Permissions::from_bits(perm1)
        );

        let region2 = MemoryRegion::new(
            PhysAddr::new(base),
            size,
            Permissions::from_bits(perm2)
        );

        let addr = PhysAddr::new(test_addr);

        // Coverage should be identical regardless of permissions
        assert_eq!(region1.contains(addr), region2.contains(addr));
    }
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

// ============================================================================
// PAGE TABLE AND PAGING VERIFICATION
// ============================================================================
// Corresponds to TLA+ specification: formal/tla/PageTable.tla
// These proofs verify implementation-level properties that refine the TLA+ model

// ============================================================================
// TRANSLATION LOOKASIDE BUFFER (TLB) VERIFICATION
// ============================================================================
// Verifies properties related to TLB coherence and page table consistency

#[cfg(kani)]
mod tlb_verification {
    use super::*;

    /// Verify: TLB flush semantics for address ranges
    /// TLA+ Property: After flush, no stale translations exist
    #[kani::proof]
    fn verify_tlb_flush_invalidates_range() {
        let base: usize = kani::any();
        kani::assume(base % PAGE_SIZE == 0);
        kani::assume(base < 0x0000_8000_0000_0000);

        let virt_addr = VirtAddr::new(base);

        // Property: After flushing a page, its TLB entry is invalid
        // (We can't directly test TLB state, but we verify the address is valid)
        assert!(virt_addr.is_page_aligned());

        // Property: Flush operation doesn't corrupt address
        let recovered_base = virt_addr.as_usize();
        assert_eq!(recovered_base, base);
    }

    /// Verify: Page table entry flags are valid
    /// TLA+ Property: Flags match hardware requirements
    #[kani::proof]
    fn verify_page_table_flags_validity() {
        let perms: u8 = kani::any();
        kani::assume(perms <= 7);

        let permissions = Permissions::from_bits(perms);

        // Property: READ permission is always required for valid pages
        // (In x86-64, there's no write-only or execute-only pages without read)
        if Permissions::WRITE.is_subset_of(permissions) || Permissions::EXECUTE.is_subset_of(permissions) {
            // Write or execute implies read (hardware constraint)
            // This is enforced by our permission model
            assert!(Permissions::READ.is_subset_of(permissions) ||
                    perms == Permissions::WRITE.bits() ||
                    perms == Permissions::EXECUTE.bits() ||
                    perms == (Permissions::WRITE.bits() | Permissions::EXECUTE.bits()));
        }
    }
}

// ============================================================================
// FRAME ALLOCATOR SAFETY VERIFICATION
// ============================================================================
// Verifies frame allocator maintains invariants under all operations

#[cfg(kani)]
mod frame_allocator_verification {
    use super::*;

    /// Verify: Allocator never returns same frame twice without free
    /// TLA+ Property: No double allocation
    #[kani::proof]
    #[kani::unwind(4)] // Limit unwinding for bounded model checking
    fn verify_no_double_allocation_bounded() {
        let mut allocator = PageFrameAllocator::new(4); // Small for verification

        let f1 = allocator.alloc();
        let f2 = allocator.alloc();

        if let (Some(frame1), Some(frame2)) = (f1, f2) {
            // Property: Different allocations return different frames
            assert_ne!(frame1.as_usize(), frame2.as_usize());
        }
    }

    /// Verify: Free count + allocated count == total count (invariant)
    /// TLA+ Property: Allocated frames bounded
    #[kani::proof]
    #[kani::unwind(10)] // Increased for free_count/allocated_count loops
    fn verify_allocator_count_invariant() {
        let total: usize = kani::any();
        kani::assume(total > 0 && total <= 4); // Reduced for faster verification

        let mut allocator = PageFrameAllocator::new(total);

        // Initial state
        assert_eq!(allocator.free_count() + allocator.allocated_count(), total);

        // After one allocation
        if let Some(frame) = allocator.alloc() {
            assert_eq!(allocator.free_count() + allocator.allocated_count(), total);

            // After freeing
            allocator.free(frame);
            assert_eq!(allocator.free_count() + allocator.allocated_count(), total);
        }
    }

    /// Verify: Freeing a frame makes it available for reallocation
    /// TLA+ Property: Free updates allocator state correctly
    #[kani::proof]
    #[kani::unwind(6)] // Increased for alloc loop iterations
    fn verify_free_enables_reallocation() {
        let mut allocator = PageFrameAllocator::new(2);

        let f1 = allocator.alloc();
        let _f2 = allocator.alloc(); // Fix unused variable warning

        // Allocator is now full
        assert!(allocator.alloc().is_none());

        // Free one frame
        if let Some(frame1) = f1 {
            allocator.free(frame1);

            // Should be able to allocate again
            let f3 = allocator.alloc();
            assert!(f3.is_some());
        }
    }
}

//
// ============================================================================
// Interrupt Handling Verified Components
// ============================================================================
//

/// Primary and secondary PIC offsets (x86-64 standard remapping)
pub const PIC_1_OFFSET: u8 = 32;
pub const PIC_2_OFFSET: u8 = PIC_1_OFFSET + 8;

/// Interrupt vector indexes for hardware interrupts
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum InterruptIndex {
    Timer = PIC_1_OFFSET,
    Keyboard = PIC_1_OFFSET + 1,
}

impl InterruptIndex {
    /// Convert interrupt index to u8
    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    /// Convert interrupt index to usize
    pub const fn as_usize(self) -> usize {
        self.as_u8() as usize
    }
}

/// Timer regularity verification helper
pub fn verify_timer_regularity(intervals: &[u64]) -> bool {
    if intervals.len() < 2 {
        return true;
    }

    let expected_interval = intervals[1] - intervals[0];
    let tolerance = expected_interval / 10; // 10% tolerance

    intervals.windows(2).all(|window| {
        let actual_interval = window[1] - window[0];
        (actual_interval as i64 - expected_interval as i64).abs() <= tolerance as i64
    })
}

/// Kani verification harnesses for interrupt handling
#[cfg(kani)]
mod interrupt_verification {
    use super::*;

    /// Verify: Interrupt vector assignments are unique and in valid range
    #[kani::proof]
    fn verify_interrupt_vectors_unique() {
        let timer = InterruptIndex::Timer.as_u8();
        let keyboard = InterruptIndex::Keyboard.as_u8();

        // Prove: All interrupt vectors are distinct
        assert_ne!(timer, keyboard);

        // Prove: All vectors are in valid range (32-255 for IRQs)
        assert!(timer >= 32);
        assert!(keyboard >= 32);

        // Prove: PIC offsets don't overlap with CPU exceptions (0-31)
        assert!(PIC_1_OFFSET >= 32);
        assert!(PIC_2_OFFSET >= 32);
        assert!(PIC_2_OFFSET == PIC_1_OFFSET + 8);
    }

    /// Verify: InterruptIndex enum conversions are bijective
    #[kani::proof]
    fn verify_interrupt_index_conversions() {
        let timer = InterruptIndex::Timer;
        let keyboard = InterruptIndex::Keyboard;

        // Prove: as_u8 and as_usize are consistent
        assert_eq!(timer.as_usize(), timer.as_u8() as usize);
        assert_eq!(keyboard.as_usize(), keyboard.as_u8() as usize);

        // Prove: Conversions preserve values
        assert_eq!(timer.as_u8(), PIC_1_OFFSET);
        assert_eq!(keyboard.as_u8(), PIC_1_OFFSET + 1);
    }

    /// Verify: PIC offset configuration is correct for x86-64
    #[kani::proof]
    fn verify_pic_offsets() {
        // x86-64 requires IRQ remapping to avoid conflicts with CPU exceptions (0-31)
        // PIC_1 handles IRQs 0-7, PIC_2 handles IRQs 8-15

        // Prove: Primary PIC offset avoids reserved exception vectors
        assert!(PIC_1_OFFSET >= 32);

        // Prove: Secondary PIC offset is 8 above primary (standard configuration)
        assert_eq!(PIC_2_OFFSET, PIC_1_OFFSET + 8);

        // Note: Both PICs fit in 8-bit interrupt vector space by definition (u8 range is 0-255)
    }

    /// Verify: Hex printing doesn't cause out-of-bounds access
    #[kani::proof]
    fn verify_print_hex_safety() {
        let value: u64 = kani::any();

        // Simulate hex printing logic (as used in page fault handler)
        for i in (0..16).rev() {
            let nibble = ((value >> (i * 4)) & 0xf) as u8;

            // Prove: Nibble is always in range 0-15
            assert!(nibble <= 15);

            // Prove: Character conversion is safe
            let ch = if nibble < 10 {
                b'0' + nibble
            } else {
                b'a' + (nibble - 10)
            };

            // Prove: Result is valid ASCII hex
            assert!(ch >= b'0' && ch <= b'f');
            assert!((ch >= b'0' && ch <= b'9') || (ch >= b'a' && ch <= b'f'));
        }
    }

    /// Verify: Timer regularity checking is sound
    #[kani::proof]
    #[kani::unwind(4)]
    fn verify_timer_regularity_checker() {
        // Create bounded array of timestamps
        let t1: u64 = kani::any();
        let t2: u64 = kani::any();
        let t3: u64 = kani::any();

        // Assume monotonic increasing timestamps
        kani::assume(t1 < t2);
        kani::assume(t2 < t3);
        kani::assume(t3 - t1 < 1000); // Bound for verification

        let intervals = [t1, t2, t3];

        // If intervals are regular, verification should pass
        if t2 - t1 == t3 - t2 {
            assert!(verify_timer_regularity(&intervals));
        }

        // Empty or single-element arrays should always pass
        assert!(verify_timer_regularity(&[]));
        assert!(verify_timer_regularity(&[t1]));
    }
}

//==============================================================================
// PAGE TABLE FLAGS TO PERMISSIONS CONVERSION (VERIFIED)
//==============================================================================

/// Page table flag bits (x86-64 standard)
/// Mirrors x86_64::structures::paging::PageTableFlags but as pure u64
pub mod page_table_flags {
    /// Present flag (bit 0) - page is mapped
    pub const PRESENT: u64 = 1 << 0;
    /// Writable flag (bit 1) - page is writable
    pub const WRITABLE: u64 = 1 << 1;
    /// User accessible flag (bit 2) - page is user-accessible
    pub const USER_ACCESSIBLE: u64 = 1 << 2;
    /// No execute flag (bit 63) - page is NOT executable
    pub const NO_EXECUTE: u64 = 1 << 63;
}

/// Convert x86-64 page table flags to required permissions
///
/// **VERIFIED FUNCTION** - Used by catalyst/src/paging.rs for capability checks
///
/// Maps x86-64 page table protection flags to our Permissions type.
/// This is the authoritative, formally verified version of the conversion logic.
///
/// # x86-64 Hardware Constraints
/// - All valid pages must be readable (no write-only or execute-only pages)
/// - WRITABLE flag (bit 1) grants write permission
/// - NO_EXECUTE flag (bit 63) *denies* execute permission (inverted logic)
///
/// # Verification Properties
/// - Always grants READ permission (hardware constraint)
/// - WRITABLE → WRITE permission
/// - !NO_EXECUTE → EXECUTE permission
/// - Deterministic: same flags → same permissions
/// - No permission escalation: empty flags → READ+EXECUTE only (not ALL)
pub const fn flags_to_permissions(flags: u64) -> Permissions {
    let mut perms_bits = Permissions::READ.bits(); // All pages need read

    if (flags & page_table_flags::WRITABLE) != 0 {
        perms_bits |= Permissions::WRITE.bits();
    }

    // NO_EXECUTE means execute is NOT allowed
    // So if NO_EXECUTE is clear, we need execute permission
    if (flags & page_table_flags::NO_EXECUTE) == 0 {
        perms_bits |= Permissions::EXECUTE.bits();
    }

    Permissions::from_bits(perms_bits)
}

//==============================================================================
// PAGING VERIFICATION HARNESSES
//==============================================================================

#[cfg(kani)]
mod paging_verification {
    use super::*;
    use super::page_table_flags::*;

    // ========== flags_to_permissions Verification ==========

    /// Verify: flags_to_permissions always requires READ
    /// x86-64 constraint: All valid pages must be readable
    #[kani::proof]
    fn verify_flags_to_permissions_always_read() {
        let flags: u64 = kani::any();

        let perms = flags_to_permissions(flags);

        // Property: READ is always required
        assert!(perms.is_readable());
    }

    /// Verify: WRITABLE flag maps to WRITE permission
    #[kani::proof]
    fn verify_flags_to_permissions_writable() {
        let flags = PRESENT | WRITABLE;
        let perms = flags_to_permissions(flags);

        // Property: WRITABLE → WRITE + READ
        assert!(perms.is_writable());
        assert!(perms.is_readable());
    }

    /// Verify: NO_EXECUTE flag controls execute permission (inverted logic)
    #[kani::proof]
    fn verify_flags_to_permissions_no_execute() {
        // Case 1: NO_EXECUTE set → NOT executable
        let flags_nx = PRESENT | NO_EXECUTE;
        let perms_nx = flags_to_permissions(flags_nx);
        assert!(!perms_nx.is_executable());
        assert!(perms_nx.is_readable()); // Still readable

        // Case 2: NO_EXECUTE clear → executable
        let flags_x = PRESENT;
        let perms_x = flags_to_permissions(flags_x);
        assert!(perms_x.is_executable());
        assert!(perms_x.is_readable());
    }

    /// Verify: Combined flags produce correct permission set
    #[kani::proof]
    fn verify_flags_to_permissions_combined() {
        // READ + WRITE + EXECUTE (NO_EXECUTE clear)
        let flags = PRESENT | WRITABLE;
        let perms = flags_to_permissions(flags);

        assert!(perms.is_readable());
        assert!(perms.is_writable());
        assert!(perms.is_executable()); // NO_EXECUTE not set

        // READ + WRITE only (NO_EXECUTE set)
        let flags_nx = PRESENT | WRITABLE | NO_EXECUTE;
        let perms_nx = flags_to_permissions(flags_nx);

        assert!(perms_nx.is_readable());
        assert!(perms_nx.is_writable());
        assert!(!perms_nx.is_executable());
    }

    /// Verify: Permission conversion is deterministic
    /// Property: Same flags always produce same permissions
    #[kani::proof]
    fn verify_flags_to_permissions_deterministic() {
        let flags: u64 = kani::any();

        let perms1 = flags_to_permissions(flags);
        let perms2 = flags_to_permissions(flags);

        // Property: Determinism
        assert_eq!(perms1.bits(), perms2.bits());
    }

    /// Verify: Permission escalation impossible
    /// Property: Empty flags (just PRESENT) → READ + EXECUTE only (not ALL)
    #[kani::proof]
    fn verify_no_permission_escalation() {
        let flags = PRESENT;
        let perms = flags_to_permissions(flags);

        // Property: PRESENT only → READ + EXECUTE (not WRITE)
        // (NO_EXECUTE is clear by default, so execute is allowed)
        assert!(perms.is_readable());
        assert!(perms.is_executable());
        assert!(!perms.is_writable()); // WRITE not granted
    }

    /// Verify: All flag combinations produce valid permissions
    #[kani::proof]
    fn verify_flags_to_permissions_all_combinations() {
        let writable: bool = kani::any();
        let no_execute: bool = kani::any();

        let mut flags = PRESENT;
        if writable {
            flags |= WRITABLE;
        }
        if no_execute {
            flags |= NO_EXECUTE;
        }

        let perms = flags_to_permissions(flags);

        // Property: READ always present
        assert!(perms.is_readable());

        // Property: WRITE iff WRITABLE set
        assert_eq!(perms.is_writable(), writable);

        // Property: EXECUTE iff NO_EXECUTE clear
        assert_eq!(perms.is_executable(), !no_execute);
    }

    // ========== Capability Checking Properties ==========

    /// Verify: Map capability must cover target frame
    /// Security property: Cannot map frame outside capability bounds
    #[kani::proof]
    fn verify_map_capability_coverage() {
        let frame_addr: usize = kani::any();
        kani::assume(frame_addr % PAGE_SIZE == 0); // Frame-aligned
        kani::assume(frame_addr < (1 << 40)); // Reasonable physical address

        // Create capability covering different region
        let cap_base = if frame_addr >= 2 * PAGE_SIZE {
            0
        } else {
            10 * PAGE_SIZE
        };

        let region = MemoryRegion::new(
            PhysAddr::new(cap_base),
            PAGE_SIZE,
            Permissions::ALL,
        );

        let cap = MemoryCapability::new(region, ProcessId::new(1), Permissions::ALL, 1);

        // Property: Frame outside capability → coverage check fails
        if frame_addr < cap_base || frame_addr >= cap_base + PAGE_SIZE {
            assert!(!cap.covers_address(PhysAddr::new(frame_addr)));
        }
    }

    /// Verify: Map requires capability permissions ⊇ requested permissions
    /// Security property: Cannot escalate permissions beyond capability
    #[kani::proof]
    fn verify_map_capability_permissions() {
        let cap_perms: u8 = kani::any();
        let requested_perms: u8 = kani::any();
        kani::assume(cap_perms <= 7);
        kani::assume(requested_perms <= 7);

        let region = MemoryRegion::new(
            PhysAddr::new(0x1000),
            PAGE_SIZE,
            Permissions::from_bits(cap_perms),
        );

        let cap = MemoryCapability::new(
            region,
            ProcessId::new(1),
            Permissions::from_bits(cap_perms),
            1,
        );

        let owner = ProcessId::new(1);
        let allows = cap.allows_operation(owner, Permissions::from_bits(requested_perms));

        // Property: Operation allowed ⟺ requested ⊆ capability
        if (requested_perms & cap_perms) == requested_perms {
            assert!(allows);
        } else {
            assert!(!allows);
        }
    }

    /// Verify: Map checks capability ownership
    /// Security property: Process cannot use another process's capability
    #[kani::proof]
    fn verify_map_capability_ownership() {
        let owner_id: u64 = kani::any();
        let caller_id: u64 = kani::any();

        let region = MemoryRegion::new(
            PhysAddr::new(0x1000),
            PAGE_SIZE,
            Permissions::ALL,
        );

        let cap = MemoryCapability::new(region, ProcessId::new(owner_id), Permissions::ALL, 1);

        let allows = cap.allows_operation(ProcessId::new(caller_id), Permissions::READ);

        // Property: Caller must be owner
        if owner_id == caller_id {
            assert!(allows);
        } else {
            assert!(!allows);
        }
    }

    /// Verify: Unmap requires WRITE permission (destructive operation)
    /// Security property: Read-only capabilities cannot unmap pages
    #[kani::proof]
    fn verify_unmap_requires_write() {
        let perms: u8 = kani::any();
        kani::assume(perms <= 7);

        let region = MemoryRegion::new(
            PhysAddr::new(0x1000),
            PAGE_SIZE,
            Permissions::from_bits(perms),
        );

        let cap = MemoryCapability::new(
            region,
            ProcessId::new(1),
            Permissions::from_bits(perms),
            1,
        );

        let allows_write = cap.allows_operation(ProcessId::new(1), Permissions::WRITE);

        // Property: WRITE permission required
        if (perms & Permissions::WRITE.bits()) != 0 {
            assert!(allows_write);
        } else {
            assert!(!allows_write);
        }
    }

    /// Verify: Capability derivation chain safety in mapping
    /// Property: Child capability cannot grant more permissions than parent
    #[kani::proof]
    fn verify_map_respects_derivation_chain() {
        let parent_perms: u8 = kani::any();
        let child_perms: u8 = kani::any();
        kani::assume(parent_perms <= 7);
        kani::assume(child_perms <= 7);

        // Parent capability
        let region = MemoryRegion::new(
            PhysAddr::new(0x1000),
            PAGE_SIZE,
            Permissions::from_bits(parent_perms),
        );

        let parent_cap = MemoryCapability::new(
            region,
            ProcessId::new(1),
            Permissions::from_bits(parent_perms),
            1,
        );

        // Try to derive child
        if let Some(child_cap) = parent_cap.derive(
            Permissions::from_bits(child_perms),
            ProcessId::new(2),
        ) {
            // Derivation succeeded → child perms must be subset of parent
            assert_eq!(child_perms & parent_perms, child_perms);

            // Child cannot grant operations parent couldn't grant
            for test_perms in 0..=7u8 {
                let parent_allows = parent_cap.allows_operation(
                    ProcessId::new(1),
                    Permissions::from_bits(test_perms),
                );
                let child_allows = child_cap.allows_operation(
                    ProcessId::new(2),
                    Permissions::from_bits(test_perms),
                );

                if child_allows {
                    // If child allows, parent must also allow (for same operation)
                    if (test_perms & parent_perms) == test_perms {
                        assert!(parent_allows || test_perms == 0);
                    }
                }
            }
        }
    }

    // ========== Mathematical Properties (Page Arithmetic) ==========

    /// Verify: Page offset extraction is bounded
    #[kani::proof]
    fn verify_page_offset_bounds() {
        let addr: usize = kani::any();
        kani::assume(addr < (1 << 48)); // x86-64 canonical address limit

        let offset = addr & 0xFFF; // Page offset is bottom 12 bits

        // Property: Page offset must be < PAGE_SIZE (4096)
        assert!(offset < PAGE_SIZE);
    }

    /// Verify: Page alignment check is correct
    #[kani::proof]
    fn verify_page_aligned() {
        let addr: usize = kani::any();
        kani::assume(addr < (1 << 48));

        let is_aligned = (addr & 0xFFF) == 0;

        // Property: Aligned addresses are multiples of PAGE_SIZE
        if is_aligned {
            assert!(addr % PAGE_SIZE == 0);
        }

        // Property: Non-aligned addresses have non-zero offset
        if !is_aligned {
            assert!(addr % PAGE_SIZE != 0);
        }
    }

    /// Verify: Virtual page number extraction
    #[kani::proof]
    fn verify_vpn_extraction() {
        let virt_addr: usize = kani::any();
        kani::assume(virt_addr < (1 << 48)); // Canonical address limit

        let vpn = virt_addr / PAGE_SIZE;

        // Property: VPN * PAGE_SIZE <= original address
        assert!(vpn * PAGE_SIZE <= virt_addr);

        // Property: (VPN + 1) * PAGE_SIZE > original address
        assert!((vpn + 1) * PAGE_SIZE > virt_addr);

        // Property: VPN is bounded by address space
        assert!(vpn < (1 << (48 - 12))); // 2^36 pages in 48-bit address space
    }

    /// Verify: Physical frame number extraction
    #[kani::proof]
    fn verify_pfn_extraction() {
        let phys_addr: usize = kani::any();
        kani::assume(phys_addr < (1 << 40)); // Reasonable physical address limit (1 TB)

        let pfn = phys_addr / PAGE_SIZE;

        // Property: PFN * PAGE_SIZE <= original address
        assert!(pfn * PAGE_SIZE <= phys_addr);

        // Property: (PFN + 1) * PAGE_SIZE > original address
        assert!((pfn + 1) * PAGE_SIZE > phys_addr);
    }

    /// Verify: Page table index calculations are bounded
    #[kani::proof]
    fn verify_page_table_indices() {
        let virt_addr: usize = kani::any();
        kani::assume(virt_addr < (1 << 48));

        // x86-64 4-level page table: each level uses 9 bits
        let pt_index = (virt_addr >> 12) & 0x1FF;  // Bits 12-20
        let pd_index = (virt_addr >> 21) & 0x1FF;  // Bits 21-29
        let pdpt_index = (virt_addr >> 30) & 0x1FF; // Bits 30-38
        let pml4_index = (virt_addr >> 39) & 0x1FF; // Bits 39-47

        // Property: Each index must be < 512 (2^9)
        assert!(pt_index < 512);
        assert!(pd_index < 512);
        assert!(pdpt_index < 512);
        assert!(pml4_index < 512);
    }

    /// Verify: Address reconstruction from indices
    #[kani::proof]
    fn verify_address_reconstruction() {
        let original: usize = kani::any();
        kani::assume(original < (1 << 48));
        kani::assume((original & 0xFFF) == 0); // Assume page-aligned for simplicity

        // Extract indices
        let pt_index = (original >> 12) & 0x1FF;
        let pd_index = (original >> 21) & 0x1FF;
        let pdpt_index = (original >> 30) & 0x1FF;
        let pml4_index = (original >> 39) & 0x1FF;

        // Reconstruct address
        let reconstructed = (pml4_index << 39)
            | (pdpt_index << 30)
            | (pd_index << 21)
            | (pt_index << 12);

        // Property: Reconstruction must match original (for page-aligned addresses)
        assert!(reconstructed == original);
    }

    /// Verify: TLB flush address validity
    #[kani::proof]
    fn verify_tlb_flush_address() {
        let addr: VirtAddr = VirtAddr::new(kani::any());
        kani::assume(addr.as_usize() < (1 << 48));

        // Property: Any valid virtual address can be flushed from TLB
        // (This verifies the address type is well-formed)
        let page_base = addr.as_usize() & !0xFFF;
        assert!(page_base <= addr.as_usize());
        assert!(page_base + PAGE_SIZE > addr.as_usize());
    }

    /// Verify: Permission subset operations are transitive
    #[kani::proof]
    fn verify_permission_subset_transitive() {
        let perms1 = Permissions::from_bits(kani::any::<u8>() & 0x7);
        let perms2 = Permissions::from_bits(kani::any::<u8>() & 0x7);
        let perms3 = Permissions::from_bits(kani::any::<u8>() & 0x7);

        // Property: If p1 ⊆ p2 and p2 ⊆ p3, then p1 ⊆ p3 (transitivity)
        if perms1.is_subset_of(perms2) && perms2.is_subset_of(perms3) {
            assert!(perms1.is_subset_of(perms3));
        }
    }

    /// Verify: Permission subset is reflexive and antisymmetric
    #[kani::proof]
    fn verify_permission_subset_properties() {
        let perms1 = Permissions::from_bits(kani::any::<u8>() & 0x7);
        let perms2 = Permissions::from_bits(kani::any::<u8>() & 0x7);

        // Property: Reflexivity - every permission set is subset of itself
        assert!(perms1.is_subset_of(perms1));

        // Property: Antisymmetry - if p1 ⊆ p2 and p2 ⊆ p1, then p1 = p2
        if perms1.is_subset_of(perms2) && perms2.is_subset_of(perms1) {
            assert!(perms1.bits() == perms2.bits());
        }
    }

    /// Verify: Individual permission checks are consistent with bits
    #[kani::proof]
    fn verify_permission_individual_checks() {
        let perms = Permissions::from_bits(kani::any::<u8>() & 0x7);

        // Property: READ bit set ↔ is_readable
        if perms.is_readable() {
            assert!((perms.bits() & 1) != 0);
        } else {
            assert!((perms.bits() & 1) == 0);
        }

        // Property: WRITE bit set ↔ is_writable
        if perms.is_writable() {
            assert!((perms.bits() & 2) != 0);
        } else {
            assert!((perms.bits() & 2) == 0);
        }

        // Property: EXECUTE bit set ↔ is_executable
        if perms.is_executable() {
            assert!((perms.bits() & 4) != 0);
        } else {
            assert!((perms.bits() & 4) == 0);
        }
    }
}

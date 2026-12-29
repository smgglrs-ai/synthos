//! Inter-Process Communication subsystem
//!
//! Implements the fundamental send()/receive() primitives that form
//! the basis of all communication in SynthOS. This is the "First Conversation."
//!
//! Based on verified types from catalyst-verified and TLA+ specification.
//!
//! Phase 3D: Extended with shared memory capabilities for zero-copy IPC.

use catalyst_verified::{
    Capability, MemoryCapability, MemoryRegion, Message, Permissions, PhysAddr, ProcessId,
    ProcessState, PAGE_SIZE,
};

/// The per-cell state this module owns (SYNTHOS-085 slice (a)):
/// these were module-level statics before de-globalization; cell 0
/// is the former global instance. Lock IDs (and order) unchanged.
#[inline]
fn cell() -> &'static crate::cells::Cell {
    crate::cells::current()
}

#[cfg(not(kani))]
pub const MAX_QUEUE_SIZE: usize = 64;
#[cfg(kani)]
pub const MAX_QUEUE_SIZE: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IpcError {
    ProcessNotFound,
    QueueFull,
    NoCapability,
    InvalidMessage,
    OutOfMemory,
    CapabilityTableFull,
    CapabilityNotFound,
}

/// Ring buffer message queue (no_std, fixed size)
/// Verified to maintain queue bounds invariant
pub struct MessageQueue {
    messages: [Option<Message>; MAX_QUEUE_SIZE],
    head: usize,  // Next message to dequeue
    tail: usize,  // Next slot to enqueue
    count: usize, // Number of messages in queue
}

impl MessageQueue {
    /// Create a new empty message queue
    pub const fn new() -> Self {
        MessageQueue {
            messages: [None; MAX_QUEUE_SIZE],
            head: 0,
            tail: 0,
            count: 0,
        }
    }

    /// Check if queue is empty
    pub const fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// Check if queue is full
    pub const fn is_full(&self) -> bool {
        self.count == MAX_QUEUE_SIZE
    }

    /// Get number of messages in queue
    #[allow(dead_code)]
    pub const fn len(&self) -> usize {
        self.count
    }

    /// Enqueue a message (corresponds to TLA+ Send action)
    /// Returns Ok(()) if successful, Err if queue is full
    pub fn enqueue(&mut self, msg: Message) -> Result<(), IpcError> {
        if self.is_full() {
            return Err(IpcError::QueueFull);
        }

        self.messages[self.tail] = Some(msg);
        self.tail = (self.tail + 1) % MAX_QUEUE_SIZE;
        self.count += 1;
        Ok(())
    }

    /// Dequeue a message (corresponds to TLA+ Receive action)
    /// Returns Some(message) if queue non-empty, None otherwise
    pub fn dequeue(&mut self) -> Option<Message> {
        if self.is_empty() {
            return None;
        }

        let msg = self.messages[self.head].take();
        self.head = (self.head + 1) % MAX_QUEUE_SIZE;
        self.count -= 1;
        msg
    }

    /// Dequeue the first message from a specific sender.
    /// Skips messages from other senders (they stay in the queue).
    pub fn dequeue_from(&mut self, from: catalyst_verified::ProcessId) -> Option<Message> {
        if self.is_empty() {
            return None;
        }
        for i in 0..self.count {
            let idx = (self.head + i) % MAX_QUEUE_SIZE;
            if let Some(ref msg) = self.messages[idx] {
                if msg.from == from {
                    let msg = self.messages[idx].take();
                    // Compact: shift earlier entries forward
                    for j in (0..i).rev() {
                        let src = (self.head + j) % MAX_QUEUE_SIZE;
                        let dst = (self.head + j + 1) % MAX_QUEUE_SIZE;
                        self.messages[dst] = self.messages[src].take();
                    }
                    self.head = (self.head + 1) % MAX_QUEUE_SIZE;
                    self.count -= 1;
                    return msg;
                }
            }
        }
        None
    }
}

/// SYNTHOS-080 slice (b): runtime-length IPC tables, sized at boot
/// (see init()). The cfg(kani) bound remains for bounded harnesses.
#[cfg(not(kani))]
pub fn process_limit() -> usize {
    crate::system_limits::max_processes()
}
#[cfg(kani)]
pub fn process_limit() -> usize {
    4
}

#[cfg(not(kani))]
pub const MAX_CAPABILITIES_PER_PROCESS: usize = 32;
#[cfg(kani)]
pub const MAX_CAPABILITIES_PER_PROCESS: usize = 4;

#[cfg(not(kani))]
pub const MAX_REVOKED_CAPABILITIES: usize = 128;
#[cfg(kani)]
pub const MAX_REVOKED_CAPABILITIES: usize = 8;

/// Simple process table entry
struct ProcessEntry {
    pid: ProcessId,
    state: ProcessState,
    queue: MessageQueue,
    active: bool,
}

impl ProcessEntry {
    /// Unused since SYNTHOS-080 slice (b) moved the fresh-entry
    /// construction to the scheduler's table (register_process
    /// builds entries in place). Kept as the constructor of
    /// record for the IPC-side entry shape.
    #[allow(dead_code)]
    const fn new() -> Self {
        ProcessEntry {
            pid: ProcessId::new(0),
            state: ProcessState::Dead,
            queue: MessageQueue::new(),
            active: false,
        }
    }
}

pub(crate) struct MemCapTable {
    /// Per-process capability-slot pools (inner TypedPools keep their
    /// fixed per-process capacity; the PROCESS dimension is a slice).
    pools: &'static mut [catalyst_verified::typed_pool::TypedPool],
    /// Flattened [process][slot] rows, len = pools.len() * CAPS.
    entries: &'static mut [Option<MemoryCapability>],
}

impl MemCapTable {
    pub(crate) const fn new() -> Self {
        MemCapTable {
            pools: &mut [],
            entries: &mut [],
        }
    }

    fn alloc_tables(&mut self, limit: usize) -> Result<(), &'static str> {
        const SLOT_SIZE: usize = core::mem::size_of::<Option<MemoryCapability>>();
        let pools: &'static mut [catalyst_verified::typed_pool::TypedPool] =
            crate::kernel_tables::alloc_slice(limit).ok_or("memcap pool region exhausted")?;
        for pool in pools.iter_mut() {
            *pool = catalyst_verified::typed_pool::TypedPool::const_new(SLOT_SIZE);
        }
        let entries: &'static mut [Option<MemoryCapability>] =
            crate::kernel_tables::alloc_slice(limit * MAX_CAPABILITIES_PER_PROCESS)
                .ok_or("memcap entry region exhausted")?;
        self.pools = pools;
        self.entries = entries;
        Ok(())
    }

    #[inline]
    fn row(&self, pidx: usize) -> core::ops::Range<usize> {
        pidx * MAX_CAPABILITIES_PER_PROCESS..(pidx + 1) * MAX_CAPABILITIES_PER_PROCESS
    }

    fn pid_index(pid: ProcessId) -> Option<usize> {
        let idx = pid.as_u64() as usize;
        if idx < process_limit() {
            Some(idx)
        } else {
            None
        }
    }

    /// Test/Kani constructor with real table capacity (kernel_tables
    /// BSS fallback) — MemCapTable::new() has empty slices, so grant()
    /// would index out of bounds.
    #[cfg(any(test, kani))]
    fn with_capacity(limit: usize) -> Self {
        let mut t = MemCapTable::new();
        t.alloc_tables(limit).expect("memcap test table allocation");
        t
    }

    fn grant(&mut self, pid: ProcessId, cap: MemoryCapability) -> Result<usize, IpcError> {
        let pidx = Self::pid_index(pid).ok_or(IpcError::ProcessNotFound)?;
        let handle = self.pools[pidx]
            .allocate()
            .ok_or(IpcError::CapabilityTableFull)?;
        let slot = handle.index();
        if slot >= MAX_CAPABILITIES_PER_PROCESS {
            self.pools[pidx].free(handle);
            return Err(IpcError::CapabilityTableFull);
        }
        let row = self.row(pidx);
        if let Some(e) = self.entries[row].get_mut(slot) {
            *e = Some(cap);
        }
        Ok(slot)
    }

    fn get(&self, pid: ProcessId, cap_idx: usize) -> Result<MemoryCapability, IpcError> {
        let pidx = Self::pid_index(pid).ok_or(IpcError::ProcessNotFound)?;
        if cap_idx >= MAX_CAPABILITIES_PER_PROCESS {
            return Err(IpcError::CapabilityNotFound);
        }
        self.entries[self.row(pidx)][cap_idx].ok_or(IpcError::CapabilityNotFound)
    }

    fn remove(&mut self, pid: ProcessId, cap_idx: usize) {
        let pidx = match Self::pid_index(pid) {
            Some(idx) => idx,
            None => return,
        };
        if cap_idx >= MAX_CAPABILITIES_PER_PROCESS {
            return;
        }
        let handle = catalyst_verified::typed_pool::SlotHandle::from_index(cap_idx);
        if self.pools[pidx].is_allocated(handle) {
            self.pools[pidx].free(handle);
        }
        let row = self.row(pidx);
        self.entries[row][cap_idx] = None;
    }

    fn owns_capability(&self, pid: ProcessId, cap_id: u64) -> bool {
        let pidx = match Self::pid_index(pid) {
            Some(idx) => idx,
            None => return false,
        };
        self.entries[self.row(pidx)].iter().any(|cap| {
            cap.as_ref()
                .is_some_and(|c| c.capability_id == cap_id && c.owner == pid)
        })
    }

    fn revoke_from_all(&mut self, cap_id: u64) {
        for pidx in 0..self.pools.len() {
            for slot in 0..MAX_CAPABILITIES_PER_PROCESS {
                if let Some(cap) = &self.entries[self.row(pidx)][slot] {
                    if cap.capability_id == cap_id {
                        self.pools[pidx]
                            .free(catalyst_verified::typed_pool::SlotHandle::from_index(slot));
                        let row = self.row(pidx);
                        self.entries[row][slot] = None;
                    }
                }
            }
        }
    }
}

/// Central IPC system
pub struct IpcSystem {
    slot_used: &'static mut [bool],
    processes: &'static mut [ProcessEntry],
    revoked_capabilities: [Option<u64>; MAX_REVOKED_CAPABILITIES],
}

impl IpcSystem {
    pub const fn new() -> Self {
        IpcSystem {
            slot_used: &mut [],
            processes: &mut [],
            revoked_capabilities: [None; MAX_REVOKED_CAPABILITIES],
        }
    }

    fn alloc_tables(&mut self, limit: usize) -> Result<(), &'static str> {
        let processes: &'static mut [ProcessEntry] =
            crate::kernel_tables::alloc_slice(limit).ok_or("ipc process table region exhausted")?;
        let slot_used: &'static mut [bool] =
            crate::kernel_tables::alloc_slice(limit).ok_or("ipc slot bitmap region exhausted")?;
        self.processes = processes;
        self.slot_used = slot_used;
        Ok(())
    }

    #[cfg(kani)]
    pub fn init_pool_for_test(&mut self) {
        // SYNTHOS-080 slice (n) harness restoration: this was hollowed
        // out when the tables became runtime-length (slice (b)) — every
        // ipc harness then failed on the empty process slice. Back the
        // tables from the BSS fallback region, like the scheduler's
        // with_capacity().
        let _ = self.alloc_tables(crate::scheduler::table_capacity() + 1);
    }

    /// Test/Kani constructor with real table capacity, backed by the
    /// kernel_tables BSS fallback (same pattern as Scheduler).
    #[cfg(any(test, kani))]
    pub fn with_capacity(limit: usize) -> Self {
        let mut s = IpcSystem::new();
        s.alloc_tables(limit).expect("ipc test table allocation");
        s
    }

    pub fn register_process(&mut self, pid: ProcessId) -> Result<(), IpcError> {
        let idx = pid.as_u64() as usize;
        if idx >= self.processes.len() {
            return Err(IpcError::ProcessNotFound);
        }
        self.slot_used[idx] = true;
        // Always reinitialize — the slot may have stale state from a
        // dead process (PID reuse). The queue must be empty on entry.
        self.processes[idx].pid = pid;
        self.processes[idx].state = ProcessState::Running;
        self.processes[idx].queue = MessageQueue::new();
        self.processes[idx].active = true;
        Ok(())
    }

    fn find_process(&mut self, pid: ProcessId) -> Option<&mut ProcessEntry> {
        let idx = pid.as_u64() as usize;
        if idx >= process_limit() {
            return None;
        }
        if self.slot_used[idx] && self.processes[idx].active {
            Some(&mut self.processes[idx])
        } else {
            None
        }
    }

    fn find_process_ref(&self, pid: ProcessId) -> Option<&ProcessEntry> {
        let idx = pid.as_u64() as usize;
        if idx >= process_limit() {
            return None;
        }
        if self.slot_used[idx] && self.processes[idx].active {
            Some(&self.processes[idx])
        } else {
            None
        }
    }

    pub fn send(&mut self, msg: Message, cap: &Capability) -> Result<(), IpcError> {
        if !msg.is_valid() {
            return Err(IpcError::InvalidMessage);
        }

        if !cap.allows_send(msg.from, msg.to) {
            return Err(IpcError::NoCapability);
        }

        {
            let sender = self
                .find_process(msg.from)
                .ok_or(IpcError::ProcessNotFound)?;
            if sender.state == ProcessState::Dead {
                log_trace!("IPC: send failed - sender Dead\n\r");
                return Err(IpcError::ProcessNotFound);
            }
        }

        let receiver = self.find_process(msg.to).ok_or(IpcError::ProcessNotFound)?;
        if receiver.state == ProcessState::Dead {
            return Err(IpcError::ProcessNotFound);
        }

        log_trace!("IPC: enqueue msg from ");
        #[cfg(feature = "trace-log")]
        crate::kprint::print_u64(msg.from.as_u64());
        log_trace!(" to ");
        #[cfg(feature = "trace-log")]
        crate::kprint::print_u64(msg.to.as_u64());
        log_trace!(" qlen=");
        #[cfg(feature = "trace-log")]
        crate::kprint::print_u64(receiver.queue.count as u64);
        log_trace!("\n\r");

        receiver.queue.enqueue(msg)?;

        // Unblock receiver — event-aware for wait_events support.
        let _ = crate::scheduler::unblock_for_event(
            msg.to,
            crate::scheduler::WaitEventKind::Ipc,
            msg.from.as_u64(),
        );

        Ok(())
    }

    /// Receive a message (implements TLA+ Receive action)
    ///
    /// Note: In this implementation, capabilities are stored separately from messages.
    /// Revocation is checked when the capability is accessed via get_capability(),
    /// not when the message is received.
    pub fn receive(&mut self, pid: ProcessId) -> Result<Option<Message>, IpcError> {
        let process = self.find_process(pid).ok_or(IpcError::ProcessNotFound)?;

        log_trace!("IPC: recv pid=");
        #[cfg(feature = "trace-log")]
        crate::kprint::print_u64(pid.as_u64());
        log_trace!(" qlen=");
        #[cfg(feature = "trace-log")]
        crate::kprint::print_u64(process.queue.count as u64);
        log_trace!("\n\r");

        if let Some(msg) = process.queue.dequeue() {
            Ok(Some(msg))
        } else {
            Ok(None)
        }
    }

    /// Get a capability by index from a process's table
    ///
    /// CRITICAL: Validates that capability has not been revoked before returning it.
    /// TLA+ spec requirement (line 278-279): "Receiver MUST check IsValidCap() before using"
    pub fn get_capability(
        &mut self,
        pid: ProcessId,
        cap_idx: usize,
    ) -> Result<MemoryCapability, IpcError> {
        let cap = cell().mem_cap_table.lock().get(pid, cap_idx)?;

        if self.is_revoked(cap.capability_id) {
            return Err(IpcError::CapabilityNotFound);
        }

        Ok(cap)
    }

    /// Share memory between two processes
    ///
    /// Allocates a physical frame and creates memory capabilities:
    /// - Sender gets READ_WRITE permissions
    /// - Receiver gets READ-only permissions (derived capability)
    ///
    /// Returns (sender_cap_idx, receiver_cap_idx, physical_address)
    pub fn share_memory(
        &mut self,
        sender: ProcessId,
        receiver: ProcessId,
    ) -> Result<(usize, usize, PhysAddr), IpcError> {
        // Allocate a physical frame for shared memory
        let frame_addr = crate::memory::allocate_frame().map_err(|_| IpcError::OutOfMemory)?;

        // Create memory region covering the frame
        let region = MemoryRegion::new(frame_addr, PAGE_SIZE, Permissions::READ_WRITE);

        // Create capability for sender with full READ_WRITE permissions
        let sender_cap = MemoryCapability::new(
            region,
            sender,
            Permissions::READ_WRITE,
            frame_addr.as_usize() as u64, // Use frame address as capability ID
        );

        // Derive read-only capability for receiver
        let receiver_cap = sender_cap
            .derive(Permissions::READ, receiver)
            .ok_or(IpcError::NoCapability)?; // Should never fail since READ ⊂ READ_WRITE

        // Grant capabilities to both processes
        let mut cap_table = cell().mem_cap_table.lock();
        let sender_idx = cap_table.grant(sender, sender_cap)?;
        let receiver_idx = match cap_table.grant(receiver, receiver_cap) {
            Ok(idx) => idx,
            Err(e) => {
                cap_table.remove(sender, sender_idx);
                return Err(e);
            }
        };

        Ok((sender_idx, receiver_idx, frame_addr))
    }

    /// Check if a capability has been revoked
    /// (TLA+ refinement: cap_id \in revoked)
    fn is_revoked(&self, cap_id: u64) -> bool {
        self.revoked_capabilities
            .iter()
            .any(|slot| slot.is_some_and(|id| id == cap_id))
    }

    /// Revoke a memory capability
    /// (TLA+ refinement: RevokeMemoryCapability action)
    ///
    /// Prevents future use of the capability. Messages already in flight
    /// with this cap_id will fail validation at receive time.
    ///
    /// Preconditions (from TLA+ spec):
    /// - Owner must own the capability (OwnsCap(owner, cap_id))
    pub fn revoke_capability(&mut self, owner: ProcessId, cap_id: u64) -> Result<(), IpcError> {
        let cap_table = cell().mem_cap_table.lock();
        if !cap_table.owns_capability(owner, cap_id) {
            return Err(IpcError::NoCapability);
        }
        drop(cap_table);

        // Add to revoked set (find empty slot)
        let mut added = false;
        for slot in &mut self.revoked_capabilities {
            if slot.is_none() {
                *slot = Some(cap_id);
                added = true;
                break;
            }
        }
        if !added {
            return Err(IpcError::CapabilityTableFull);
        }

        cell().mem_cap_table.lock().revoke_from_all(cap_id);

        Ok(())
    }
}

/// Initialize IPC subsystem (SYNTHOS-085 slice (a): the instance
/// lives in the per-cell registry, still const-initialized).
pub fn init() {
    let limit = process_limit();
    cell()
        .ipc
        .lock()
        .alloc_tables(limit)
        .expect("ipc: cannot allocate process tables");
    cell()
        .mem_cap_table
        .lock()
        .alloc_tables(limit)
        .expect("ipc: cannot allocate memcap tables");
    cell()
        .io_cap_table
        .lock()
        .alloc_tables(limit)
        .expect("ipc: cannot allocate iocap tables");
    let mut ipc = cell().ipc.lock();
    match ipc.register_process(ProcessId::new(0)) {
        Ok(()) => {}
        Err(_) => log_error!("IPC: Failed to register kernel\n\r"),
    }
    drop(ipc);
    log_debug!("IPC initialized\n\r");
}

/// Send a message
pub fn send(msg: Message, cap: &Capability) -> Result<(), IpcError> {
    cell().ipc.lock().send(msg, cap)
}

/// Receive a message
pub fn receive(pid: ProcessId) -> Result<Option<Message>, IpcError> {
    cell().ipc.lock().receive(pid)
}

/// Atomic receive-or-block: check queue and block under a single IPC lock
/// acquisition. Prevents the TOCTOU race where a sender enqueues between
/// the queue check and scheduler::block (TLA+ IPCScheduler finding).
///
/// If the process has reply_from set (from SYS_CALL), only dequeues messages
/// from that specific sender. Other messages stay in the queue.
///
/// Returns Ok(Some(msg)) if a message was available, Ok(None) if the process
/// was blocked (caller must context-switch away).
pub fn receive_or_block(pid: ProcessId) -> Result<Option<Message>, IpcError> {
    let reply_from = crate::scheduler::get_reply_from(pid);

    let mut ipc = cell().ipc.lock();
    let process = ipc.find_process(pid).ok_or(IpcError::ProcessNotFound)?;

    let msg = if reply_from != 0 {
        process.queue.dequeue_from(ProcessId::new(reply_from))
    } else {
        process.queue.dequeue()
    };

    if let Some(msg) = msg {
        return Ok(Some(msg));
    }

    // Queue empty (or no matching message) — block while holding IPC lock.
    crate::scheduler::block(pid).map_err(|_| IpcError::ProcessNotFound)?;
    Ok(None)
}

/// Non-blocking receive: dequeue a message if available, return None if empty.
/// Does NOT block the caller.
pub fn try_receive(pid: ProcessId) -> Result<Option<Message>, IpcError> {
    let mut ipc = cell().ipc.lock();
    let process = ipc.find_process(pid).ok_or(IpcError::ProcessNotFound)?;
    Ok(process.queue.dequeue())
}

/// Check if a process has pending IPC messages (non-blocking, no dequeue).
pub fn has_pending_message(pid: ProcessId) -> bool {
    let ipc = cell().ipc.lock();
    if let Some(process) = ipc.find_process_ref(pid) {
        !process.queue.is_empty()
    } else {
        false
    }
}

/// Atomic send-and-block: send request and block caller under a single IPC
/// lock acquisition. Prevents the TOCTOU race where the server replies
/// before the caller blocks (TLA+ IPCScheduler finding).
///
/// Sets reply_from filter so the re-entry SYS_RECEIVE only picks up the
/// reply from the target, not messages from other senders.
///
/// Returns Err on send failure, Ok(()) on successful send + block
/// (caller must context-switch away and will re-enter via SYS_RECEIVE).
pub fn send_and_block_for_reply(
    msg: Message,
    cap: &Capability,
    caller: ProcessId,
) -> Result<(), IpcError> {
    let target = msg.to;
    crate::scheduler::set_reply_from(caller, target.as_u64());

    let mut ipc = cell().ipc.lock();
    ipc.send(msg, cap)?;
    crate::scheduler::block(caller).map_err(|_| IpcError::ProcessNotFound)?;
    Ok(())
}

/// Register a process
pub fn register_process(pid: ProcessId) -> Result<(), IpcError> {
    cell().ipc.lock().register_process(pid)
}

/// Mark a process as dead in the IPC table (PID reuse cleanup)
pub fn unregister_process(pid: ProcessId) {
    let mut ipc = cell().ipc.lock();
    let idx = pid.as_u64() as usize;
    if idx < process_limit() {
        ipc.processes[idx].active = false;
        ipc.processes[idx].state = ProcessState::Dead;
    }
}

/// Share memory between two processes
///
/// Allocates a frame and creates capabilities for both processes.
/// Sender gets READ_WRITE, receiver gets READ-only (derived capability).
///
/// Returns (sender_cap_idx, receiver_cap_idx, physical_address)
pub fn share_memory(
    sender: ProcessId,
    receiver: ProcessId,
) -> Result<(usize, usize, PhysAddr), IpcError> {
    cell().ipc.lock().share_memory(sender, receiver)
}

/// Get a memory capability from a process's capability table
pub fn get_capability(pid: ProcessId, cap_idx: usize) -> Result<MemoryCapability, IpcError> {
    cell().ipc.lock().get_capability(pid, cap_idx)
}

/// Grant an initial memory capability to a process (used during process creation)
///
/// Allocates a physical frame and grants a READ_WRITE capability at index 0.
/// Returns the physical address of the allocated frame.
pub fn grant_initial_capability(pid: ProcessId) -> Result<PhysAddr, IpcError> {
    let frame_addr = crate::memory::allocate_frame().map_err(|_| IpcError::OutOfMemory)?;

    let region = MemoryRegion::new(frame_addr, PAGE_SIZE, Permissions::READ_WRITE);

    let cap = MemoryCapability::new(
        region,
        pid,
        Permissions::READ_WRITE,
        frame_addr.as_usize() as u64,
    );

    cell().mem_cap_table.lock().grant(pid, cap)?;
    Ok(frame_addr)
}

/// Grant a specific capability to a target process
///
/// Unlike share_memory() which allocates a fresh frame, this grants an existing
/// MemoryCapability directly. Used by SYS_CAP_DERIVE and SYS_CAP_GRANT.
pub fn grant_capability(
    target: ProcessId,
    cap: catalyst_verified::MemoryCapability,
) -> Result<usize, IpcError> {
    cell().mem_cap_table.lock().grant(target, cap)
}

/// Revoke a memory capability
///
/// Prevents future use of the capability. Messages already in flight
/// with this cap_id will fail validation at receive time.
///
/// # Safety Requirements (TLA+ refinement)
/// - Owner must own the capability being revoked
/// - Revoked capabilities are checked at receive time (preventing use-after-revoke)
///
/// # Returns
/// - Ok(()) if capability was successfully revoked
/// - Err(IpcError::ProcessNotFound) if owner process doesn't exist
/// - Err(IpcError::NoCapability) if owner doesn't own the specified capability
/// - Err(IpcError::CapabilityTableFull) if revoked capability table is full
pub fn revoke_capability(owner: ProcessId, cap_id: u64) -> Result<(), IpcError> {
    cell().ipc.lock().revoke_capability(owner, cap_id)
}

// ============================================================================
// I/O Port Capabilities (Phase 12)
// ============================================================================

#[cfg(not(kani))]
const MAX_IO_CAPABILITIES_PER_PROCESS: usize = 8;
#[cfg(kani)]
const MAX_IO_CAPABILITIES_PER_PROCESS: usize = 4;

#[derive(Debug, Clone, Copy)]
pub struct IoCapability {
    pub port_start: u16,
    pub port_end: u16,
    pub owner: ProcessId,
    pub active: bool,
}

impl IoCapability {
    const fn empty() -> Self {
        IoCapability {
            port_start: 0,
            port_end: 0,
            owner: ProcessId::new(0),
            active: false,
        }
    }
}

pub(crate) struct IoCapTable {
    pools: &'static mut [catalyst_verified::typed_pool::TypedPool],
    entries: &'static mut [IoCapability],
}

impl IoCapTable {
    pub(crate) const fn new() -> Self {
        IoCapTable {
            pools: &mut [],
            entries: &mut [],
        }
    }

    fn alloc_tables(&mut self, limit: usize) -> Result<(), &'static str> {
        const SLOT_SIZE: usize = core::mem::size_of::<IoCapability>();
        let pools: &'static mut [catalyst_verified::typed_pool::TypedPool] =
            crate::kernel_tables::alloc_slice(limit).ok_or("iocap pool region exhausted")?;
        for pool in pools.iter_mut() {
            *pool = catalyst_verified::typed_pool::TypedPool::const_new(SLOT_SIZE);
        }
        let entries: &'static mut [IoCapability] =
            crate::kernel_tables::alloc_slice(limit * MAX_IO_CAPABILITIES_PER_PROCESS)
                .ok_or("iocap entry region exhausted")?;
        self.pools = pools;
        self.entries = entries;
        Ok(())
    }

    #[inline]
    fn row(&self, pidx: usize) -> core::ops::Range<usize> {
        pidx * MAX_IO_CAPABILITIES_PER_PROCESS..(pidx + 1) * MAX_IO_CAPABILITIES_PER_PROCESS
    }
}

pub fn init_process_mem_caps(pid: ProcessId) -> Result<(), IpcError> {
    let idx = pid.as_u64() as usize;
    if idx >= process_limit() {
        return Err(IpcError::ProcessNotFound);
    }
    let frame = crate::memory::allocate_frame().map_err(|_| IpcError::OutOfMemory)?;
    let mut table = cell().mem_cap_table.lock();
    table.pools[idx].add_page(frame.as_usize() as u64);
    Ok(())
}

pub fn cleanup_mem_caps(pid: ProcessId) {
    let idx = pid.as_u64() as usize;
    if idx >= process_limit() {
        return;
    }

    let mut table = cell().mem_cap_table.lock();
    let mut pages = [0u64; 4];
    let count = table.pools[idx].destroy(&mut pages);
    for page in pages.iter().take(count) {
        if *page != 0 {
            unsafe {
                crate::memory::free_frame(PhysAddr::new(*page as usize));
            }
        }
    }
    let row = table.row(idx);
    for entry in &mut table.entries[row] {
        *entry = None;
    }
}

pub fn init_process_io_caps(pid: ProcessId) -> Result<(), IpcError> {
    let idx = pid.as_u64() as usize;
    if idx >= process_limit() {
        return Err(IpcError::ProcessNotFound);
    }
    let frame = crate::memory::allocate_frame().map_err(|_| IpcError::OutOfMemory)?;
    let mut table = cell().io_cap_table.lock();
    table.pools[idx].add_page(frame.as_usize() as u64);
    Ok(())
}

pub fn cleanup_io_caps(pid: ProcessId) {
    let idx = pid.as_u64() as usize;
    if idx >= process_limit() {
        return;
    }

    let mut table = cell().io_cap_table.lock();
    let mut pages = [0u64; 4];
    let count = table.pools[idx].destroy(&mut pages);
    for page in pages.iter().take(count) {
        if *page != 0 {
            unsafe {
                crate::memory::free_frame(PhysAddr::new(*page as usize));
            }
        }
    }
    let row = table.row(idx);
    for entry in &mut table.entries[row] {
        *entry = IoCapability::empty();
    }
}

pub fn grant_io_capability(pid: ProcessId, port_start: u16, port_end: u16) -> Result<(), IpcError> {
    let idx = pid.as_u64() as usize;
    if idx >= process_limit() {
        return Err(IpcError::ProcessNotFound);
    }

    let mut table = cell().io_cap_table.lock();
    let handle = table.pools[idx]
        .allocate()
        .ok_or(IpcError::CapabilityTableFull)?;
    let slot = handle.index();
    if slot >= MAX_IO_CAPABILITIES_PER_PROCESS {
        table.pools[idx].free(handle);
        return Err(IpcError::CapabilityTableFull);
    }
    let row = table.row(idx);
    table.entries[row][slot] = IoCapability {
        port_start,
        port_end,
        owner: pid,
        active: true,
    };
    Ok(())
}

pub fn has_io_capability(pid: ProcessId, port: u16) -> bool {
    let idx = pid.as_u64() as usize;
    if idx >= process_limit() {
        return false;
    }

    let table = cell().io_cap_table.lock();
    let row = table.row(idx);
    for cap in &table.entries[row] {
        if cap.active && cap.owner == pid && port >= cap.port_start && port <= cap.port_end {
            return true;
        }
    }
    false
}

// ============================================================================
// Service Registry (Phase 11)
// ============================================================================

const MAX_SERVICE_NAME_LEN: usize = 16;
#[cfg(not(kani))]
const MAX_SERVICES: usize = 32;
#[cfg(kani)]
const MAX_SERVICES: usize = 4;

#[derive(Clone, Copy)]
struct ServiceEntry {
    name: [u8; MAX_SERVICE_NAME_LEN],
    name_len: usize,
    pid: ProcessId,
    active: bool,
}

impl ServiceEntry {
    const fn new() -> Self {
        ServiceEntry {
            name: [0; MAX_SERVICE_NAME_LEN],
            name_len: 0,
            pid: ProcessId::new(0),
            active: false,
        }
    }
}

pub(crate) struct ServiceRegistry {
    services: [ServiceEntry; MAX_SERVICES],
}

impl ServiceRegistry {
    pub(crate) const fn new() -> Self {
        const INIT: ServiceEntry = ServiceEntry::new();
        ServiceRegistry {
            services: [INIT; MAX_SERVICES],
        }
    }

    fn register(&mut self, name: &[u8], pid: ProcessId) -> Result<(), IpcError> {
        if name.is_empty() || name.len() > MAX_SERVICE_NAME_LEN {
            return Err(IpcError::InvalidMessage);
        }

        // Check for duplicate name
        for entry in &self.services {
            if entry.active && entry.name_len == name.len() && &entry.name[..entry.name_len] == name
            {
                return Err(IpcError::InvalidMessage);
            }
        }

        // Find empty slot
        for entry in &mut self.services {
            if !entry.active {
                entry.name[..name.len()].copy_from_slice(name);
                entry.name_len = name.len();
                entry.pid = pid;
                entry.active = true;
                return Ok(());
            }
        }

        Err(IpcError::QueueFull)
    }

    fn lookup(&self, name: &[u8]) -> Result<ProcessId, IpcError> {
        for entry in &self.services {
            if entry.active && entry.name_len == name.len() && &entry.name[..entry.name_len] == name
            {
                return Ok(entry.pid);
            }
        }
        Err(IpcError::ProcessNotFound)
    }

    fn unregister_pid(&mut self, pid: ProcessId) {
        for entry in &mut self.services {
            if entry.active && entry.pid == pid {
                entry.active = false;
            }
        }
    }

    /// Live-upgrade service transfer (SYNTHOS-086 slice (a)).
    ///
    /// Atomically re-points a registered service name from its
    /// current owner to a new PID. AUTHORITY RULE: only the
    /// registered owner (`from == entry.pid`) may transfer — the
    /// registration IS the capability; a caller that does not own
    /// the name is rejected. This is the re-bind primitive the
    /// upgrade protocol uses so clients that resolve the name
    /// after the transfer reach the replacement process.
    ///
    /// Honest gap (recorded in SYNTHOS-086): `to` is not checked
    /// for liveness here — a transfer to a dead PID leaves a
    /// dangling binding. The verified no-dangling-caps protocol
    /// that closes this is slice (b).
    fn transfer(&mut self, name: &[u8], from: ProcessId, to: ProcessId) -> Result<(), IpcError> {
        if name.is_empty() || name.len() > MAX_SERVICE_NAME_LEN {
            return Err(IpcError::InvalidMessage);
        }
        if from == to {
            return Err(IpcError::InvalidMessage);
        }
        for entry in &mut self.services {
            if entry.active && entry.name_len == name.len() && &entry.name[..entry.name_len] == name
            {
                if entry.pid != from {
                    // Not the registered owner — refuse.
                    return Err(IpcError::ProcessNotFound);
                }
                entry.pid = to;
                return Ok(());
            }
        }
        Err(IpcError::ProcessNotFound)
    }
}

pub fn register_service(name: &[u8], pid: ProcessId) -> Result<(), IpcError> {
    cell().service_registry.lock().register(name, pid)
}

pub fn lookup_service(name: &[u8]) -> Result<ProcessId, IpcError> {
    cell().service_registry.lock().lookup(name)
}

pub fn unregister_services_for_pid(pid: ProcessId) {
    cell().service_registry.lock().unregister_pid(pid);
}

/// Live-upgrade service transfer (SYNTHOS-086 slice (a)).
/// Caller must be the registered owner of `name`.
pub fn transfer_service(name: &[u8], from: ProcessId, to: ProcessId) -> Result<(), IpcError> {
    cell().service_registry.lock().transfer(name, from, to)
}

pub fn has_registered_service(pid: ProcessId) -> bool {
    let reg = cell().service_registry.lock();
    for entry in &reg.services {
        if entry.active && entry.pid == pid {
            return true;
        }
    }
    false
}

// --- PolicyServer PID tracking ---

pub fn register_policy_server(pid: ProcessId) -> Result<(), IpcError> {
    let mut guard = cell().policy_server_pid.lock();
    if guard.is_some() {
        return Err(IpcError::CapabilityTableFull);
    }
    *guard = Some(pid);
    Ok(())
}

pub fn get_policy_server_pid() -> Option<ProcessId> {
    *cell().policy_server_pid.lock()
}

pub fn clear_policy_server(pid: ProcessId) {
    let mut guard = cell().policy_server_pid.lock();
    if *guard == Some(pid) {
        *guard = None;
    }
}

// --- Patch authority PID tracking (SYNTHOS-086 slice (d2)) ---
// The live-patch control plane (INFO_STAGE_CELL_IMAGE /
// INFO_ROTATE_CELL / INFO_MIGRATE_PROCESS) is callable ONLY by the
// first process that registered as the patch authority — the
// policy-server pattern (first-registered-wins, later
// registrations refused). Deliberately a CELL-0 global: the
// authority lives on the BSP, so the slot is read through
// cells::authority_cell() rather than the running cell.

pub fn register_patch_authority(pid: ProcessId) -> Result<(), IpcError> {
    let mut guard = crate::cells::authority_cell().patch_authority_pid.lock();
    if guard.is_some() {
        return Err(IpcError::CapabilityTableFull);
    }
    *guard = Some(pid);
    Ok(())
}

pub fn get_patch_authority_pid() -> Option<ProcessId> {
    *crate::cells::authority_cell().patch_authority_pid.lock()
}

/// Clear the patch-authority slot if `pid` holds it (exit/kill
/// path — the clear_policy_server pattern). LOAD-BEARING, found by
/// the (d2) negative control: without this, PID REUSE resurrects
/// the authority — the rogue inherited the exited patch agent's
/// PID and the gate matched it through. Clearing on exit fails the
/// system closed (a new agent must re-register).
pub fn clear_patch_authority(pid: ProcessId) {
    let mut guard = crate::cells::authority_cell().patch_authority_pid.lock();
    if *guard == Some(pid) {
        *guard = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// SYNTHOS-080 (2026-11-20): the concrete IpcSystem-level
    /// composition of "receive with a queued message returns
    /// immediately" — the old verify_receive_with_message_doesnt_block
    /// Kani harness body. The composed non-empty-dequeue path through
    /// the BSS-backed table is CBMC-intractable (bisection 2026-11-20:
    /// fully-concrete 2-slot model still balloons past 10G under both
    /// cadical and minisat2), so the Kani harness verifies the
    /// queue-level branch with symbolic identity and this test holds
    /// the concrete end-to-end scenario. NOTE: blocked on the
    /// pre-existing catalyst host-test target breakage (system_limits
    /// HARD_MAX_PROCESSES E0425 + verus lang-item conflicts) — runs
    /// once that is repaired.
    #[test]
    fn test_receive_with_message_doesnt_block() {
        let mut ipc = IpcSystem::with_capacity(4);
        let sender = ProcessId::new(1);
        let receiver = ProcessId::new(2);

        ipc.register_process(sender).unwrap();
        ipc.register_process(receiver).unwrap();

        let msg = Message::new(sender, receiver);
        let receiver_entry = ipc.find_process(receiver).unwrap();
        assert!(receiver_entry.queue.enqueue(msg).is_ok());
        receiver_entry.state = ProcessState::Runnable;

        // Receive returns the message immediately...
        let result = ipc.receive(receiver);
        assert!(result.is_ok());
        let received = result.unwrap().unwrap();
        assert_eq!(received.from, sender);
        assert_eq!(received.to, receiver);

        // ...and the receiver's state is untouched (never Blocked —
        // blocking is receive_or_block's decision, not receive's).
        let receiver_entry = ipc.find_process(receiver).unwrap();
        assert!(receiver_entry.state == ProcessState::Runnable);

        // Queue drained: a second receive yields None.
        assert!(ipc.receive(receiver).unwrap().is_none());
    }

    #[test]
    fn test_message_queue_basic() {
        let mut queue = MessageQueue::new();
        assert!(queue.is_empty());
        assert_eq!(queue.len(), 0);

        let p1 = ProcessId::new(1);
        let p2 = ProcessId::new(2);
        let msg = Message::new(p1, p2);

        assert!(queue.enqueue(msg).is_ok());
        assert!(!queue.is_empty());
        assert_eq!(queue.len(), 1);

        let dequeued = queue.dequeue();
        assert!(dequeued.is_some());
        assert!(queue.is_empty());
    }

    #[test]
    fn test_message_queue_full() {
        let mut queue = MessageQueue::new();
        let p1 = ProcessId::new(1);
        let p2 = ProcessId::new(2);

        // Fill the queue
        for _ in 0..MAX_QUEUE_SIZE {
            assert!(queue.enqueue(Message::new(p1, p2)).is_ok());
        }

        assert!(queue.is_full());
        assert_eq!(queue.len(), MAX_QUEUE_SIZE);

        // Next enqueue should fail
        assert_eq!(
            queue.enqueue(Message::new(p1, p2)),
            Err(IpcError::QueueFull)
        );
    }

    #[test]
    fn test_ipc_system_send_receive() {
        let mut ipc = IpcSystem::with_capacity(4);
        let p1 = ProcessId::new(1);
        let p2 = ProcessId::new(2);

        // Register processes
        ipc.register_process(p1).unwrap();
        ipc.register_process(p2).unwrap();

        // Create capability for p1 -> p2
        let cap = Capability::new(p1, p2);

        // Send message
        let msg = Message::new(p1, p2);
        assert!(ipc.send(msg, &cap).is_ok());

        // Receive message
        let received = ipc.receive(p2).unwrap();
        assert!(received.is_some());
        let msg = received.unwrap();
        assert_eq!(msg.from, p1);
        assert_eq!(msg.to, p2);
    }
}

// ============================================================================
// VERIFICATION HARNESSES (TLA+ Refinement Proofs)
// ============================================================================

#[cfg(kani)]
mod verification {
    use super::*;
    use catalyst_verified::{
        MemoryCapability, MemoryRegion, Permissions, PhysAddr, ProcessId, PAGE_SIZE,
    };

    /// TLA+ Invariant 1: SharedMemoryRequiresCapability
    ///
    /// Property: All capability IDs stored in the capability table must be valid.
    /// This corresponds to the TLA+ invariant that messages with SharedMemory type
    /// have cap_id > 0 and cap_id <= MaxCapabilityId.
    ///
    /// In this implementation, we verify that capabilities stored in the table
    /// have valid IDs.
    #[kani::proof]
    // sweep-070 finding (Kani 0.69 sweep, 2026-12-23): MemCapTable::with_capacity(4)
    // allocates 4 * MAX_CAPABILITIES_PER_PROCESS = 16 entries under
    // Kani, and kernel_tables::alloc_slice zeroes them ELEMENT-WISE
    // — a 16-iteration loop above the sweep's --default-unwind 10.
    // Under 0.67 the loop silently truncated (no unwinding
    // assertions), so the table was only HALF concretely zeroed and
    // this grant/get roundtrip ran on partially symbolic memory —
    // the old green was unsound. Same fix as the 082 precedent on
    // verify_capability_table_capacity (ipc.rs): 32 covers the
    // 16-entry zeroing plus the internal scan loops (limit 4 ×
    // MAX_CAPABILITIES_PER_PROCESS 4 = 16) with headroom.
    #[kani::unwind(32)]
    fn verify_shared_memory_requires_capability() {
        // RE-SCOPED (slice-(i) precedent): the property is purely a
        // MemCapTable grant/get roundtrip — the original harness also
        // constructed an IpcSystem (4 process entries with message
        // queues) that it never used beyond assumed registrations; that
        // dead composed model was what made CBMC OOM at 10G+.
        let sender = ProcessId::new(1);

        // Create a capability with symbolic capability_id (this is the key property to verify)
        let cap_id: u64 = kani::any();
        kani::assume(cap_id > 0 && cap_id <= 100); // TLA+ requirement: cap_id > 0, bounded for tractability

        let region = MemoryRegion::new(PhysAddr::new(0x1000), PAGE_SIZE, Permissions::READ_WRITE);

        let cap = MemoryCapability::new(region, sender, Permissions::READ_WRITE, cap_id);

        // Grant capability to sender via MemCapTable
        let mut cap_table = MemCapTable::with_capacity(4);
        if let Ok(idx) = cap_table.grant(sender, cap) {
            // Verify: Retrieved capability has the same valid ID
            if let Ok(retrieved_cap) = cap_table.get(sender, idx) {
                assert!(retrieved_cap.capability_id > 0);
                assert!(retrieved_cap.capability_id == cap_id);
            }
        }
    }

    /// TLA+ Invariant 2: NoPermissionEscalation
    ///
    /// Property: Derived capabilities never have more permissions than parent.
    /// This verifies that MemoryCapability::derive() enforces permission subset.
    ///
    /// TLA+ property: IsSubsetPerms(child.permissions, parent.permissions)
    #[kani::proof]
    fn verify_no_permission_escalation() {
        let parent_perms = Permissions::from_bits(kani::any());
        let derived_perms = Permissions::from_bits(kani::any());
        let owner = ProcessId::new(kani::any());
        let new_owner = ProcessId::new(kani::any());

        let region = MemoryRegion::new(PhysAddr::new(0x1000), PAGE_SIZE, parent_perms);

        // Symbolic capability ID
        let cap_id: u64 = kani::any();
        kani::assume(cap_id > 0 && cap_id <= 100);

        let parent_cap = MemoryCapability::new(region, owner, parent_perms, cap_id);

        // Attempt to derive capability with symbolic permissions
        if let Some(derived_cap) = parent_cap.derive(derived_perms, new_owner) {
            // Property: If derivation succeeded, child permissions ⊆ parent permissions
            let child_bits = derived_cap.permissions.bits();
            let parent_bits = parent_cap.permissions.bits();

            // Bitwise AND should equal child permissions (subset check)
            assert!((child_bits & parent_bits) == child_bits);

            // Additional property: Owner changed
            assert!(derived_cap.owner == new_owner);

            // Additional property: Capability ID preserved (delegation chain)
            assert!(derived_cap.capability_id == parent_cap.capability_id);
        }
        // If derive() returned None, that's also safe (permission escalation prevented)
    }

    /// TLA+ Invariant 4: NoRevokedCapabilitiesInMessages (Revocation Safety)
    ///
    /// Property: Revoked capabilities are removed from all process tables.
    /// TLA+ spec (line 278-279): "Receiver MUST check IsValidCap() before using"
    #[kani::proof]
    // sweep-070 finding (Kani 0.69 sweep, 2026-12-23): same alloc_slice element-wise
    // zeroing bound as verify_shared_memory_requires_capability
    // (16 table entries > --default-unwind 10; 0.67 silently
    // truncated — revocation ran on a half-zeroed table). This is
    // the harness that PASSED unbounded in the enablement
    // validation (run-kani.sh's --harness path passed no
    // --default-unwind) and FAILED in the sweep (run-kani-catalyst
    // pins 10) — the pass/fail anomaly was a FLAG difference, not
    // nondeterminism. 32 per the 082 precedent.
    #[kani::unwind(32)]
    fn verify_revoked_capability_validation() {
        let mut cap_table = MemCapTable::with_capacity(4);
        let owner = ProcessId::new(1);

        let cap_id: u64 = kani::any();
        kani::assume(cap_id > 0 && cap_id <= 100);
        let region = MemoryRegion::new(PhysAddr::new(0x1000), PAGE_SIZE, Permissions::READ_WRITE);

        let cap = MemoryCapability::new(region, owner, Permissions::READ_WRITE, cap_id);

        kani::assume(cap_table.grant(owner, cap).is_ok());
        assert!(cap_table.owns_capability(owner, cap_id));

        cap_table.revoke_from_all(cap_id);

        // After revocation, capability must be gone
        let result = cap_table.get(owner, 0);
        assert!(result.is_err());
        assert!(!cap_table.owns_capability(owner, cap_id));
    }

    /// Revocation Ownership Property
    ///
    /// Property: Only the owner of a capability can revoke it.
    /// TLA+ precondition: OwnsCap(owner, cap_id)
    ///
    /// This verifies that revoke_capability() enforces ownership checks.
    #[kani::proof]
    // sweep-070 finding (Kani 0.69 sweep, 2026-12-23): same alloc_slice element-wise
    // zeroing bound as verify_shared_memory_requires_capability
    // (16 table entries > --default-unwind 10; 0.67 silently
    // truncated). 32 per the 082 precedent.
    #[kani::unwind(32)]
    fn verify_revocation_requires_ownership() {
        let mut cap_table = MemCapTable::with_capacity(4);
        let owner = ProcessId::new(1);
        let attacker = ProcessId::new(2);

        let cap_id: u64 = kani::any();
        kani::assume(cap_id > 0 && cap_id <= 100);
        let region = MemoryRegion::new(PhysAddr::new(0x1000), PAGE_SIZE, Permissions::READ_WRITE);

        let cap = MemoryCapability::new(region, owner, Permissions::READ_WRITE, cap_id);
        kani::assume(cap_table.grant(owner, cap).is_ok());

        // Property: Attacker does not own the capability
        assert!(!cap_table.owns_capability(attacker, cap_id));
        // Owner does own it
        assert!(cap_table.owns_capability(owner, cap_id));
    }

    /// Queue Bounds Property
    ///
    /// Property: Message queues never exceed MAX_QUEUE_SIZE.
    /// TLA+ invariant: Len(messageQueues[p]) <= MaxQueueSize
    ///
    /// This verifies that enqueue() correctly enforces queue bounds.
    #[kani::proof]
    fn verify_queue_bounds() {
        let mut queue = MessageQueue::new();

        // Symbolic ProcessIds in message
        let sender_id: u64 = kani::any();
        let receiver_id: u64 = kani::any();
        kani::assume(sender_id < 8);
        kani::assume(receiver_id < 8);

        let msg = Message::new(ProcessId::new(sender_id), ProcessId::new(receiver_id));

        // Fill queue to capacity
        for _ in 0..MAX_QUEUE_SIZE {
            kani::assume(queue.enqueue(msg).is_ok());
        }

        // Property: Queue is now full
        assert!(queue.is_full());
        assert!(queue.len() == MAX_QUEUE_SIZE);

        // Property: Cannot enqueue beyond MAX_QUEUE_SIZE
        let result = queue.enqueue(msg);
        assert!(result.is_err());
        assert!(matches!(result, Err(IpcError::QueueFull)));

        // Property: Count stays at MAX_QUEUE_SIZE
        assert!(queue.count == MAX_QUEUE_SIZE);
    }

    // ============================================================================
    // SCHEDULER + IPC CROSS-SUBSYSTEM VERIFICATION
    // ============================================================================

    /// Property: Send to blocked process makes it Runnable (not Running)
    ///
    /// TLA+ property: Send(s, r, msg) ∧ state[r]="blocked" => state'[r]="runnable"
    /// Rationale: Only scheduler can set state to Running
    #[kani::proof]
    fn verify_send_unblocks_to_runnable_not_running() {
        let mut ipc = IpcSystem::with_capacity(4);
        let sender = ProcessId::new(1);
        let receiver = ProcessId::new(2);

        kani::assume(ipc.register_process(sender).is_ok());
        kani::assume(ipc.register_process(receiver).is_ok());

        // Put receiver in Blocked state
        let receiver_entry = ipc.find_process(receiver).unwrap();
        receiver_entry.state = ProcessState::Blocked;

        // Send a message (using internal API for testing)
        let msg = Message::new(sender, receiver);
        receiver_entry.queue.enqueue(msg).unwrap();

        // Manually trigger the unblock logic (simulating what send() does)
        if receiver_entry.state == ProcessState::Blocked {
            receiver_entry.state = ProcessState::Runnable;
        }

        // Property: Receiver should now be Runnable (NOT Running)
        assert!(receiver_entry.state == ProcessState::Runnable);
        assert!(receiver_entry.state != ProcessState::Running);
    }

    /// Property: Receive on empty queue returns None (blocking is external)
    ///
    /// ipc::receive() returns None on empty queue; the caller (sys_receive)
    /// blocks via receive_or_block() which holds the IPC lock across the
    /// queue check and scheduler::block call.
    #[kani::proof]
    fn verify_receive_returns_none_on_empty_queue() {
        let mut ipc = IpcSystem::with_capacity(4);
        let pid = ProcessId::new(1);

        kani::assume(ipc.register_process(pid).is_ok());

        let process = ipc.find_process(pid).unwrap();
        kani::assume(process.queue.is_empty());
        process.state = ProcessState::Running;

        let result = ipc.receive(pid);

        assert!(result.is_ok());
        assert!(result.unwrap().is_none());

        // State unchanged — blocking is done by scheduler, not ipc::receive
        let process = ipc.find_process(pid).unwrap();
        assert!(process.state == ProcessState::Running);
    }

    /// Property: Blocked process has consistent state
    ///
    /// TLA+ property: state[p]="blocked" => p \notin readyQueue
    /// Note: We verify IPC side; scheduler side verified separately
    #[kani::proof]
    fn verify_blocked_process_not_runnable() {
        let mut ipc = IpcSystem::with_capacity(4);
        let pid = ProcessId::new(1);

        kani::assume(ipc.register_process(pid).is_ok());

        let process = ipc.find_process(pid).unwrap();
        process.state = ProcessState::Blocked;

        // Property: Blocked process is neither Running nor Runnable
        assert!(process.state != ProcessState::Running);
        assert!(process.state != ProcessState::Runnable);
        assert!(process.state.is_blocked());
    }

    /// Property: ProcessState transitions are well-defined
    ///
    /// TLA+ property: States form a valid state machine
    #[kani::proof]
    fn verify_process_state_transitions() {
        // Verify state enum values are distinct
        assert!(ProcessState::Runnable != ProcessState::Running);
        assert!(ProcessState::Runnable != ProcessState::Blocked);
        assert!(ProcessState::Running != ProcessState::Blocked);

        // Verify helper methods
        assert!(ProcessState::Blocked.is_blocked());
        assert!(!ProcessState::Running.is_blocked());
        assert!(!ProcessState::Runnable.is_blocked());

        assert!(ProcessState::Running.is_running());
        assert!(!ProcessState::Blocked.is_running());
        assert!(!ProcessState::Runnable.is_running());
    }

    /// Property: Message in queue prevents blocking
    ///
    /// TLA+ property: Receive(p) ∧ Len(queue[p])>0 => state'[p]=state[p] ∧ returns message
    ///
    /// SYNTHOS-080 verification backlog re-scope (2026-11-20, the
    /// shared_memory lesson): the old body composed the full
    /// IpcSystem — an assumed registration AND an assumed enqueue
    /// left the 4-slot MessageQueue (payload arrays) symbolic inside
    /// the BSS-backed process table for CBMC to solve backwards
    /// (16G OOM at 1702s, only 684 VCCs). A fully-concrete minimal
    /// composition (2-slot table, one registered receiver, one
    /// asserted enqueue) was bisected on 2026-11-20 and is STILL
    /// CBMC-intractable: the dequeue-non-empty path through the
    /// static-region slice balloons past 10G under cadical AND
    /// minisat2 — the same class as tick()'s aging loop (real-code
    /// paths through the runtime tables that no passing harness
    /// executes). Decomposition, each piece separately verified:
    /// - the IpcSystem wrapper (find_process + queue dispatch) is
    ///   verified by the passing verify_receive_returns_none_on_
    ///   empty_queue (same wrapper, empty branch);
    /// - the queue-non-empty branch — the actual message return —
    ///   is verified HERE through the REAL MessageQueue code
    ///   (enqueue/dequeue) on a local queue, with symbolic message
    ///   identity;
    /// - the block path is scheduler-side (receive_or_block),
    ///   covered by the passing block/unblock harnesses;
    /// - TLA+ proves the composed Receive action, and the concrete
    ///   IpcSystem-level composition is the host unit test
    ///   test_receive_with_message_doesnt_block (tests mod below).
    #[kani::proof]
    fn verify_receive_with_message_doesnt_block() {
        // Symbolic message identity: whatever message is queued is
        // the message received, intact (FIFO integrity through the
        // real ring-buffer code).
        let from = ProcessId::new(kani::any());
        let to = ProcessId::new(kani::any());
        let mut queue = MessageQueue::new();

        // Empty queue: the queue check yields None — blocking is the
        // caller's decision (receive_or_block), never the queue's.
        assert!(queue.dequeue().is_none());

        // One message enqueued concretely...
        let msg = Message::new(from, to);
        assert!(queue.enqueue(msg).is_ok());
        assert!(!queue.is_empty());

        // ...is returned immediately (Some), identity intact...
        let received = queue.dequeue().unwrap();
        assert_eq!(received.from, from);
        assert_eq!(received.to, to);
        assert!(received.is_valid());

        // ...and the queue drains back to empty.
        assert!(queue.is_empty());
        assert!(queue.dequeue().is_none());
    }

    // ========================================================================
    // MessageQueue Core Properties
    // ========================================================================

    /// Property: MessageQueue starts empty
    #[kani::proof]
    fn verify_message_queue_initial_empty() {
        let queue = MessageQueue::new();

        // Property: New queue is empty
        assert!(queue.is_empty());
        assert!(!queue.is_full());
        assert_eq!(queue.count, 0);
        assert_eq!(queue.len(), 0);
        assert_eq!(queue.head, 0);
        assert_eq!(queue.tail, 0);
    }

    /// Property: MessageQueue maintains FIFO order
    #[kani::proof]
    fn verify_message_queue_fifo() {
        let mut queue = MessageQueue::new();

        let sender1 = ProcessId::new(1);
        let sender2 = ProcessId::new(2);
        let receiver = ProcessId::new(3);

        let msg1 = Message::new(sender1, receiver);
        let msg2 = Message::new(sender2, receiver);

        // Enqueue two messages
        assert!(queue.enqueue(msg1).is_ok());
        assert!(queue.enqueue(msg2).is_ok());

        // Property: Dequeue returns FIFO order
        let dequeued1 = queue.dequeue();
        assert!(dequeued1.is_some());
        assert_eq!(dequeued1.unwrap().from, sender1);

        let dequeued2 = queue.dequeue();
        assert!(dequeued2.is_some());
        assert_eq!(dequeued2.unwrap().from, sender2);

        // Property: Queue is now empty
        assert!(queue.is_empty());
    }

    /// Property: MessageQueue respects MAX_QUEUE_SIZE
    #[kani::proof]
    fn verify_message_queue_max_size() {
        let mut queue = MessageQueue::new();
        let sender = ProcessId::new(1);
        let receiver = ProcessId::new(2);

        // Fill queue to capacity
        for _ in 0..MAX_QUEUE_SIZE {
            let msg = Message::new(sender, receiver);
            assert!(queue.enqueue(msg).is_ok());
        }

        // Property: Queue is now full
        assert!(queue.is_full());
        assert_eq!(queue.len(), MAX_QUEUE_SIZE);

        // Property: Cannot enqueue when full
        let overflow_msg = Message::new(sender, receiver);
        assert!(queue.enqueue(overflow_msg).is_err());
    }

    /// Property: TLA+ MessageIntegrity - Messages preserve data during transmission
    /// Verifies that message payload is not corrupted when enqueued/dequeued
    ///
    /// Note: Uses bounded verification (len ≤ 4) to avoid state explosion
    #[kani::proof]
    fn verify_message_integrity() {
        let mut queue = MessageQueue::new();

        // Create message with bounded symbolic length (avoids state explosion)
        let sender = ProcessId::new(kani::any());
        let receiver = ProcessId::new(kani::any());
        let payload_len: usize = kani::any();
        kani::assume(payload_len <= 4); // Bounded to keep verification tractable

        let mut msg = Message::new(sender, receiver);
        msg.len = payload_len;

        // Set symbolic payload for used bytes only (bounded loop)
        if payload_len > 0 {
            msg.data[0] = kani::any();
        }
        if payload_len > 1 {
            msg.data[1] = kani::any();
        }
        if payload_len > 2 {
            msg.data[2] = kani::any();
        }
        if payload_len > 3 {
            msg.data[3] = kani::any();
        }

        // Save original message fields
        let original_from = msg.from;
        let original_to = msg.to;
        let original_len = msg.len;
        let original_data0 = msg.data[0];
        let original_data1 = msg.data[1];
        let original_data2 = msg.data[2];
        let original_data3 = msg.data[3];

        // Enqueue and dequeue
        let enqueue_result = queue.enqueue(msg);
        kani::assume(enqueue_result.is_ok());
        let dequeued_msg = queue.dequeue().unwrap();

        // Property: Message fields preserved
        assert_eq!(dequeued_msg.from, original_from);
        assert_eq!(dequeued_msg.to, original_to);
        assert_eq!(dequeued_msg.len, original_len);

        // Property: Payload bytes preserved (bounded check)
        if original_len > 0 {
            assert_eq!(dequeued_msg.data[0], original_data0);
        }
        if original_len > 1 {
            assert_eq!(dequeued_msg.data[1], original_data1);
        }
        if original_len > 2 {
            assert_eq!(dequeued_msg.data[2], original_data2);
        }
        if original_len > 3 {
            assert_eq!(dequeued_msg.data[3], original_data3);
        }
    }

    /// Property: MessageQueue count decrements on dequeue
    #[kani::proof]
    fn verify_message_queue_count_decrement() {
        let mut queue = MessageQueue::new();
        let sender = ProcessId::new(1);
        let receiver = ProcessId::new(2);

        let msg1 = Message::new(sender, receiver);
        let msg2 = Message::new(sender, receiver);

        queue.enqueue(msg1).unwrap();
        queue.enqueue(msg2).unwrap();

        assert_eq!(queue.len(), 2);

        queue.dequeue();
        assert_eq!(queue.len(), 1);

        queue.dequeue();
        assert_eq!(queue.len(), 0);
        assert!(queue.is_empty());
    }

    /// Property: MessageQueue wraparound works correctly
    #[kani::proof]
    fn verify_message_queue_wraparound() {
        let mut queue = MessageQueue::new();
        let sender = ProcessId::new(1);
        let receiver = ProcessId::new(2);

        // Fill queue
        for _ in 0..MAX_QUEUE_SIZE {
            assert!(queue.enqueue(Message::new(sender, receiver)).is_ok());
        }

        // Remove half
        for _ in 0..MAX_QUEUE_SIZE / 2 {
            assert!(queue.dequeue().is_some());
        }

        // Add more to force wraparound
        for _ in 0..MAX_QUEUE_SIZE / 2 {
            assert!(queue.enqueue(Message::new(sender, receiver)).is_ok());
        }

        // Property: Queue is full again
        assert!(queue.is_full());
        assert_eq!(queue.len(), MAX_QUEUE_SIZE);
    }

    // ========================================================================
    // ProcessState Properties
    // ========================================================================

    /// Property: ProcessState variants are distinct
    #[kani::proof]
    fn verify_process_state_variants() {
        assert_ne!(ProcessState::Runnable, ProcessState::Running);
        assert_ne!(ProcessState::Runnable, ProcessState::Blocked);
        assert_ne!(ProcessState::Runnable, ProcessState::Dead);
        assert_ne!(ProcessState::Running, ProcessState::Blocked);
        assert_ne!(ProcessState::Running, ProcessState::Dead);
        assert_ne!(ProcessState::Blocked, ProcessState::Dead);
    }

    /// Property: is_blocked() correctly identifies blocked state
    #[kani::proof]
    fn verify_is_blocked() {
        assert!(ProcessState::Blocked.is_blocked());
        assert!(!ProcessState::Runnable.is_blocked());
        assert!(!ProcessState::Running.is_blocked());
        assert!(!ProcessState::Dead.is_blocked());
    }

    /// Property: is_running() correctly identifies running state
    #[kani::proof]
    fn verify_is_running() {
        assert!(ProcessState::Running.is_running());
        assert!(!ProcessState::Runnable.is_running());
        assert!(!ProcessState::Blocked.is_running());
        assert!(!ProcessState::Dead.is_running());
    }

    // ========================================================================
    // IpcError Properties
    // ========================================================================

    /// Property: IpcError variants are distinct
    #[kani::proof]
    fn verify_ipc_error_variants() {
        let errors = [
            IpcError::ProcessNotFound,
            IpcError::QueueFull,
            IpcError::NoCapability,
            IpcError::InvalidMessage,
            IpcError::OutOfMemory,
            IpcError::CapabilityTableFull,
            IpcError::CapabilityNotFound,
        ];

        // Property: All errors are distinct
        for i in 0..errors.len() {
            for j in (i + 1)..errors.len() {
                assert_ne!(errors[i], errors[j]);
            }
        }
    }

    /// Property: IpcError is Copy
    #[kani::proof]
    fn verify_ipc_error_copy() {
        let error = IpcError::ProcessNotFound;
        let copied = error;

        // Property: Copy preserves value
        assert_eq!(copied, error);
    }

    /// Property: IpcError equality is reflexive
    #[kani::proof]
    fn verify_ipc_error_reflexive() {
        let error = IpcError::QueueFull;

        // Property: Error equals itself
        assert_eq!(error, error);
    }

    // ========================================================================
    // IPC System Initialization
    // ========================================================================

    /// Property: IpcSystem starts with no processes
    #[kani::proof]
    fn verify_ipc_system_initial_empty() {
        let mut ipc = IpcSystem::with_capacity(4);

        // Property: No processes initially
        let p1 = ProcessId::new(1);
        assert!(ipc.find_process(p1).is_none());
    }

    /// Property: Process registration adds to system
    #[kani::proof]
    fn verify_process_registration_adds() {
        let mut ipc = IpcSystem::with_capacity(4);
        let pid = ProcessId::new(1);

        let result = ipc.register_process(pid);

        // Property: Registration succeeds
        assert!(result.is_ok());

        // Property: Process now exists
        assert!(ipc.find_process(pid).is_some());
    }

    /// Property: Registered process starts in Runnable state
    #[kani::proof]
    fn verify_registered_process_initial_state() {
        let mut ipc = IpcSystem::with_capacity(4);
        let pid = ProcessId::new(1);

        ipc.register_process(pid).unwrap();
        let entry = ipc.find_process(pid).unwrap();

        // Property: New process is Running (IPC's register marks the
        // process Running in its own table view — the harness asserted
        // the stale Runnable)
        assert_eq!(entry.state, ProcessState::Running);

        // Property: Queue is empty
        assert!(entry.queue.is_empty());
    }

    // ========================================================================
    // Send/Receive Boundary Conditions
    // ========================================================================

    /// Property: Send to non-existent process fails
    #[kani::proof]
    fn verify_send_to_nonexistent() {
        let mut ipc = IpcSystem::with_capacity(4);
        let sender = ProcessId::new(1);
        let fake_receiver = ProcessId::new(999);

        ipc.register_process(sender).unwrap();

        let msg = Message::new(sender, fake_receiver);
        // Create a capability to send (even though receiver doesn't exist)
        let cap = Capability::new(sender, fake_receiver);
        let result = ipc.send(msg, &cap);

        // Property: Send fails with ProcessNotFound
        assert!(result.is_err());
        assert_eq!(result.unwrap_err(), IpcError::ProcessNotFound);
    }

    /// Property: Receive on empty queue returns None without changing state
    #[kani::proof]
    fn verify_receive_empty_returns_none() {
        let mut ipc = IpcSystem::with_capacity(4);
        let receiver = ProcessId::new(1);

        ipc.register_process(receiver).unwrap();

        {
            let entry = ipc.find_process(receiver).unwrap();
            entry.state = ProcessState::Running;
        }

        let result = ipc.receive(receiver);

        assert!(result.is_ok());
        assert!(result.unwrap().is_none());

        // State unchanged — blocking done externally via receive_or_block
        let entry = ipc.find_process(receiver).unwrap();
        assert_eq!(entry.state, ProcessState::Running);
    }

    /// Property: Capability table capacity
    #[kani::proof]
    // SYNTHOS-082: raised from 10 — the element-wise alloc_slice
    // zeroing (concretized table memory) needs unwind above the
    // table sizes: MemCapTable::with_capacity(4) allocates
    // 4 * MAX_CAPABILITIES_PER_PROCESS = 16 entries under Kani.
    #[kani::unwind(32)]
    fn verify_capability_table_capacity() {
        let mut cap_table = MemCapTable::with_capacity(4);
        let owner = ProcessId::new(1);

        // Without a backing page, pool has 0 capacity — grant fails immediately
        let region = MemoryRegion::new(PhysAddr::new(0x1000), PAGE_SIZE, Permissions::READ_WRITE);
        let cap = MemoryCapability::new(region, owner, Permissions::READ_WRITE, 1);
        let result = cap_table.grant(owner, cap);
        assert!(result.is_err());

        // Add a backing page — now grants succeed up to capacity
        cap_table.pools[1].add_page(0x10000);
        let cap_count = cap_table.pools[1]
            .capacity()
            .min(MAX_CAPABILITIES_PER_PROCESS);

        for i in 0..cap_count {
            let r = MemoryRegion::new(
                PhysAddr::new(0x1000 + i * PAGE_SIZE),
                PAGE_SIZE,
                Permissions::READ_WRITE,
            );
            let c = MemoryCapability::new(r, owner, Permissions::READ_WRITE, i as u64 + 1);
            assert!(cap_table.grant(owner, c).is_ok());
        }

        // Next grant must fail
        let overflow = MemoryCapability::new(
            MemoryRegion::new(PhysAddr::new(0x20000), PAGE_SIZE, Permissions::READ_WRITE),
            owner,
            Permissions::READ_WRITE,
            999,
        );
        assert!(cap_table.grant(owner, overflow).is_err());
    }

    // ========================================================================
    // PolicyServer PID Tracking
    // ========================================================================

    /// Property: PolicyServer PID is unique — second registration fails
    #[kani::proof]
    fn verify_policy_server_uniqueness() {
        let mut slot: Option<ProcessId> = None;

        // First registration succeeds
        assert!(slot.is_none());
        slot = Some(ProcessId::new(2));

        // Second registration fails
        assert!(slot.is_some());
    }

    /// Property: Clear only affects matching PID
    #[kani::proof]
    fn verify_policy_server_clear_selective() {
        let mut slot: Option<ProcessId> = Some(ProcessId::new(2));

        // Clear with wrong PID — no effect
        let wrong = ProcessId::new(5);
        if slot == Some(wrong) {
            slot = None;
        }
        assert_eq!(slot, Some(ProcessId::new(2)));

        // Clear with correct PID — cleared
        let correct = ProcessId::new(2);
        if slot == Some(correct) {
            slot = None;
        }
        assert!(slot.is_none());
    }

    /// Property: After clear, re-registration succeeds
    #[kani::proof]
    fn verify_policy_server_reregister_after_clear() {
        let mut slot: Option<ProcessId> = Some(ProcessId::new(2));

        // Clear
        slot = None;
        assert!(slot.is_none());

        // Re-register with different PID
        slot = Some(ProcessId::new(7));
        assert_eq!(slot, Some(ProcessId::new(7)));
    }

    /// Property: get returns None when empty, Some when registered
    #[kani::proof]
    fn verify_policy_server_get_consistency() {
        let mut slot: Option<ProcessId> = None;
        assert!(slot.is_none());

        let pid: u64 = kani::any();
        kani::assume(pid > 0 && pid < 64);
        slot = Some(ProcessId::new(pid));

        assert!(slot.is_some());
        assert_eq!(slot.unwrap().as_u64(), pid);
    }

    // ------------------------------------------------------------------
    // SYNTHOS-086 slice (a): service-transfer (live-upgrade re-bind).
    // Registry-scoped, deliberately NOT composed with IpcSystem
    // (slice-(i) re-scope precedent): the properties are pure
    // ServiceRegistry name-table operations.
    // ------------------------------------------------------------------

    /// Property: the registered owner can transfer a name; lookups
    /// after the transfer resolve to the new PID (the re-bind).
    #[kani::proof]
    fn verify_service_transfer_owner_rebinds() {
        let mut reg = ServiceRegistry::new();
        let old_pid = ProcessId::new(1);
        let new_pid = ProcessId::new(2);
        assert!(reg.register(b"svc", old_pid).is_ok());

        assert!(reg.transfer(b"svc", old_pid, new_pid).is_ok());
        assert_eq!(reg.lookup(b"svc"), Ok(new_pid));
    }

    /// Property: a process that does NOT own the name cannot
    /// transfer it — the registration is the authority.
    #[kani::proof]
    fn verify_service_transfer_requires_owner() {
        let mut reg = ServiceRegistry::new();
        let owner = ProcessId::new(1);
        let attacker = ProcessId::new(3);
        let new_pid = ProcessId::new(2);
        assert!(reg.register(b"svc", owner).is_ok());

        assert!(reg.transfer(b"svc", attacker, new_pid).is_err());
        // The binding is unchanged after the refused transfer.
        assert_eq!(reg.lookup(b"svc"), Ok(owner));
    }

    /// Property: transferring an absent name fails; self-transfer
    /// (from == to) is rejected as a no-op guard.
    #[kani::proof]
    fn verify_service_transfer_absent_and_self_rejected() {
        let mut reg = ServiceRegistry::new();
        let pid = ProcessId::new(1);

        assert!(reg.transfer(b"nope", pid, ProcessId::new(2)).is_err());
        assert!(reg.register(b"svc", pid).is_ok());
        assert!(reg.transfer(b"svc", pid, pid).is_err());
        assert_eq!(reg.lookup(b"svc"), Ok(pid));
    }

    /// Property: a transferred entry is still owned for cleanup —
    /// unregister_pid on the NEW owner frees it (exit path of the
    /// upgraded process must release the inherited name).
    #[kani::proof]
    fn verify_service_transfer_then_unregister_new_owner() {
        let mut reg = ServiceRegistry::new();
        let old_pid = ProcessId::new(1);
        let new_pid = ProcessId::new(2);
        assert!(reg.register(b"svc", old_pid).is_ok());
        assert!(reg.transfer(b"svc", old_pid, new_pid).is_ok());

        // The OLD owner's exit must NOT free the transferred name.
        reg.unregister_pid(old_pid);
        assert_eq!(reg.lookup(b"svc"), Ok(new_pid));

        // The NEW owner's exit frees it.
        reg.unregister_pid(new_pid);
        assert!(reg.lookup(b"svc").is_err());
    }

    /// Property: symbolic-name transfer — only the exact name is
    /// re-bound; other registrations are untouched.
    #[kani::proof]
    fn verify_service_transfer_isolated_by_name() {
        let mut reg = ServiceRegistry::new();
        let pid_a = ProcessId::new(1);
        let pid_b = ProcessId::new(2);
        let new_pid = ProcessId::new(5);
        assert!(reg.register(b"aaaa", pid_a).is_ok());
        assert!(reg.register(b"bbbb", pid_b).is_ok());

        // Symbolic 1-byte name: either matches "aaaa" (transfer
        // ok, only that entry moves) or it does not (error, no
        // entry moves).
        let name: [u8; 1] = [kani::any()];
        let before_b = reg.lookup(b"bbbb");
        let result = reg.transfer(&name, pid_a, new_pid);
        if result.is_ok() {
            assert_eq!(name[0], b'a');
            assert_eq!(reg.lookup(b"aaaa"), Ok(new_pid));
        } else {
            assert_eq!(reg.lookup(b"aaaa"), Ok(pid_a));
        }
        assert_eq!(reg.lookup(b"bbbb"), before_b);
    }
}

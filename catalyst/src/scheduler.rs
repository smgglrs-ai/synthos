//! Process Scheduler
//!
//! Implements a round-robin scheduler with time quantum enforcement.
//! Based on verified types from catalyst-verified and TLA+ specification.
//!
//! Verified Properties (from formal/tla/Scheduler.tla):
//! - MutualExclusion: Only one process runs at a time
//! - StarvationFreedom: Every runnable process eventually executes
//! - QuantumEnforcement: No process exceeds its time quantum

use catalyst_verified::{ProcessId, ProcessState, SchedulerDecision, TimeQuantum};
use spin::Mutex;

/// Maximum number of processes (Phase 2 limitation)
pub const MAX_PROCESSES: usize = 16;

/// Default time quantum (in ticks)
pub const DEFAULT_QUANTUM: TimeQuantum = 10;

/// Process table entry
#[derive(Debug, Clone, Copy)]
struct ProcessEntry {
    pid: ProcessId,
    state: ProcessState,
    active: bool,
}

impl ProcessEntry {
    const fn new() -> Self {
        ProcessEntry {
            pid: ProcessId::new(0),
            state: ProcessState::Blocked,
            active: false,
        }
    }
}

/// Ready queue (ring buffer, no_std compatible)
/// Matches TLA+ ready_queue variable
struct ReadyQueue {
    processes: [Option<ProcessId>; MAX_PROCESSES],
    head: usize,  // Next to dequeue
    tail: usize,  // Next to enqueue
    count: usize,
}

impl ReadyQueue {
    const fn new() -> Self {
        ReadyQueue {
            processes: [None; MAX_PROCESSES],
            head: 0,
            tail: 0,
            count: 0,
        }
    }

    fn is_empty(&self) -> bool {
        self.count == 0
    }

    fn is_full(&self) -> bool {
        self.count == MAX_PROCESSES
    }

    /// Enqueue a process (add to tail)
    fn enqueue(&mut self, pid: ProcessId) -> Result<(), ()> {
        if self.is_full() {
            return Err(());
        }

        self.processes[self.tail] = Some(pid);
        self.tail = (self.tail + 1) % MAX_PROCESSES;
        self.count += 1;
        Ok(())
    }

    /// Dequeue a process (remove from head)
    fn dequeue(&mut self) -> Option<ProcessId> {
        if self.is_empty() {
            return None;
        }

        let pid = self.processes[self.head].take();
        self.head = (self.head + 1) % MAX_PROCESSES;
        self.count -= 1;
        pid
    }

    /// Check if a process is in the queue
    #[allow(dead_code)]
    fn contains(&self, pid: ProcessId) -> bool {
        for i in 0..self.count {
            let idx = (self.head + i) % MAX_PROCESSES;
            if let Some(p) = self.processes[idx] {
                if p == pid {
                    return true;
                }
            }
        }
        false
    }
}

/// Scheduler state
/// Matches TLA+ specification variables
pub struct Scheduler {
    /// Process table (state variable from TLA+)
    processes: [ProcessEntry; MAX_PROCESSES],
    /// Ready queue (ready_queue variable from TLA+)
    ready_queue: ReadyQueue,
    /// Currently running process (current variable from TLA+)
    current: Option<ProcessId>,
    /// Remaining time quantum (quantum_remaining variable from TLA+)
    quantum_remaining: TimeQuantum,
    /// Time quantum to assign to new processes
    quantum: TimeQuantum,
}

impl Scheduler {
    pub const fn new() -> Self {
        const INIT: ProcessEntry = ProcessEntry::new();
        Scheduler {
            processes: [INIT; MAX_PROCESSES],
            ready_queue: ReadyQueue::new(),
            current: None,
            quantum_remaining: 0,
            quantum: DEFAULT_QUANTUM,
        }
    }

    /// Find process entry by PID
    fn find_process(&mut self, pid: ProcessId) -> Option<&mut ProcessEntry> {
        self.processes.iter_mut().find(|e| e.active && e.pid == pid)
    }

    /// Register a new process
    /// Initial state: Runnable (added to ready queue)
    pub fn register_process(&mut self, pid: ProcessId) -> Result<(), &'static str> {
        // Find empty slot
        for entry in &mut self.processes {
            if !entry.active {
                entry.pid = pid;
                entry.state = ProcessState::Runnable;
                entry.active = true;

                // Add to ready queue
                self.ready_queue.enqueue(pid)
                    .map_err(|_| "Ready queue full")?;

                crate::print_str("Scheduler: Registered process\n\r");
                // TODO: Add PID printing once kprint number formatting is stable
                return Ok(());
            }
        }
        Err("Process table full")
    }

    /// Schedule next process from ready queue
    /// Implements TLA+ Schedule action
    pub fn schedule(&mut self) -> SchedulerDecision {
        // TLA+ precondition: current = Null AND ready_queue # <<>>
        if self.current.is_some() {
            return SchedulerDecision::Continue;
        }

        if let Some(next_pid) = self.ready_queue.dequeue() {
            // Update process state
            if let Some(entry) = self.find_process(next_pid) {
                entry.state = ProcessState::Running;
                self.current = Some(next_pid);
                self.quantum_remaining = self.quantum;

                crate::kprint::print_str("Scheduler: Switching to ");
                crate::kprint::print_process_id(next_pid);
                crate::kprint::print_str("\n\r");
                return SchedulerDecision::SwitchTo(next_pid);
            }
        }

        SchedulerDecision::Idle
    }

    /// Tick: Time passes, decrement quantum
    /// Implements TLA+ Tick action
    pub fn tick(&mut self) {
        if self.current.is_some() && self.quantum_remaining > 0 {
            self.quantum_remaining -= 1;
        }
    }

    /// Yield: Current process exhausted quantum
    /// Implements TLA+ Yield action
    pub fn yield_current(&mut self) {
        // TLA+ precondition: current # Null AND quantum_remaining = 0
        if let Some(current_pid) = self.current {
            if self.quantum_remaining == 0 {
                // Move to runnable state
                if let Some(entry) = self.find_process(current_pid) {
                    entry.state = ProcessState::Runnable;
                }

                // Add to end of ready queue
                let _ = self.ready_queue.enqueue(current_pid);

                // Clear current
                self.current = None;

                crate::kprint::print_str("Scheduler: Process ");
                crate::kprint::print_process_id(current_pid);
                crate::kprint::print_str(" yielded\n\r");
            }
        }
    }

    /// Block current process
    /// Implements TLA+ Block(p) action
    pub fn block(&mut self, pid: ProcessId) -> Result<(), &'static str> {
        // TLA+ precondition: state[p] = "running" AND current = p
        if self.current != Some(pid) {
            return Err("Process is not current");
        }

        if let Some(entry) = self.find_process(pid) {
            if !entry.state.is_running() {
                return Err("Process is not running");
            }

            entry.state = ProcessState::Blocked;
            self.current = None;
            self.quantum_remaining = 0;

            crate::kprint::print_str("Scheduler: Process ");
            crate::kprint::print_process_id(pid);
            crate::kprint::print_str(" blocked\n\r");
            Ok(())
        } else {
            Err("Process not found")
        }
    }

    /// Unblock a process (make it runnable)
    /// Implements TLA+ Unblock(p) action
    pub fn unblock(&mut self, pid: ProcessId) -> Result<(), &'static str> {
        // TLA+ precondition: state[p] = "blocked"
        if let Some(entry) = self.find_process(pid) {
            if !entry.state.is_blocked() {
                return Err("Process is not blocked");
            }

            entry.state = ProcessState::Runnable;
            self.ready_queue.enqueue(pid)
                .map_err(|_| "Ready queue full")?;

            crate::kprint::print_str("Scheduler: Process ");
            crate::kprint::print_process_id(pid);
            crate::kprint::print_str(" unblocked\n\r");
            Ok(())
        } else {
            Err("Process not found")
        }
    }

    /// Get current running process
    pub fn current(&self) -> Option<ProcessId> {
        self.current
    }

    /// Get remaining quantum for current process
    pub fn quantum_remaining(&self) -> TimeQuantum {
        self.quantum_remaining
    }

    /// Check if scheduler needs to make a decision
    /// Returns true if we should call schedule()
    pub fn should_schedule(&self) -> bool {
        self.current.is_none() && !self.ready_queue.is_empty()
    }

    /// Check if current process should yield
    pub fn should_yield(&self) -> bool {
        self.current.is_some() && self.quantum_remaining == 0
    }
}

/// Global scheduler instance
static SCHEDULER: Mutex<Scheduler> = Mutex::new(Scheduler::new());

/// Initialize scheduler
pub fn init() {
    crate::print_str("Scheduler: Initializing...\n\r");

    // Register kernel process (PID 0)
    let mut sched = SCHEDULER.lock();
    let _ = sched.register_process(ProcessId::new(0));

    crate::print_str("Scheduler initialized\n\r");
}

/// Register a process
pub fn register_process(pid: ProcessId) -> Result<(), &'static str> {
    SCHEDULER.lock().register_process(pid)
}

/// Schedule next process
pub fn schedule() -> SchedulerDecision {
    SCHEDULER.lock().schedule()
}

/// Tick (time passes)
pub fn tick() {
    SCHEDULER.lock().tick()
}

/// Current process yields
pub fn yield_current() {
    SCHEDULER.lock().yield_current()
}

/// Block a process
pub fn block(pid: ProcessId) -> Result<(), &'static str> {
    SCHEDULER.lock().block(pid)
}

/// Unblock a process
pub fn unblock(pid: ProcessId) -> Result<(), &'static str> {
    SCHEDULER.lock().unblock(pid)
}

/// Get current running process
pub fn current() -> Option<ProcessId> {
    SCHEDULER.lock().current()
}

/// Get remaining quantum
pub fn quantum_remaining() -> TimeQuantum {
    SCHEDULER.lock().quantum_remaining()
}

/// Check if scheduler should run
pub fn should_schedule() -> bool {
    SCHEDULER.lock().should_schedule()
}

/// Check if current should yield
pub fn should_yield() -> bool {
    SCHEDULER.lock().should_yield()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_ready_queue_basic() {
        let mut queue = ReadyQueue::new();
        assert!(queue.is_empty());

        let p1 = ProcessId::new(1);
        assert!(queue.enqueue(p1).is_ok());
        assert!(!queue.is_empty());

        let dequeued = queue.dequeue();
        assert_eq!(dequeued, Some(p1));
        assert!(queue.is_empty());
    }

    #[test]
    fn test_ready_queue_fifo() {
        let mut queue = ReadyQueue::new();
        let p1 = ProcessId::new(1);
        let p2 = ProcessId::new(2);
        let p3 = ProcessId::new(3);

        queue.enqueue(p1).unwrap();
        queue.enqueue(p2).unwrap();
        queue.enqueue(p3).unwrap();

        assert_eq!(queue.dequeue(), Some(p1));
        assert_eq!(queue.dequeue(), Some(p2));
        assert_eq!(queue.dequeue(), Some(p3));
        assert_eq!(queue.dequeue(), None);
    }

    #[test]
    fn test_scheduler_register() {
        let mut sched = Scheduler::new();
        let p1 = ProcessId::new(1);

        assert!(sched.register_process(p1).is_ok());
        assert!(sched.should_schedule());
    }

    #[test]
    fn test_scheduler_round_robin() {
        let mut sched = Scheduler::new();
        let p1 = ProcessId::new(1);
        let p2 = ProcessId::new(2);

        sched.register_process(p1).unwrap();
        sched.register_process(p2).unwrap();

        // Schedule p1
        let dec = sched.schedule();
        assert_eq!(dec, SchedulerDecision::SwitchTo(p1));
        assert_eq!(sched.current(), Some(p1));

        // Exhaust quantum
        for _ in 0..DEFAULT_QUANTUM {
            sched.tick();
        }

        // Yield p1
        assert!(sched.should_yield());
        sched.yield_current();
        assert_eq!(sched.current(), None);

        // Schedule p2
        let dec = sched.schedule();
        assert_eq!(dec, SchedulerDecision::SwitchTo(p2));
        assert_eq!(sched.current(), Some(p2));
    }
}

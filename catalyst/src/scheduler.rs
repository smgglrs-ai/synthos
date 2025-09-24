//! Process scheduler
//!
//! Implements the core scheduling algorithm for SynthOS processes.
//! Uses a capability-aware scheduler that considers AI workload priorities.

use alloc::collections::{BTreeMap, VecDeque};
use alloc::vec::Vec;
use interfaces::ProcessId;
use crate::process::{ProcessState, ProcessError};
use spin::Mutex;
use crate::println;

/// Scheduling priority levels
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Priority {
    System = 0,    // Kernel and critical system processes
    AiCompute = 1, // AI inference and training workloads
    Interactive = 2, // User-facing applications
    Background = 3,  // Low-priority background tasks
}

/// Scheduler state
#[derive(Debug)]
pub struct Scheduler {
    /// Ready queues for each priority level
    ready_queues: BTreeMap<Priority, VecDeque<ProcessId>>,
    /// Currently running process
    current_process: Option<ProcessId>,
    /// Process priorities
    process_priorities: BTreeMap<ProcessId, Priority>,
    /// Scheduling statistics
    stats: SchedulingStats,
}

/// Scheduling statistics for performance analysis
#[derive(Debug, Default, Clone)]
pub struct SchedulingStats {
    pub context_switches: u64,
    pub preemptions: u64,
    pub idle_time: u64,
    pub ai_workload_time: u64,
}

/// Global scheduler instance
static SCHEDULER: Mutex<Scheduler> = Mutex::new(Scheduler::new());

impl Scheduler {
    pub const fn new() -> Self {
        Self {
            ready_queues: BTreeMap::new(),
            current_process: None,
            process_priorities: BTreeMap::new(),
            stats: SchedulingStats {
                context_switches: 0,
                preemptions: 0,
                idle_time: 0,
                ai_workload_time: 0,
            },
        }
    }

    /// Initialize scheduler with empty ready queues
    pub fn init(&mut self) {
        self.ready_queues.insert(Priority::System, VecDeque::new());
        self.ready_queues.insert(Priority::AiCompute, VecDeque::new());
        self.ready_queues.insert(Priority::Interactive, VecDeque::new());
        self.ready_queues.insert(Priority::Background, VecDeque::new());
    }

    /// Add a process to the ready queue
    pub fn schedule_process(&mut self, pid: ProcessId, priority: Priority) {
        self.process_priorities.insert(pid, priority);
        if let Some(queue) = self.ready_queues.get_mut(&priority) {
            queue.push_back(pid);
        }
    }

    /// Remove a process from scheduling
    pub fn unschedule_process(&mut self, pid: ProcessId) {
        if let Some(priority) = self.process_priorities.remove(&pid) {
            if let Some(queue) = self.ready_queues.get_mut(&priority) {
                queue.retain(|&p| p != pid);
            }
        }

        if self.current_process == Some(pid) {
            self.current_process = None;
        }
    }

    /// Select the next process to run
    pub fn select_next_process(&mut self) -> Option<ProcessId> {
        // Priority-based scheduling: check higher priority queues first
        for priority in [Priority::System, Priority::AiCompute, Priority::Interactive, Priority::Background] {
            if let Some(queue) = self.ready_queues.get_mut(&priority) {
                if let Some(pid) = queue.pop_front() {
                    return Some(pid);
                }
            }
        }
        None
    }

    /// Perform a context switch
    pub fn context_switch(&mut self, new_process: ProcessId) {
        if let Some(old_process) = self.current_process {
            // Move old process back to ready queue (unless it's blocked)
            if let Some(priority) = self.process_priorities.get(&old_process).copied() {
                // Check if process is still runnable
                if let Some(state) = crate::process::get_process_info(old_process) {
                    if state == ProcessState::Running {
                        if let Some(queue) = self.ready_queues.get_mut(&priority) {
                            queue.push_back(old_process);
                        }
                    }
                }
            }
        }

        self.current_process = Some(new_process);
        self.stats.context_switches += 1;

        // Update AI workload tracking
        if let Some(priority) = self.process_priorities.get(&new_process) {
            if *priority == Priority::AiCompute {
                self.stats.ai_workload_time += 1; // Simplified time tracking
            }
        }
    }

    /// Get current running process
    pub fn current_process(&self) -> Option<ProcessId> {
        self.current_process
    }

    /// Handle timer interrupt for preemptive scheduling
    pub fn timer_interrupt(&mut self) {
        // Check if we should preempt current process
        if let Some(current) = self.current_process {
            if let Some(current_priority) = self.process_priorities.get(&current).copied() {
                // Check if higher priority process is ready
                for priority in [Priority::System, Priority::AiCompute] {
                    if priority < current_priority {
                        if let Some(queue) = self.ready_queues.get(&priority) {
                            if !queue.is_empty() {
                                // Preempt current process
                                self.preempt_current_process();
                                return;
                            }
                        }
                    }
                }

                // Time slice expired for same priority level
                if current_priority >= Priority::Interactive {
                    self.preempt_current_process();
                }
            }
        }
    }

    /// Preempt the current process
    fn preempt_current_process(&mut self) {
        if let Some(current) = self.current_process {
            if let Some(priority) = self.process_priorities.get(&current).copied() {
                // Move to back of ready queue
                if let Some(queue) = self.ready_queues.get_mut(&priority) {
                    queue.push_back(current);
                }
            }
            self.current_process = None;
            self.stats.preemptions += 1;
        }
    }

    /// Get scheduling statistics
    pub fn get_stats(&self) -> &SchedulingStats {
        &self.stats
    }
}

/// Initialize the scheduler
pub fn init() {
    println!("Initializing scheduler...");
    let mut scheduler = SCHEDULER.lock();
    scheduler.init();
    println!("Scheduler initialized");
}

/// Add a process to the scheduler
pub fn schedule_process(pid: ProcessId, priority: Priority) {
    let mut scheduler = SCHEDULER.lock();
    scheduler.schedule_process(pid, priority);
}

/// Remove a process from the scheduler
pub fn unschedule_process(pid: ProcessId) {
    let mut scheduler = SCHEDULER.lock();
    scheduler.unschedule_process(pid);
}

/// Main scheduler loop
pub fn run() -> ! {
    println!("Entering scheduler main loop");

    loop {
        let next_process = {
            let mut scheduler = SCHEDULER.lock();
            scheduler.select_next_process()
        };

        match next_process {
            Some(pid) => {
                // Context switch to the selected process
                {
                    let mut scheduler = SCHEDULER.lock();
                    scheduler.context_switch(pid);
                }

                // In a real kernel, this would:
                // 1. Load process context (registers, memory map, etc.)
                // 2. Switch to user mode
                // 3. Jump to process entry point

                println!("Running process {:?}", pid);

                // Simulate process execution
                simulate_process_execution(pid);
            }
            None => {
                // No processes ready - idle
                {
                    let mut scheduler = SCHEDULER.lock();
                    scheduler.stats.idle_time += 1;
                }

                // In a real kernel, this would halt until next interrupt
                println!("Scheduler idle - halting");
                x86_64::instructions::hlt();
            }
        }
    }
}

/// Simulate process execution (placeholder)
fn simulate_process_execution(pid: ProcessId) {
    // In a real system, this is where we'd actually run the process
    // For now, just simulate some work and then yield

    // Simulate some processing time
    for _ in 0..1000 {
        // Some work...
    }

    // Process yields or gets preempted
    yield_current_process();
}

/// Yield the current process
pub fn yield_current_process() {
    let mut scheduler = SCHEDULER.lock();
    if let Some(current) = scheduler.current_process() {
        // Move current process to back of its ready queue
        if let Some(priority) = scheduler.process_priorities.get(&current).copied() {
            if let Some(queue) = scheduler.ready_queues.get_mut(&priority) {
                queue.push_back(current);
            }
        }
        scheduler.current_process = None;
    }
}

/// Handle timer interrupt
pub fn timer_interrupt() {
    let mut scheduler = SCHEDULER.lock();
    scheduler.timer_interrupt();
}

/// Get scheduling statistics
pub fn get_scheduling_stats() -> SchedulingStats {
    let scheduler = SCHEDULER.lock();
    scheduler.get_stats().clone()
}

/// Verification helpers for formal methods
#[cfg(feature = "verification")]
pub mod verification {
    use super::*;

    /// Verify that scheduling maintains fairness properties
    pub fn verify_scheduling_fairness(
        ready_queues: &BTreeMap<Priority, VecDeque<ProcessId>>,
        process_priorities: &BTreeMap<ProcessId, Priority>,
    ) -> bool {
        // All processes in ready queues should have matching priorities
        for (priority, queue) in ready_queues {
            for pid in queue {
                if let Some(proc_priority) = process_priorities.get(pid) {
                    if proc_priority != priority {
                        return false;
                    }
                } else {
                    return false; // Process in queue but no priority mapping
                }
            }
        }
        true
    }

    /// Verify priority ordering is maintained
    pub fn verify_priority_ordering(
        selected_process: ProcessId,
        ready_queues: &BTreeMap<Priority, VecDeque<ProcessId>>,
        process_priorities: &BTreeMap<ProcessId, Priority>,
    ) -> bool {
        if let Some(selected_priority) = process_priorities.get(&selected_process) {
            // No higher priority processes should be ready
            for (priority, queue) in ready_queues {
                if priority < selected_priority && !queue.is_empty() {
                    return false;
                }
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test_case]
    fn test_scheduler_creation() {
        let scheduler = Scheduler::new();
        assert!(scheduler.current_process.is_none());
        assert_eq!(scheduler.stats.context_switches, 0);
    }

    #[test_case]
    fn test_priority_ordering() {
        assert!(Priority::System < Priority::AiCompute);
        assert!(Priority::AiCompute < Priority::Interactive);
        assert!(Priority::Interactive < Priority::Background);
    }

    #[test_case]
    fn test_process_scheduling() {
        let mut scheduler = Scheduler::new();
        scheduler.init();

        let pid = ProcessId(1);
        scheduler.schedule_process(pid, Priority::Interactive);

        assert!(scheduler.process_priorities.contains_key(&pid));
        assert!(!scheduler.ready_queues[&Priority::Interactive].is_empty());
    }
}
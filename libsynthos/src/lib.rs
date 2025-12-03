//! libsynthos - Safe Syscall Wrapper Library for SynthOS
//!
//! This library provides safe Rust wrappers around SynthOS syscalls,
//! enabling userspace programs to interact with the kernel without
//! writing raw assembly.
//!
//! # Example
//!
//! ```no_run
//! use libsynthos::{ipc, process, ProcessId};
//!
//! let server_pid = ProcessId::new(2);
//! ipc::send(server_pid, b"hello").expect("send failed");
//!
//! let msg = ipc::receive().expect("receive failed");
//! process::exit(0);
//! ```

#![no_std]

// Module declarations
mod syscall;  // Raw syscall invocation (unsafe, internal)
pub mod types;    // Public types (ProcessId, Message, Error)
pub mod process;  // Process management (exit, yield, getpid)
pub mod ipc;      // IPC operations (send, receive, call, reply)

// Re-export commonly used types
pub use types::{ProcessId, Message, SyscallError};

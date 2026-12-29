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
#![allow(dead_code, unexpected_cfgs, static_mut_refs)]

// Module declarations
pub mod admission; // Patch admission (SYNTHOS-086): contract-closure gate
pub mod alloc; // User-space heap allocator
pub mod blk; // Block device client (read/write sectors via blk0 service)
pub mod capabilities; // Capability management (derive, grant, revoke, identify)
pub mod console; // Console terminal (via console service)
pub mod display; // Display compositor (via display service)
pub mod dma; // DMA buffer allocation for device drivers
pub mod framebuffer; // GOP framebuffer access (query info, map, draw pixels)
pub mod fs; // Filesystem (open, read, write, close, stat)
pub mod gpu;
pub mod input; // Unified input (via input-router service)
pub mod io; // I/O port access (port_in, port_out)
pub mod ipc; // IPC operations (send, receive, call, reply)
pub mod irq; // IRQ handling (register, wait, ack)
pub mod kbd; // Keyboard input (via kbd0 service)
pub mod memory; // Memory management (map, unmap, grant, revoke)
pub mod mmio; // MMIO register access for device drivers
pub mod net; // Network client API (send/receive frames via net0)
pub mod pci; // PCI device discovery (enumerate, bar info, MMIO request)
pub mod policy; // PolicyServer operations (register, set/get manifest, resume)
pub mod print; // Debug print helpers (str, u64, hex)
pub mod process; // Process management (exit, yield, getpid)
pub mod programs; // Program discovery (count, name)
pub mod rt; // Real-time scheduling (EDF admit/release/utilization)
pub mod services; // Service registry (register, lookup)
pub mod shm; // Shared memory (create, attach, detach, destroy)
mod syscall; // Raw syscall invocation (unsafe, internal)
pub mod types; // Public types (ProcessId, Message, Error)
pub mod untyped; // Untyped memory regions (volatile-only access for hardware memory)
pub mod virtio; // Virtio PCI modern transport (split virtqueues)
pub mod wait_events; // Multiplexed event waiting (IRQ + IPC) // GPU client API (via gpu0 service)

// Re-export commonly used types
pub use types::{Message, ProcessId, SyscallError};

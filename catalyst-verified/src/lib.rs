//! Catalyst Verified Components
//!
//! This crate contains the formally verified algorithms and data structures
//! used by the Catalyst microkernel. By separating these from the kernel binary,
//! we can use standard Kani verification without custom target conflicts.
//!
//! The kernel imports and uses these verified components, ensuring that
//! critical algorithms have mathematical proofs of correctness.

#![no_std]

// Module declarations
pub mod types;
pub mod memory;
pub mod capabilities;
pub mod allocator;
pub mod frame_metadata;
pub mod paging;
pub mod interrupts;
pub mod unsafe_patterns;
pub mod heap_allocator;
pub mod service_registry;
pub mod io_capabilities;
pub mod irq_forward;
pub mod spawn;
pub mod vma;
pub mod ramfs;
pub mod typed_pool;
pub mod compartment;
pub mod size_class_allocator;
pub mod shared_memory;
pub mod framebuffer;
pub mod console;
pub mod compositor;
pub mod service_graph;
pub mod input_routing;
pub mod ctp_protocol;
pub mod cell_protocol;
pub mod rt_model;
pub mod tensor;
pub mod operators;
pub mod operators_fast;
pub mod operators_i8;
pub mod activations;

// Re-export all public items for convenience
pub use types::*;
pub use memory::*;
pub use capabilities::*;
pub use allocator::*;
pub use paging::*;
pub use interrupts::*;
pub use unsafe_patterns::*;

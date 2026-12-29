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
pub mod activations;
pub mod allocator;
pub mod capabilities;
pub mod cell_protocol;
pub mod compartment;
pub mod compositor;
pub mod console;
pub mod ctp_protocol;
pub mod frame_metadata;
pub mod framebuffer;
pub mod heap_allocator;
pub mod input_routing;
pub mod interrupts;
pub mod io_capabilities;
pub mod irq_forward;
pub mod memory;
pub mod operators;
pub mod operators_fast;
pub mod operators_i8;
pub mod paging;
pub mod ramfs;
pub mod rt_model;
pub mod service_graph;
pub mod service_registry;
pub mod shared_memory;
pub mod size_class_allocator;
pub mod spawn;
pub mod tensor;
pub mod typed_pool;
pub mod types;
pub mod unsafe_patterns;
pub mod vma;

// Re-export all public items for convenience
pub use allocator::*;
pub use capabilities::*;
pub use interrupts::*;
pub use memory::*;
pub use paging::*;
pub use types::*;
pub use unsafe_patterns::*;

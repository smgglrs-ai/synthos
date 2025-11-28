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
pub mod paging;
pub mod interrupts;
pub mod unsafe_patterns;

// Re-export all public items for convenience
pub use types::*;
pub use memory::*;
pub use capabilities::*;
pub use allocator::*;
pub use paging::*;
pub use interrupts::*;
pub use unsafe_patterns::*;

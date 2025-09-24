#![cfg_attr(not(test), no_std)]

//! Memory Monomer Library
//!
//! This library exposes the core Memory Monomer functionality for testing
//! and integration with other parts of SynthOS.

extern crate alloc;

// Include the main implementation as a module
#[path = "main.rs"]
mod memory_monomer_impl;

// Re-export the public interface
pub use memory_monomer_impl::{
    MemoryMonomer, MemoryRegion, MEMORY_MONOMER_PID,
    handle_message, to_heapless_vec
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_memory_monomer_creation() {
        let monomer = MemoryMonomer::new();
        // Basic sanity check - monomer should be created successfully
        assert_eq!(monomer.total_memory, 0);
        assert_eq!(monomer.available_memory, 0);
        assert_eq!(monomer.next_object_id, 1);
        assert!(monomer.regions.is_empty());
    }

    #[test]
    fn test_memory_monomer_serialization() {
        // Test that our helper function works
        let test_data = 42u64;
        let result = to_heapless_vec(&test_data);
        assert!(result.is_ok());
        let serialized = result.unwrap();
        assert!(!serialized.is_empty());
    }
}
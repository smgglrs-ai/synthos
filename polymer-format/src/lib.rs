//! Polymer Binary Format - Shared Parser
//!
//! This crate provides the canonical Polymer binary format parser used by:
//! - Custom UEFI bootloader (Phase 4D)
//! - Catalyst kernel loader (Phase 4C)
//! - Polymer linker tool (Phase 4B)
//!
//! Design goals:
//! - `no_std` compatible (works in bootloader and kernel)
//! - Optional `alloc` feature for Vec-based parsing
//! - Fully verified with Kani (100% coverage)
//! - Single source of truth for format

#![no_std]
#![forbid(unsafe_code)]
#![allow(unexpected_cfgs)]

#[cfg(feature = "alloc")]
extern crate alloc;

pub mod types;
pub mod parser;

#[cfg(kani)]
mod verify;

#[cfg(feature = "alloc")]
pub use parser::ParsedBinary;
pub use types::*;

/// Parse errors
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParseError {
    /// Binary too small to contain header
    TooSmall,
    /// Invalid magic number (not a Polymer binary)
    InvalidMagic,
    /// Unsupported Polymer version
    UnsupportedVersion,
    /// Binary targets different architecture
    WrongArchitecture,
    /// Section table is invalid or corrupt
    InvalidSectionTable,
}

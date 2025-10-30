//! Polymer Binary Loader
//!
//! Loads and executes .poly format binaries.

pub mod polymer;

pub use polymer::{load_binary, LoadError, ParsedBinary};

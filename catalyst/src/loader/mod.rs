//! Polymer Binary Loader
//!
//! Loads and executes .poly format binaries.

pub mod cell_image;
pub mod polymer;

pub use polymer::{load_binary, ParsedBinary};

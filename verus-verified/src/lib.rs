//! Verus-verified components for SynthOS
//!
//! This crate re-declares critical data structures from catalyst-verified
//! inside verus!{} blocks with formal specifications. Verus proves properties
//! for ALL possible inputs (deductive verification), complementing Kani's
//! bounded model checking which verifies for finite instances.
//!
//! The three-tier verification hierarchy:
//!   - TLA+/TLC: protocol-level properties (finite-state model checking)
//!   - Kani: implementation properties (bounded model checking, e.g. MAX_SLOTS=8)
//!   - Verus: implementation properties (deductive, unbounded — all N)

#![no_std]

use vstd::prelude::*;

pub mod memory;
pub mod allocator;
pub mod compositor;
pub mod tensor;
pub mod cell_protocol;
pub mod rt_model;
pub mod service_registry;
pub mod admission;

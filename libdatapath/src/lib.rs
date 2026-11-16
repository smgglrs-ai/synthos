//! libdatapath — SynthOS verified packet dataplane
//!
//! A functionally equivalent (not ported) counterpart of DPDK grout's
//! graph router, rebuilt on SynthOS pure principles:
//!
//! - **Explicit state** — every processing element is a struct owning its
//!   state; there are no `static mut` registries and no function-pointer
//!   slot binding. Composition is by `&mut` passing, not globals.
//! - **No I/O in the library** — nodes return a `RouterAction` describing
//!   what the driver should do; the driver (net-driver monomer) executes it.
//! - **Graph as data** — node wiring lives in a `Graph` table; node behavior
//!   is dispatched through the `NodeSet` trait (a match, not fn pointers),
//!   keeping everything Kani-model-checkable.
//!
//! All modules are `no_std`, allocation-free, and carry Kani harnesses.

#![no_std]
#![allow(unexpected_cfgs, dead_code)]

pub mod arp;
pub mod checksum_offload;
pub mod conntrack;
pub mod config;
pub mod fib;
pub mod filter;
pub mod graph;
pub mod icmp_error;
pub mod icmpv6_error;
pub mod ipip;
pub mod ipv4;
pub mod ipv6;
pub mod mirror;
pub mod nat;
pub mod nat6;
pub mod ndp;
pub mod srv6;
pub mod rate_limit;
pub mod redirect;
pub mod rewrite;
pub mod router;
pub mod vlan;
pub mod vxlan;

/// Result of running one packet through a processing element.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// Packet is unchanged and may continue.
    Pass,
    /// Packet must be discarded.
    Drop,
    /// Packet was modified in place; the new length is carried in the
    /// verdict so downstream stages operate on the right slice.
    Modified(u16),
}

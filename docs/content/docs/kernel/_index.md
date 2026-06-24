+++
title = "Kernel"
description = "Catalyst microkernel internals: scheduling, IPC, capabilities, paging, and sessions."
sort_by = "weight"
weight = 20
template = "docs/section.html"
page_template = "docs/page.html"

[extra]
toc = true
+++

The Catalyst microkernel is the core of SynthOS. It provides five fundamental services:

- **Scheduling** -- round-robin with time quantum enforcement and starvation prevention
- **IPC** -- synchronous message passing with send, receive, call, and reply
- **Capabilities** -- 16 syscalls organized into capability-gated resource access
- **Paging** -- x86-64 four-level page tables with a typed pool allocator
- **Sessions** -- capability-based session isolation without UNIX uid/gid

Catalyst is written in Rust (`no_std`, nightly toolchain) with unsafe code restricted to
hardware interaction. All core algorithms live in `catalyst-verified`, a pure safe-Rust
crate with Kani proofs. The kernel's TLA+ specifications in `formal/tla/` verify safety
and liveness properties that cannot be checked at the code level.

This section covers each subsystem in detail, with references to the formal specifications
and source code.

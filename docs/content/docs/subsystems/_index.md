+++
title = "Subsystems"
weight = 30
template = "docs/section.html"
page_template = "docs/page.html"

[extra]
toc = true
+++

The subsystems section covers the user-facing services that run on top of the
Catalyst microkernel. In SynthOS, most functionality traditionally found inside
a monolithic kernel is implemented as user-space *monomers* -- isolated servers
that communicate through typed IPC.

This section documents the major subsystems:

- [Console](@/docs/subsystems/console.md) -- structured console protocol with
  typed IPC commands, per-PID style isolation, and dual-output routing
- [Shell](@/docs/subsystems/shell.md) -- interactive command interpreter with
  session awareness and filesystem navigation
- [Storage](@/docs/subsystems/storage.md) -- NVMe-backed content-addressed
  filesystem with B-tree metadata and hardware-accelerated operations
- [Drivers](@/docs/subsystems/drivers.md) -- user-space driver framework using
  I/O port capabilities and IRQ forwarding
- [Networking](@/docs/subsystems/networking.md) -- verified graph router
  (libdatapath) behind the net-driver monomer: IPv4 forwarding, ARP,
  conntrack, NAT, and ICMP errors, all Kani-proven

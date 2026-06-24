+++
title = "Security"
description = "Capability-based security, manifest enforcement, information flow control, and session isolation."
sort_by = "weight"
weight = 40
template = "docs/section.html"
page_template = "docs/page.html"

[extra]
toc = true
+++

SynthOS enforces security as a structural property of its microkernel architecture, not as a bolt-on policy layer. Every cross-process interaction passes through kernel-mediated IPC, and the IPC path enforces three independent checks: capability ownership, manifest authorization, and information flow control labels.

This section covers the four pillars of the SynthOS security model:

- **[Capability Model](capability-model/)** --- Unforgeable tokens that gate all resource access. Capabilities can be derived with reduced permissions but never escalated. Formally verified with TLA+ and Kani.

- **[Manifest Enforcement](manifests/)** --- Polymer manifests declare what a process is allowed to do. Signed with ML-DSA-44 (FIPS 204) post-quantum signatures and enforced by the kernel at every IPC send and capability operation.

- **[Information Flow Control](ifc-labels/)** --- 64-bit security labels on every process enforce Bell-LaPadula confidentiality: a process cannot send data to a less-privileged receiver. Two bitwise operations per IPC send, no locks.

- **[Session Security](session-security/)** --- Sessions are capability bundles, not kernel objects. Session IDs scope service discovery and enable atomic bulk termination. Elevation creates a new session with a broader manifest --- there is no sudo.

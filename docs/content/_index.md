+++
title = "SynthOS"

[extra]
lead = 'Capability-based security, a custom binary format with post-quantum signatures, and 500+ Kani harnesses paired with 105 TLA+ properties. Built in Rust, verified from boot to syscall.'
url = "/docs/architecture/design-principles/"
url_button = "Read the docs"
repo_version = "GitHub"
repo_license = "Open-source."
repo_url = "https://github.com/fabiendupont/synthos"

[[extra.menu.main]]
name = "Docs"
section = "docs"
url = "/docs/architecture/design-principles/"
weight = 10

# ── Feature cards (grid) ──

[[extra.list]]
title = "Formally verified"
content = "500+ Kani harnesses prove memory safety, type safety, and invariant preservation. 105 TLA+ properties verify protocol correctness. Spec-to-code correspondence maps every formal property to the Rust function that implements it."

[[extra.list]]
title = "Capability-native"
content = "16 syscalls with capability-based access control. No UNIX uid/gid, no file descriptors, no ambient authority. Every resource access is mediated by an unforgeable capability token."

[[extra.list]]
title = "Polymer binary format"
content = "A purpose-built binary format replaces ELF for kernel and user programs. No relocations by design. All binaries carry ML-DSA-44 post-quantum signatures (FIPS 204)."

[[extra.list]]
title = "Microkernel architecture"
content = "Catalyst is a minimal kernel: scheduler, IPC, paging, syscalls. Everything else runs as user-space monomers — console server, policy server, login service, credential store."

[[extra.list]]
title = "Structured console"
content = "The console uses typed IPC commands, not VT100 escape sequences. Each process gets its own style isolation. The kernel routes output by console_pid, with serial as a guaranteed fallback."

[[extra.list]]
title = "Session-based security"
content = "Sessions are capability bundles — manifest, security label, console, session ID. No sudo, no nesting, no hierarchy. Elevation creates a new session. Logout is atomic bulk termination."

# ── Showcase sections ──

[[extra.showcase]]
title = "From power-on to user space"
subtitle = "Boot chain"
description = "UEFI firmware loads a signed bootloader. The bootloader loads Polymer binaries from the ESP, builds page tables, exits boot services, and jumps to the kernel. The kernel spawns user-space services."
items = [
  { title = "UEFI bootloader", text = "synthos-boot.efi loads <code>catalyst.poly</code> and user programs from the EFI System Partition. Page tables are built before exiting boot services. A naked asm trampoline switches CR3 and jumps to the kernel entry point." },
  { title = "Catalyst kernel", text = "The microkernel initializes the scheduler, IPC channels, page frame allocator, and interrupt handlers. It spawns the init process from a Polymer binary loaded by the bootloader." },
  { title = "User-space services", text = "Monomers register with the service registry via IPC. The PolicyServer manages spawn policy. The LoginService authenticates sessions. The shell attaches to a session and accepts commands." },
]

[[extra.showcase]]
title = "Every property has a proof"
subtitle = "Verification"
description = "Two verification tools cover complementary ground. Kani proves implementation safety for all inputs within bounds. TLA+ model-checks protocol-level properties across interleaved executions."
items = [
  { title = "Kani model checking", text = "Proves memory safety, type correctness, and invariant preservation for Rust code. Harnesses cover the allocator, capability system, IPC, scheduler, and typed pools. Runs via <code>./scripts/run-kani.sh</code>." },
  { title = "TLA+ specifications", text = "37 specifications model the scheduler, IPC protocol, session lifecycle, console routing, page tables, and more. Each spec defines safety and liveness properties checked by TLC." },
  { title = "Correspondence mapping", text = "Every TLA+ property maps to a Rust function. Every Kani harness maps to a formal invariant. The registry in <code>formal/contracts/registry.yaml</code> tracks these links." },
]

+++

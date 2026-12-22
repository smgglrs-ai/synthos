# Vendored crates

This directory holds vendored (locally patched) copies of upstream
crates, wired in through `[patch.crates-io]` in the workspace root
`Cargo.toml`. Each entry documents exactly why it is vendored.

## x86_64-0.15.2

Upstream: <https://crates.io/crates/x86_64/0.15.2> (MIT OR Apache-2.0;
licenses preserved in `x86_64-0.15.2/LICENSE-*`).

Pulled in transitively by `pic8259 0.11` (the kernel's PIC driver).

**Why vendored:** Kani 0.69 passes `--cfg kani` to every crate in the
dependency graph, so the crate's own `#[cfg(kani)] mod proofs` block
(`src/addr.rs`) compiles during verification. Those proofs reference the
`Step` machinery that x86_64 gates behind its `step_trait` feature —
which 0.15.2 does not compile cleanly under the pinned nightly (unlike
0.16.0-rc.0, where enabling the feature is sufficient; see the
`[workspace.dependencies]` entry in the root `Cargo.toml`).

**The patch:** the `#[cfg(kani)] mod proofs { ... }` block at the end of
`src/addr.rs` (upstream lines 877-1036) is removed, and upstream's
`rust-toolchain.toml` / `Cargo.toml.orig` packaging files are dropped
(the toolchain file would hijack rustup resolution for anything that
cd's into the vendored dir). Nothing else is touched — the crate's
compiled code is otherwise identical to the crates.io release.

**Codegen evidence (2026-12-22):** the enablement was verified inert for
normal builds by a clean release-build A/B on the kernel ELF. All
sections, function addresses, and function sizes are identical; the
only byte differences are rustc crate-disambiguator hash suffixes in
internal symbol names (a path dep changes cargo's `-C metadata`) and a
0x118 shift of hash-length-dependent strings inside `.rodata`. No
semantic change to the kernel.

**Why not patch 0.16.0-rc.0 the same way:** the workspace's direct
`x86_64` dependency is 0.16.0-rc.0, whose Kani proofs verify fine under
0.69 once its `step_trait` feature is enabled. Only the 0.15.2 twin
needs stripping.

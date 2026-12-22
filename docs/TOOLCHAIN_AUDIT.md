# Toolchain Audit: Stable-Feasibility (SYNTHOS-090, slice (a))

Date: 2026-12-22 · Pin under audit: `nightly-2026-05-31` (rustc 1.98.0-nightly) ·
Stable reference: `1.99.1 (58cf8f9c3 2026-10-13)`

Question: can the kernel and user-space targets build on Rust **stable**,
leaving nightly only for the verifier tier (Kani/Verus bring their own
toolchains regardless)?

## 1. Custom target vs stock `x86_64-unknown-none`

Stock spec dumped with `rustc +nightly-2026-05-31 -Z unstable-options
--print target-spec-json --target x86_64-unknown-none`. The custom
`x86_64-synthos-catalyst.json` is *nearly identical*. Full diff:

| Setting | Custom | Stock | Class | Notes |
|---|---|---|---|---|
| `position-independent-executables` | `false` | `true` | (i) | `-C relocation-model=static` (stable) selects non-PIE; the PIE booleans follow the relocation model for static output. |
| `static-position-independent-executables` | `false` | `true` | (i) | Same as above — subsumed by `-C relocation-model=static`. |
| `relocation-model` | `"static"` | *(absent; PIE default)* | (i) | The custom spec's explicit statement of what stock gets via `-C`. |
| `relro-level` | *(absent)* | `"full"` | (iii) | Relro only affects dynamic relocations; kernel/user .poly binaries are statically linked ELF intermediates with no dynamic section. No effect. |
| `rustc-abi` | `"x86-softfloat"` | `"softfloat"` | (iii) | Naming drift between rustc versions for the same soft-float ABI (`x86-softfloat` is the newer spelling; both denote the x86 softfloat ABI). No codegen difference. |
| `metadata` | tier 3 / SynthOS | tier 2 | (iii) | Cosmetic. |
| `disable-redzone` | `true` | **`true`** | — | **Identical.** See §2. |
| `code-model`, `cpu`, `data-layout`, `features` (soft-float, no SIMD), `linker: rust-lld`, `panic-strategy: abort`, `max-atomic-width`, `stack-probes: inline`, `supported-sanitizers` | — | — | — | Identical. |

The Polymer static-relocation model (no relocations by design) is the one
real divergence, and it is expressible stably as
`-C relocation-model=static` — or by simply keeping the custom target file
(target specs work fine on stable; `-Z build-std` is the part that needs
nightly, see §3).

## 2. The redzone question

`disable-redzone: true` was flagged as "the known spec-only item". The
audit's first finding: **stock `x86_64-unknown-none` already sets
`disable-redzone: true`** — a migration to the stock target is
redzone-neutral. The redzone is disabled either way; no stable `-C
disable-redzone` flag exists, but none is needed because no in-scope
target (custom or stock) enables it.

For completeness, the soundness argument the item asked for, from the code
— **would kernel-mode redzone use be safe if it were enabled?** No:

- Only two vectors switch to a TSS IST stack before the handler body runs:
  page fault (`interrupts.rs:308`, `set_stack_index(0)`) and double fault
  (`interrupts.rs:312`). IST slot 0 is the per-CPU fault stack
  (`syscall/tss.rs:61`, `interrupt_stack_table[0] = fault_stack`).
- Every other handler runs **on the interrupted stack**: the timer
  trampoline is registered via `set_handler_addr` with no IST
  (`interrupts.rs:316-318`) and its naked prologue immediately pushes 15
  GPRs *below* the interrupted RSP (`interrupts.rs:924-939`) — exactly
  where a redzone would live. Keyboard (`:320`), PIC device IRQs
  (`:323-336`), MSI-X (`:339-354`), GPF (`:314`), TLB shootdown (`:356`)
  and breakpoint (`:310`) likewise have no `set_stack_index`.

So: interrupts *do* clobber memory below the kernel RSP. With a redzone
enabled that would be unsound; with `disable-redzone: true` (the actual
configuration, in both targets) it is fine. **Invariant to record: any
future target change must keep the redzone disabled for the kernel** —
e.g. switching kernel code to a hosted target (linux-*) would be unsound
without IST entries for *all* vectors or a redzone-free build flag.
User-space monomers also build for this same target, so they inherit
`disable-redzone` too (correctly so: IRQs and the syscall path can
interrupt them, and the trampoline/entry stubs push below RSP).

## 3. Feature gates

Grep across the whole workspace (all crates, excluding `third_party`):

| Gate | Where | Status on stable 1.99.1 |
|---|---|---|
| `abi_x86_interrupt` | `catalyst/src/main.rs:7` | **Unstable** (verified empirically: `#![feature]` rejected on stable; `extern "x86-interrupt"` requires the gate). |
| `custom_test_frameworks` | `catalyst/src/main.rs:8` | **Unstable.** |

That is the complete list — no other `#![feature(...)]` exists anywhere in
the workspace. Two adjacent non-feature dependencies on nightly:

- **`-Z build-std`** (`.cargo/config.toml`): building `core`/`alloc`/
  `compiler_builtins` for the tier-3 custom target. Unstable, and the
  *primary* reason the workspace needs nightly at all. (If the stock
  tier-2 `x86_64-unknown-none` were adopted, it ships prebuilt core+alloc
  and build-std disappears for the kernel — but the custom target exists
  precisely for the static relocation model, so build-std stays.)
- **`naked_asm!` / `#[unsafe(naked)]`** — 8 sites (context switch
  trampolines, syscall entry, timer trampoline, SMP entry, bootloader
  trampoline). **Stable since 1.82**; compiles clean on stable (verified).
  No obstacle.

## 4. Verdict

What a stable migration **costs**:

1. `abi_x86_interrupt` must go. Every `extern "x86-interrupt" fn` handler
   (~40 in catalyst/src/interrupts.rs, plus the IDT plumbing) becomes a
   naked-asm entry stub — the same shape as the existing
   `timer_interrupt_trampoline`. This is a rewrite of the most delicate,
   gauntlet-verified path in the kernel (interrupt entry, preemption,
   fault handling) and invalidates a large body of hard-won bisect
   evidence (BISECT-8/17, the 088 race family). The x86_64 crate itself
   only exports `x86-interrupt` handler types behind its own nightly
   gate-independent surface, but `set_handler_fn` requires the ABI.
2. `custom_test_frameworks` must go — the kernel test runner regresses to
   a manual harness or stays nightly-only for tests. Minor.
3. build-std requires `-Z build-std` — unstable. This one is **hard**:
   there is no stable way to build std-adjacent crates for the custom
   target. Stable migration is therefore **blocked at the build layer
   before the code layer is even reached**.

What it **buys**: the nightly pin becomes verifier-tier only; the hygiene
policy simplifies to "track verifier releases + current stable"; freedom
from nightly churn fallout (the class slice (b) is about to absorb).

**Decision: do not schedule a stable migration.** The cost (rewrite of the
interrupt path + loss of build-std, which has no stable equivalent at
all) vastly outweighs the benefit for a research kernel with a
monthly-bump hygiene policy. The right policy is slice (b): frequent
small nightly bumps so the 7-month cliff never forms again. Revisit only
if (a) `abi_x86_interrupt` stabilizes or (b) build-std grows a stable
surface; until then stable is unreachable for structural reasons, not
effort reasons.

**Verifier tier note:** Kani 0.67 bundles its own toolchain (immune to
the repo pin — established in the 0.68 A/B); Verus is a pinned binary at
`~/.local/verus` invoked through `scripts/run-verus.sh` and *does*
interact with the repo toolchain's `rustc`/`cargo` as its host driver —
a nightly bump can break it; that constraint is checked in slice (b).

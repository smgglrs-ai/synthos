# synthos

A formally-verified microkernel OS — the floor of the smgglrs-ai stack
(tempura/dashi/zeolite/noren/konro build on it, nothing builds on
synthos). **Determinism and verification are the product**: the kernel
is verified against its specs (Kani bounded, Verus unbounded deductive
under `verus-verified/`, TLA+ under `tla/`), and the verification
*tiering* is law (the 2026-12-23 org policy: Tier 0 full battery for
protocols/allocators/packing, Tier 1 reference-gated numerics, Tier 2
bisect+probe — full text in tempura's AGENTS.md, applies org-wide).

**STATUS lives in `docs/status/current.md` — read it before planning
work. Record session progress there.** The org-level law
(`../AGENTS.md`, auto-loaded) governs resources, claims, and the
operating practices — this file is the project layer only.

## Philosophy

1. **The kernel is the trust floor.** Everything above it assumes it.
   A vacuous PASS here is worse than anywhere else in the org: an
   unrun harness is a vacuous pass (the #12 lesson — 154 harnesses
   never ran until the sweep made unrun = RED), a fail-open skip is a
   latent kernel bug (the #10 lesson — the debug-spin the proof
   found), and a shadowed model constant is a silent verification gap
   (the #11/#12 lesson — the cfg-shadowing defect class, extinct since
   2027-01-01).
2. **The proof is the arbiter, and the kernel is the truth** (owner
   ruling 2026-12-31: "Kernel is truth"): the TLA+ specs MODEL what
   runs; when they disagree, the spec is re-modeled to the code and
   the proof decides whether the code stands. PageFaultLocking is the
   precedent (#9/#10).
3. **Verification debt is tracked, never silent.** Deferred proofs go
   to the debt backlog with measured reasons; TIER0_DEFERRED entries
   cite their cause (the pixel_offset CBMC divergence, the
   fake_quant CI-budget class).

## Layout

```
kernel/              the kernel itself (scheduler, memory, syscalls)
catalyst-verified/   the Kani-verified userspace runtime (the sweep's
                     primary arm — 305+ verdicts)
bootloader-uefi/     the UEFI bootloader + its verify crate
polymer-format-verify/  the pack-format roundtrip harnesses
interfaces/          the syscall/interface definitions
libdatapath/         the network datapath (the 32-F code-bound class)
verus-verified/      the deductive proofs (own toolchain, stable 1.96.0)
tla/                 the PlusCal/TLA+ specs (PageFaultLocking, DP step,
                     speculative decoding, IPCProtocol — the 6h giant)
formal/tla/          PageFaultLocking + cfgs (the kernel-truth re-model)
docs/                status/, design docs, the verification story
```

## The battery (the org law: Kani NEVER on the laptop; fishtank under
a memory cap + timeout)

- **Kani**: `scripts/run-kani.sh` — pinned **0.69.0** (the #7 ruling;
  the 0.70 bump is one-commit when upstream ships, the flip-check
  baseline armed at `~/probe-kit-070/baseline-070.tsv` on fishtank).
  The sweep arms: catalyst-verified, bootloader-uefi-verify,
  polymer-format-verify, libdatapath — `-j3/80G` on 125G hosts (the
  #12 recipe; `-j2/64G` on smaller). **SWEEP-GREEN accounting is
  fail-closed** (the #7-round fix: `if cmd | tee` lied; an unrun
  harness is RED, never a silent skip).
- **TLA+**: the CI-pinned jar (content-hash pin pending, org#10);
  the runner's pipefail is live. IPCProtocol is the 6h giant —
  fishtank-authoritative, never CI-blocking (the router-giant
  precedent).
- **Boot**: `scripts/test-catalyst-boot.sh` + the tier-0 ELF pre-step;
  the boot job runs INDEPENDENT of the Kani verdict (the #3 fix —
  the needs-gate class hid five latent defects).
- **Commit gate**: `.githooks/pre-commit` (fmt-all + clippy +
  actionlint) — `git config core.hooksPath .githooks` on setup.
  Kani/TLA stay CI-class by design (the laptop ban).

## Standing debt

- The 33-F code-bound class (libdatapath 32 + cv 1) — org#10's debt
  rounds; per-family root-cause per the #11 method.
- The pixel_offset CBMC divergence — minimized 2027-01-02: the
  SAT-backend multiplier wall (kani#5447 class, cbmc#1649
  closed-as-known), NOT CBMC's conversion and NOT our codegen; the
  factored one-product restructure verifies <1s — the owner-gated
  fix path.
- SYNTHOS-071 real-HW — bounds claims to the QEMU-verified class.

## Pointers

- The verification story: `docs/VERIFICATION_STORY.md`, the tier
  framework: `docs/VERIFICATION_TIERS.md` (the org law cross-ref).
- The board: synthos issues #6-#13 carry the round records; the org
  hub (smgglrs-ai/org#10) carries the cross-org ledger.

# SynthOS Status — current.md

Session-narrative register (org convention: AGENTS.md = policy, issues =
the work index, this file = the narrative log; archived to docs/history
on merge).

---

**STATUS 2027-01-02d (main `0cbfcaf` — THE within_fb RETIREMENT: the
owner-directed landing of the kani#5447 spec-shaping anticipation
("use the fix if it's just anticipation of the kani#5447 fix" — it
was). The one-product factored slack replaces the two-product assert;
the TIER0_DEFERRED entry is REMOVED — the harness verifies at 0.060s
through the full pipeline. Session = subagent of the master;
repo-synthos coordinated with the #13 round via the lease, fishtank-cpu
leased, every run capped + timed.)**

- **The landing (the #11 minimization's fix, green-lit on the
  equivalence condition):** `verify_pixel_offset_within_fb` now asserts
  `slack > 3` where `slack = (height−y)*stride − 4x` — exactly
  kani#5447's "one product per comparison" rule, nothing more. The
  equivalence is recorded in the commit message: slack = fb_size −
  offset, so `slack > 3 ⟺ offset + 3 < fb_size` on every state
  satisfying the assumes — which are byte-identical before/after (no
  weakening, no strengthened-assumption smuggling); the
  wrap-impossibility facts that make the algebra exact are themselves
  VERIFIED checks (each green in the run), not new assumptions
  (height−y: y < height assumed; the product ≤ 2047·8192; the final
  subtraction ≥ 4(width−x) ≥ 4 from stride ≥ 4·width > 4x). pixel_offset
  stays exercised — its overflow checks under fb-shaped inputs remain
  the harness's subject.
- **The battery (fishtank, capped 32G + timed, Kani 0.69 / CBMC
  6.11):** the repo tier-0 gate (build + host tests + the changed-file
  harness set) in BOTH modes — **CI skip-list mode (KANI_COMPAT=0.67):
  PASS at 18s wall; default timeout mode: PASS at 7s wall.** With the
  entry removed, the CI mode now RUNS within_fb instead of deferring
  it: all five framebuffer.rs harnesses green ("5 successfully
  verified, 0 failures"); within_fb itself 9/9 properties green
  (width*4; the height−y subtraction; the factored multiply; the 4*x;
  the slack subtraction; the assert; pixel_offset's 3 exercised
  checks) at **0.060s verification time** — versus ≥420s loud
  "CBMC timed out" deferral for the two-product form. The pre-landing
  staging on the fishtank clone was verified byte-identical to the
  landed diff before the commit.
- **The skip-list retirement:** the `TIER0_DEFERRED` entry is REMOVED
  (not re-reasoned) — the list stays load-bearing for the 19 measured
  VT giants; within_fb was the tree's only product-vs-product harness
  (the compositor's multiply harnesses are product-vs-constant, the
  decidable class). AGENTS.md's standing-debt bullet is retired with
  it.
- **The record:** the #11 close-out comment (the owner directive
  cited, the equivalence, the before/after numbers: ≥150s CDCL spin →
  0.060s); the DRAFT upstream data-point comment for kani#5447 noted
  as applied-locally (filing remains owner-gated). Evidence:
  /tmp/opencode/fbmin/ (the ladder) + /tmp/opencode/fbmin-restructure/
  (the landed-form battery logs) on fishtank.

---

**STATUS 2027-01-02c (main `1e7ade3` — THE #13 WIRE-OR-REMOVE ROUND: the
interfaces feature trio + the dead `develop` trigger arm, all four
dispositions executed REMOVE with recorded rationales. Three class
commits, gate-neutral by construction and by measurement. Session =
subagent of the master; repo-synthos leased, 2h TTL, heartbeats.)**

- **Class 1 — `std`/`no_std` (`c9de62e`):** zero `cfg(feature =
  "std"/"no_std")` sites at HEAD (all live grep hits are vendored
  third_party testing its own features); the crate is unconditionally
  `#![no_std]`; `default = ["std"]` enabled a flag gating nothing.
  Consumers verified: catalyst (`default-features = false`) +
  bootloader-uefi (defaults → now an empty set, byte-identical
  build); no external consumer (the audit's island finding,
  re-confirmed by org-wide grep). Both features gone; rationale
  comment in interfaces/Cargo.toml (the class-1 postcard-pattern).
- **Class 2 — `verification` (`9a85e3b`), decided against #11/#12:**
  the harness census owns the answer — the `::verification::*`
  harnesses are catalyst-verified's per-module proof submodules on
  its OWN mirror types, a different live thing; #12's verus-const
  shadowing lives entirely in catalyst-verified (the interfaces
  module is initial-commit `96eae2f` residue, NOT that round's — no
  cross-cited disposition question needed). interfaces:
  `verify_capability`/`verify_message` had zero callers, interfaces
  is not a SWEEP_PKGS member, no produced build enabled the feature;
  the real capability/message verification lives in
  catalyst-verified's types.rs harnesses (the #11 census), which ARE
  swept. WIRE would have meant adding interfaces to the sweep +
  authoring a new proof harness — new design, owner-gated, not
  evidence-supported. Feature + module + `[features]` table gone.
  catalyst: the #13 body's "empty, not forwarding" framing missed
  interrupts.rs:1405 — the feature gated catalyst's OWN helper
  module via `any(kani, feature = "verification")`; the kani arm is
  the live one (`mod kani_verification`'s `verify_timer_regularity_*`
  harnesses are the sole consumers; the catalyst sweep arm stays the
  toolchain-blocked SYNTHOS-090 standing class). The feature arm had
  zero enablements — enabling it by hand produced only an
  unused-import warning (measured pre-removal). Feature removed, cfg
  tightened to `#[cfg(kani)]`, module + harnesses untouched.
- **Class 3 — the dead `develop` arm (`1e7ade3`):** removed from BOTH
  verification.yml:5 (the audit's V8 name) AND ci.yml:16 (the
  pre-flight re-measure found the same dead arm there). No develop
  branch exists locally or on the remote (ls-remote verified); the
  PR arms untouched; actionlint clean.
- **The gates:** fmt-all 96 roots OK; clippy `-D warnings` clean
  (rc=0); actionlint clean; host tests 34+5+1+50 green
  (run-tests.sh); bootloader-uefi (the defaults consumer) compiles
  clean against the new interfaces shape; the debt gate's inventory
  UNCHANGED (kani 1309→1309, verus 317→317). CI on the tip
  `1e7ade3` (run 53297907523): ci (fmt+clippy both arms) GREEN,
  deny GREEN, Unit Tests GREEN, Verification-Debt GREEN, Build &
  Boot GREEN, Tier 0 GREEN; Kani RED = the standing documented
  class with the sweep summary BYTE-IDENTICAL to the 9304227
  baseline (catalyst-verified rc=1 over all 305 verdicts,
  libdatapath rc=143 coverage class) and the 532-line harness
  ledger identical except ONE delta:
  `operators::verification::verify_fake_quant_roundtrip` FAILED→
  SUCCESSFUL — the exact harness #11 records as slow-but-finite
  (fishtank-authoritative green; the CI 15m cap is a timing
  coin-flip). ZERO round-caused verdict changes. TLA cancelled =
  the standing 6h-giant class (fishtank-authoritative by law).
- **The board:** per-class disposition comments + the roll-up on
  synthos#13; the org ledger cross-ref org#10 (V8's tail closed).

---

**STATUS 2027-01-02b (main `5b1f45d` — THE #11 MINIMIZATION ROUND: the
within_fb "CBMC conversion divergence" re-attributed by a bounded
plain-C minimization. The spin is the SAT solve on the two-product
assert shape — the upstream-documented CDCL multiplier wall (kani#5447
class) — NOT CBMC's conversion pipeline (measured 4.0-5.7ms) and NOT
our codegen (a zero-Kani C repro spins identically on Minisat, CaDiCaL,
Kissat AND Z3). The one-product factored restructure is measured
solvable end-to-end and owner-gated. Session = subagent of the master;
fishtank-cpu + repo-synthos leased, every cbmc run capped + timed.)**

- **The baseline + the mechanism correction (the round's first
  finding):** the preserved #11 goto binary, single-property run,
  capped 300s: symex 3.5ms, SSA-to-SAT conversion **5.7ms**, 1 VCC /
  6869 vars — then "Solving with MiniSAT 2.2.1" churning **299s at
  99% CPU / 48.7MB RSS** to the cap; three gdb backtraces sample the
  CDCL loop (`Minisat::Solver::search`/`propagate`/`analyze`), never
  conversion. The recorded "spins the conversion pipeline before any
  solver call" was a low-verbosity artifact: the "Solving with" line
  needs `--verbosity 9`, which the single-property logs omitted. A
  fresh full-pipeline repro on current main (run-kani.sh, 420s
  harness-timeout) shows the identical mechanism under Kani's own
  defaults — Convert SSA 4.0ms, "Solving with CaDiCaL 3.0.0", loud
  "CBMC timed out" deferral at 427s wall. Logs:
  `/tmp/opencode/fbmin-base-p4.log`, `/tmp/opencode/fbmin/kani-repro.log`
  (fishtank).
- **The minimal repro + the trigger (the owner's question answered):**
  plain C — 5 symbolic u32s, the harness assumes, the 64-bit
  two-product assert `y*stride + 4x + 3 < height*stride` — **SPINS**
  on Minisat, CaDiCaL (Kani's default), Kissat, AND Z3 (≥150s each,
  100% CPU); built-in OpenSMT2 errors outright; `--no-sat-preprocessor`
  no help; the 32-bit-products variant spins too. The
  product-vs-CONSTANT control (the sibling no_overflow shape) verifies
  in 0s. The width ladder puts the CDCL cliff between 7- and 9-bit
  operands: b=3,5 → 0s; **b=7 → 25s**; b=9, b=11 (the harness's
  scale) → spin >90s. Attribution: the solver's, on a legitimate
  assertion shape — zero Kani/Verus/synthos code in the loop.
- **The 2027-01-01 slack probe's failure explained, and the fix path
  measured:** the probe kept BOTH products (`fb_size − offset`) —
  measured again, it still spins. The kani#5447 spec-shaping rule
  ("one product per comparison") gives the factored form
  `(height−y)*stride − 4x > 3`: **<1s in C (Minisat + CaDiCaL), and
  0.079s solver time through the full Kani 0.69/CBMC 6.11 pipeline
  with all 9 properties green** (probe, file-restored, nothing
  landed). The 2-line restructure is the owner-gated fix; landing it
  retires the TIER0_DEFERRED entry. bitwuzla is NOT an alternative
  (kani#5096: unsound on checked arithmetic; Z3 spins on this shape
  anyway).
- **Upstream check (both directions recorded):** kani#5447 (OPEN —
  the exact class; "products of symbolic values... time out with
  CaDiCaL, Kissat and Z3"; requests spec-shaping docs), cbmc#1649
  (CLOSED as known — "*"-operators make "a small but very hard
  formula"), Kani's debugging-slow-proofs docs (a literal
  `test_multiplication_slow` example). No new filing warranted; a
  DRAFT data-point comment for #5447 rides in the #11 comment (owner
  files). within_fb is the tree's ONLY product-vs-product harness
  (census; the compositor's multiply harnesses are all
  product-vs-constant — the easy class).
- **Landed:** `5b1f45d` — the TIER0_DEFERRED reason corrected (skip
  behavior unchanged) + the AGENTS.md standing-debt line. Evidence:
  `/tmp/opencode/fbmin/` on fishtank (summary.tsv, 24 run logs, gdb
  backtraces); the #11 comment carries the matrix + the draft. The
  `~/synthos-fbmin` clone (with built target cache) stays for the
  owner's restructure round.

---

**STATUS 2027-01-02 (main `da836fb` — THE KANI 0.70 BUMP ROUND: the
bump BLOCKED on upstream — 0.70.0 does not exist; the #7 queue
note's "lands 2027-01-01" misread upstream RELEASE.md's "Release PR
opens" date for a ship date. The guards verified with live negative
controls; the round's real finding: the sweep accounting's
`if cmd | tee` shape left the completed-with-failures class dead —
SWEEP-GREEN could print over FAILED verdicts — fixed, plus the same
vacuous-pass class in the TLA+ gate. Session = subagent of the
master; repo-synthos + fishtank-cpu leased, deadline 2027-01-02
05:00 CET.)**

- **The premise check (five upstream surfaces, all verified
  2027-01-01 ~23:00 CET):** crates.io newest = 0.69.0 (published
  2026-12-22); GitHub latest release = kani-0.69.0; tags end at
  kani-0.69.0; main-branch CHANGELOG tops at [0.69.0] with no
  Unreleased section; and RELEASE.md — the "release table" the #7
  close cited — says: "Kani releases twice a month, on the 1st and
  the 15th. On those dates a workflow opens the release PR. The
  release ships once a maintainer has reviewed it, usually within a
  few days." The table row `| 0.70.0 | 2027-01-01 | a dated beta of
  Rust 1.102 |` is the PR-OPEN date. True to the table, the release
  PR — model-checking/kani#5477, "Bump Kani version to 0.70.0" —
  opened 2027-01-01T14:06:47Z; it sat OPEN through this round's
  window. 0.69.0's same-day ship (PR #5398 16:22Z → publish
  21:59Z) was the fast edge, not the rule.
- **Why the bump did not land (fail-closed):** a pin to a version
  that is not on crates.io kills both verification.yml kani jobs at
  `cargo install --locked --force kani-verifier@0.70.0` on every
  push — including the tier-0 per-commit gate, currently GREEN and
  load-bearing. That is a self-inflicted CI outage with no upside;
  the flip-check has no binary to run against. The bump stays
  queued; it is unblocked the moment 0.70.0 reaches crates.io. Note
  for that round: 0.70's toolchain stays in the 1.102 dated-beta
  family — no MSRV-wall risk (x86_64@0.16.0-rc.0's rust-version 1.98
  remains cleared).
- **The guards verified (fishtank, `~/probe-kit-070`, the negative
  controls):** (1) the version-refusal — the REAL source-built 0.69
  binary against a scratch pin of 0.70.0 (the exact future
  stale-cache shape) refuses verbatim, exit 1, before any
  verification; the matching binary passes the gate — 7/7. (2) the
  CI Check-step assertions, extracted verbatim from the workflow
  plus the planned post-bump variant, against synthetic logs: the
  0.67-stale, the realistic post-bump 0.69-stale, SWEEP-ARM-RED,
  cut-short, and FAILED cases all fail closed; the matching-version
  green cases pass — 8/8. (3) the cache-key rotation is structural
  (the key embeds the pin; restore-then-install---force means the
  pin wins whatever the cache holds — #7's live proof, run
  53077315552).
- **The round's real finding — the accounting's dead rc (landed
  `046e15e`):** the batch arm's `if kani_pkg_invoke ... | tee`
  branched on TEE's status — tee succeeds even when the arm died or
  failed — so rc was ALWAYS 0, the else's PIPESTATUS[0] was
  unreachable, and the completed-with-failures class never fired:
  SWEEP-GREEN could print over FAILED verdicts. Live proof: the
  sweep12 catalyst-verified arm (305 verdicts, 2 F) classified
  GREEN; the run's only SWEEP-ARM-RED was libdatapath's count-based
  coverage class; CI's own VERIFICATION:- FAILED grep kept the job
  honestly red. No standing verdict invalidated (the #12 census is
  grep-derived) — but the accounting class the #12 close describes
  was only two-thirds real. Fix: the bare-pipeline +
  PIPESTATUS[0] idiom kani-tier0.sh:303 already uses; lands the
  three-class RED split (no-run / coverage / completed-with-
  failures) the #12 close and the 2027-01-01 entry describe.
  Probe: 4 synthetic classes through the REAL script — the old
  script classified the failures class GREEN (vacuous); the fixed
  script 13/13 with rc=101/143/1 captured through the tee; bisect
  T1-T4 isolated the loss to the if-pipeline shape (run_capped's
  wait propagates correctly); real-kani smoke: polymer-format-
  verify sweep mode, source-built 0.69/CBMC 6.11, 6/6 SUCCESSFUL,
  SWEEP-GREEN, rc=0 (`smoke070-20270101-pfv.log`).
- **Same class, two more sites (landed `da836fb`):** the TLA+ step
  (`if tlc | tee` — the FAILED else was dead code; a killed tlc
  without an "Error:" line was counted CHECKED: a vacuous pass in
  the TLA+ gate, the IPCProtocol 6h class's exact risk shape) —
  fixed with the step-level pipefail the boot-test step
  established 2026-12-30; analyze-coverage.sh (`if cargo kani
  --coverage | tee` — a failed run printed "completed
  successfully!") — the same PIPESTATUS fix. The `if cmd | tee`
  class is now extinct across the repo (only kani-tier0.sh:302
  remains, which already used the correct idiom).
- **The bump's one-commit surface (the census):** verification.yml
  L72+L212 cache keys, L76+L216 install pins, the Check-step
  assertion greps/messages (rotate the stale marker 0.67→0.69 and
  the expected version), comments L22-29/L179;
  run-kani.sh L27-29 (source-build path) + L31 (EXPECTED_KANI_
  VERSION); run-kani-catalyst.sh L14-16 + L18. The tier0/tier1
  comments citing measured-under-0.69 numbers are historical
  records and stay. fishtank's authoritative sweep needs a 0.70
  binary (source-build into ~/kani-src-root/kani-0.70.0 or the
  crates.io install — the scripts fall back to PATH when the
  src-root dir is absent).
- **CI at the tip (`da836fb`):** tier-0 changed-file gate GREEN
  (the nothing-to-do path — .sh/.yml diff, no .rs), debt gate
  GREEN; the kani-verification job's sweep still running at this
  writing (hours on 2 cores — its artifact carries the first live
  CI-scale SWEEP-ARM-RED(rc=...) lines the fix produces); TLA+,
  Unit Tests, Build & Boot as usual. The commit gate ran green on
  both commits (`046e15e`, `da836fb`).
- **Close-out (04:48 CET, the watcher's verdict):** 34 polls
  (23:07→04:38) — PR#5477 OPEN, tag kani-0.69.0, crates.io 0.69.0
  on every one; **0.70.0 never shipped in the window** and the
  round closes as a recorded partial, the bump queued and
  one-commit-ready. CI final at `da836fb`: Tier-0, Unit Tests,
  Build & Boot, debt gate ALL GREEN; the Kani job red-standing
  with the accounting fix LIVE for the first time at CI scale —
  the artifact names its arms: "catalyst-verified — arm completed
  all 305 verdicts but exited rc=1 (recorded findings)" (the
  class that was dead yesterday morning; the sweep12 run
  classified the identical content GREEN) and "libdatapath —
  rc=143, 212 checked but only 211 verdicted" (the watchdog kill
  now carries its real rc). TLA+ still running at this writing
  (the IPCProtocol 6h class; the pipefail fix makes its verdict
  honest either way). Claims released.

---

**STATUS 2027-01-01e (main `babb529` — THE VLAN/VXLAN FIRST-CONTACT
TRIAGE: the #12 tail's 6 F all root-caused and flipped F→S — two
families, two authoring-debt mechanisms, zero production-code
change; plus activations_totality repaired — its 5 NaN failures
were reachable counterexamples of the input model, now
VERIFICATION SUCCESSFUL at 442s. Session = subagent of the master,
repo-synthos + fishtank-cpu leased.)**

- **The vlan family (4/4) — one root cause, confirmed, fixed at
  `ca6e0b7`:** all four first-contact F
  (`verify_classify_untagged`, `verify_classify_tagged_reports_vid`,
  `verify_classify_rejects_reserved_vids`,
  `verify_strip_rejects_untagged`) carried the identical signature
  (unwinding assertion loop 0 at vlan.rs:320 in the shared `frame`
  model fn, every downstream check UNDETERMINED) — the #11
  irq_forward SHAPE, different mechanism: no dead cfg(kani) shrink
  (the libdatapath bound pair is live), just the model fn's
  `while i < 64` payload fill (50 trips) against the sweep's
  `--default-unwind 10` pin, in exactly the four `frame`-calling
  harnesses lacking the `#[kani::unwind]` their 70/60-annotated
  siblings carry. All four fully concrete — the properties held by
  evaluation; the unwinding assertion was the sole failing check.
  The fill loop was pointless authoring: `[payload; 64]` produces
  the identical array with zero loops, so the four became
  loop-free at the default pin and every `frame` caller shed 50
  symbolic iterations (measured: `verify_tag_roundtrip` 0.95s →
  0.67s, `verify_strip_tag_shifts_payload` 0.95s → 0.83s).
- **The vxlan pair (2/2) — one root cause, confirmed, fixed at
  `35b17cd`:** both (`verify_is_vxlan_rejects_other_traffic`,
  `verify_decapsulate_rejects_fragment`) failed the identical
  single check — unwinding assertion loop 0 at ipv4.rs:28 in
  `ipv4::checksum`: the RFC-1071 accumulate loop runs 10 trips on
  a 20-byte header slice; the pin proves at most 9 (the decap
  harness additionally crosses `encapsulate`'s 42-trip shift). The
  checksum loop is production code with a documented bounded
  design — the fix is the missing per-harness bound, exactly the
  mechanism the passing siblings (unwind(56)/unwind(8)) use: decap
  → `#[kani::unwind(56)]` (the sibling value for its call graph),
  is_vxlan → `#[kani::unwind(16)]` (tight: its call graph bottoms
  out at checksum's 10 trips + the fixed 8-trip fold).
- **The flip-check (fishtank, source-built Kani 0.69 / CBMC 6.11,
  `--default-unwind 10`, the tail run's exact batch invocation
  `--harness vlan:: --harness srv6:: --harness vxlan::`):** before
  33 verdicts 27 S / 6 F (the #12 tail run,
  `pmt-20270101-1330-tail.log`; re-measured invocation-matched at
  round start, `triage12-20270101-baseline.log`); after at
  `babb529` **"Complete - 33 successfully verified harnesses, 0
  failures, 33 total"** (`triage12-20270101-landed.log`) — 6 flips
  F→S, zero S→F, the 27 standing S unchanged incl. all annotated
  siblings. Both changes confined to `#[cfg(kani)] mod
  verification` — production builds never compile them.
- **activations_totality (`babb529`) — the NaN failures were
  reachable, not slow:** the harness fed 8 raw `kani::any()` f32s
  (every bit pattern) into softmax_row/layernorm_row and stood F on
  5 float-NaN checks (softmax_row:135; layernorm_row:168/176/193/
  194; VT 484.5s, the #12 sweep) — reachable by construction
  (Inf−Inf, Inf+(−Inf), Inf×0), while the intended property HELD
  (every panic/OOB check green). The authoring debt was the input
  model: totality is about tensor CONTENTS, finite in every real
  workload. Fix: each element assumed finite with |x| ≤ 1e15 — 11
  orders above any real activation magnitude, 7 below the overflow
  edge (worst intermediate: layernorm's vsum ≤ 32·B² ≈ 3.2e31 ≪
  f32::MAX) — **VERIFICATION SUCCESSFUL, 0 failures, VT 441.6s**
  (45m belt respected; the harness joins TIER0_DEFERRED with its
  measured reason — past the list's own 402s calibration; the
  fishtank sweep arm is authoritative). Verus/normal builds
  unaffected (activations.rs is not under verus!, SYNTHOS-080).
- **The ledger:** the #12-recorded 40-F standing class → **33**
  (the 6 first-contact F + activations_totality resolved). Evidence
  trail on fishtank: `~/synthos-sweep-logs/triage12-20270101-
  {baseline,afterfix,landed,activations,landed-activations}.log` +
  the two patch files. #12's record updated with the triage close.


---

**STATUS 2027-01-01d (main `e9131cb` — THE TOOL-GATING WAVE-IN: the org's
2027-01-01 commit-gate ruling (practice 22, `org@e8b7581`) lands in
synthos — `.githooks/pre-commit` mirroring ci.yml's fmt + clippy jobs
plus actionlint; the debt pass measured BOTH ARMS GREEN at `06d0c39`
(fmt 0 findings across 96 roots; clippy 0 findings over the main
workspace under `-D warnings` + build-std) — no debt round spawned.
Session = subagent of the master's wave-in; repo-synthos lease held by
the orchestrator, fishtank NOT needed.)**

- **The gate (`e9131cb`):** `.githooks/pre-commit` — fmt arm ALWAYS
  (`./scripts/fmt-all.sh --check`, ~6s, the CI script verbatim); clippy
  arm when `*.rs`/`Cargo.toml`/`Cargo.lock` staged — ci.yml's exact
  three steps (polymer-link prebuild → example-ELF prebuild → `cargo
  clippy --workspace --no-deps -- -D warnings` under build-std);
  actionlint arm for staged workflow yml. Kani (both `verification.yml`
  jobs — the catalyst arm fishtank-authoritative), TLA+, unit tests,
  Build&Boot, the verification-debt gate: documented in the hook header
  as CI/fishtank-class, NEVER mirrored, NEVER run — the laptop Kani/
  cbmc ban is org law. Fail-closed throughout: missing tool → install
  one-liner + block; `--no-verify` forbidden for agent commits. Setup
  once per clone: `git config core.hooksPath .githooks` (CLAUDE.md +
  docs/content/docs/development/building.md teach it).
- **The ambient-cargo trap (found live at wiring, the org #9 class):**
  `/usr/bin/cargo` (Fedora 1.100.0) precedes the rustup shim on this
  laptop and IGNORES rust-toolchain.toml — under it the examples
  prebuild reds E0463 (no build-std, wrong toolchain) while
  polymer-link silently builds unpinned. The hook prepends the rustup
  shim dir to PATH so every nested cargo resolves its per-root pin
  exactly like CI; the first ambient-cargo measurements were discarded
  and re-run under the pins.
- **The debt pass (laptop-legal, on evidence):** the clippy job's steps
  are plain cargo builds — no Kani/cbmc (the absolute laptop ban is
  untouched) — measured ~15s warm, 13-14G RAM available throughout;
  fishtank NOT claimed (no stacking on the concurrent noren gate push).
  fmt 0 / clippy 0 at `06d0c39` — the prior org #10 class-1 fmt round
  holds; nothing to clear, nothing to record as debt.
- **Negative controls (all fired, all torn down, zero tree residue):**
  (a) unformatted `.rs` mod-declared in interfaces → commit BLOCKED by
  the fmt arm with the script's diff; (b) fmt-clean `.rs` carrying
  `clippy::approx_constant` → BLOCKED by the clippy arm (the arm ran
  the full ci.yml sequence: polymer-link + example-ELF prebuilds +
  clippy) — and the fmt arm caught the control's own mod-line placement
  first (`reorder_modules`): the gate is stricter than its author, as
  it should be; (c) workflow yml missing `runs-on` → BLOCKED by
  actionlint; (d) the real commits then landed clean through the hook
  (`e9131cb` + this one). Teardown per the ruling: `git rm --cached` +
  rm. `scripts/run-kani.sh` — the prior session's foreign mid-edit file
  — untouched throughout, carried by NO commit.

---

**STATUS 2027-01-01c (main `3145064` — THE #12 ROUND: the shadowing-defect
sweep — the pattern class EXTINCT across every first-party crate (20
carriers: 13 live dead-shrinks fixed, 3 census overcounts recorded-negative,
5 beyond-census carriers found and deleted); the ramfs vacuous-pass fix
PROVEN — the 7.8G sweep-killer harness verifies in 2.2s under the SAME 4G
watchdog; the runner now fails closed (an unrun harness is a RED, never a
silent skip); the never-ran 154 harnesses ALL carry verdicts now. Session =
subagent of the master, repo-synthos + fishtank-cpu leased).**

- **The sweep (17 commits, `30ce8c6`..`05eb2ec`):** the `#[cfg(kani)] mod
  consts` + `use consts::*` + verus!-redeclaration pattern — the #11 root
  cause — eliminated with the cfg-pair-INSIDE-verus! shape (`b8c2d33`).
  13 live dead-shrinks fixed: compartment, compositor, frame_metadata,
  heap_allocator, io_capabilities, ramfs, rt_model, service_graph,
  service_registry, shared_memory, size_class_allocator, spawn, typed_pool.
  Recorded-negative: interrupts (both cfg arms identical — no shrink ever
  existed), tensor + operators_i8 (the cfg pair already lived inside
  verus! — the shrink was live; dead outer arms deleted). Beyond the
  census, found and deleted: console, ctp_protocol, input_routing, vma,
  verus-verified/rt_model (value-neutral carriers). One masked defect the
  restoration exposed, exactly as designed: Compartment::new's pools
  literal was arity-hardcoded to the production bound and only compiled
  under Kani because the dead shrink made Kani see the same 4 — fixed
  mode-generically (TypedPool gains the crate-standard derive(Clone, Copy)).
- **The ramfs proof (the watchdog class, resolved at the root):**
  verify_fd_capacity_bounded: 653k symex steps / 20,389 VCCs / 7.8G RSS →
  watchdog kill → whole-arm death → 154 silently-unrun harnesses in both
  authoritative #7 sweeps — now 8,844 steps / 757 VCCs / VERIFICATION
  SUCCESSFUL in 2.2s wall, same --default-unwind 10 pin, same 4G watchdog
  (source-built Kani 0.69 / CBMC 6.11).
- **The gates (fishtank `pmt-20270101-1230-sweep12.log` + the tail/giant
  re-runs, tree `05eb2ec`; CI run 53131923722 mirrors it exactly):**
  catalyst-verified 305 verdicts (303 S / 2 F — activations_totality
  stable-F, pixel_offset the #11-proven CBMC divergence, 45m-belt-deferred;
  CI's 15m belt also defers fake_quant) — the arm COMPLETED for the first
  time under 0.69. Flip-check vs the LEG 2 baseline: 185 re-run, ZERO
  missing, 6 flips ALL F→S and attributed (irq_forward ×5 = `b8c2d33`;
  compositor::verify_damage_accumulate_bounded = the fat 64-rect model —
  a standing F the shadowing defect had authored). The never-ran cv tail:
  120 first-ever verdicts, 0 F. libdatapath: the 211-verdict common set
  verdict-IDENTICAL to LEG 2; the tail re-ran 33 first-ever verdicts
  (27 S / 6 F — vlan 4 + vxlan 2 first-contact findings, recorded);
  the arm-killing router giant (verify_propagated_instances_agree_and_
  isolate) VERIFIED SUCCESSFUL at 64G headroom (~17 min, 6.18M steps,
  440k VCCs) — a structural giant like MPR, the property holds; both
  prior deaths were watchdog caps, not the harness. The honest never-ran
  census: 154 harnesses (120 cv + 34 libdatapath), not ~235 — the old
  estimate counted all 83 router harnesses when 82 had run. Standing F
  after the round: 40 (cv 2 + libdatapath 38) — 6 resolved, 6 newly
  discovered, fail-closed both ways.
- **The runner (vacuous-pass class, closed — `0312aba` + `f291b1c`):**
  batch arms capture the real rc and classify SWEEP-ARM-RED (no-run /
  mid-arm death / completed-with-failures); the sweep exits non-zero on
  any RED — LEG 2's runner log proves the old shape: rc=0 with two
  watchdog kills in it. KANI_PER_HARNESS=1: per-harness run_capped groups
  + a discovered==classified coverage assertion (measured ~31
  min/invocation — the kani-compiler pass dominates; the tail-re-run tool,
  not the full-arm vehicle). Package-config self-heal (the orphaned-backup
  finding); harness-stubs dropped from the default list (no Cargo.toml);
  CI's Check step runs always() and requires the SWEEP-GREEN completion
  line. CI at the tip: tier-0 changed-file gate, debt gate, unit tests,
  Build&Boot, docs — ALL GREEN; the kani-verification job red-standing,
  now NAMING its arms. CLAUDE.md + kani-proofs.md now teach the
  cfg-pair-inside-verus! rule (`3145064`).

---

**STATUS 2027-01-01b (main `b8c2d33` — THE #11 ROUND: the 7 new
proof-debt harnesses triaged. The irq_forward family hypothesis HELD —
one root cause, proven, fixed, 5/5 F→S. The framebuffer one
reclassified toolchain-bound with proof (not slow debt — a CBMC
conversion divergence). fake_quant confirmed reference-green/CI-budget.
The triage's systemic find: the shadowing defect is repo-wide and the
sweep watchdog silently drops ~235 harnesses — filed as #12; session =
subagent of the master, repo-synthos + fishtank-cpu leased).**

- **The irq_forward family (5 of 7) — ONE root cause, CONFIRMED,
  FIXED, all 5 landed.** Every failing block (CI run 53077315552 +
  fishtank `pmt-20270101-051221-fourpkg.log` agree) shows the same
  signature: `unwinding assertion loop 0` FAILED + ~130-210
  UNDETERMINED downstream checks. Mechanism: the `#[cfg(kani)] mod
  consts` shrink (`MAX_IRQ_FORWARDS = 4`) was **dead code** — `use
  consts::*` is a glob import and the `verus!` block's `pub const
  MAX_IRQ_FORWARDS = 16` shadows it at module scope, so Kani built
  16-entry tables whose scan loops ran 16 iterations into the
  pinned `--default-unwind 10`. Fix (`b8c2d33`): the bound is a cfg
  pair INSIDE `verus!` (16 production/Verus, 4 Kani; Verus never
  sets cfg(kani), Kani never runs Verus — each mode sees one
  definition), outer dead consts + glob import deleted. Flip check
  (Kani 0.69.0 source build / CBMC 6.11.0, fishtank,
  `--default-unwind 10`): all five S at 0.025-0.052s, zero `Not
  unwinding` lines (`/tmp/opencode/irq-flip.log` on fishtank); the
  CI tier-0 job GREEN on the landed commit (run 53128543030: the
  changed-file universe 9 verified / 1 loudly deferred, debt gate +
  unit tests green).
- **framebuffer::verify_pixel_offset_within_fb — RECLASSIFIED
  toolchain-bound, not proof debt.** The property is proven
  (slack = stride*(height−y) − 4x ≥ 4 > 3); all six peripheral
  overflow checks verify UNSAT in ms under the same toolchain; the
  only CBMC-reported violation (via `--stop-on-fail`) is the
  by-design non-blocking reachability meta-check (Kani's coverage
  `assert(false)`, `codegen_reachability_check`), on a fully-valid
  path (x=2047, y=2047, stride=8192, w=2048, h=2048 — the corner
  where the assert holds by margin 1). The assert's
  product-vs-product relation spins CBMC's conversion pipeline
  BEFORE any solver call — 6.8 AND 6.11, slice-formula on/off,
  object-bits 16/8; a slack-subtraction restructure was probed and
  also spins (probe reverted, not landed); the sibling
  no_overflow (product-vs-CONSTANT) verifies in 0.005s.
  Unrunnable-by-construction at ANY budget → joined
  `TIER0_DEFERRED` with the measured reason (`b8c2d33`, the
  asm-barrier entry pattern). Evidence: `/tmp/opencode/fb-*` on
  fishtank.
- **operators::verify_fake_quant_roundtrip — reference-green,
  CI-budget class.** Re-verified same-session on fishtank (Kani
  0.69.0 source build / CBMC 6.11.0, `--default-unwind 10`):
  **VERIFICATION SUCCESSFUL at 615.571s solver time**
  (`/tmp/opencode/fq-rerun.log`; LEG 2's uncontended 503s — the
  same profile, nice-10 under parallel load). The CI 15m
  `KANI_HARNESS_TIMEOUT` deferral is the honest disposition for the
  2-core runner; the harness already shapes its ranges for
  solvability (its own comment records why). Not proof debt.
- **The systemic find (filed as #12):** the same verus!-const
  shadowing lives in 16 more catalyst-verified modules — ramfs is
  the proven second victim, and its dead-shrunk fat model
  (128/16/256 vs the intended 4/4/4) blows the 4G `run_capped`
  watchdog, which kills the WHOLE catalyst-verified sweep arm
  mid-ramfs: **~120 catalyst-verified + ~115 libdatapath harnesses
  never ran in both the fishtank LEG 2 and CI run 53077315552**
  (module-order tail; both artifacts show the identical watchdog
  lines). An unrun harness is a vacuous pass — the sweep's green
  counts overstate coverage until #12's round. Hygiene note filed
  with it: the kill-path self-heal covers only the ROOT
  `.cargo/config.toml`; a package-level config can orphan.
- **Standing red after this round:** the CI sweep stays red by the
  34 code-bound F + the two env-gated deferrals (fb, fake_quant) —
  **36 F, down from 41**; the flips are the round's delta. #6
  (asm-barrier, now 8 libsynthos harnesses) is a different class:
  none of the 7 crosses real asm.
- **Board state**: #11 closed (this round, 5 fixed + 1 reclassified
  + 1 confirmed, all with evidence); #12 filed and queued (the
  pattern-wide shrink restoration + sweep isolation); #6 unchanged.

---

**STATUS 2027-01-01 (main `73e236b` — THE #7 ROUND: the Kani version
move executed, the standing Tier-0 X red cleared, six infra-class
defects found and fixed on the way, the deferred fishtank battery
paid; session = subagent of the master, repo-synthos + fishtank-cpu
leased — the battery yielded once to the R8 sibling and re-ran from
the warm cache).**

The wall this issue carried: kani-verifier@0.67's bundled analysis
toolchain (rustc 1.93-nightly) trips cargo's build-time MSRV check on
`x86_64@0.16.0-rc.0` (rust-version 1.98, catalyst's dep since the
090 refresh `dd4ed6b`) — every catalyst-compiling push redded the
tier-0 job at the compile since `e0f1442` (three occurrences, two
tips verified identical). The fix per the issue's own framing: **the
Kani version move, 0.67.0 → 0.69.0 in BOTH verification.yml jobs**
(`2801036`) — 0.69's bundled beta-2026-12-22 (the first Rust 1.102
beta) clears the 1.98 floor by construction (upstream hera-core hit
the identical wall and resolved the same way). The x86_64 pin-back
path was REFUSED with the judgment recorded: neither cheaper (it
reverts the 090 refresh's paging.rs API migrations — Tier-0
surfaces) nor gate-equivalent (un-does the Step-trait debt class;
diverges the tree from the basis the fishtank Tier-2 recipe
verified). 0.69 is what the apparatus is already calibrated against
— the skip-list VT measurements, the -j3/80G recipe, the 091
--harness-timeout validation. The org-wide "0.67 stays" ruling was
the alignment round's scoping decision, deferring to this repo's own
090-ladder record; the tempura probe that gated org-wide alignment
ran green (0.69+1.101.0 accepted end-to-end) — tempura keeps its
own pin, its trio walls are its tracked debt.

- **The six findings (the wall had walls — each found live, each
  fixed forward):** (1) the MSRV wall itself; (2) **the cache
  clobber** — the workflow installed Kani BEFORE the cache restore,
  and the cache (keyed on Cargo.lock, unchanged by the version move)
  carries `~/.cargo/bin`: the first run swept under the restored
  0.67 with a 0.69 pin (its own artifact said "Kani Rust Verifier
  0.67.0" — the flip-check against the baseline was thereby
  0.67-vs-0.67 and is RETRACTED); (3) **the registry-less cache** —
  `~/.cargo/bin` is cached without cargo's install registry, so a
  restored binary makes `cargo install` fail closed (101) or a
  same-key restore silently win — final shape (`94eb180`): restore
  FIRST, then `cargo install --locked --force` — the pin
  structurally always wins, the key carries the pin for warmth, the
  check step asserts the version line and run-kani.sh REFUSES on
  mismatch (was warn+proceed); (4) **the runner log-pipe wedge** —
  two CI sweeps froze mid-run at the same harness region with no
  CBMC-timeout marker while the same harness verified in 0.14 s on
  fishtank (the probe's arm-2) — the sweep now writes the artifact
  file directly (`73e236b`), and `KANI_HARNESS_TIMEOUT` (`ba3c959`,
  env-gated, unset = the historical behavior; fishtank's
  authoritative sweeps stay uncapped — MPR runs 57m) is the belt for
  genuine solve walls; (5) **the beta borrowck divergence** — the
  probe found beta-1.102 rejects `task_slot`'s 'static-escaped slice
  borrows (E0499 x2, serial.rs:258/:266) that the pinned
  nightly-1.103 accepts; fixed via as_mut_ptr escapes (`68b10fa`),
  gated by the probe's rerun + the CI compile; (6) **the discovery
  delta** — 0.19 discovers +92 catalyst-verified harnesses the 0.67
  arm never ran (0.68+'s autoharness work): new coverage, not flips.

- **The central gate MET**: the tier-0 job **GREEN on a
  catalyst-compiling push — the FIRST EVER in CI** (run 53077315552
  at `73e236b`: serial.rs's changed-file universe, 4 harness flags →
  5 verified 0 failures under "Kani Rust Verifier 0.69.0"). **The
  standing red is cleared.** Multi--harness accumulation CONFIRMED
  on the crates.io 0.19. The skip-list mode RETAINED
  (`KANI_COMPAT=0.67`, the selector name historical): the 090-ladder
  retirement idea is refused by arithmetic — the 45m job cannot host
  dynamic-timeout deferral of the 19 measured giants (19 x 10m busts
  the budget); the static list defers at zero cost. CI sweeps the
  four CI-scale packages (`KANI_SWEEP_PKGS`); the catalyst arm
  cannot run on a 16G/2-core runner (MPR peaks 31.9G) —
  fishtank-authoritative, per-commit deltas via the tier-0 gate.

- **The flip-checks — ZERO flips anywhere it counts:** vs the
  standing 286 S / 34 F baseline (0.67-recorded), the crates.io-0.19
  CI sweep reproduced all 320 common verdicts IDENTICALLY
  (name-for-name; the 34-F class is now proven CODE-BOUND across
  three toolchains: 1.93-nightly/CBMC 6.8, beta-1.102/CBMC 6.11,
  nightly-1.103/CBMC 6.11). CI totals: 371 S / 41 F (39 proven F +
  2 15m-cap timeout deferrals). The +92 new catalyst-verified
  harnesses: 83 S / 7 new F / 2 timeout-class — **the 7 are NEW
  PROOF DEBT** (framebuffer::verify_pixel_offset_within_fb,
  irq_forward x5, operators::verify_fake_quant_roundtrip), recorded
  on the board (issue #11). The fishtank like-for-like (LEG 2,
  source-build 0.19): the SAME 412-harness population, ONE delta —
  fake_quant_roundtrip, CI's timeout artifact, genuinely green on
  fishtank.

- **The fishtank payment (the deferred battery, -j3/80G recipe,
  source-build 0.19, tip `73e236b`):** **LEG 1 — catalyst 492 S /
  0 F** ("Complete - 492 successfully verified harnesses, 0
  failures, 492 total"; 4h41m; MPR green at 1,876.7s under -j3
  contention; the arc-sweep common set: ZERO flips; the +101
  population growth = 0.19's broader discovery) — **the three
  accumulated rounds (the boot-chain CI fixes, the TLA re-model,
  the #10 debug-spin fix) and the E0499 fix all verify green; the
  payment is paid.** LEG 2 — the four packages 372 S / 40 F (the
  like-for-like above). LEG 3 — libsynthos full set (never before
  swept, no baseline existed): 36 S / 8 F — the 8 are the
  syscall::invoke asm-barrier class (the 2 known from #6 plus 6
  newly-observed admission-family harnesses; the #6 extraction fix
  owns them — recorded there). The rc=143 exit-path tripwire DID
  NOT FIRE under 0.19 (the LEG-3 arm completed with a clean
  propagate-the-real-rc exit — the `local`-at-top-level and
  set-e-restore-skip bugs found in its 0.67-era forensics are fixed,
  `2801036`).

- **The rc=143 secondary wall (#7's own), dispositioned:** the
  51861888484 artifact decode shows the libsynthos batch COMPLETED
  green (2/2, "Complete" line) and the 143 hit the EXIT path; no
  watchdog line; verdicts stood. TERM source unexplained, bounded to
  the 0.67-era wrapper stack — CLOSED WITH THE VERSION (0.67 is out
  of CI entirely); the 0.19 runs are the tripwire.

- **The lease incident (recorded for the protocol's ledger):** my
  fishtank-cpu claim was externally released THREE times mid-run
  (~03:54, ~05:39, ~06:21 — a reaper pattern, claims live and
  freshly touched each time); the R8 sibling claimed at 03:56 while
  LEG 1 was 5 minutes in; I yielded on the touch-failure signal
  (STOP-SWEEP → LEG 1 exited cleanly with 112 partials preserved →
  the chain + the orphaned LEG-2 driver tree killed BY PID; R8's
  export untouched) and re-ran the full battery from the warm cache
  when the box freed. The touch-failure = yield-trigger discipline
  held; the reaper behavior goes to the master's claim-hygiene
  review.

- **The gates:** fmt/clippy/deny/unit/debt/boot all green at
  `73e236b` (the E0499 fix passes clippy -D warnings); the
  kani-verification job carries the standing F-class red (the 34
  code-bound + the 7 new debt + 2 timeout-class deferrals) — the
  honest red, now under the version the whole apparatus uses.

Round record: this entry; issue #7 closed with the numbers and the
six walls' dispositions; issue #11 filed for the new proof debt;
issue #6's scope extended by the 6 new asm-barrier observations
(recorded in the #7 close).

**STATUS 2026-12-31 (main `41c1ba5` — THE #10 FIX ROUND: the debug-log
spin bug the re-model found, executed; session = subagent of the master,
repo-synthos leased; witness flipped red→green, standing verdicts
reproduced; issue #10 closed with the before/after).**

The pre-gate page-fault diagnostic no longer spins — the fix the
PageFaultLocking model demanded, proven by the witness cfg's violation
clearing.

- **The fix**: interrupts.rs:607-642 (the `#[cfg(feature = "debug-log")]`
  diagnostic) now reads `per_cpu::current_pid()` (GS:[32]) instead of
  `scheduler::try_current()`. The old call SPINS on the SCHEDULER lock
  and ran BEFORE the from_user gate, so premise P1 did not hold at that
  site: a kernel fault interrupting a SCHEDULER holder spun against a
  lock its frozen (IF=0) holder could never release — a silent hang
  instead of the designed panic (interrupts.rs:745-751), debug-log builds
  only. The per-CPU slot is per-CPU-owned state maintained at the single
  switch-in funnel (perform_context_switch, scheduler.rs:2714); the
  scheduler mutex protects the struct, not this CPU's slot, so a plain
  read cannot face a frozen holder. `try_current()` is REMOVED (its
  single caller was this site; the SYNTHOS-078 doc comment that
  misnamed a spin "try" went with it). Release path untouched: the
  post-gate spins and their P1/P2/P3 argument are unchanged.
- **The model follows the code**: PageFaultLocking.tla's PFDebug/
  PFDebugRel steps are lock-free no-ops now (PlusCal regenerated with
  pcal.trans); FrozenSpinHazard's PFDebug disjunct went WITH the spin
  (being at that label while the frozen holder owns SCHEDULER is safe —
  pf needs no lock there); all shifted line citations re-anchored
  (kernel + model + LOCK_ORDER.md). DebugLog stays the build selector
  of record; the cfg-level switch now selects between lock-protocol-
  identical builds — that identity IS the fix's semantic content.
- **THE WITNESS FLIPPED**: PageFaultLocking-debug-negative.cfg
  (Unguarded=FALSE, DebugLog=TRUE, INVARIANT NoFrozenHolderSpin —
  constants and invariant UNTOUCHED) ran red pre-fix (VIOLATED at
  PFDebug, 431/232 states, 130 queued, depth 6 — the #9 record) and now
  runs GREEN: "Model checking completed. No error has been found."
  5,930 generated / 2,233 distinct / 0 queued / depth 29 — IDENTICAL
  counts to the release-path green cfg: with the diagnostic lock-free,
  the debug-log build explores the same lock-protocol state space as
  the release build. The cfg is now the standing regression tripwire
  for the debug path (re-adding a lock there reddens it at that site).
- **Standing verdicts reproduced (both TLC builds in play — the laptop
  2026.11.06 jar and the CI-pinned v1.8.0-tag asset, which upstream
  re-cut today: rev 52a6ba2 → 7695719, drift recorded)**: green cfg
  No-error 5,930/2,233/29 with PFTerminates proven (bit-identical to
  the #9 record); Unguarded negative control STILL VIOLATES
  NoFrozenHolderSpin at PFSchedAcq (8-state trace: frozen main holding
  SCHEDULER, pf_active="kernel" — the same witness state as the #9
  battery; search-depth/at-detection stats drift with exploration
  order, the violation site and shape do not). P1 is load-bearing; the
  check bites. Logs: target/tla-battery/pfl-010/.
- **Rust gates**: `cargo build --workspace` green; the changed surface
  builds (`cargo build -p catalyst --features debug-log`); host unit
  tests green (50 catalyst tests, all crates pass); fmt-all 96 roots
  clean; clippy -D warnings clean. No numerics touched — a pure
  locking-surface fix.
- **Docs**: LOCK_ORDER.md's defect row → FIXED row (with the flip
  witness), the try_current historical note closed out, the P2
  citation re-anchored to the surviving claim, tla-specs.md's
  PageFaultLocking row carries the flip; zola build green (30 pages,
  0 orphan). CI at the new tip: fmt/clippy/unit-tests/verification-
  debt/build-test green, tier-0 changed-file harnesses green (the
  scheduler.rs harnesses ran against the deletion); the standing Kani
  34-F and TLA IPCProtocol-6h classes unchanged (recorded standing,
  not caused by this diff).

---

**STATUS 2026-12-31 (main `79999f6` — THE PAGEFAULTLOCKING RE-MODEL ROUND:
issue #9 executed under the owner's 2026-12-31 ruling KERNEL IS TRUTH;
session = subagent of the master, repo-synthos leased, round commits
`79999f6` + the record commit; kernel-fix follow-up filed as synthos#10).**

The spec now models the SYNTHOS-078 kernel, and the proof decided.

- **The re-model (`79999f6`)**: the old PageFaultLocking.tla modeled the
  OPP-4-era protocol (try_current() try_lock, skip-on-contention, the
  sticky `deadlocked` flag) while the kernel spins — interrupts.rs:641
  `scheduler::current()`, vma.rs:186 `find_vma` `.lock()`. The new PlusCal
  (regenerated with pcal.trans) models the code, with line citations at
  every site: the FREEZE (the handler runs IF=0 on IST1, so the
  interrupted context cannot take steps — PFFire captures the interrupted
  identity in pf_active, every main action is freeze-guarded; the old
  model's free interleaving masked exactly the self-deadlock hazard a
  spinning handler re-introduces), the full user-fault chain (debug
  diagnostic → gate → current() → find_vma → allocate_frame →
  CatalystFrameAllocator→allocate_pt_frame → record_mapped_page →
  IRET/kill/panic), and the code's recorded safety argument as explicit
  premises: P1 the from_user gate (CHECKED: UserModeHoldsNoLocks), P2
  leaf sections (CHECKED: PFTerminates), P3 handler-holds-nothing
  (CHECKED: PfAcquiresLockFree).
- **Two model bugs the harness caught before anything landed** (the
  negative-control discipline working as designed): (a) the witness
  invariant's PFDebug disjunct needed its DebugLog conjunct — with the
  diagnostic compiled out that label is a pass-through no-op, not a spin;
  (b) TLC's first liveness run found the FLICKER-STARVATION LASSO: a
  sibling CPU release-and-reacquiring a spun lock forever keeps the
  handler's action only intermittently enabled, which weak fairness
  (PlusCal's `fair process` default) does NOT exclude — spin semantics
  ("keeps re-testing until it wins") is STRONG fairness. SpecSF (WF for
  main/othercpu, SF for the handler) is the derived spec of record; the
  fair-arbitration assumption is now explicit alongside P2.
- **THE PROOF'S ANSWER**: PageFaultLocking.cfg (the audited kernel,
  Unguarded=FALSE, DebugLog=FALSE) — "Model checking completed. No error
  has been found." **5,930 generated / 2,233 distinct / 0 left on queue,
  depth 29; no structural deadlock; PFTerminates PROVEN. THE RELEASE
  PATH STANDS**, within P1+P2+P3+fair-spin. Verified on BOTH TLC builds
  in play (the CI-pinned v1.8.0-tag jar 2026.12.27 rev 52a6ba2 and the
  laptop's 2026.11.06 rev c058b21 — identical verdict and counts;
  logs in target/tla-battery/pfl-078/).
- **The real finding (synthos#10)**: PageFaultLocking-debug-negative.cfg
  (DebugLog=TRUE) VIOLATES NoFrozenHolderSpin at PFDebug — the debug-log
  diagnostic (interrupts.rs:607-621) spins on try_current() BEFORE the
  from_user gate, so a kernel fault interrupting a SCHEDULER holder
  HANGS the machine instead of reaching the designed panic (P1 does not
  hold at that site; release/default builds unaffected). Premise
  bisected, trace recorded, kernel fix filed as synthos#10 (candidate:
  read the per-CPU current slot lock-free — the lock protects the
  struct, not this CPU's slot).
- **Non-vacuity proven**: PageFaultLocking-negative.cfg (Unguarded=TRUE,
  the SYNTHOS-087 premise-deletion idiom) VIOLATES NoFrozenHolderSpin
  (frozen main holding SCHEDULER, pf spinning at PFSchedAcq, depth 10) —
  P1 is load-bearing and the green verdict is earned, not vacuous.
- **LOCK_ORDER.md refreshed**: the interrupt-safety table now carries
  the SYNTHOS-078 reality (the spin rows + premises; the timer's
  try_lock+PENDING_TICKS intact at scheduler.rs:2495;
  try_drain_irq_wakeups' real try_lock at scheduler.rs:1716; the
  try_current() name is historical — it spins now), the stale OPP-4
  "try_lock (both)" row marked historical, OPP-5's residual
  ("RISK: if interrupted while held") DECIDED under the spin semantics
  (P1+P2: a user fault cannot interrupt this CPU's holder; a cross-CPU
  holder releases in bounded time), and the nesting-map demand_page()
  line corrected to the code's five SEQUENTIAL leaf acquisitions —
  map_page_current_cr3 takes NO PAGE_TABLE mutex (paging.rs:717 walks
  the active CR3).
- **Battery**: diff-scoped — the other five battery specs untouched;
  spot-checks reproduce the 2026-12-30 standing verdicts exactly
  (SMPStartup 86/50, TLBShootdown 39/34, SyscallSemantics 5,360/432,
  SharedMemory 88,016/8,191 — MemoryCapability cited from the standing
  record, 9,215,606/126,961); zola build green (30 pages, 0 orphan;
  the tla-specs.md PageFaultLocking row updated to the actual checked
  properties). CI at `79999f6`: the new negative cfgs sit
  alphabetically after IPCProtocol's standing 6h cancel — CI-masked
  like every PageFaultLocking cfg; the battery of record remains the
  coverage until that class is fixed (the Kani 34-F standing class
  likewise untouched — no Rust code changed this round).

---

**STATUS 2026-12-30 (main `3aade3f` — THE VERIFICATION-INFRASTRUCTURE
REPAIR ROUND: the three org #10 arc-sweep findings executed; session =
subagent of the master, repo-synthos leased, round citation org #10
issuecomment-8211636784).**

The arc-sweep surfaced three infrastructure defects; this round fixes
all three (five commits, `0dd1ed4` → `3aade3f`).

- **The boot needs-gate fix (`0dd1ed4`)**: build-test carried
  `needs: [kani-verification, tla-verification, unit-tests]` — with the
  Kani job red-standing (the 34) and TLA+ cancelled-standing
  (IPCProtocol 6h), the gate silently skipped the boot job at every
  recent tip (fail-open: weeks of lost evidence; the sweep's fishtank
  run was the only boot proof at `fda3379`). The needs gate is REMOVED
  — boot verdicts now stand on their own; a red Kani still reds its
  own job and the run. **Gate evidence: the forced run 52706317486
  shows both jobs' independent verdicts — Kani `completed failure`
  (the standing 34, unchanged) + Build & Boot `completed` (executed).**
  Executing the job for the first time in its life EXPOSED three more
  latent defects, each fixed:
  1. the MNIST step was a PLAIN multi-line scalar (the block-scalar
     `|` missing) — YAML folded the script into one line, "syntax
     error near unexpected token `then`", exit 2, never ran anything
     (`c0d3509`);
  2. the boot-tests step was a VACUOUS PASS — `script | tee` under
     bash -e (no pipefail) reported TEE's exit code: the step
     concluded success while boot-test.log showed "✗ TEST FAILED
     (wrong exit code)" — `set -o pipefail` now (`3aade3f`);
  3. the runner's QEMU died instantly (exit 1, zero serial bytes): the
     egl-headless selection trusted `-display help` (which lists the
     backend whenever QEMU was COMPILED with EGL, runner or not). The
     probe now requires a throwaway `-machine none` instance to
     SURVIVE its 2s timeout (rc=124): real EGL hosts keep
     virtio-gpu-gl; bare runners take the script's existing 2D
     fallback (`3aade3f`). Same commit: the unguarded
     `cp … /tmp/opencode/…` operator-convenience sites (absent dir on
     runners = fatal under set -e, destroyed the failure evidence AND
     would have failed a passing boot) are best-effort now;
     test-mnist.sh's `mktemp -d /tmp/opencode/...` (dead at line 47
     on runners) creates-or-falls-back. The runner's REAL boot
     verdict lands in the run at `3aade3f`.
- **The Kani recipe refresh (`5c746ac`)**: -j3/64G no longer fits the
  harness population — the sweep watched it die at a 67,495,144 KB =
  64.37 GiB (67.5 GB decimal) aggregate peak, 1h58m in at 391
  verdicts, because MPR's 31.9G rejoin (SYNTHOS-093) postdates the
  58.3G-peak sweep-070p5 measurement (Epic U's RSS trace
  `arc-sweep-20261230-rss.tsv` on fishtank). The tier wrappers
  (kani-tier1.sh, kani-tier2.sh) default `KANI_MEM_LIMIT` to **80G**
  now; docs/VERIFICATION_TIERS.md carries the re-measurement in the
  recipe section, the jobs/budget section, the A/B table (new
  arc-sweep row) and the memory-finding bullets; testing.md updated;
  **-j2/64G documented as the smaller-host alternative**; the stale
  "default 8" header comments corrected (the wrappers default 3). CI
  arms unaffected by construction: kani-verification is serial
  run-kani.sh (4G per-invocation, 16G runner), tier-0 is serial
  12G with MPR skip-listed (the 31.9G giant never reaches it). The
  recipe moves the budget, not any verdict (parallelism is
  verdict-neutral per the sweep-070p reconciliation); the standing
  34-F class is untouched.
- **The TLA six-spec triage (`ac6d3d4`)** — every disposition
  reproduced, attributed, fixed or recorded (the sweep's failures in
  `~/synthos-sweep-logs/tla-arc-sweep-20261230/` on fishtank):
  - **MemoryCapability** (deadlock): the quiescent state is the
    StateConstraint boundary (MaxCapabilities caps a monotone
    population; every growth successor pruned once all capabilities
    are revoked) — a modeling boundary, not a protocol deadlock. Also
    fixed a coverage bug: Next hardcoded `start \in 0..4` while
    MaxAddress=6 (regions 5-6 permanently unallocatable). Idle
    stutter + full-space quantifier + RootCapabilitiesIsolated wired
    (defined-but-unchecked = vacuous). **126,961 distinct states,
    complete, no error.**
  - **PageFaultLocking** (deadlock): SPEC BUG — PFSchedGot's
    deadlocked branch jumped to PFLoop WITHOUT releasing sched_lock;
    the next PFSchedCheck blocked on pf's own leaked lock while main
    waited for the same lock (the sweep's trace state). PlusCal fixed
    + regenerated with pcal.trans; the empty template cfg now wires
    TypeOK + LockHoldersConsistent (the sweep's run checked NOTHING
    but the deadlock); SPECIFICATION Spec with WF fairness GREEN
    (the post-hazard spin releases every pass post-fix). NoDeadlock
    stays unwired BY DESIGN — the flag is the spec's OPP-4-era hazard
    demonstration (reachable by construction). **194 states.**
    Recorded: the spec models the OPP-4-ERA path; the kernel now spins
    (SYNTHOS-078, interrupts.rs:641 — LOCK_ORDER.md's "try_lock
    (both)" interrupt table is stale vs the code, vma.rs:186 `.lock()`
    included); verified NO ABBA in the current demand_page
    (allocate_frame's guard releases before map_page_current_cr3 —
    LOCK_ORDER.md's nesting-map line reads nested but is sequential).
    The current-kernel re-model is the follow-up (issue #9).
  - **SharedMemory** (deadlock): bounded-lifecycle exhaustion —
    handles are never reused (monotone nextHandle), so the
    all-destroyed state has no successors. Idle stutter + a
    StateConstraint bounding refcount (it counts attach EVENTS —
    verified against catalyst-verified/shared_memory.rs attach() and
    shm_server handle_attach; re-attach is legal, so the unbounded
    loop ranged 0..255 and exploded to 74M+ states/850s-timeout) +
    MaxHandles 4→2. **8,191 states.**
  - **SMPStartup** (deadlock): designed terminals — BSPTimeout is the
    bounded-timeout outcome BSPTerminates NAMES; "done" is terminal
    too. Halted stutter marks both (timeout absorbing: no retry
    modeled). **50 states.**
  - **SyscallSemantics** (non-enumerable `\IN`): rcx/r11/rax assigned
    from Nat in Init/UserExecution/SyscallProcess. Bounded witness
    domains + three LATENT bugs the non-enumerable Init had masked:
    (a) `2^63`/`2^47` overflow in the canonical-address predicates,
    (b) **TLC's integer ceiling is 2^31-1 on every build in play**
    (probed: fishtank's 2.20 rev 30ec586, the laptop's 2026.11.06,
    and the v1.8.0-tag jar the CI URL serves TODAY — 2026.12.27 rev
    52a6ba2; 2^31-1 accepted, 2^31 "TLC can't handle a number this
    big" — 64-bit address arithmetic is inexpressible; specs must
    abstract), (c) ValidSyscallNum was vacuous (rax bounded BY
    MAX_SYSCALL_NUM; the rejection path unreachable — now one witness
    beyond the bound). Cfg constants bounded per the house Kani
    reduced-bounds pattern (the original 255/4096/65536 never ran;
    the first complete run generated 1.16B states). **432 states.**
  - **TLBShootdown** (TLC exception): `ptVersion' = ptVersion + 1` was
    the only unbounded state — 770M states, 30min, dead on TLC's
    65535-state behavior limit. MaxPtVersion=3 bounds the rounds
    (round-independent protocol) + RoundsExhausted terminal stutter
    (narrow guard — any OTHER quiescent state remains a real finding)
    + ShootdownEnsuresCoherence wired. **34 states.**
  - **Battery** (the CI-pinned v1.8.0-tag jar, 8 workers, complete
    exploration, "Model checking completed. No error has been found."
    ×6): MemoryCapability 9,215,606 gen / 126,961 distinct;
    PageFaultLocking 426/194; SharedMemory 88,016/8,191; SMPStartup
    86/50; SyscallSemantics 5,360/432; TLBShootdown 39/34 — zero
    states left on queue in every run. The six remain CI-masked
    behind IPCProtocol's standing 6h cancel (alphabetical loop order)
    — the battery is the coverage of record until that class is
    fixed.
- **Standing toolchain finding**: the `v1.8.0` release URL serves a
  MOVING build (2026.12.27 rev 52a6ba2 today vs the sweep's 2.20 rev
  30ec586 from the same URL family) — CI's TLA toolchain is not
  pinned to bytes; reproducibility requires a content-pinned jar.

Battery: per commit — YAML parse + bash -n + zola build (30 pages, 0
orphan) at the recipe commit; the six-spec TLC battery above; the EGL
probe measured locally (rc=124 = healthy).

**ADDENDUM (the boot verdict, run 52713798404 at `41d41d0`)**: the
boot job is GREEN in CI for the first time in its existence —
**Run boot tests: REAL SUCCESS under pipefail ("QEMU exit code: 33
(expected: 33 for success)", "✓ ALL TESTS PASSED") via the 2D
fallback on the GH runner; Run MNIST inference test: SUCCESS ("[INFER]
MNIST result: 12/12 correct, max logit deviation 0e-5", lean image
booted, ~33s)**. The full onion the needs-gate hid: MNIST's
plain-scalar fold, the vacuous tee pass, the EGL probe, the scratch-dir
portability, and the hardcoded Fedora OVMF path (`41d41d0`) — five
defects, all fail-open or instant-death, every one invisible while the
job was skipped. ci + cargo-deny GREEN at the tip (52713798509,
52713799665); the Kani/TLA arms carry their documented standing
classes. **The flip-check (the Kani job's artifact decode, run
52713798404): 286 S / 34 F — IDENTICAL to the org #9 baseline and the
arc-sweep attribution; ZERO flips from the recipe change** (by
construction: CI's Kani arm is the serial run-kani.sh path, untouched
by the tier-wrapper budget move — verified, not assumed). The boot
evidence per push is now real and independent.

org #10 (the arc-sweep findings); issue #9 (the PageFaultLocking
re-model follow-up).

---

**STATUS 2026-12-30 (main `4aebaf6` — THE ORG #9 TOOLCHAIN-ALIGNMENT
ROUND: the 2026-12-30 org ruling executed for synthos; session =
subagent of the master, repo-synthos leased for the round; round
comment issuecomment-8213810330).**

The org-wide ruling: "align on most recent stable across the org" —
the floor is rustc 1.101.0 (`4fe83d837`, 2026-12-22). synthos has no
model-hub dependency, so no consumer floor forces lag; the honest
scope was the roots already ON the stable floor but FLOATING.

- **The three tools/ pins (`4aebaf6`)**: ctp-cli, polymer-link,
  synthfs-tool carried `channel = "stable"` — resolving to whatever
  the host's rustup holds (this laptop: a stale 1.99.1; a fresh
  runner: 1.101.0). Now `1.101.0`, each with a one-line ruling
  citation; the ci.yml fmt-job pre-install (`toolchain: stable`)
  pinned to match (the other three pre-installs untouched). Zero
  behavior change on any up-to-date host; reproducibility elsewhere.
- **The recorded exceptions (documented, not forced)**: the main
  workspace `nightly-2026-12-21` STAYS — catalyst/src/main.rs:7-8
  declares `#![feature(abi_x86_interrupt)]` +
  `#![feature(custom_test_frameworks)]`, hard nightly requirements;
  bootloader-uefi's floating `"nightly"` STAYS but is NAMED the
  repo's worst pin and the follow-up hardening candidate (a
  bootloader re-pin cannot be cheaply verified — fail closed);
  verus-verified `1.96.0` STAYS (Verus is version-coupled to that
  rustc via third_party/verus); Kani 0.67.0 + nightly-2026-12-21 in
  verification.yml untouched (its own decision record — the
  SYNTHOS-090 ladder; org-wide Kani alignment is a separate
  probe-gated round).
- **Battery** (laptop, `~/.cargo/bin/cargo` so the pins resolve;
  plain PATH cargo is Fedora 1.100.0 and ignores
  rust-toolchain.toml): `cargo check` under 1.101.0 GREEN in all
  three roots (ctp-cli 4.1s, polymer-link 6.6s, synthfs-tool 1.7s;
  the surfaced manifest warnings are the org-#10-recorded
  excluded-workspace classes, pre-existing); `fmt-all.sh --check`
  GREEN across all 96 roots (all four pinned toolchains exercised;
  the re-pinned roots under 1.101.0's rustfmt 1.11.0 = the
  runner-stable rustfmt that gated them before — zero format drift
  by construction); ci.yml YAML parse OK.
- **CI at `4aebaf6`**: ci GREEN (run 52703965626 — the fmt gate ran
  under the new 1.101.0 pins, clippy green); deny GREEN
  (52703966713); tier-0 (nothing-to-do path — no changed .rs),
  unit tests, debt-gate GREEN (52703965573). The Kani/TLA+/boot
  arms carry the documented standing classes unchanged by
  construction (zero source, zero manifests, zero Kani-resolved
  toolchain in the diff): the 34 (the arc-sweep attribution 286 S /
  34 F, run 52614349191; the Kani job redded identically on the
  previous tip's docs-only push, 52690491337), the TLA+ 6h-cancel
  class, the boot needs-gate skip.

org #9 (toolchain alignment); the round comment carries the numbers.

---

**STATUS 2026-12-30 (main `fda3379` — THE ORG #10 ARC-CLASS FULL
SWEEP: the fishtank battery on the quality round's landed tip;
session = subagent of the master, fishtank-cpu leased, sweep logs
`~/synthos-sweep-logs/*-20261230*` on fishtank).**

The arc-class sweep the round's CI attribution cannot cover: CI's
Kani job runs kani-verifier@0.67 (catalyst itself is
toolchain-blocked there — the SYNTHOS-090 class), so the
quality round's fmt/clippy reflow of 109 harness-bearing files was
CI-verified only on the four unblocked packages. This sweep ran
the repo's own Tier-2 recipe on fishtank (Kani 0.69 source build,
the measured-safe -j3/64G pair) plus the TLA+ battery and the boot
test the tip's CI run never reached (the boot job is
needs-gated behind the standing Kani red).

- **The verdict-flip check vs the org #9 baseline: ZERO flips —
  per-package IDENTICAL at the tip.** The CI Kani job at `fda3379`
  (run 52614349191, artifact decode): catalyst-verified 91 S / 2 F,
  bootloader-uefi-verify 10 S, polymer-format-verify 6 S,
  libdatapath 179 S / 32 F = **286 S / 34 F — per-package
  IDENTICAL to the org #9 attribution** (the same 34 names: the
  2 catalyst-verified + the 32 libdatapath decode/Malformed
  standing class). The fishtank 0.69 serial re-run of these
  packages was NOT RUN — the deadline window went to the catalyst
  sweep + the F-class tail (below); the CI artifact decode IS the
  flip check of record, the same methodology as the org #9
  baseline itself (same toolchain, same log shape).
- **The catalyst full sweep (0.69, -j3, 64G watchdog budget)**:
  391 verdicts (386 common with sweep-070p5 + the 092 arc's 5 new
  fpu::verification harnesses) — **391 S / 0 F**, 1h58m to its
  kill: the watchdog fired at a 67.5G aggregate peak (over the 64G
  budget) when the heavy tail's giants aligned — **the -j3/64G
  recipe no longer fits the harness population: MPR's 31.9G rejoin
  (the 093 rescope) postdates the 58.3G-peak measurement**. The
  arc-sweep recommendation: -j3 needs an 80G budget on 125G hosts
  (or -j2/64G) — recorded for the tier-2 recipe's refresh.
  Baseline: sweep-070p5 (2026-12-23 tip, 471 S / 16 F / 487).
  **Common-set verdict comparison: 13 flips, ALL baseline-F →
  now-S** (the print_hex trio, the ipc revocation trio, the kprint
  exhaustive/buffer classes, load_error_uniqueness,
  print_str_iteration, call_reply_data_packing) — **BISECTED: all
  13 PASS at the pre-round tip `72fa51d`** (one bounded serial
  invocation, 13 S / 0 F) — the flips belong to the 12-23→12-29
  window (the 089 line-atomic UART writer + the 092-era
  print/serial fixes), **NOT tonight's commits: the quality round
  is verdict-NEUTRAL on catalyst — zero flips attributable to it.**
  The 3 remaining baseline-F names (the smp IPI pair +
  call_reply_data_packing) + MPR all ran in the bounded F-class
  tail invocation (17 flags, 17/17 green — Kani 0.69 executes a
  filtered set in its own order, NOT the flag order; a mid-run
  read that shows later flags "missing" is the in-flight queue,
  not a skip). **MPR: SUCCESSFUL at 1,665.9s** (the 093-rescope
  giant — the rescope record attributes its change; its 070p5
  FAILED is the old unbounded-model artifact). **In sum: ALL 16
  baseline-F names verified GREEN at the tip; 15 of 16 also
  proven GREEN at `72fa51d`** (the F→S flip class belongs to the
  12-23→12-29 rounds — the 089 line-atomic UART writer + the
  092-era print/serial fixes — NOT tonight's commits).
  The 5 new-only fpu harnesses: all green (the 092 arc's additions).
- **TLA+ battery** (tlc 2.20 = CI's tla2tools 1.8.0, CI loop
  mirrored over the 52-spec run-set, per-spec 40m cap, 8-16
  workers vs CI's 4): **48 of 52 attempted — 39 PASS / 6 FAIL /
  4 timeout-class / 3 not-reached + 1 cut mid-flight** (the
  battery deadline; TraceChannel was 33m into an open-ended
  exploration — 4.7B states, queue still growing — when cut;
  InputRouting and Memory_Paging_Safety hit their 40m caps;
  TypedPool/VirtioGPU/WaitEvents not reached). ConsoleRouting — CI's
  62-minute giant — completed GREEN in 21m59s on fishtank
  (8 workers/12G heap, in-memory BFS). IPCProtocol — the
  standing 6h-cancel class, cancelled again in the tip's CI run —
  curtailed at its 150m bounded fishtank window: 53.8B states
  generated, 2.7B distinct, the queue STILL growing at the kill
  (1.6B on queue) — the class persists even at ~24x CI's state
  rate; the spec's state space is effectively open-ended. **NEW
  STANDING FINDING: six spec-level failures CI has NEVER covered**
  (all alphabetically after IPCProtocol — the 6h cancel masked
  them): MemoryCapability, PageFaultLocking, SharedMemory,
  SMPStartup (all "Error: Deadlock reached"), SyscallSemantics
  (initial-state error: "the right side of \IN is not enumerable",
  line 86), TLBShootdown ("TLC threw an unexpected exception").
  formal/ is byte-untouched by the round — all standing, none
  round-caused; recorded for the spec owners.
- **Boot test** (clean tree — the sweep's .cargo/config.toml
  move-aside makes any concurrent build in the sweep tree resolve
  the wrong target; the boot chain ran from its own clone): GREEN —
  WORKSPACE_OK, BOOTLOADER_OK, POLYMER_LINK_OK, MONOMERS_OK,
  QEMU exit 33 (expected 33), ✓ ALL TESTS PASSED, MIGRANT alive
  (~9 min wall, niced, ports 17777/17778). The tip's CI boot job
  was needs-gate-skipped (Kani red-standing) — this is the only
  boot evidence at `fda3379`.
- **Cells gauntlet 2x: FAILED 4/4 across both tips and both load
  states** (fda3379 contended 2/2, fda3379 quiet-box 1/1, the
  pre-round tip `72fa51d` 1/1) — "the admission-aware rotation
  gate never fired (cell-1 RT load missing or gate broken)",
  line-atomicity proof GREEN every run. NOT round-caused (fails
  identically at `72fa51d`); matches the recorded 083-era
  this-host class ("strict RT-rotation gauntlet unstable on this
  host for PRISTINE MAIN TOO — pre-existing TCG-timing") — but
  the quiet-box failure shows it is deterministic on fishtank's
  TCG, not load-flaky. Follow-up: a laptop-class host rerun, or
  the migrant-gate timing-race fix; NOT round-caused either way.
- **CI state at the tip** (run 52614349191 + 52614349167 +
  52614350291): fmt gate green, clippy gate green, deny green,
  unit tests green, debt-gate green, tier-0 green (nothing-to-do
  path at a landed tip), Kani job red-standing (the 34),
  TLA+ cancelled (the standing 6h class, again), boot skipped
  (needs-gate).

org #10 (class 1); this entry is the arc-sweep record the round
comment cites.

---

**STATUS 2026-12-29 (main `f080840` — THE ORG #10 CLASS-1 QUALITY
ROUND: fmt/clippy/dead-code/unused-deps/docs-drift; session = subagent
of the master, repo-synthos leased for the round, waved in as the
org #9 sweep released).**

The largest class-1 surface in the org: synthos was never fmt- or
clippy-gated, and the repo is ~29 separate cargo workspaces (the
4-crate main workspace + 8 excluded dirs + 18 monomers + tools +
examples; 96 manifest roots total per scripts/fmt-all.sh).

- **fmt (`fd2431d` + the gate-fix `51579d2`)**: 250 files, 10184+/5444−
  reflowed token-for-token across every root; vendor/ and third_party/
  structurally excluded (upstream pins). bootloader-uefi's pin now
  declares rustfmt (the gate must resolve the component or fail); the
  four sub-workspace pins (tools x3 @stable, verus-verified @1.96.0)
  declare it too. The fmt GATE (ci.yml, all 96 roots) took three
  lessons to go green: the dtolnay action takes the toolchain in
  `with.toolchain` not the ref; a fresh runner cache needs all four
  toolchains pre-installed; and catalyst-verified's manifest resolves
  verus_builtin from the submodule — the checkout needs
  `submodules: recursive` (fail on style, not environment).
- **clippy (`c742070`)**: the main workspace's 186-warning census →
  ZERO beyond the recorded classes. --fix applied 39 (each diff hunk
  reviewed; the five serial.rs `&mut *(&raw mut ...)` sites REVERTED —
  the fix regresses to direct static-mut references; deref_addrof
  misparses `&raw`); the rest hand-fixed: div_ceil/Range::contains/
  same-type-cast/redundant-pattern classes, 19 additive Default impls
  for the libdatapath tables, the doc lazy-continuation clusters
  (blank-separator or reflowed line breaks), two orphaned-doc
  graveyards deleted, constant debug-asserts upgraded to compile-time
  `const` asserts. libdatapath + polymer-verify inherit the workspace
  lints (the 2026-12-26 standing finding, paid). RECORDED classes with
  rationale in Cargo.toml (the collectives kernel-idiom precedent):
  needless_range_loop, declare_interior_mutable_const (the
  static-array seeding idiom — atoms are not Copy; the const→static
  conversion was tried and does not compile), too_many_arguments.
- **dead code (`f6c8372`)**: PreemptGuard DELETED (unwired by the
  exit-tail's recorded decision — a guard's Drop never runs on the
  diverging path); CPUS_PER_CELL KEPT with its allow + rationale (the
  deployed-contract value the verified models reference by name).
- **unused deps (`f9966a1`)**: sha2/bootloader_api/proptest (root),
  uart_16550/linked_list_allocator (root + catalyst), and the
  workspace.package.repository field removed — every removal
  source-grep-verified, the org#9 postcard pattern (explanatory
  comments kept). The root getrandom copy removed (catalyst declares
  it directly for the custom-backend impl); the paused-inheritance
  trail recorded for Epic B.
- **The clippy GATE (`f080840`)**: `cargo clippy --workspace --no-deps
  -- -D warnings` on the pinned nightly joins ci.yml. Scope: the 4
  main-workspace members. The excluded workspaces are NOT yet
  clippy-burned — recorded on org #10 as the follow-up (their fmt IS
  gated).

**Verification (pre-push, per class):** `cargo build --workspace`
(build-std custom target) green; `./scripts/run-tests.sh` ALL PASS
(50/50) after every class; fmt --check green across all 96 roots; the
clippy gate command exits 0. The PRE-PUSH VERUS GATE ran on fishtank
(capped: MemoryMax=32G/SwapMax=0/Nice=15/RuntimeMaxSec) because the
fmt touched the inline spec code: `run-verus.sh` completed under
set -e — all 8 verified files green, zero errors. The CI battery
(Kani full sweep + tier-0 + TLA+ + debt-gate + boot test + unit
tests) runs per push; the Kani verdict-flip check vs the org#9
baseline follows in the round comment on org #10.

org #10 (class 1); round comment carries the numbers.

**The CI battery on the final tree (`b4153a2`)**: the ci workflow
(fmt gate + clippy gate with the example-ELF and polymer-link
pre-builds) GREEN in 9m21s; cargo-deny GREEN; Tier-0 changed-harness
gate GREEN (48s); Unit Tests GREEN (1m47s). **The Kani verdict-flip
check vs the org#9 baseline: IDENTICAL — catalyst-verified 91 S / 2 F,
bootloader-uefi-verify 10 S, polymer-format-verify 6 S, libdatapath
179 S / 32 F, catalyst + harness-stubs toolchain-blocked —
286 S / 34 F both sides, ZERO round-caused flips** (the artifact
decode, run 52599743418; the Kani job's red is the STANDING 34
pre-existing failures the org#9 round documented — the check step
fails on any FAILED verdict). The TLA+ and boot-test jobs are the
run's in-flight tail (the TLA timeout class is documented standing).

**The V9 docs fix** (`faa328e`): README/CLAUDE.md front-page numbers
machine-checked and corrected — 36K catalyst lines (36,334 measured),
36 syscalls (the SYS_ constants), Kani 1,309 (the debt-gate count),
Verus 317 (216+101), the kani-proofs.md per-package table rebuilt
from the gate's own baseline. zola build green.

org #10 (class 1); round comment carries the numbers.

**STATUS 2026-12-29 (main `72fa51d` — THE ORG #9 DEPENDENCY-VERSIONS
SWEEP ROUND: the supply-chain audit + hardening; session = subagent of
the master, repo-synthos leased for the round; round comment
issuecomment-8189026671).**

- **The audit** (cargo-deny 0.21.0, the org shared default policy,
  `--all-features` graph, verus submodule initialized): advisories,
  bans AND licenses all FAILED on main. Every finding was FIXED or
  ELIMINATED — zero tracked advisory exceptions remain; the gate runs
  the shared default policy (`72fa51d`, first green run 52538342984,
  `smgglrs-ai/.github/.github/workflows/cargo-deny.yml@v5` +
  `submodules: recursive`).
- **fips204 0.4.6 → 0.5.2** (`f74d206`): RUSTSEC-2026-0682 +
  RUSTSEC-2026-0707 cleared — the ML-DSA-44 capability-signature core
  (polymer-verify + the ctp-server monomer). Manifest-only: the verify
  surface is shape-identical in 0.5.
- **spin yanked pins cleared** (`61685bb`): 0.12.0 → 0.12.3 (catalyst)
  + 0.9.8 → 0.9.9 (under heapless 0.7).
- **postcard ELIMINATED** (`0ce35fe`): declared since the initial
  commit, zero source references; its heapless-0.7 chain (heapless
  0.7.17, atomic-polyfill — RUSTSEC unmaintained, spin 0.9, hash32
  0.2) left the lock entirely. The tree unified: one heapless 0.9.x,
  one hash32 0.3.1, one spin.
- **heapless 0.9.3 → 0.9.4** (`76ce69d`): RUSTSEC-2026-0574..0582, the
  nine unsound advisories, cleared in the now-unified tree.
- **The 7 wildcard path deps versioned** (`fdf2b84`): catalyst's 4 +
  catalyst-verified's verus trio (pin-coupled — a re-pin that changes
  the verus package versions now fails resolution loudly).
- **polymer-format + libdatapath licensed** (`aabe669`): MIT OR
  Apache-2.0, the workspace convention.
- **The Kani attribution is AIRTIGHT** (CI run 52538341479, artifact
  decode): per-package verdicts IDENTICAL to the pre-round baseline —
  catalyst-verified 91 S / 2 F, bootloader-uefi-verify 10 S,
  polymer-format-verify 6 S, libdatapath 179 S / 32 F = 286 S / 34 F
  both sides; catalyst + harness-stubs toolchain-blocked both sides
  (Kani 0.67's rustc 1.93 vs the x86_64 0.16-rc.0 1.98 floor — org #6
  / SYNTHOS-090 class). Zero round-caused verdict flips. The standing
  Kani/TLA reds (34 genuine proof failures + the TLA timeout class)
  predate the round and are NOT dependency debt — runs 51916166786 /
  51916369537.
- **Battery per commit**: `cargo build --workspace` (custom target,
  build-std, pinned nightly-2026-12-21) + `./scripts/run-tests.sh`
  (5+1+50) green throughout; Unit Tests + Verification-Debt Gate green
  on every push.
- **To org #10** (quality-class): the unused-workspace-dependency
  warnings (bootloader_api/getrandom/proptest/sha2 + the repository
  field; catalyst's 'temporarily disabled' comments carry re-enable
  intent) and the missing [lints] inheritance in libdatapath /
  polymer-verify.

---

**STATUS 2026-12-26 (main `1f7b9fc` — THE OWNER-DELEGATED MERGE ROUND:
the dependency-ordered close-out of the 092/093/094 arc, sequenced on
#3's comment issuecomment-8073418737; session = subagent of the master,
repo-synthos leased for the round).**

- **STEP 0 — the debt-gate baseline** (`04b12ed`): the standing every-push
  red root-caused to baseline drift — `capabilities.rs` (kani=22) was the
  SYNTHOS-080 dead-legacy deletion (`c043a86`), and the cell/RT/admission
  arcs' new proof files were untracked. Regenerated: kani 1274→1304,
  verus 206→317, 197 files, zero per-file regressions. Gate green on main
  (run 51837817497).
- **STEP 1 — PR #5 merged** (`ea0e063`): the tier-0 changed-harnesses CI
  gate (0.67-compat skip-list mode) + the unit-tests example-ELF pre-step
  (`a9e4164`, #4). Post-merge run 51837938082: **Unit Tests PASS 2m00s**
  (was red 1m37s on every fresh-checkout push), **Tier-0 first live run
  PASS 44s** (the nothing-to-do path, as predicted), debt-gate PASS.
  #3 and #4 closed.
- **STEP 2 — the SYNTHOS-092 tier-1 battery + merge**: the owed battery
  ran in FULL at the fpu-context tip `cf15093` (fishtank, Kani 0.69
  source build, capped: MemoryMax=32G belt / MemorySwapMax=0 / Nice=15 /
  RuntimeMaxSec; logs `~/synthos-sweep-logs/fpu-tier1-20261225-*`):
  **ALL-VERDICTED — 128/130 unique names verified across 132 slots
  (134 FQN verdicts), 0 missing, 0 timeouts; all 13 TIER0_DEFERRED
  scheduler giants green; zero fpu-context regressions.** The 2
  non-green are pre-existing asm-barrier harnesses (proven identical on
  main `e46652d` by direct run → **issue #6**, extraction fix owed,
  interim-skip-listed at `bddc3f8`). Measured: **no giant pairing is
  safe at this tip** (concurrent SAT sums 16.8G / 29.5G killed the F/G
  batches; solo peaks 23.9G vs a 24G watchdog); the apparent VT
  inflation was largely `--jobs 2` contention (solo VTs 416–572s ≈
  main's); ProcessEntry-model non-giants run 1–3 min (the `xsave_area`
  widening). Merged at `e0f1442`; run 51861888482: Unit Tests PASS
  2m58s, debt-gate PASS, tier-0 job red at 2m40s — **root-caused to
  issue #7** (kani-verifier@0.67's bundled rustc 1.93-nightly vs the
  `x86_64@0.16.0-rc.0` MSRV gate; catalyst's dep since `dd4ed6b`; the
  merge push was CI's first catalyst compile — pre-existing, NOT an fpu
  regression; the skip-list deferral itself worked perfectly: 16 loud
  DEFERRED lines). #1 closed.
- **STEP 3 — mpr-rescope merged** (`9a8710d`): the 093 slim (cfg(kani)
  `ProcessEntry` 2.3× width cut; MPR completes at 57m17s/31.9G and
  rejoins the sweep set) composed cleanly with `xsave_area`
  (scheduler.rs auto-merged, both sides verified present). The riding
  obligation landed at `1f7b9fc`: the MPR skip-list reason synced to
  the slim model's measured profile + the debt-gate baseline refreshed
  to cover `fpu.rs` (198 files, kani 1309, zero warnings) — closing
  #2's acceptance record.
- **Board state**: #1 #2 #3 #4 closed this round. New follow-ups:
  **#6** (the libsynthos asm-barrier extraction fix, the `4c6e4fb`
  pattern) and **#7** (the 0.67 CI-toolchain MSRV defect — blocks the
  tier-0 gate's catalyst compile path until the SYNTHOS-090 0.69
  adoption or an `x86_64` pin-back; also owns the secondary unexplained
  libsynthos rc=143 observation). 092/093/094 marked done in `.lean`.
- **Standing reds on main** (unchanged, owner-assigned elsewhere): the
  full-sweep job (the 090 ladder) and the TLA+ 6h cancel. The tier-0
  job reds on any catalyst-compiling push until #7 lands; per-commit
  non-catalyst pushes stay green.
---


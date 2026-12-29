# SynthOS Status — current.md

Session-narrative register (org convention: AGENTS.md = policy, issues =
the work index, this file = the narrative log; archived to docs/history
on merge).

---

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

# Verification Tiers

**Version:** 1.0
**Adopted:** 2026-12-23
**Status:** Operational policy (operator-sanctioned parallel mode)

## The Problem

The December 2026 economics were broken. A full-crate Kani sweep ran
**5 h 39 m serial** (sweep-070, 487 harnesses — and the historical
grind class ran 8 h+ before the re-scopes), which meant:

- No one ran the full sweep voluntarily. The December-3 "479/479
  green" stood for three weeks while the tree moved underneath it.
- The toolchain-refresh cadence policy (SYNTHOS-090) priced each
  monthly bump at "full validation ladder + re-baseline" — with the
  sweep as the expensive line item, the cadence was aspirational.
- The feature-to-test-time ratio pushed verification to arc
  boundaries only, exactly where feedback is most expensive.

The diagnosis: **the tooling already ships the fixes** — Kani 0.69
(source-built, on the box since the 070 enablement) parallelizes
harness verification (`--jobs N`), orders harness codegen by a
cheap-first heuristic (#4257), links independent harness models in
parallel (#4762), and carries the unified codegen cache (#4313,
always-on: ~98 % hit rate on `Ty`/`Span` codegen, ~20 % faster
compile). We were running 0.69 like 0.67: serially.

The policy below matches verification depth to the decision being
made, so a commit gets minutes-scale feedback and only an arc
boundary pays for the full sweep.

## The Tiers

| | **Tier 0** | **Tier 1** | **Tier 2** |
|---|---|---|---|
| Cadence | per commit | per merge | per arc / refresh cycle |
| Budget | minutes | ~1 h | overnight |
| Kani | touched-file harnesses | touched crates, parallel | full sweep, parallel |
| Gauntlet | — | cells 1x | cells 2x consecutive |
| Script | `scripts/kani-tier0.sh` | `scripts/kani-tier1.sh` | `scripts/kani-tier2.sh` |

### Tier 0 — per commit (minutes)

```bash
./scripts/kani-tier0.sh                # diff vs merge-base with main
./scripts/kani-tier0.sh --base <ref>   # or an explicit base
```

Build (workspace) + host tests (`run-tests.sh`) + the Kani harnesses
defined in the **changed files**.

The mapping is deliberately simple: SynthOS harnesses are inline
`#[kani::proof]` fns in the same file as the code they verify
(`scheduler::verification` lives in `catalyst/src/scheduler.rs`), so
"touched harnesses" is literally "harness fns extractable from the
diffed files". No mapping file to maintain, nothing to forget to
update.

Honest gaps, by design:

- **Cross-file effects** — a change in `capability.rs` feeding a
  harness in `ipc.rs` is Tier 1's job (touched crates), not Tier 0's.
- **Heavy harnesses** — `--harness-timeout` (default 10 m, override
  `TIER0_TIMEOUT`) defers the multi-minute giants to Tier 1. A
  deferred harness is reported loudly, never silently passed, and
  never counted as a failure here.
- **Substring filters** — a bare harness name colliding across
  modules runs both harnesses: more work, never less coverage.

### Tier 1 — per merge (~1 h)

```bash
./scripts/kani-tier1.sh                # touched crates vs merge-base
```

The parallel targeted batch on the touched crates (`KANI_JOBS=8`
default, override `TIER1_JOBS`) plus **one** cells gauntlet run.
The 2x-consecutive bar moved to Tier 2 / arc boundaries — a merge
is not the place to pay for TCG-jitter patience.

### Tier 2 — per arc / per refresh cycle (overnight)

```bash
./scripts/kani-tier2.sh
```

The full parallel catalyst sweep (all harnesses, `-j 8`) + the
remaining Kani packages + the cells gauntlet **2x consecutive**.
This is the sweep-070 class of run, at parallel-wall instead of
serial-wall, plus the toolchain-refresh ladder's Kani line item —
which is what makes the monthly cadence policy realistic.

## Parallel Mode and Its Soundness Argument

`scripts/run-kani-catalyst.sh` accepts `KANI_JOBS=N` (default 1 —
the historical serial standing directive is preserved unless
overridden; parallel mode is operator-sanctioned as of 2026-12-23).
Kani 0.69's classic `cargo kani` path runs serially when the flag
is omitted and verifies N harnesses concurrently with `--jobs N`
(it pins `--output-format terse`, which the combination requires).

**Why parallel verdicts are the serial verdicts:** each harness's
CBMC run is independent and deterministic — same goto model, same
solver, same args. Parallelism changes *when* a harness's verdict is
computed, never *what* it is. The verdict-paired reconciliation
protocol makes this checkable: the sweep exports per-harness
verdicts via `--export-json` (Kani #4472; enabled by default in
parallel mode, `KANI_EXPORT_JSON` overrides), and any serial-vs-
parallel verdict flip is a **critical finding**, not scheduler
noise. The A/B validation run (sweep-070p, same tree as the serial
sweep-070) recorded the evidence; see *The A/B Evidence* below.

**The watchdog in parallel mode:** the same `setsid` process-group
RSS poll *is* the aggregate across all N concurrent `cbmc`
processes (they inherit the group). The budget defaults to
`min(64G, MemAvailable/2)` — adaptive to whatever else the shared
host is running — overridable via `KANI_MEM_LIMIT`. On breach the
watchdog kills the **whole run**, not the largest offender:

- a partial kill turns one harness's verdict UNDETERMINED, which is
  indistinguishable from a real failure in the log and poisons the
  reconciliation;
- the whole run is restartable via the durable-log/checkpoint
  protocol;
- it is the same all-or-nothing semantics the serial watchdog has
  always had.

The accepted cost: one pathological harness wastes the run's wall
time. At parallel-wall runtimes that is an acceptable trade.

The serial-mode defaults are unchanged: 32G cap, plain-text log
(bit-identical to the historical sweep logs), STOP-SWEEP clean-stop
 honored, pre-flight warning, durable logs in `~/synthos-sweep-logs/`.

## The Codegen Cache

Kani 0.69 ships the unified codegen cache (#4313): an in-memory,
**always-on** cache for the two hot codegen paths (`rustc Ty` →
`cbmc::Type`, `Span` → `Location`), with ~98 % hit rate and ~20 %
faster compiles at <1 % memory overhead. No flag exists or is
needed; it is not a cross-run disk cache. The cross-run incremental
behavior comes from cargo's `target/kani` fingerprints (unchanged
deps are not re-codegen'd), which is why warm re-sweeps reach the
solver phase in ~1 m where cold builds pay the full compile.

## The A/B Evidence (sweep-070 serial vs sweep-070p parallel)

Measured on fishtank, same tree (4d1099d), same Kani 0.69.0 source
build, same `--default-unwind 10`. See
`~/synthos-sweep-logs/sweep-070-20261223-042523.log` (serial) and
`~/synthos-sweep-logs/sweep-070p-20261223-112922.log` (parallel).

| | Serial (sweep-070) | Parallel -j8 (sweep-070p) |
|---|---|---|
| Wall time | 5 h 39 m | *(see the ledger note — filled on completion)* |
| Harness verdicts | 471 pass / 16 fail | identical / flip = critical finding |
| Memory regime | < 64G cap (unrecorded peak) | aggregate peak from `KANI_RSS_TRACE` |
| Reconciliation artifact | text log | text log + `--export-json` verdict file |

*(The measured numbers and the verdict-identity check are recorded
in `.lean/items/SYNTHOS-091.yml` and the ledger note when the run
completes; this table is the pointer, not the evidence.)*

## The New Economics

Before this policy: full verification was an event (8 h serial
class, run at arc boundaries or not at all); the monthly toolchain
cadence priced a full ladder per bump; per-commit verification
feedback did not exist.

After: Tier 0 gives every commit minutes-scale proof feedback on
the code it touched; Tier 1 costs ~1 h per merge including a
gauntlet pass; Tier 2's full sweep runs at parallel wall (the A/B
table above) instead of 5 h 39 m serial — which is what makes the
SYNTHOS-090 cadence ("refresh monthly or per-arc-boundary, bump →
full validation ladder → re-baseline") affordable enough to
actually follow. The concrete cycle cost delta is recorded with the
A/B numbers in the ledger note.

## Relationship to Existing Policy

- The serial sweep remains available and default (`KANI_JOBS=1`)
  for shared-host courtesy where parallelism is not sanctioned.
- The unwind pinning policy (sweep-070 disposition: per-harness
  `#[kani::unwind(n)]` over `--default-unwind 10`) is unchanged and
  applies to every tier.
- The fishtank discipline (aggregate cap, pre-flight, STOP-SWEEP,
  durable logs, kill by exact process group — never `pkill` by a
  pattern that can match your own command line) applies to every
  tier and every host.
- Gauntlet bars: cells 2x consecutive is the Tier 2 / arc-boundary
  bar; Tier 1's single run is a merge smoke bar, not the release
  bar.

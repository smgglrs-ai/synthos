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
| Budget | minutes | minutes–4 h (crate-dependent) | ~4 h (fits a working day) |
| Kani | touched-file harnesses | touched crates, parallel -j3 | full sweep, parallel -j3 |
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

**Skip-list mode (CI, 2026-12-24; re-baselined by the #7 round,
2027-01-01).** CI pins kani-verifier@0.69.0 (both Kani jobs in
verification.yml — the #7 fix; its bundled beta-2026-12-22 / Rust
1.102 toolchain clears the `x86_64@0.16.0-rc.0` MSRV that
0.67's bundled 1.93-nightly tripped on every catalyst compile).
The tier-0 job keeps `KANI_COMPAT=0.67` as its MODE SELECTOR —
the name is historical, the 0.67-flag-compat rationale retired
with the binary. The mode omits `--harness-timeout` and switches
the wrapper to the in-repo
`TIER0_DEFERRED` skip list — the tempura kani.yml SKIP-table
pattern: every entry carries its measured reason (the
runaway-audit top-20 VTs), the deferral report is loud and
per-harness, and a stale entry (renamed/deleted harness) refuses
the run. An unknown giant not in the list fails the gate closed
(watchdog or job budget) — the fix is recording it with its
measured reason. `--dry-run` resolves and reports the run/deferred
sets without building. The list's RETIREMENT (contemplated by the
090 ladder) is refused by arithmetic: the 45m CI job cannot host
dynamic-timeout deferral of the 19 measured giants (each burns its
full `--harness-timeout` before deferring — 19 x 10m alone busts
the budget), while the static list defers them at zero cost. See
smgglrs-ai/synthos#3 and smgglrs-ai/synthos#7.

### Tier 1 — per merge (minutes–4 h, crate-dependent)

```bash
./scripts/kani-tier1.sh                # touched crates vs merge-base
```

The parallel targeted batch on the touched crates (`TIER1_JOBS`
default **3**, the measured-safe jobs/budget pair — see *Parallel
Mode* below) plus **one** cells gauntlet run. The small Kani
crates finish in minutes; a catalyst touch pays the full-crate
sweep (the Tier-2 cost), which is the honest price of "the touched
crate's whole harness population". The 2x-consecutive bar moved to
Tier 2 / arc boundaries — a merge is not the place to pay for
TCG-jitter patience.

### Tier 2 — per arc / per refresh cycle (~4 h, fits a working day)

```bash
./scripts/kani-tier2.sh
```

The full parallel catalyst sweep (all harnesses, `-j 3` at the 80G
budget — the refreshed measured-safe config for the 125G host class;
see *The A/B Evidence* for the 2026-12-30 re-measurement that retired
the -j3/64G pair; **measured 4 h 01 m on a contended box, ~2-2.5 h
projected quiet**, vs 5 h 39 m serial) +
the remaining Kani packages + the cells gauntlet **2x consecutive**.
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

**The jobs/budget pair is a measurement, not a dial** (the
sweep-070p A/B series, refreshed by the 2026-12-30 arc-sweep): the
heavy-tail giants cost ~17G RSS each and cheap-first ordering runs
them all concurrently at the end, so the aggregate peak is
~jobs × 17G. On the 125G fishtank: **-j8 is physically impossible**
(~136G tail peak — it died at 53.3G, 67.9G and 86.3G against
50.5G/64G/80G budgets), **-j4 breaches the sanctioned 64G**
(measured kill at 67.6G), and **-j3/64G completed at sweep-070p
(58.3G observed peak) but NO LONGER fits the population**: the
2026-12-30 arc-sweep (Epic U's RSS trace,
`arc-sweep-20261230-rss.tsv` on fishtank) watched -j3/64G die at a
67,495,144 KB = **64.37 GiB (67.5 GB decimal) aggregate peak**, 1h
58m in at 391 verdicts — MPR's 31.9G rejoin (the SYNTHOS-093
rescope) postdates the 58.3G measurement, so three aligned giants
now sum past 64G. The refreshed pair: **-j3/80G on 125G hosts**
(the tier wrappers' default), or **-j2/64G on smaller hosts**.
Raising `TIER*_JOBS` requires a host where jobs × ~20G fits both
the budget and physical RAM.

The serial-mode defaults are unchanged: 32G cap, plain-text log
(bit-identical to the historical sweep logs), STOP-SWEEP clean-stop
 honored, pre-flight warning, durable logs in `~/synthos-sweep-logs/`.

## The A/B Evidence (sweep-070 serial vs the sweep-070p series)

All runs on fishtank, same tree (4d1099d), same Kani 0.69.0 source
build, same `--default-unwind 10`, same watchdog discipline. Logs in
`~/synthos-sweep-logs/` (`sweep-070-20261223-042523.log` serial;
`sweep-070p2/-p3/-p4/-p5-*` parallel).

| Run | Config | Wall | Verdicts | Peak RSS | Outcome |
|---|---|---|---|---|---|
| sweep-070 (serial) | -j1, 32G cap | **5 h 39 m** | 487 (471 pass / 16 fail) | < 32G | **COMPLETE** — the baseline |
| attempt 1 | -j8, 50.5G default budget | 22 m | 414 | 53.3G | watchdog kill |
| attempt 2 | -j8, 64G | 58 m | 450 | 67.9G | watchdog kill |
| p3 (tail subset) | -j8, 80G | 15.5 m | +22 | 86.3G | watchdog kill |
| p4 | -j4, 64G | 54 m | 364 | 67.6G | watchdog kill |
| **p5** | **-j3, 64G** | **4 h 01 m** | **487 (471 / 16)** | **58.3G** | **COMPLETE** |
| arc-sweep 2026-12-30 | -j3, 64G | 1 h 58 m | 391 (391 S / 0 F) | **64.37 GiB (67.5 GB)** | **watchdog kill — the recipe refresh** |

**The verdict gate: 487/487 verdict-paired, ZERO flips.** The p5
export-json (`run_state: COMPLETE`) and its text log both reconcile
identically against the serial log via `scripts/reconcile-sweeps.py`;
across the whole series (1,737 parallel verdict observations over five
runs) not one harness flipped. Parallel verdicts ARE the serial
verdicts — measured, not argued.

**The memory finding (the operator's -j8 assumption was wrong):** the
heavy-tail giants cost **~17G RSS each** (p4: 4 slots summed 67.6G;
p3: 8 slots 86.3G), and Kani's cheap-first codegen ordering runs them
all concurrently at the END of the sweep. So the aggregate peak is
~jobs × 17G:

- **-j8 ≈ 136G theoretical — physically impossible on the 125G box**
  at any budget (not a policy question; a RAM question).
- **-j4 needs 68G — over the sanctioned 64G cap** (measured kill).
- **-j3 peaked at 58.3G at sweep-070p — but the population moved:**
  MPR's 31.9G rejoin (SYNTHOS-093) postdates that measurement, and
  the 2026-12-30 arc-sweep measured **-j3 at 64.37 GiB (67.5 GB)
  against the 64G budget — a kill**. The refreshed pair is
  **-j3/80G** (the tier wrappers' default, 125G host class) or
  **-j2/64G** (smaller hosts).

**The wall-time finding:** p5's 4 h 01 m was measured under heavy
ambient load (the -j8 runs showed the same ~2.1x per-harness
inflation; the serial baseline ran uncontended at 1.0x, and p5 kept
its 3 slots ~97% occupied). Honest numbers: **contended box 1.40x
(4 h 01 m), quiet-box projection ~2-2.5x (~2-2.5 h)** for -j3/64G.
A -j8 sweep with a tail-sufficient budget on a bigger host projects
to well under an hour for the light 92% (58 min on the loaded box).

Every watchdog kill was whole-run, durable-logged, and
verdict-preserving — the all-or-nothing semantics did their job five
times without losing a single piece of evidence.

## The Codegen Cache

Kani 0.69 ships the unified codegen cache (#4313): an in-memory,
**always-on** cache for the two hot codegen paths (`rustc Ty` →
`cbmc::Type`, `Span` → `Location`), with ~98 % hit rate and ~20 %
faster compiles at <1 % memory overhead. No flag exists or is
needed; it is not a cross-run disk cache. The cross-run incremental
behavior comes from cargo's `target/kani` fingerprints (unchanged
deps are not re-codegen'd).

Measured on the sweep worktree (cache-probe4, 6 light harnesses,
all rc=0; `~/synthos-sweep-logs/cache-probe4-*.log`):

- **Warm no-change: ~3 s** — fingerprints skip ALL codegen; the
  harness models load and CBMC runs immediately.
- **One-file comment change: ~3-4 s** — cargo re-codegens only the
  catalyst crate and rebuilds the invoked models; the incremental
  cost of a trivial change is **under a second** of compile.
- **True cold (`rm -rf target/kani`, 633M): ~26 s** — full
  workspace codegen plus the 6 harness models (a second, independent
  cold sample measured 25 s).

Two structural facts fall out: harness-model construction scales
with the harnesses you *invoke*, not the crate count (6-harness
cold is 26 s; the 487-harness sweeps' warm build phase was ~1 min),
and a Tier-0 spot check after ANY change pays seconds of compile —
the chosen harnesses' solver time is the entire cost. The trivial
change skips ~88 % of even the small cold cost; for full sweeps the
warm build is ~1 min of a multi-hour run either way.

**A pitfall found while probing (recorded so it is not re-found):**
`--output-format old` reports assertion-reachability checks as raw
FAILURES (`reachability_check.N: FAILURE` — the vacuous-pass
marker), while the default/terse formats post-process them into
"(N unreachable)" and pass the harness. The first two probe
attempts "failed" every run in seconds because of this, not
because of any verification regression. Use default or terse
output; `old` is for legacy log-shape compat only.

## The New Economics

Before this policy: full verification was an event (8 h serial
class, run at arc boundaries or not at all); the monthly toolchain
cadence priced a full ladder per bump; per-commit verification
feedback did not exist.

After: Tier 0 gives every commit minutes-scale proof feedback on
the code it touched; Tier 1 costs minutes-to-hours per merge
depending on which crates were touched (a catalyst touch pays the
full-crate sweep), including a gauntlet pass; Tier 2's full sweep
runs at parallel wall — **measured 4 h 01 m contended (~2-2.5 h
quiet-box projection) vs 5 h 39 m serial, with 487/487 verdict
identity** — which is what makes the SYNTHOS-090 cadence ("refresh
monthly or per-arc-boundary, bump → full validation ladder →
re-baseline") affordable enough to actually follow. The monthly
cycle's Kani line item drops from "an overnight serial event
nobody ran" to "an afternoon parallel run that fits a working
day", and the December-3 pattern (a 479/479 green standing for
three weeks while the tree moved underneath it) has no excuse
left.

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

+++
title = "Verification-Debt Gate"
description = "CI enforcement of the proof inventory (SYNTHOS-072)"
date = 2026-11-06
weight = 50
+++

# Verification-Debt Gate

SynthOS's core asset is its proof inventory: ~950 Kani harnesses,
~190 Verus spec/proof functions, and 52 TLA+ specs. All were written
alongside the code they verify. The risk as the codebase evolves is
**silent rot**: a refactor outlives its proof, a new code path
bypasses a proven one, harnesses get deleted in a cleanup.

The gate is `scripts/check-verification-coverage.sh`:

```bash
./scripts/check-verification-coverage.sh            # gate check (fast)
./scripts/check-verification-coverage.sh --update   # regenerate baseline
```

It counts, per source file, the `#[kani::proof]` harnesses and
`spec fn`/`proof fn` definitions, and compares against the
checked-in baseline at `formal/contracts/coverage-baseline.yaml`.

## Rules

| Change | Result |
|--------|--------|
| File loses harnesses or Verus fns | **FAIL** — proofs were deleted |
| Baseline file deleted/renamed | **FAIL** — unless baseline regenerated |
| New file with proofs, not in baseline | **WARN** — forces a conscious `--update` |
| Counts grow | pass |

Deleting proofs is sometimes legitimate (a function was removed, a
spec was rewritten). The gate doesn't forbid it — it forces the
decision to be explicit: regenerate the baseline in the same commit,
so a reviewer sees exactly what proof coverage was given up.

## Design constraints

- **No prover is executed.** The gate is pure source counting: it
  runs in seconds and is cheap enough for every PR. Full Kani runs
  (~950 harnesses) and Verus runs stay on their own CI jobs.
- **Counts are a floor, not a guarantee.** A harness that exists but
  no longer exercises the interesting path won't be caught. That's
  what the refinement mapping (`formal/refinement/`) and the
  scheduled full prover runs are for. The gate catches the coarse
  failure: proofs disappearing entirely.
- **Baseline is generated, never hand-edited.** `--update` rewrites
  it from the tree; the diff is reviewable.

## CI

The `verification-debt` job in `.github/workflows/verification.yml`
runs the gate on every PR. The summary line shows the current
inventory: kani and verus totals must not decrease.

#!/usr/bin/env python3
"""Verdict-paired reconciliation: serial sweep log vs parallel sweep log/export-json.

The soundness argument for parallel mode (docs/VERIFICATION_TIERS.md):
each harness's CBMC run is independent and deterministic, so a parallel
sweep MUST reproduce the serial per-harness verdicts exactly. Any flip
is a critical finding, not scheduler noise.

Usage: reconcile-sweeps.py <serial-sweep.log> <parallel-sweep.log | parallel-results.json>

The serial log pairs `Checking harness <name>` / `VERIFICATION:- V`
contiguously. The parallel terse log INTERLEAVES threads
(`Thread N: Checking harness X` ... `Thread M: VERIFICATION:- V`),
so pairing must be per-thread — a naive next-line pairing silently
shuffles verdicts across harnesses (found the hard way on the
sweep-070p attempt-1 log: 8 phantom "flips" that were parser bugs).
The parallel --export-json artifact (Kani #4472), when complete, is
preferred over log parsing.

Protocol note (the December lessons): reconciliation is pairwise —
a set-level "same totals" is NOT sufficient; every harness must
pair with the same verdict, and any serial-only/parallel-only name
is reported (a filter or flag gap, exactly like the sweep-070
--default-unwind discrepancy class).
"""
import json
import re
import sys

CHECK_RE = re.compile(r"^(?:Thread (\d+): )?Checking harness (.*)\.\.\.$")
VERDICT_RE = re.compile(r"^(?:Thread (\d+): )?VERIFICATION:- (SUCCESSFUL|FAILED)$")


def parse_log(path):
    """Parse either format. Per-thread state when Thread prefixes exist."""
    verdicts = {}
    pending = {}  # thread -> harness (or None-key for unprefixed serial)
    for line in open(path, errors="replace"):
        line = line.strip()
        m = CHECK_RE.match(line)
        if m:
            pending[m.group(1) or ""] = m.group(2)
            continue
        m = VERDICT_RE.match(line)
        if m:
            key = m.group(1) or ""
            if key in pending:
                verdicts[pending[key]] = m.group(2)
                del pending[key]
    return verdicts


def parse_parallel_json(path):
    with open(path) as f:
        data = json.load(f)
    state = data.get("run_state", "MISSING")
    if "harnesses" not in data:
        # The INCOMPLETE marker (a killed/failed run leaves it in place —
        # RFC 0015): no per-harness evidence here; the run LOG is the
        # only reconciliation artifact for that run.
        raise SystemExit(
            f"export-json run_state={state} carries no harnesses[] — "
            "the run did not finish; reconcile against its log instead"
        )
    verdicts = {}
    for h in data["harnesses"]:
        # RFC 0015: outcome.verdict exists ONLY on outcome.kind == COMPLETED.
        # TIMEOUT/OUT_OF_MEMORY/CRASHED harnesses carry no verdict — map
        # them to a pseudo-verdict so they surface as CRITICAL FLIPs
        # against the serial baseline instead of crashing the parser.
        verdict = h.get("outcome", {}).get("verdict")
        if verdict is None:
            kind = h.get("outcome", {}).get("kind", "UNKNOWN")
            verdicts[h["name"]] = f"UNDETERMINED({kind})"
        else:
            verdicts[h["name"]] = "SUCCESSFUL" if verdict == "SUCCESS" else "FAILED"
    return verdicts


def main():
    if len(sys.argv) != 3:
        print(__doc__)
        return 2
    serial = parse_log(sys.argv[1])
    if sys.argv[2].endswith(".json"):
        par = parse_parallel_json(sys.argv[2])
    else:
        par = parse_log(sys.argv[2])
    print(f"serial harnesses:   {len(serial)}")
    print(f"parallel harnesses: {len(par)}")
    rc = 0
    only_serial = sorted(set(serial) - set(par))
    only_par = sorted(set(par) - set(serial))
    if only_serial or only_par:
        rc = 1
        print("NAME-SET MISMATCH (a filter/flag gap, the sweep-070 anomaly class):")
    for n in only_serial:
        print(f"  SERIAL-ONLY:   {n} ({serial[n]})")
    for n in only_par:
        print(f"  PARALLEL-ONLY: {n} ({par[n]})")
    flips = [
        (n, serial[n], par[n]) for n in set(serial) & set(par) if serial[n] != par[n]
    ]
    print(f"verdict flips: {len(flips)}")
    for name, s, p in sorted(flips):
        print(f"  CRITICAL FLIP: {name}: serial={s} parallel={p}")
        rc = 1
    if rc == 0:
        s_pass = sum(1 for v in serial.values() if v == "SUCCESSFUL")
        p_pass = sum(1 for v in par.values() if v == "SUCCESSFUL")
        print(f"verdict-pairing: {len(set(serial) & set(par))} common harnesses, "
              f"{s_pass} serial passes / {p_pass} parallel passes — IDENTICAL")
        print("RECONCILIATION: PASS — parallel verdicts are the serial verdicts.")
    return rc


if __name__ == "__main__":
    sys.exit(main())

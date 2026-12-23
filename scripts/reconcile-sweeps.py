#!/usr/bin/env python3
"""Verdict-paired reconciliation: serial sweep log vs parallel export-json.

The soundness argument for parallel mode (docs/VERIFICATION_TIERS.md):
each harness's CBMC run is independent and deterministic, so a parallel
sweep MUST reproduce the serial per-harness verdicts exactly. Any flip
is a critical finding, not scheduler noise.

Usage: reconcile-sweeps.py <serial-sweep.log> <parallel-results.json>

The serial log is parsed for `Checking harness <name>` /
`VERIFICATION:- SUCCESSFUL|FAILED` pairs; the parallel JSON is the
--export-json artifact (Kani #4472) enabled by default in parallel
sweep mode. Exit 0 iff the verdict sets are identical.

Protocol note (the December lessons): reconciliation is pairwise —
a set-level "same totals" is NOT sufficient; every harness must
pair with the same verdict, and any serial-only/parallel-only name
is reported (a filter or flag gap, exactly like the sweep-070
--default-unwind discrepancy class).
"""
import json
import re
import sys


def parse_serial(path):
    verdicts = {}
    current = None
    with open(path, errors="replace") as f:
        for line in f:
            m = re.match(r"^Checking harness (.*)\.\.\.$", line.strip())
            if m:
                current = m.group(1)
                continue
            m = re.match(r"^VERIFICATION:- (SUCCESSFUL|FAILED)$", line.strip())
            if m and current:
                verdicts[current] = m.group(1)
                current = None
    return verdicts


def parse_parallel_json(path):
    with open(path) as f:
        data = json.load(f)
    return {
        h["name"]: ("SUCCESSFUL" if h["outcome"]["verdict"] == "SUCCESS" else "FAILED")
        for h in data["harnesses"]
    }


def main():
    if len(sys.argv) != 3:
        print(__doc__)
        return 2
    serial = parse_serial(sys.argv[1])
    par = parse_parallel_json(sys.argv[2])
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
        print(f"verdict-pairing: {len(serial)} harnesses, {s_pass} serial passes / "
              f"{p_pass} parallel passes — IDENTICAL")
        print("RECONCILIATION: PASS — parallel verdicts are the serial verdicts.")
    return rc


if __name__ == "__main__":
    sys.exit(main())

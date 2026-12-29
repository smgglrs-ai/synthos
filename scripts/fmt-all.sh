#!/bin/bash
# org#10 class-1 round: repo-wide rustfmt pass. synthos is ~29 separate
# cargo workspaces (the main workspace + excluded dirs + the monomers);
# each must be formatted from its own root. Default rustfmt style
# everywhere (no rustfmt.toml in the repo outside vendor/third_party).
#
# Vendored code (vendor/, third_party/) is NEVER formatted — upstream pins.
# run with --check to gate, no args to apply.

set -uo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

check=""
if [ "${1:-}" = "--check" ]; then check="--check"; fi

# Every dir with a Cargo.toml, excluding vendor pins, third_party,
# target dirs, and the checked-out verus submodule tree.
mapfile -t manifests < <(
    find . -name Cargo.toml \
        -not -path './target/*' -not -path '*/target/*' \
        -not -path './third_party/*' -not -path './vendor/*' \
        -not -path './.git/*' \
        | sort
)

fail=0
for m in "${manifests[@]}"; do
    d=$(dirname "$m")
    out=$(cd "$d" && cargo fmt $check 2>&1)
    rc=$?
    if [ $rc -ne 0 ]; then
        echo "FMT FAIL: $d"
        echo "$out" | head -5
        fail=1
    fi
done

n=${#manifests[@]}
if [ $fail = 0 ]; then
    echo "OK: rustfmt $check across $n workspace roots"
else
    echo "RUSTFMT FAIL"
    exit 1
fi

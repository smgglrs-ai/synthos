#!/usr/bin/env bash
# Run Miri on catalyst-verified to detect undefined behavior.
#
# Phase 1: safe Rust — no shims needed. Miri interprets the code and
# catches UB at FFI/unsafe boundaries, aliasing violations, and
# uninitialized memory reads.
#
# Usage: ./tools/kern-miri/run-miri.sh [-- <extra miri flags>]

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PROJECT_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
CRATE_DIR="$PROJECT_ROOT/catalyst-verified"

echo "=== SynthOS KernMiri: Phase 1 (catalyst-verified) ==="
echo "Crate: $CRATE_DIR"
echo ""

# Ensure Miri is installed
if ! rustup component list --installed | grep -q miri; then
    echo "Installing Miri..."
    rustup component add miri
fi

cd "$CRATE_DIR"

# Run Miri on the test suite
# -Zmiri-disable-isolation: allow access to the filesystem (needed by verus deps)
# -Zmiri-ignore-leaks: verus runtime may leak — not our concern
echo "Running cargo miri test..."
MIRIFLAGS="-Zmiri-disable-isolation -Zmiri-ignore-leaks ${MIRIFLAGS:-}" \
    cargo miri test "$@" 2>&1

echo ""
echo "=== KernMiri Phase 1 complete ==="

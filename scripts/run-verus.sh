#!/bin/bash
# Run Verus deductive verification on verus-verified/ crate
#
# Unlike Kani (bounded model checking), Verus proves properties for ALL
# possible inputs using SMT-based deductive verification.
#
# Prerequisites:
#   Download Verus release from https://github.com/verus-lang/verus/releases
#   Unzip to ~/.local/verus/ (or set VERUS_PATH)
#   Rust stable toolchain (rustup install stable)

set -e

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
PROJECT_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
VERUS_CRATE="$PROJECT_ROOT/verus-verified"

# Find Verus binary
VERUS_BIN="${VERUS_PATH:-$HOME/.local/verus/verus-x86-linux}/verus"

if [ ! -x "$VERUS_BIN" ]; then
    echo "Error: Verus binary not found at $VERUS_BIN"
    echo "Download from: https://github.com/verus-lang/verus/releases"
    echo "Unzip to ~/.local/verus/ or set VERUS_PATH"
    exit 1
fi

# Print version for reproducibility
echo "Verus: $($VERUS_BIN --version 2>&1 | head -3)"

# ---- Drift detection ----
# Compare function signatures between catalyst-verified and verus-verified
# to catch when the source of truth changes without updating the Verus proofs.
echo ""
echo "=== Drift Detection ==="

DRIFT_FAIL=0

# --- typed_pool drift ---
CATALYST_FN_NAMES=$(grep 'pub fn\|pub const fn' "$PROJECT_ROOT/catalyst-verified/src/typed_pool.rs" \
    | grep -v '#\[cfg' | grep -v 'mod ' | grep -oP 'fn \w+' | sort)
VERUS_FN_NAMES=$(grep 'pub fn\|pub const fn' "$VERUS_CRATE/src/typed_pool.rs" \
    | grep -v 'proof fn\|spec fn\|open spec' | grep -oP 'fn \w+' | sort)

MISSING=$(comm -23 <(echo "$CATALYST_FN_NAMES") <(echo "$VERUS_FN_NAMES"))
if [ -n "$MISSING" ]; then
    echo "Warning: typed_pool functions in catalyst-verified but missing from verus-verified:"
    echo "$MISSING" | sed 's/^/  /'
    echo "(These functions lack Verus specifications)"
else
    echo "All catalyst-verified typed_pool functions have Verus counterparts."
fi

# --- allocator drift ---
CATALYST_ALLOC_FN=$(grep 'pub fn\|pub const fn' "$PROJECT_ROOT/catalyst-verified/src/allocator.rs" \
    | grep -v '#\[cfg' | grep -v 'mod ' | grep -oP 'fn \w+' | sort)
VERUS_ALLOC_FN=$(grep 'pub fn\|pub const fn' "$VERUS_CRATE/src/allocator.rs" \
    | grep -v 'proof fn\|spec fn\|open spec' | grep -oP 'fn \w+' | sort)

MISSING_ALLOC=$(comm -23 <(echo "$CATALYST_ALLOC_FN") <(echo "$VERUS_ALLOC_FN"))
if [ -n "$MISSING_ALLOC" ]; then
    echo "Warning: allocator functions in catalyst-verified but missing from verus-verified:"
    echo "$MISSING_ALLOC" | sed 's/^/  /'
    echo "(These functions lack Verus specifications)"
else
    echo "All catalyst-verified allocator functions have Verus counterparts."
fi

# ---- Run Verus verification ----
echo ""
echo "=== Running Verus Verification ==="
cd "$VERUS_CRATE"

echo "Verifying: src/typed_pool.rs"
"$VERUS_BIN" src/typed_pool.rs "$@"

echo ""
echo "Verifying: src/allocator.rs"
"$VERUS_BIN" src/allocator.rs "$@"

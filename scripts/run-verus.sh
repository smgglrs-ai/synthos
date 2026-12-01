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

# Memory types drift detection
CATALYST_MEM_FN_NAMES=$(grep 'pub fn\|pub const fn' "$PROJECT_ROOT/catalyst-verified/src/memory.rs" \
    | grep -v '#\[cfg' | grep -v 'mod ' | grep -oP 'fn \w+' | sort)
VERUS_MEM_FN_NAMES=$(grep 'pub fn\|pub const fn' "$VERUS_CRATE/src/memory.rs" \
    | grep -v 'proof fn\|spec fn\|open spec' | grep -oP 'fn \w+' | sort)

MEM_MISSING=$(comm -23 <(echo "$CATALYST_MEM_FN_NAMES") <(echo "$VERUS_MEM_FN_NAMES"))
if [ -n "$MEM_MISSING" ]; then
    echo "Warning: Functions in catalyst-verified/memory.rs but missing from verus-verified:"
    echo "$MEM_MISSING" | sed 's/^/  /'
    echo "(These functions lack Verus specifications)"
else
    echo "All catalyst-verified memory functions have Verus counterparts."
fi

# Tensor core drift detection (SYNTHOS-073)
CATALYST_TENSOR_FN_NAMES=$(grep 'pub fn' "$PROJECT_ROOT/catalyst-verified/src/tensor.rs" \
    | grep -v '#\[cfg' | grep -v 'mod ' | grep -oP 'fn \w+' | sort)
VERUS_TENSOR_FN_NAMES=$(grep 'pub fn' "$VERUS_CRATE/src/tensor.rs" \
    | grep -v '#\[cfg' | grep -v 'mod ' | grep -oP 'fn \w+' | sort)
TENSOR_MISSING=$(comm -23 <(echo "$CATALYST_TENSOR_FN_NAMES") <(echo "$VERUS_TENSOR_FN_NAMES"))
if [ -n "$TENSOR_MISSING" ]; then
    echo "Warning: Functions in catalyst-verified/tensor.rs but missing from verus-verified:"
    echo "$TENSOR_MISSING" | sed 's/^/  /'
else
    echo "All catalyst-verified tensor functions have Verus counterparts."
fi

# RT model drift detection (SYNTHOS-082)
CATALYST_RT_FN_NAMES=$(grep 'pub fn\|pub const fn' "$PROJECT_ROOT/catalyst-verified/src/rt_model.rs" \
    | grep -v '#\[cfg' | grep -v 'mod ' | grep -oP 'fn \w+' | sort)
VERUS_RT_FN_NAMES=$(grep 'pub fn\|pub const fn' "$VERUS_CRATE/src/rt_model.rs" \
    | grep -v 'proof fn\|spec fn\|open spec' | grep -oP 'fn \w+' | sort)

RT_MISSING=$(comm -23 <(echo "$CATALYST_RT_FN_NAMES") <(echo "$VERUS_RT_FN_NAMES"))
if [ -n "$RT_MISSING" ]; then
    echo "Warning: Functions in catalyst-verified/rt_model.rs but missing from verus-verified:"
    echo "$RT_MISSING" | sed 's/^/  /'
else
    echo "All catalyst-verified rt_model functions have Verus counterparts."
fi

# Typed pool drift detection
CATALYST_FN_NAMES=$(grep 'pub fn\|pub const fn' "$PROJECT_ROOT/catalyst-verified/src/typed_pool.rs" \
    | grep -v '#\[cfg' | grep -v 'mod ' | grep -oP 'fn \w+' | sort)
VERUS_FN_NAMES=$(grep 'pub fn\|pub const fn' "$VERUS_CRATE/src/typed_pool.rs" \
    | grep -v 'proof fn\|spec fn\|open spec' | grep -oP 'fn \w+' | sort)

MISSING=$(comm -23 <(echo "$CATALYST_FN_NAMES") <(echo "$VERUS_FN_NAMES"))
if [ -n "$MISSING" ]; then
    echo "Warning: Functions in catalyst-verified but missing from verus-verified:"
    echo "$MISSING" | sed 's/^/  /'
    echo "(These functions lack Verus specifications)"
else
    echo "All catalyst-verified typed_pool functions have Verus counterparts."
fi

# ---- Run Verus verification ----
echo ""
echo "=== Running Verus Verification ==="
cd "$VERUS_CRATE"

echo "Verifying: src/memory.rs"
"$VERUS_BIN" src/memory.rs "$@"

echo ""
echo "Verifying: src/allocator.rs"
"$VERUS_BIN" src/allocator.rs "$@"

echo ""
echo "Verifying: src/compositor.rs (GPU framebuffer arithmetic)"
"$VERUS_BIN" src/compositor.rs "$@"

echo ""
echo "Verifying: src/cell_protocol.rs (SYNTHOS-085 CellProtocol ring + capability checks)"
"$VERUS_BIN" src/cell_protocol.rs "$@"

echo ""
echo "Verifying: src/rt_model.rs (SYNTHOS-082 RT admission arithmetic + EDF queue model)"
"$VERUS_BIN" src/rt_model.rs "$@"

echo ""
echo "Verifying: src/service_registry.rs (SYNTHOS-086 live-upgrade service re-bind)"
"$VERUS_BIN" src/service_registry.rs "$@"

echo ""
echo "Verifying: src/admission.rs (SYNTHOS-086 patch admission — closure soundness, monotonicity)"
"$VERUS_BIN" src/admission.rs "$@"

echo ""
echo "Verifying: src/tensor.rs (Silicon tensor core — access-bounds theorem)"
"$VERUS_BIN" src/tensor.rs "$@"

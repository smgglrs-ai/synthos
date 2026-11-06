#!/bin/bash
# Build all monomers and user programs, converting them to signed
# Polymer binaries (.poly).
#
# The boot test (test-catalyst-boot.sh) and the USB image script
# (make-boot-usb.sh) look for .poly files at fixed paths under
# monomers/ and programs/. This script produces them.
#
# Usage:
#   ./scripts/build-monomers.sh [--sign] [name ...]
#
#   --sign    Sign with examples/test.key (default if key exists)
#   name ...  Build only the named monomers/programs (directory or
#             package name, e.g. "compositor" or "policy-server")
#
# Prerequisites: polymer-link built (cargo build --release in
# tools/polymer-link), Rust nightly toolchain.

set -e

SCRIPT_DIR=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
PROJECT_ROOT=$(cd "$SCRIPT_DIR/.." && pwd)
cd "$PROJECT_ROOT"

POLYMER_LINK="$PROJECT_ROOT/tools/polymer-link/target/x86_64-unknown-linux-gnu/release/polymer-link"
if [ ! -x "$POLYMER_LINK" ]; then
    echo "Building polymer-link..."
    (cd tools/polymer-link && cargo build --release)
fi

SIGN_ARGS=()
if [ -f examples/test.key ]; then
    SIGN_ARGS=(--sign "$PROJECT_ROOT/examples/test.key")
else
    echo "WARNING: examples/test.key missing — building UNSIGNED binaries"
fi

# Collect build targets: (dir, package_name)
targets=()
for dir in monomers/*/ programs/*/ examples/init/primer/ examples/services/shm_server/; do
    [ -f "$dir/Cargo.toml" ] || continue
    pkg=$(grep -m1 '^name' "$dir/Cargo.toml" | sed 's/.*"\(.*\)".*/\1/')
    [ -n "$pkg" ] || continue
    targets+=("$dir|$pkg")
done

# Optional filter
filter=()
for arg in "$@"; do
    case $arg in
        --sign) ;;
        *) filter+=("$arg") ;;
    esac
done

build_one() {
    local dir="$1" pkg="$2"
    local label=$(basename "$dir")

    # Skip filtered-out targets
    if [ ${#filter[@]} -gt 0 ]; then
        local keep=0
        for f in "${filter[@]}"; do
            [ "$f" = "$label" ] || [ "$f" = "$pkg" ] && keep=1
        done
        [ $keep -eq 1 ] || return 0
    fi

    echo "--- $label"

    # Build with the kernel's custom target (root .cargo/config.toml)
    (cd "$dir" && cargo build --release) > /dev/null

    # Locate ELF
    local elf="$dir/target/x86_64-synthos-catalyst/release/$pkg"
    if [ ! -f "$elf" ]; then
        echo "  ERROR: ELF not found at $elf"
        return 1
    fi

    # Manifest (policy/intent), if the monomer has one
    local manifest_args=()
    local toml=$(ls "$dir"/*.toml 2>/dev/null | grep -v Cargo.toml | head -1)
    if [ -n "$toml" ]; then
        manifest_args=(--manifest "$toml")
    fi

    "$POLYMER_LINK" link "$elf" -o "$dir/$pkg.poly" \
        "${SIGN_ARGS[@]}" "${manifest_args[@]}" 2>&1 | grep -E "Successfully|Error" || true
}

FAILED=0
for t in "${targets[@]}"; do
    dir="${t%%|*}"; pkg="${t##*|}"
    build_one "$dir" "$pkg" || FAILED=1
done

echo ""
if [ $FAILED -eq 0 ]; then
    echo "✓ All targets built:"
    ls -1 monomers/*/*.poly programs/*/*.poly 2>/dev/null | sed 's/^/  /'
else
    echo "✗ Some targets failed"
    exit 1
fi

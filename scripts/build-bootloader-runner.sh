#!/bin/bash
# Build bootloader-runner for host (bypasses workspace kernel target config)
#
# The issue: .cargo/config.toml in parent directories is inherited and additive.
# The workspace root has build-std=["core","alloc"] which conflicts with host std.
# Solution: Build in /tmp to escape parent config entirely.

set -e

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
TEMP_DIR=$(mktemp -d)

echo "Building bootloader-runner for host..."

# Copy source to temp location (escapes parent .cargo/config.toml)
cp -r "$SCRIPT_DIR/bootloader-runner" "$TEMP_DIR/"
cd "$TEMP_DIR/bootloader-runner"

# Build with standard host toolchain (no build-std)
echo "Running cargo build..."
cargo +nightly build --release -vv 2>&1 | grep -E "(Compiling bootloader-runner|Finished|Running.*rustc.*bootloader-runner)" | tail -10

# Find the binary (cargo puts it in target-specific subdirectory)
BINARY=$(find target -name "bootloader-runner" -type f -executable 2>/dev/null | head -1)

if [ -z "$BINARY" ]; then
    echo "Error: Binary not found in target/"
    ls -la target/ || true
    exit 1
fi

echo "Found binary: $BINARY"

# Copy binary back
mkdir -p "$SCRIPT_DIR/bootloader-runner/target/release"
cp "$BINARY" "$SCRIPT_DIR/bootloader-runner/target/release/"

# Cleanup
rm -rf "$TEMP_DIR"

echo "✅ bootloader-runner built successfully"
echo "Binary: $SCRIPT_DIR/bootloader-runner/target/release/bootloader-runner"

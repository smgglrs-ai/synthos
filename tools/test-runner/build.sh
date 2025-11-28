#!/bin/bash
set -e

# Helper script to BUILD the test runner in isolation
# This avoids the .cargo/config.toml build-std conflict from the root workspace

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PROJECT_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
TEMP_DIR=$(mktemp -d)

echo "Building test-runner in isolation..."

# Copy runner source
cp -r "$SCRIPT_DIR" "$TEMP_DIR/test-runner"

# Go there
cd "$TEMP_DIR/test-runner"

# Build
cargo build --release
find target -type f -name "test-runner"

# Copy binary back
mkdir -p "$SCRIPT_DIR/target/release"
# Find the binary (more robust than hardcoded path)
BINARY=$(find target -name "test-runner" -type f -executable | head -n 1)
cp "$BINARY" "$SCRIPT_DIR/target/release/"

# Cleanup
rm -rf "$TEMP_DIR"

echo "✓ Test Runner built at: tools/test-runner/target/release/test-runner"
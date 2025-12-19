#!/bin/bash
# Build script for SynthOS CPU stress test programs
# Phase 7C: Builds cpu_loop1 and cpu_loop2

set -e

# Color output
RED='\033[0;31m'
GREEN='\033[0;32m'
YELLOW='\033[1;33m'
NC='\033[0m' # No Color

echo -e "${GREEN}========================================${NC}"
echo -e "${GREEN}Building SynthOS CPU Stress Tests${NC}"
echo -e "${GREEN}========================================${NC}"

# Configuration
PROGRAMS=("cpu_loop1" "cpu_loop2")
POLYMER_LINK="../../tools/polymer-link/target/x86_64-unknown-linux-gnu/release/polymer-link"
ESP_MOUNT="/tmp/synthos-esp"

# Check if polymer-link exists
if [ ! -f "$POLYMER_LINK" ]; then
    echo -e "${RED}ERROR: polymer-link not found at $POLYMER_LINK${NC}"
    echo "Build it first: cd tools/polymer-link && cargo build --release"
    exit 1
fi

# Step 1: Build libsynthos
echo ""
echo -e "${YELLOW}[1/3] Building libsynthos library...${NC}"
# Build from its own directory so it uses its .cargo/config.toml
(cd ../../libsynthos && cargo build --release --quiet)
if [ $? -ne 0 ]; then
    echo -e "${RED}ERROR: Failed to build libsynthos${NC}"
    exit 1
fi
echo -e "${GREEN}  ✓ libsynthos built${NC}"

# Step 2: Build each program
echo ""
echo -e "${YELLOW}[2/3] Building stress test programs...${NC}"

for PROGRAM in "${PROGRAMS[@]}"; do
    echo -e "  Building ${PROGRAM}..."

    # Build in subshell to preserve directory
    (
        cd $PROGRAM

        # Build binary using cargo (creates ELF)
        # Note: cargo uses local Cargo.toml, not workspace
        cargo build --release \
              --target ../../../x86_64-synthos-catalyst.json \
              -Z build-std=core,compiler_builtins \
              -Z build-std-features=compiler-builtins-mem \
              2>&1 | grep -E "(Compiling|Finished|error)" || true

        # Cargo output is at target/x86_64-synthos-catalyst/release/$PROGRAM
        ELF_BIN="target/x86_64-synthos-catalyst/release/$PROGRAM"

        if [ ! -f "$ELF_BIN" ]; then
            echo -e "${RED}ERROR: Failed to compile $PROGRAM (binary not found)${NC}"
            ls -la target/x86_64-synthos-catalyst/release/ 2>&1 | head -5
            exit 1
        fi

        # Link ELF to .poly using polymer-link
        ../$POLYMER_LINK link $ELF_BIN -o $PROGRAM.poly 2>&1 | grep -v "^$"

        if [ $? -ne 0 ] || [ ! -f "$PROGRAM.poly" ]; then
            echo -e "${RED}ERROR: Failed to link $PROGRAM.poly${NC}"
            exit 1
        fi

        # Report size
        SIZE=$(stat -c%s $PROGRAM.poly 2>/dev/null || stat -f%z $PROGRAM.poly 2>/dev/null)
        echo -e "${GREEN}    ✓ ${PROGRAM^^}.POLY ($SIZE bytes)${NC}"
    )

    if [ $? -ne 0 ]; then
        echo -e "${RED}Build failed for $PROGRAM${NC}"
        exit 1
    fi
done

# Step 3: Deploy to ESP
echo ""
echo -e "${YELLOW}[3/3] Deploying to ESP...${NC}"

# Create ESP programs directory
mkdir -p $ESP_MOUNT/EFI/SYNTHOS/PROGRAMS

for PROGRAM in "${PROGRAMS[@]}"; do
    cp $PROGRAM/$PROGRAM.poly $ESP_MOUNT/EFI/SYNTHOS/PROGRAMS/${PROGRAM^^}.POLY
    echo -e "${GREEN}  ✓ Deployed ${PROGRAM^^}.POLY${NC}"
done

echo ""
echo -e "${GREEN}========================================${NC}"
echo -e "${GREEN}Build complete!${NC}"
echo -e "${GREEN}========================================${NC}"
echo ""
echo "Programs built:"
for PROGRAM in "${PROGRAMS[@]}"; do
    SIZE=$(stat -c%s $PROGRAM/$PROGRAM.poly 2>/dev/null || stat -f%z $PROGRAM/$PROGRAM.poly 2>/dev/null)
    echo "  - ${PROGRAM^^}.POLY ($SIZE bytes)"
done

echo ""
echo "To test: ./scripts/test-catalyst-boot.sh"

#!/bin/bash
# SynthOS Runtime Coverage Collection Script
#
# This script:
# 1. Builds the kernel with coverage instrumentation
# 2. Converts to Polymer format and builds ESP image
# 3. Runs it in QEMU with serial output captured
# 4. Extracts coverage data from serial output
# 5. Generates an HTML coverage report
#
# Prerequisites:
#   - Rust nightly toolchain
#   - minicov dependency in Cargo.toml
#   - grcov: cargo install grcov
#
# Usage:
#   ./run-coverage.sh              # Build, run, and generate report
#   ./run-coverage.sh --report     # Generate report from existing data
#   ./run-coverage.sh --clean      # Clean coverage artifacts

set -e

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
PROJECT_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
cd "$PROJECT_ROOT"
TARGET_DIR="$PROJECT_ROOT/target"
COVERAGE_DIR="$TARGET_DIR/coverage"
SERIAL_OUTPUT="$COVERAGE_DIR/serial-output.txt"
PROFRAW_FILE="$COVERAGE_DIR/coverage.profraw"
REPORT_DIR="$COVERAGE_DIR/report"
ESP_IMG="$COVERAGE_DIR/esp.img"

# Colors
GREEN='\033[0;32m'
YELLOW='\033[1;33m'
RED='\033[0;31m'
NC='\033[0m'

echo "════════════════════════════════════════════════════════════════"
echo "  SynthOS Runtime Coverage Collection"
echo "════════════════════════════════════════════════════════════════"
echo ""

# Parse arguments
case "${1:-}" in
    --clean)
        echo "Cleaning coverage artifacts..."
        rm -rf "$COVERAGE_DIR"
        echo "Done."
        exit 0
        ;;
    --report)
        if [ ! -f "$PROFRAW_FILE" ]; then
            echo -e "${RED}Error: No coverage data found at $PROFRAW_FILE${NC}"
            echo "Run './run-coverage.sh' first to collect coverage data."
            exit 1
        fi
        ;;
    --help)
        echo "Usage:"
        echo "  ./run-coverage.sh              Build, run, and generate report"
        echo "  ./run-coverage.sh --report     Generate report from existing data"
        echo "  ./run-coverage.sh --clean      Clean coverage artifacts"
        exit 0
        ;;
    "")
        # Default: full run
        ;;
    *)
        echo "Unknown option: $1"
        exit 1
        ;;
esac

mkdir -p "$COVERAGE_DIR"

# Step 1: Build with coverage instrumentation
if [ "${1:-}" != "--report" ]; then
    echo -e "${YELLOW}Step 1: Building kernel with coverage instrumentation...${NC}"
    echo ""

    # Check for required tools
    if ! command -v grcov &> /dev/null; then
        echo -e "${RED}Error: grcov not found. Install with: cargo install grcov${NC}"
        exit 1
    fi

    # Build polymer-link first (needs host toolchain)
    echo "Building polymer-link..."
    cd "$SCRIPT_DIR/tools/polymer-link"
    cargo build --release 2>&1 | tail -3
    POLYMER_LINK="$SCRIPT_DIR/tools/polymer-link/target/x86_64-unknown-linux-gnu/release/polymer-link"
    cd "$SCRIPT_DIR"
    echo ""

    # Build with coverage flags
    # Note: We keep .cargo/config.toml and pass coverage flags via RUSTFLAGS
    # The custom target (x86_64-synthos-catalyst) is required for the kernel
    export RUSTFLAGS="-Cinstrument-coverage -Zno-profiler-runtime"
    export CARGO_INCREMENTAL=0

    echo "Building with: RUSTFLAGS='$RUSTFLAGS'"
    echo "(This may take a while with build-std...)"
    cargo build -p catalyst --features coverage --release 2>&1 || {
        echo -e "${RED}Build failed. See errors above.${NC}"
        exit 1
    }

    echo ""
    echo -e "${GREEN}Kernel build complete.${NC}"
    echo ""

    # Step 2: Convert to Polymer and create ESP
    echo -e "${YELLOW}Step 2: Creating Polymer binary and ESP image...${NC}"
    echo ""

    KERNEL_ELF="$TARGET_DIR/x86_64-synthos-catalyst/release/catalyst"
    KERNEL_POLY="$COVERAGE_DIR/catalyst.poly"

    if [ ! -f "$KERNEL_ELF" ]; then
        echo -e "${RED}Error: Kernel binary not found at $KERNEL_ELF${NC}"
        exit 1
    fi

    # Convert to Polymer format
    "$POLYMER_LINK" link "$KERNEL_ELF" -o "$KERNEL_POLY" 2>&1 | tail -5
    echo "Polymer binary created: $(ls -lh "$KERNEL_POLY" | awk '{print $5}')"

    # Build UEFI bootloader (unset coverage flags - bootloader doesn't need coverage)
    echo "Building UEFI bootloader..."
    unset RUSTFLAGS
    cd "$SCRIPT_DIR/bootloader-uefi"
    cargo build --release 2>&1 || {
        echo -e "${RED}Bootloader build failed. See errors above.${NC}"
        exit 1
    }
    BOOTLOADER="$SCRIPT_DIR/bootloader-uefi/target/x86_64-unknown-uefi/release/synthos-boot.efi"
    cd "$SCRIPT_DIR"

    # Create ESP image
    echo "Creating ESP image..."
    dd if=/dev/zero of="$ESP_IMG" bs=1M count=33 2>/dev/null
    mkfs.fat -F 32 "$ESP_IMG" 2>/dev/null

    # Create directory structure
    TMPDIR=$(mktemp -d)
    mkdir -p "$TMPDIR/EFI/BOOT"
    mkdir -p "$TMPDIR/EFI/SYNTHOS"
    cp "$BOOTLOADER" "$TMPDIR/EFI/BOOT/BOOTX64.EFI"
    cp "$KERNEL_POLY" "$TMPDIR/EFI/SYNTHOS/CATALYST.POLY"
    mcopy -i "$ESP_IMG" -s "$TMPDIR/EFI" ::
    rm -rf "$TMPDIR"

    echo -e "${GREEN}ESP image created: $ESP_IMG${NC}"
    echo ""

    # Step 3: Run in QEMU with serial capture
    echo -e "${YELLOW}Step 3: Running kernel in QEMU...${NC}"
    echo ""

    # Check for OVMF
    OVMF_CODE="/usr/share/edk2/ovmf/OVMF_CODE_4M.qcow2"
    OVMF_FORMAT="qcow2"
    if [ ! -f "$OVMF_CODE" ]; then
        OVMF_CODE="/usr/share/edk2/ovmf/OVMF_CODE.fd"
        OVMF_FORMAT="raw"
    fi
    if [ ! -f "$OVMF_CODE" ]; then
        OVMF_CODE="/usr/share/OVMF/OVMF_CODE.fd"
        OVMF_FORMAT="raw"
    fi
    if [ ! -f "$OVMF_CODE" ]; then
        echo -e "${RED}Error: OVMF not found. Install edk2-ovmf package.${NC}"
        exit 1
    fi

    echo "Capturing serial output to: $SERIAL_OUTPUT"

    timeout 120 qemu-system-x86_64 \
        -drive if=pflash,format=$OVMF_FORMAT,readonly=on,file="$OVMF_CODE" \
        -drive format=raw,file="$ESP_IMG" \
        -serial file:"$SERIAL_OUTPUT" \
        -nographic \
        -m 256M \
        -device isa-debug-exit,iobase=0xf4,iosize=0x04 \
        -no-reboot \
        2>&1 || true

    echo ""
    echo -e "${GREEN}QEMU execution complete.${NC}"
    echo ""

    # Step 4: Extract coverage data from serial output
    echo -e "${YELLOW}Step 4: Extracting coverage data...${NC}"
    echo ""

    if [ ! -f "$SERIAL_OUTPUT" ]; then
        echo -e "${RED}Error: No serial output captured.${NC}"
        exit 1
    fi

    # Look for coverage markers and extract data
    if grep -q "PROFRAW:" "$SERIAL_OUTPUT"; then
        echo "Found coverage data markers."

        # Extract binary data between PROFRAW: and :WARFORP markers
        python3 -c "
import sys
try:
    with open('$SERIAL_OUTPUT', 'rb') as f:
        data = f.read()
    start_marker = b'PROFRAW:'
    end_marker = b':WARFORP'
    start_idx = data.find(start_marker)
    if start_idx == -1:
        print('Start marker not found')
        sys.exit(1)
    end_idx = data.find(end_marker, start_idx)
    if end_idx == -1:
        print('End marker not found')
        sys.exit(1)
    profraw_data = data[start_idx + len(start_marker):end_idx]
    with open('$PROFRAW_FILE', 'wb') as f:
        f.write(profraw_data)
    print(f'Extracted {len(profraw_data)} bytes of coverage data')
except Exception as e:
    print(f'Error extracting coverage: {e}')
    sys.exit(1)
" || {
            echo -e "${YELLOW}Python extraction failed${NC}"
            exit 1
        }
    else
        echo -e "${YELLOW}No coverage markers found in serial output.${NC}"
        echo "This could mean:"
        echo "  1. The 'coverage' feature is not enabled"
        echo "  2. The kernel didn't reach the coverage emission point"
        echo "  3. Serial output was truncated"
        echo ""
        echo "Checking serial output (last 50 lines)..."
        tail -50 "$SERIAL_OUTPUT" 2>/dev/null || echo "(no output)"
        exit 1
    fi
fi

# Step 5: Generate coverage report
echo -e "${YELLOW}Step 5: Generating coverage report...${NC}"
echo ""

if [ ! -f "$PROFRAW_FILE" ] || [ ! -s "$PROFRAW_FILE" ]; then
    echo -e "${RED}Error: No coverage data available.${NC}"
    exit 1
fi

# Find the built binary
KERNEL_BIN="$TARGET_DIR/x86_64-synthos-catalyst/release/catalyst"
if [ ! -f "$KERNEL_BIN" ]; then
    KERNEL_BIN=$(find "$TARGET_DIR" -name "catalyst" -type f -executable 2>/dev/null | head -1)
fi

if [ -z "$KERNEL_BIN" ] || [ ! -f "$KERNEL_BIN" ]; then
    echo -e "${RED}Error: Cannot find kernel binary.${NC}"
    exit 1
fi

echo "Using binary: $KERNEL_BIN"
echo "Using profraw: $PROFRAW_FILE"
echo ""

# Generate HTML report with grcov
rm -rf "$REPORT_DIR"
grcov "$PROFRAW_FILE" \
    -b "$KERNEL_BIN" \
    -s "$SCRIPT_DIR" \
    -t html \
    -o "$REPORT_DIR" \
    --ignore-not-existing \
    --ignore "/*" \
    2>&1 || {
        echo -e "${YELLOW}grcov HTML generation had issues, trying lcov...${NC}"
        grcov "$PROFRAW_FILE" \
            -b "$KERNEL_BIN" \
            -s "$SCRIPT_DIR" \
            -t lcov \
            -o "$COVERAGE_DIR/coverage.lcov" \
            --ignore-not-existing \
            2>&1 || true
    }

echo ""
echo "════════════════════════════════════════════════════════════════"
echo -e "${GREEN}  Coverage Report Generated${NC}"
echo "════════════════════════════════════════════════════════════════"
echo ""
echo "HTML Report: $REPORT_DIR/index.html"
echo "Raw Data:    $PROFRAW_FILE"
echo ""
echo "To view the report:"
echo "  xdg-open $REPORT_DIR/index.html"
echo ""

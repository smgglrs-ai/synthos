#!/bin/bash
# Automated TLA+ → Kani Refinement Coverage Checker
# Verifies that TLA+ invariants/properties have corresponding Kani harnesses

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PROJECT_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"

# ANSI color codes
RED='\033[0;31m'
GREEN='\033[0;32m'
YELLOW='\033[1;33m'
BLUE='\033[0;34m'
NC='\033[0m' # No Color

# Counters
TOTAL_PROPERTIES=0
COVERED_PROPERTIES=0
MISSING_COVERAGE=()

echo -e "${BLUE}════════════════════════════════════════════════════════════════${NC}"
echo -e "${BLUE}  SynthOS TLA+ → Kani Refinement Coverage Checker${NC}"
echo -e "${BLUE}════════════════════════════════════════════════════════════════${NC}"
echo ""

# Function to check if a property has corresponding Kani harness
check_property_coverage() {
    local spec_file="$1"
    local property_name="$2"
    local rust_module="$3"

    TOTAL_PROPERTIES=$((TOTAL_PROPERTIES + 1))

    # Search for harness name matching the property
    # Convention: TLA+ property "MessageArrival" → Kani "verify_message_arrival"
    local harness_pattern=$(echo "$property_name" | sed 's/\([A-Z]\)/_\L\1/g' | sed 's/^_/verify_/')

    # Search in rust files for the harness
    if grep -r "#\[kani::proof\]" "$PROJECT_ROOT/catalyst/src" "$PROJECT_ROOT/catalyst-verified/src" 2>/dev/null | \
       grep -q -i "fn ${harness_pattern}"; then
        echo -e "  ${GREEN}✓${NC} $property_name → ${harness_pattern}"
        COVERED_PROPERTIES=$((COVERED_PROPERTIES + 1))
        return 0
    else
        echo -e "  ${RED}✗${NC} $property_name → ${harness_pattern} ${RED}(MISSING)${NC}"
        MISSING_COVERAGE+=("$spec_file: $property_name")
        return 1
    fi
}

# Parse TLA+ .cfg file for invariants and properties
parse_tla_spec() {
    local spec_file="$1"
    local spec_name=$(basename "$spec_file" .cfg)

    echo -e "${YELLOW}━━━ $spec_name ━━━${NC}"

    # Extract invariants from INVARIANTS section (indented lines between sections)
    local invariants=$(sed -n '/^INVARIANTS$/,/^$/p' "$spec_file" 2>/dev/null | \
                      grep '^\s\+[A-Z]' | sed 's/^\s*//')

    # Extract properties from PROPERTIES section
    local properties=$(sed -n '/^PROPERTIES$/,/^$/p' "$spec_file" 2>/dev/null | \
                      grep '^\s\+[A-Z]' | sed 's/^\s*//')

    # Map spec to Rust module
    local rust_module=""
    case "$spec_name" in
        "Scheduler") rust_module="catalyst/src/scheduler.rs" ;;
        "IPCProtocol") rust_module="catalyst/src/ipc.rs" ;;
        "MemoryCapability") rust_module="catalyst/src/memory.rs" ;;
        "PageTable") rust_module="catalyst/src/paging.rs" ;;
        "InterruptHandling") rust_module="catalyst/src/interrupts.rs" ;;
        "SyscallSemantics") rust_module="catalyst/src/syscall/" ;;
        *) rust_module="catalyst/src" ;;
    esac

    if [ -n "$invariants" ]; then
        echo "Invariants:"
        while IFS= read -r inv; do
            [ -z "$inv" ] && continue
            check_property_coverage "$spec_file" "$inv" "$rust_module" || true
        done <<< "$invariants"
    fi

    if [ -n "$properties" ]; then
        echo "Properties:"
        while IFS= read -r prop; do
            [ -z "$prop" ] && continue
            check_property_coverage "$spec_file" "$prop" "$rust_module" || true
        done <<< "$properties"
    fi

    echo ""
}

# Main processing
if [ -d "$PROJECT_ROOT/formal/tla" ]; then
    for cfg in "$PROJECT_ROOT/formal/tla"/*.cfg; do
        if [ -f "$cfg" ]; then
            parse_tla_spec "$cfg"
        fi
    done
else
    echo -e "${RED}Error: formal/tla directory not found${NC}"
    exit 1
fi

# Summary
echo -e "${BLUE}════════════════════════════════════════════════════════════════${NC}"
echo -e "${BLUE}  COVERAGE SUMMARY${NC}"
echo -e "${BLUE}════════════════════════════════════════════════════════════════${NC}"
echo ""
echo -e "Total TLA+ properties: $TOTAL_PROPERTIES"
echo -e "Covered by Kani: ${GREEN}$COVERED_PROPERTIES${NC}"
echo -e "Missing coverage: ${RED}$((TOTAL_PROPERTIES - COVERED_PROPERTIES))${NC}"

if [ $COVERED_PROPERTIES -eq 0 ]; then
    COVERAGE_PCT=0
else
    COVERAGE_PCT=$((COVERED_PROPERTIES * 100 / TOTAL_PROPERTIES))
fi

echo ""
if [ $COVERAGE_PCT -ge 90 ]; then
    echo -e "Refinement coverage: ${GREEN}${COVERAGE_PCT}%${NC} ✅"
elif [ $COVERAGE_PCT -ge 70 ]; then
    echo -e "Refinement coverage: ${YELLOW}${COVERAGE_PCT}%${NC} ⚠️"
else
    echo -e "Refinement coverage: ${RED}${COVERAGE_PCT}%${NC} ❌"
fi

# List missing coverage
if [ ${#MISSING_COVERAGE[@]} -gt 0 ]; then
    echo ""
    echo -e "${YELLOW}Missing Kani harnesses for TLA+ properties:${NC}"
    for missing in "${MISSING_COVERAGE[@]}"; do
        echo -e "  ${RED}•${NC} $missing"
    done
fi

echo ""
echo -e "${BLUE}════════════════════════════════════════════════════════════════${NC}"

# Exit with error if coverage below threshold
if [ $COVERAGE_PCT -lt 70 ]; then
    exit 1
fi

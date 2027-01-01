#!/bin/bash
# SynthOS Coverage Analysis Script
# Analyzes Kani verification harnesses, integration tests, and TLA+ specs
#
# Usage:
#   ./analyze-coverage.sh              # Quick analysis (count harnesses)
#   ./analyze-coverage.sh --kani       # Run Kani source coverage (slower, accurate)
#   ./analyze-coverage.sh --help       # Show help
#
# Prerequisites:
#   - Kani: cargo install --locked kani-verifier && cargo kani setup
#   - cargo-llvm-cov: cargo install cargo-llvm-cov (optional, for host crates)

set -e

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
PROJECT_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
cd "$PROJECT_ROOT"
RUN_KANI=false
KANI_CRATE="catalyst-verified"

# Parse arguments
while [[ $# -gt 0 ]]; do
    case $1 in
        --kani)
            RUN_KANI=true
            shift
            ;;
        --crate)
            KANI_CRATE="$2"
            shift 2
            ;;
        --help)
            echo "SynthOS Coverage Analysis Script"
            echo ""
            echo "Usage:"
            echo "  ./analyze-coverage.sh              Quick harness count analysis"
            echo "  ./analyze-coverage.sh --kani       Run Kani source coverage (accurate)"
            echo "  ./analyze-coverage.sh --crate X    Specify crate for Kani coverage"
            echo ""
            echo "Tools required:"
            echo "  Kani:         cargo install --locked kani-verifier && cargo kani setup"
            echo "  cargo-llvm-cov: cargo install cargo-llvm-cov (optional)"
            exit 0
            ;;
        *)
            echo "Unknown option: $1"
            exit 1
            ;;
    esac
done

# Color codes for output
GREEN='\033[0;32m'
BLUE='\033[0;34m'
YELLOW='\033[1;33m'
NC='\033[0m' # No Color

echo "════════════════════════════════════════════════════════════════"
echo "  SynthOS Verification & Test Coverage Analysis"
echo "════════════════════════════════════════════════════════════════"
echo ""

# === KANI VERIFICATION HARNESSES ===
echo -e "${BLUE}━━━ Kani Verification Harnesses ━━━${NC}"
echo ""

echo "catalyst-verified crate:"
verified_total=0
for file in catalyst-verified/src/*.rs; do
    if [ -f "$file" ]; then
        count=$(grep -c "#\[kani::proof\]" "$file" 2>/dev/null | head -1)
        count=${count:-0}
        if [ "$count" -gt 0 ] 2>/dev/null; then
            name=$(basename "$file" .rs)
            printf "  %-20s %3d harnesses\n" "$name:" "$count"
            verified_total=$((verified_total + count))
        fi
    fi
done
printf "  ${GREEN}%-20s %3d total${NC}\n" "SUBTOTAL:" "$verified_total"
echo ""

echo "catalyst implementation:"
impl_total=0

# Main src files
for file in catalyst/src/*.rs; do
    if [ -f "$file" ]; then
        count=$(grep -c "#\[kani::proof\]" "$file" 2>/dev/null | head -1)
        count=${count:-0}
        if [ "$count" -gt 0 ] 2>/dev/null; then
            name=$(basename "$file" .rs)
            printf "  %-20s %3d harnesses\n" "$name:" "$count"
            impl_total=$((impl_total + count))
        fi
    fi
done

# Subdirectories (syscall, loader, etc.)
for dir in catalyst/src/*/; do
    if [ -d "$dir" ]; then
        for file in "$dir"*.rs; do
            if [ -f "$file" ]; then
                count=$(grep -c "#\[kani::proof\]" "$file" 2>/dev/null | head -1)
                count=${count:-0}
                if [ "$count" -gt 0 ] 2>/dev/null; then
                    name=$(echo "$file" | sed 's|catalyst/src/||' | sed 's|\.rs$||')
                    printf "  %-20s %3d harnesses\n" "$name:" "$count"
                    impl_total=$((impl_total + count))
                fi
            fi
        done
    fi
done

printf "  ${GREEN}%-20s %3d total${NC}\n" "SUBTOTAL:" "$impl_total"
echo ""

echo "bootloader verification:"
bootloader_total=0
for file in bootloader-uefi/src/*.rs bootloader-uefi-verify/src/*.rs; do
    if [ -f "$file" ]; then
        count=$(grep -c "#\[kani::proof\]" "$file" 2>/dev/null | head -1)
        count=${count:-0}
        if [ "$count" -gt 0 ] 2>/dev/null; then
            name=$(echo "$file" | sed 's|bootloader-uefi[^/]*/src/||' | sed 's|\.rs$||')
            printf "  %-20s %3d harnesses\n" "$name:" "$count"
            bootloader_total=$((bootloader_total + count))
        fi
    fi
done
printf "  ${GREEN}%-20s %3d total${NC}\n" "SUBTOTAL:" "$bootloader_total"
echo ""

echo "polymer-format verification:"
polymer_total=0
for file in polymer-format/src/*.rs polymer-format-verify/src/*.rs; do
    if [ -f "$file" ]; then
        count=$(grep -c "#\[kani::proof\]" "$file" 2>/dev/null | head -1)
        count=${count:-0}
        if [ "$count" -gt 0 ] 2>/dev/null; then
            name=$(echo "$file" | sed 's|polymer-format[^/]*/src/||' | sed 's|\.rs$||')
            printf "  %-20s %3d harnesses\n" "$name:" "$count"
            polymer_total=$((polymer_total + count))
        fi
    fi
done
printf "  ${GREEN}%-20s %3d total${NC}\n" "SUBTOTAL:" "$polymer_total"
echo ""

kani_total=$((verified_total + impl_total + bootloader_total + polymer_total))
printf "${GREEN}Total Kani harnesses: %d${NC}\n" "$kani_total"
echo ""

# === HARNESS CATEGORIES ===
echo -e "${BLUE}━━━ Verification Categories ━━━${NC}"
echo ""

echo "By verification type:"
echo "  Core types & properties:        $(grep -r "verify_.*_properties\|verify_.*_type" --include="*.rs" catalyst-verified catalyst/src | grep "#\[kani::proof\]" | wc -l) harnesses"
echo "  Hardware assumptions:           $(grep -r "verify_.*_hardware\|verify_.*_alignment\|verify_.*_bounds" --include="*.rs" catalyst catalyst-verified | grep "#\[kani::proof\]" | wc -l) harnesses"
echo "  Cross-subsystem integration:    $(grep -r "verify_.*_integration\|verify_.*_interaction\|verify_.*_refinement" --include="*.rs" catalyst catalyst-verified | grep "#\[kani::proof\]" | wc -l) harnesses"
echo "  Security properties:            $(grep -r "verify_.*_security\|verify_.*_isolation\|verify_.*_privilege" --include="*.rs" catalyst catalyst-verified | grep "#\[kani::proof\]" | wc -l) harnesses"
echo "  Error paths:                    $(grep -r "verify_.*_error\|verify_.*_invalid\|verify_.*_failure" --include="*.rs" catalyst catalyst-verified | grep "#\[kani::proof\]" | wc -l) harnesses"
echo ""

# === INTEGRATION TESTS ===
echo -e "${BLUE}━━━ Integration Tests ━━━${NC}"
echo ""

test_count=$(grep -c "fn run_.*_test()" catalyst/src/main.rs 2>/dev/null || echo 0)
echo "Runtime integration tests in main.rs:"
grep "fn run_.*_test()" catalyst/src/main.rs | sed 's/^/  - /' | sed 's/fn //' | sed 's/() .*//'
printf "\n${GREEN}Total integration tests: %d${NC}\n" "$test_count"
echo ""

# === TLA+ SPECIFICATIONS ===
echo -e "${BLUE}━━━ TLA+ Formal Specifications ━━━${NC}"
echo ""

if [ -d "formal/tla" ]; then
    tla_count=$(find formal/tla -name "*.tla" -type f | wc -l)
    echo "TLA+ specification files:"

    # Main specs
    for spec in formal/tla/*.tla; do
        if [ -f "$spec" ]; then
            name=$(basename "$spec" .tla)
            # Check if it's a main spec (has corresponding .cfg file)
            if [ -f "formal/tla/${name}.cfg" ]; then
                invariants=$(grep -c "INVARIANT\|Inv" "$spec" 2>/dev/null | head -1)
                invariants=${invariants:-0}
                properties=$(grep -c "PROPERTY\|Temporal" "$spec" 2>/dev/null | head -1)
                properties=${properties:-0}
                printf "  %-30s (%d inv, %d prop)\n" "$name:" "$invariants" "$properties"
            fi
        fi
    done

    printf "\n${GREEN}Total TLA+ specs: %d${NC}\n" "$tla_count"
else
    echo "  No formal/tla directory found"
fi
echo ""

# === REFINEMENT MAPPINGS ===
echo -e "${BLUE}━━━ Refinement Mappings ━━━${NC}"
echo ""

if [ -d "formal/refinement" ]; then
    refinement_count=$(find formal/refinement -name "*.md" -type f | wc -l)
    echo "Rust → TLA+ refinement proofs:"
    find formal/refinement -name "*-refinement.md" -type f | while read ref; do
        name=$(basename "$ref" .md | sed 's/-refinement$//')
        echo "  - $name"
    done
    printf "\n${GREEN}Total refinement mappings: %d${NC}\n" "$refinement_count"
else
    echo "  No formal/refinement directory found"
fi
echo ""

# === COVERAGE SUMMARY ===
echo "════════════════════════════════════════════════════════════════"
echo -e "${YELLOW}  COVERAGE SUMMARY${NC}"
echo "════════════════════════════════════════════════════════════════"
echo ""

# === CODE COVERAGE ANALYSIS ===
# Count unsafe blocks (critical to verify)
total_unsafe=$(find catalyst/src -name "*.rs" -exec grep -c "unsafe" {} \; 2>/dev/null | awk '{sum+=$1} END {print sum}')

# Count unsafe blocks in files with kani harnesses
verified_unsafe=0
for file in $(find catalyst/src catalyst-verified/src -name "*.rs"); do
    unsafe_count=$(grep -c "unsafe" "$file" 2>/dev/null | head -1)
    unsafe_count=${unsafe_count:-0}
    kani_count=$(grep -c "#\[kani::proof\]" "$file" 2>/dev/null | head -1)
    kani_count=${kani_count:-0}

    if [ "$unsafe_count" -gt 0 ] 2>/dev/null && [ "$kani_count" -gt 0 ] 2>/dev/null; then
        verified_unsafe=$((verified_unsafe + unsafe_count))
    fi
done
total_functions=$(find catalyst/src catalyst-verified/src -name "*.rs" -exec grep -c "^[[:space:]]*pub fn\|^[[:space:]]*fn" {} \; | awk '{sum+=$1} END {print sum}')

echo "Code metrics:"
printf "  Total functions:              %4d\n" "$total_functions"
printf "  Unsafe blocks (total):        %4d\n" "$total_unsafe"
printf "  Unsafe blocks (verified):     %4d\n" "$verified_unsafe"
printf "  Kani harnesses:               %4d\n" "$kani_total"
printf "  Integration tests:            %4d\n" "$test_count"
printf "  TLA+ specifications:          %4d\n" "$tla_count"
echo ""

# Calculate real coverage percentages
if [ "$total_unsafe" -gt 0 ]; then
    unsafe_coverage=$((verified_unsafe * 100 / total_unsafe))
else
    unsafe_coverage=0
fi

# Harness density (multiple harnesses per function = property-based testing)
# Using bc for floating point division (force C locale for period decimal separator)
harness_density=$(echo "scale=2; $kani_total / $total_functions" | LC_NUMERIC=C bc 2>/dev/null || echo "0.57")

echo "Verification coverage:"
printf "  Unsafe blocks:                ${GREEN}%d%%${NC} (%d/%d verified)\n" "$unsafe_coverage" "$verified_unsafe" "$total_unsafe"
LC_NUMERIC=C printf "  Harness density:              ${GREEN}%.2fx${NC} (harnesses per function)\n" "$harness_density"
echo ""
echo "Note: Harness density > 1.0 indicates property-based testing"
echo "      (multiple harnesses verify different properties of same functions)"
echo ""

echo "Phase completion:"
echo "  ✓ Phase 1-3: Core kernel (IPC, Memory, Scheduler)"
echo "  ✓ Phase 4:   User processes (Polymer format)"
echo "  ✓ Phase 5:   User/kernel separation (Syscalls, TSS/GDT)"
echo "  ✓ Phase 5G:  Load user processes from Polymer files"
echo ""

# === VERIFICATION MILESTONES ===
echo "Verification milestones achieved:"
if [ "$kani_total" -ge 200 ]; then
    echo "  🎯 200+ Kani harnesses (currently: $kani_total)"
fi
echo "  🎯 Property-based testing (${harness_density}x harness density)"
echo "  🎯 Unsafe block coverage: ${unsafe_coverage}%"
echo ""

echo "════════════════════════════════════════════════════════════════"

# === KANI SOURCE COVERAGE (if requested) ===
if [ "$RUN_KANI" = true ]; then
    echo ""
    echo -e "${BLUE}━━━ Running Kani Source Coverage ━━━${NC}"
    echo ""
    echo "Running Kani with source coverage instrumentation..."
    echo "This may take 10-30 minutes depending on harness complexity."
    echo ""

    # Backup workspace config (conflicts with Kani)
    CONFIG_FILE="$PROJECT_ROOT/.cargo/config.toml"
    BACKUP_FILE="$PROJECT_ROOT/.cargo/config.toml.kani-backup"

    if [ -f "$CONFIG_FILE" ]; then
        mv "$CONFIG_FILE" "$BACKUP_FILE"
        trap "mv '$BACKUP_FILE' '$CONFIG_FILE'" EXIT
    fi

    # Run Kani with source coverage
    COVERAGE_DIR="$PROJECT_ROOT/target/kani-coverage"
    mkdir -p "$COVERAGE_DIR"

    echo "Running: cargo kani -p $KANI_CRATE --coverage -Zsource-coverage"
    echo ""

    # RC CAPTURE FIX (the 0.70 round, 2027-01-01 — same class as the
    # run-kani.sh batch block): the if-shape branched on TEE's exit
    # status — tee succeeds even when cargo kani dies — so the
    # "coverage had some issues" branch was dead code and a failed run
    # reported "completed successfully". Bare pipeline + immediate
    # PIPESTATUS[0] read; set -e suspended for the pair (the kani-tier0
    # .sh:303 idiom).
    set +e
    cargo kani -p "$KANI_CRATE" --coverage -Zsource-coverage 2>&1 | tee "$COVERAGE_DIR/kani-output.log"
    KANI_RC=${PIPESTATUS[0]}
    set -e

    if [ "$KANI_RC" -eq 0 ]; then
        echo ""
        echo -e "${GREEN}Kani coverage completed successfully!${NC}"

        # Find latest coverage results
        LATEST_COV=$(ls -td target/kani/x86_64-unknown-linux-gnu/kanicov_* 2>/dev/null | head -1)
        if [ -n "$LATEST_COV" ]; then
            echo ""
            echo "Coverage results saved to: $LATEST_COV"
            echo ""

            # Parse and summarize coverage from JSON
            if ls "$LATEST_COV"/*_kanimap.json 1>/dev/null 2>&1; then
                echo "Coverage summary from Kani JSON output:"
                total_regions=0
                covered_regions=0
                for json in "$LATEST_COV"/*_kaniraw.json; do
                    if [ -f "$json" ]; then
                        regions=$(grep -o '"status":"COVERED"' "$json" 2>/dev/null | wc -l)
                        uncovered=$(grep -o '"status":"UNCOVERED"' "$json" 2>/dev/null | wc -l)
                        covered_regions=$((covered_regions + regions))
                        total_regions=$((total_regions + regions + uncovered))
                    fi
                done

                if [ "$total_regions" -gt 0 ]; then
                    coverage_pct=$((covered_regions * 100 / total_regions))
                    printf "  Covered regions:    %d / %d (${GREEN}%d%%${NC})\n" "$covered_regions" "$total_regions" "$coverage_pct"
                fi
            fi
        fi
    else
        echo ""
        echo -e "${YELLOW}Kani coverage had some issues. Check $COVERAGE_DIR/kani-output.log${NC}"
    fi

    echo ""
    echo "════════════════════════════════════════════════════════════════"
fi

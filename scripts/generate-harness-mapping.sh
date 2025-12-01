#!/bin/bash
# Generate initial harness mapping file (TLA+ properties ↔ Kani harnesses)

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PROJECT_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
OUTPUT_FILE="$PROJECT_ROOT/formal/refinement/harness-mapping.yaml"

echo "# TLA+ Property → Kani Harness Mapping"
echo "# Auto-generated on $(date)"
echo "#"
echo "# This file documents the correspondence between TLA+ formal specifications"
echo "# and Kani verification harnesses in the SynthOS codebase."
echo "#"
echo "# Format:"
echo "#   TLA_Spec: SpecName.tla"
echo "#   TLA_Property: PropertyName"
echo "#   Property_Type: invariant | property"
echo "#   Kani_Harnesses:"
echo "#     - path/to/file.rs::harness_name"
echo "#   Coverage: complete | partial | missing"
echo "#   Notes: Optional explanation"
echo ""
echo "---"
echo ""

# Extract all TLA+ properties
for cfg in "$PROJECT_ROOT/formal/tla"/*.cfg; do
    if [ ! -f "$cfg" ]; then
        continue
    fi

    spec_name=$(basename "$cfg" .cfg)

    echo "# Spec: $spec_name"
    echo ""

    # Extract invariants
    invariants=$(sed -n '/^INVARIANTS$/,/^$/p' "$cfg" 2>/dev/null | \
                grep '^\s\+[A-Z]' | sed 's/^\s*//' || echo "")

    if [ -n "$invariants" ]; then
        while IFS= read -r inv; do
            [ -z "$inv" ] && continue

            # Convert to expected Kani harness name
            harness_pattern=$(echo "$inv" | \
                sed 's/\([A-Z]\)/_\L\1/g' | \
                sed 's/^_/verify_/')

            # Search for matching harnesses
            matches=$(rg "#\[kani::proof\]" -A2 \
                "$PROJECT_ROOT/catalyst/src" \
                "$PROJECT_ROOT/catalyst-verified/src" \
                2>/dev/null | \
                grep "fn.*$harness_pattern" || echo "")

            echo "- TLA_Spec: $spec_name.tla"
            echo "  TLA_Property: $inv"
            echo "  Property_Type: invariant"

            if [ -n "$matches" ]; then
                echo "  Kani_Harnesses:"
                echo "    # TODO: Add exact file paths"
                echo "    - FOUND: $harness_pattern"
                echo "  Coverage: partial  # TODO: Review"
            else
                echo "  Kani_Harnesses:"
                echo "    # TODO: Map existing harnesses or create new ones"
                echo "  Coverage: missing"
            fi

            echo "  Notes: |"
            echo "    TLA+ specification defines this invariant."
            echo "    Expected Kani harness: $harness_pattern"
            echo ""

        done <<< "$invariants"
    fi

    # Extract properties
    properties=$(sed -n '/^PROPERTIES$/,/^$/p' "$cfg" 2>/dev/null | \
                grep '^\s\+[A-Z]' | sed 's/^\s*//' || echo "")

    if [ -n "$properties" ]; then
        while IFS= read -r prop; do
            [ -z "$prop" ] && continue

            # Convert to expected Kani harness name
            harness_pattern=$(echo "$prop" | \
                sed 's/\([A-Z]\)/_\L\1/g' | \
                sed 's/^_/verify_/')

            echo "- TLA_Spec: $spec_name.tla"
            echo "  TLA_Property: $prop"
            echo "  Property_Type: liveness_property"
            echo "  Kani_Harnesses:"
            echo "    # NOTE: Liveness properties require bounded verification in Kani"
            echo "    # TODO: Map bounded version or integration test"
            echo "  Coverage: missing"
            echo "  Notes: |"
            echo "    TLA+ liveness property. Kani verifies bounded version:"
            echo "    \"Eventually P\" → \"P holds within N steps\""
            echo "    Expected harness: $harness_pattern"
            echo ""

        done <<< "$properties"
    fi
done

echo "# ============================================================================"
echo "# Existing Kani Harnesses (for manual mapping)"
echo "# ============================================================================"
echo "#"
echo "# The following harnesses exist in the codebase but may not follow the"
echo "# strict naming convention. Map these manually to TLA+ properties above."
echo "#"

# Extract all Kani harnesses
echo "# All Kani harnesses found:"
rg "#\[kani::proof\]" -A2 \
    "$PROJECT_ROOT/catalyst/src" \
    "$PROJECT_ROOT/catalyst-verified/src" \
    2>/dev/null | \
    grep "fn " | \
    sed 's/.*fn \([a-z_0-9]*\).*/# - \1/' | \
    sort | uniq

echo ""
echo "# ============================================================================"
echo "# Summary"
echo "# ============================================================================"
echo "# Total TLA+ properties: $(find "$PROJECT_ROOT/formal/tla" -name "*.cfg" -exec sed -n '/^INVARIANTS$/,/^$/p; /^PROPERTIES$/,/^$/p' {} \; | grep '^\s\+[A-Z]' | wc -l)"
echo "# Total Kani harnesses: $(rg "#\[kani::proof\]" "$PROJECT_ROOT/catalyst/src" "$PROJECT_ROOT/catalyst-verified/src" 2>/dev/null | wc -l)"
echo "#"
echo "# Next steps:"
echo "# 1. Review auto-generated mappings above"
echo "# 2. Add exact file paths for found harnesses"
echo "# 3. Map existing harnesses to TLA+ properties manually"
echo "# 4. Mark coverage as: complete | partial | missing"
echo "# 5. Update scripts/check-refinement-coverage.sh to use this file"

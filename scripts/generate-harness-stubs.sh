#!/bin/bash
# Generate Rust code stubs for missing Kani harnesses based on TLA+ properties

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PROJECT_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
OUTPUT_DIR="$PROJECT_ROOT/harness-stubs"

mkdir -p "$OUTPUT_DIR"

echo "Generating harness stubs for TLA+ properties..."
echo "Output directory: $OUTPUT_DIR"
echo ""

# Function to generate stub for a property
generate_stub() {
    local spec_name="$1"
    local property_name="$2"
    local property_type="$3"

    # Convert to snake_case
    local harness_name=$(echo "$property_name" | sed 's/\([A-Z]\)/_\L\1/g' | sed 's/^_/verify_/')

    # Determine module based on spec name
    local module=""
    case "$spec_name" in
        "Scheduler") module="scheduler" ;;
        "IPCProtocol"|"IPC_Memory_Safety") module="ipc" ;;
        "MemoryCapability"|"Memory_Paging_Safety") module="memory" ;;
        "PageTable"|"PageFrameAllocator") module="paging" ;;
        "InterruptHandling") module="interrupts" ;;
        "SyscallSemantics") module="syscall" ;;
        "Bootloader") module="boot" ;;
        *) module="verification" ;;
    esac

    local output_file="$OUTPUT_DIR/${module}_${property_name}_stub.rs"

    cat > "$output_file" << EOF
//! Kani verification harness for $property_name
//!
//! TLA+ Specification: $spec_name.tla
//! Property: $property_name ($property_type)
//!
//! This is an AUTO-GENERATED stub. Complete the implementation based on the
//! TLA+ specification.

#[cfg(kani)]
mod verification {
    use super::*;

    /// Property: $property_name (from $spec_name.tla)
    ///
    /// TODO: Read the TLA+ specification in formal/tla/$spec_name.tla
    /// TODO: Implement the corresponding Rust verification logic
    ///
    /// TLA+ Property Type: $property_type
EOF

    if [ "$property_type" = "liveness_property" ]; then
        cat >> "$output_file" << 'EOF'
    ///
    /// NOTE: This is a liveness property. Kani verifies bounded versions:
    /// - "Eventually P" → "P holds within N steps"
    /// - "Always Eventually P" → "P occurs at least once every N steps"
    ///
    /// Choose appropriate bound N based on expected system behavior.
EOF
    fi

    cat >> "$output_file" << 'EOF'
    #[kani::proof]
    fn HARNESS_NAME() {
        // TODO: Set up test scenario
        // TODO: Create symbolic inputs where appropriate
        // TODO: Establish preconditions with kani::assume()
        // TODO: Execute the operation under test
        // TODO: Assert the TLA+ property holds

        // Example skeleton:
        // let input = kani::any();
        // kani::assume(/* precondition */);
        // let result = function_under_test(input);
        // assert!(/* TLA+ property */);

        todo!("Implement $property_name verification based on $spec_name.tla");
    }
}
EOF

    # Replace HARNESS_NAME with actual name
    sed -i "s/HARNESS_NAME/$harness_name/g" "$output_file"

    echo "  Generated: $output_file"
}

# Process all TLA+ specs
for cfg in "$PROJECT_ROOT/formal/tla"/*.cfg; do
    if [ ! -f "$cfg" ]; then
        continue
    fi

    spec_name=$(basename "$cfg" .cfg)

    echo "Processing $spec_name.tla..."

    # Extract invariants
    invariants=$(sed -n '/^INVARIANTS$/,/^$/p' "$cfg" 2>/dev/null | \
                grep '^\s\+[A-Z]' | sed 's/^\s*//' || echo "")

    if [ -n "$invariants" ]; then
        while IFS= read -r inv; do
            [ -z "$inv" ] && continue
            generate_stub "$spec_name" "$inv" "invariant"
        done <<< "$invariants"
    fi

    # Extract properties
    properties=$(sed -n '/^PROPERTIES$/,/^$/p' "$cfg" 2>/dev/null | \
                grep '^\s\+[A-Z]' | sed 's/^\s*//' || echo "")

    if [ -n "$properties" ]; then
        while IFS= read -r prop; do
            [ -z "$prop" ] && continue
            generate_stub "$spec_name" "$prop" "liveness_property"
        done <<< "$properties"
    fi
done

echo ""
echo "Stub generation complete!"
echo ""
echo "Next steps:"
echo "1. Review stubs in $OUTPUT_DIR"
echo "2. Read corresponding TLA+ specifications in formal/tla/"
echo "3. Implement verification logic based on TLA+ properties"
echo "4. Move completed harnesses to appropriate modules:"
echo "   - catalyst/src/{module}.rs for implementation harnesses"
echo "   - catalyst-verified/src/{module}.rs for pure algorithm harnesses"
echo "5. Update formal/refinement/harness-mapping.yaml with paths"
echo ""

# Generate summary
total_stubs=$(find "$OUTPUT_DIR" -name "*.rs" | wc -l)
echo "Total stubs generated: $total_stubs"
echo ""
echo "Module breakdown:"
for module in scheduler ipc memory paging interrupts syscall boot verification; do
    count=$(find "$OUTPUT_DIR" -name "${module}_*" | wc -l)
    if [ $count -gt 0 ]; then
        echo "  $module: $count stubs"
    fi
done

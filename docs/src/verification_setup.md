# Formal Verification Setup

## Overview

SynthOS uses Kani (v0.65.0) for formal verification of kernel components. Due to custom target requirements for the kernel binary, verified components are maintained in a separate `catalyst-verified` crate that compiles for standard targets.

## Architecture

```
synthos/
├── catalyst/           # Kernel binary (custom x86_64-synthos-catalyst target)
├── catalyst-verified/  # Verified library (standard x86_64-unknown-linux-gnu target)
│   ├── .cargo/config.toml  # Overrides workspace config for verification
│   └── src/lib.rs          # Verified components with #[kani::proof] harnesses
└── .cargo/config.toml      # Workspace config (custom target + build-std)
```

### Why a Separate Crate?

Kani requires standard library targets and conflicts with:
- Custom JSON targets (`x86_64-synthos-catalyst.json`)
- `build-std` configuration
- `no_std` kernel binaries

The `catalyst-verified` crate solves this by:
1. Overriding workspace config with `.cargo/config.toml`
2. Using standard `x86_64-unknown-linux-gnu` target
3. Remaining `#![no_std]` compatible
4. Exporting verified types for use in the kernel

## Installation

```bash
# Install Kani
cargo install --locked kani-verifier
cargo kani setup

# Add rust-src for Kani's toolchain
rustup component add rust-src --toolchain nightly-2025-08-06-x86_64-unknown-linux-gnu
```

## Running Verification

```bash
# Verify all harnesses in catalyst-verified
cargo kani -p catalyst-verified

# Verify specific harness
cargo kani -p catalyst-verified --harness verify_exit_code_uniqueness

# Run with verbose output
cargo kani -p catalyst-verified --verbose
```

## Writing Verification Harnesses

Example verification harness structure:

```rust
#[cfg(kani)]
mod verification {
    use super::*;

    #[kani::proof]
    fn verify_property() {
        // Use kani::any() for non-deterministic choice
        let choice = if kani::any() {
            VariantA
        } else {
            VariantB
        };

        // State properties to verify
        assert!(property_holds(choice));
    }
}
```

### Best Practices

1. **Keep harnesses small** - Verify one property per harness
2. **Use descriptive names** - `verify_<component>_<property>`
3. **Document assumptions** - Add comments explaining preconditions
4. **Test exhaustively** - Use `kani::any()` to explore all paths
5. **Verify safety properties**:
   - Memory safety (no null pointers, bounds checks)
   - Type safety (no undefined behavior)
   - Functional correctness (algorithm properties)

## Current Verification Status

| Component | Harnesses | Status | Properties Verified |
|-----------|-----------|--------|---------------------|
| `ExitCode` | 5 | ✅ Pass | Uniqueness, Copy semantics, Equality, Predicates, Conversions |
| IPC Messages | 0 | 🚧 Pending | - |
| Capabilities | 0 | 🚧 Pending | - |
| Memory Regions | 0 | 🚧 Pending | - |

## Integration with Kernel

Verified components are re-exported by the kernel:

```rust
// In catalyst/src/main.rs
pub use catalyst_verified::ExitCode;
```

This ensures the kernel uses formally verified implementations while allowing independent verification.

## Continuous Integration

Add to CI pipeline:

```yaml
- name: Run Kani Verification
  run: cargo kani -p catalyst-verified
```

## Limitations

- **Concurrency**: Kani has limited support for concurrent verification
- **FFI**: Foreign function interfaces cannot be verified
- **Performance**: Complex proofs may take significant time
- **Toolchain**: Requires specific Rust nightly version

See [Kani documentation](https://model-checking.github.io/kani/) for full details.

## Future Work

- [ ] IPC message validation proofs
- [ ] Capability token verification
- [ ] Memory allocator correctness
- [ ] Scheduler fairness properties
- [ ] TLA+ integration for protocol-level verification

# SynthOS Coverage Tools Guide

This document describes the verification and test coverage tools used in SynthOS.

## Quick Start

```bash
# Quick analysis (counts harnesses, tests, specs)
./scripts/analyze-coverage.sh

# Full Kani source coverage (accurate but slow)
./scripts/analyze-coverage.sh --kani

# Help
./scripts/analyze-coverage.sh --help
```

## Available Tools

### 1. Kani Source Coverage (Formal Verification)

**Purpose:** Measures which code regions are verified by Kani proof harnesses.

**Installation:**
```bash
cargo install --locked kani-verifier
cargo kani setup
```

**Usage:**
```bash
# Run coverage on catalyst-verified (default)
./scripts/analyze-coverage.sh --kani

# Run on specific crate
./scripts/analyze-coverage.sh --kani --crate catalyst

# Manual run with single harness
cargo kani -p catalyst-verified --harness verify_exit_code_uniqueness --coverage -Zsource-coverage
```

**Output Format:**
- Console shows `COVERED` / `UNCOVERED` line regions
- JSON results saved to `target/kani/x86_64-unknown-linux-gnu/kanicov_*/`
- Each harness produces a `*_kaniraw.json` file with detailed coverage

**Example Output:**
```
Source-based code coverage results:

catalyst-verified/src/types.rs (types::ExitCode::as_u32)
 * 13:5 - 15:6 COVERED

catalyst-verified/src/types.rs (types::verification::verify_exit_code_uniqueness)
 * 190:5 - 195:52 COVERED
 * 198:9 - 198:34 COVERED
```

**When to Use:**
- Measuring formal verification coverage
- Identifying unverified code paths
- Tracking verification progress over time

### 2. minicov Runtime Coverage (Kernel)

**Purpose:** Collect runtime coverage from the kernel running in QEMU.

**Status:** Infrastructure implemented, but currently produces empty data.

**Installation:**
```bash
cargo install grcov
```

**Usage:**
```bash
# Run coverage collection (builds, runs QEMU, generates report)
./scripts/run-coverage.sh

# Generate report from existing data
./scripts/run-coverage.sh --report

# Clean coverage artifacts
./scripts/run-coverage.sh --clean
```

**How It Works:**
1. Builds kernel with `-Cinstrument-coverage -Zno-profiler-runtime`
2. Links with minicov crate for no_std profiler runtime
3. Kernel emits coverage data to serial port before entering user mode
4. Script extracts profraw data from serial output
5. grcov generates HTML report

**Current Limitation:**
The `-Zno-profiler-runtime` flag prevents counter updates during execution. The infrastructure captures
the profraw header but counters remain zero. This is a known Rust nightly limitation for bare-metal targets.

**Output:**
- HTML report: `target/coverage/report/index.html`
- Raw profraw: `target/coverage/coverage.profraw`
- Serial log: `target/coverage/serial-output.txt`

**Future Work:**
- Investigate Rust nightly coverage improvements for custom targets
- Consider alternative instrumentation approaches (e.g., gcov-style)
- May require custom profiler runtime implementation

### 3. cargo-llvm-cov (Host Tool Coverage)

**Purpose:** Measures which code is executed during runtime tests.

**Installation:**
```bash
cargo install cargo-llvm-cov
```

**Usage:**
```bash
# Generate HTML coverage report
cargo llvm-cov --html --open

# Generate JSON report
cargo llvm-cov --json --output-path coverage.json

# Text summary
cargo llvm-cov
```

**Limitations for SynthOS:**
- **Cannot run on kernel crates** - The `#![no_std]` crates (catalyst, catalyst-verified) conflict with the profiler runtime
- **Only works on host-compatible crates** - e.g., `polymer-link`, `bootloader-runner`
- Kernel integration tests run in QEMU, not instrumented

**When to Use:**
- Testing host tools (polymer-link, bootloader-runner)
- Measuring unit test coverage in std-compatible crates

### 4. analyze-coverage.sh (Quick Metrics)

**Purpose:** Fast heuristic analysis of verification coverage without running Kani.

**What It Measures:**
```
Code metrics:
  Total functions:               362
  Unsafe blocks (total):          78
  Unsafe blocks (verified):       28
  Kani harnesses:                207
  Integration tests:               8
  TLA+ specifications:            54

Verification coverage:
  Unsafe blocks:                35% (28/78 verified)
  Harness density:              0.57x (harnesses per function)
```

**Metrics Explained:**

| Metric | Description |
|--------|-------------|
| Total functions | All `fn` declarations in catalyst + catalyst-verified |
| Unsafe blocks (total) | Count of `unsafe` keywords in catalyst/src |
| Unsafe blocks (verified) | Unsafe blocks in files that contain Kani harnesses |
| Kani harnesses | Total `#[kani::proof]` functions across all crates |
| Integration tests | Runtime tests in `main.rs` that run during boot |
| TLA+ specifications | Formal specs in `formal/tla/*.tla` |
| Harness density | Ratio of harnesses to functions |

**Limitations:**
- File-level heuristic: If a file has ANY harness, counts ALL its unsafe blocks as "verified"
- Doesn't account for which specific code paths are covered
- Use `--kani` for accurate coverage

## Coverage Results Location

| Tool | Output Location |
|------|-----------------|
| Kani source coverage | `target/kani/x86_64-unknown-linux-gnu/kanicov_*/` |
| cargo-llvm-cov HTML | `target/coverage/html/` or specified `--output-dir` |
| analyze-coverage.sh log | `target/kani-coverage/kani-output.log` |

## Coverage JSON Format (Kani)

Each harness produces a `*_kaniraw.json` file:

```json
{
  "data": {
    "catalyst-verified/src/types.rs": [
      {
        "function": "types::verification::verify_exit_code_uniqueness",
        "term": {"Counter": 0},
        "region": {
          "file": "catalyst-verified/src/types.rs",
          "start": [190, 5],
          "end": [195, 52]
        },
        "status": "COVERED"
      }
    ]
  }
}
```

## Interpreting Coverage Results

### Kani Coverage Status

| Status | Meaning |
|--------|---------|
| `COVERED` | Code region is reachable and verified by the harness |
| `UNCOVERED` | Code region is not reached by this harness |
| `UNREACHABLE` | Code is proven unreachable (e.g., dead code after `panic!`) |

### Understanding Harness Density

- **< 1.0**: Fewer harnesses than functions (incomplete coverage)
- **= 1.0**: One harness per function on average
- **> 1.0**: Multiple harnesses per function (property-based testing)

SynthOS uses property-based testing: multiple harnesses verify different properties of the same functions. A density of 0.57x is normal when:
- Some functions are trivial and don't need verification
- Some harnesses verify multiple functions
- bootloader/polymer-format harnesses are counted separately

### Unsafe Block Coverage

The 35% metric (28/78) is a **file-level heuristic**:
- Counts unsafe blocks in files that contain ANY Kani harness
- **Not** a measure of which specific unsafe operations are verified
- For accurate coverage, use `--kani` flag

## Recommended Workflow

1. **Daily Development:**
   ```bash
   ./scripts/analyze-coverage.sh  # Quick check, < 1 second
   ```

2. **Before Major Commits:**
   ```bash
   ./scripts/analyze-coverage.sh --kani  # Full coverage, 10-30 minutes
   ```

3. **Investigate Gaps:**
   ```bash
   # Find uncovered regions in latest report
   grep -r '"status":"UNCOVERED"' target/kani/x86_64-unknown-linux-gnu/kanicov_*/
   ```

4. **CI Pipeline:**
   ```yaml
   - name: Run Coverage Analysis
     run: ./scripts/analyze-coverage.sh --kani --crate catalyst-verified
   ```

## Troubleshooting

### Kani conflicts with workspace config

**Symptom:** Build errors mentioning `build-std` or custom target

**Solution:** The script automatically backs up `.cargo/config.toml` during Kani runs

### cargo-llvm-cov fails on kernel crates

**Symptom:** `error[E0152]: duplicate lang item in crate 'core'`

**Solution:** This is expected. Use Kani for kernel crates, llvm-cov only for host tools.

### Missing profiler_builtins

**Symptom:** `error[E0463]: can't find crate for 'profiler_builtins'`

**Solution:** This occurs when trying to use llvm-cov with custom targets. Use Kani instead.

## References

- [Kani Rust Verifier](https://model-checking.github.io/kani/)
- [Kani Source Coverage RFC](https://model-checking.github.io/kani/rfc/)
- [cargo-llvm-cov](https://github.com/taiki-e/cargo-llvm-cov)
- [Rust Coverage Documentation](https://doc.rust-lang.org/rustc/instrument-coverage.html)

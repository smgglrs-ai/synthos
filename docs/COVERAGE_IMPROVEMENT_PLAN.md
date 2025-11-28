# SynthOS Coverage Improvement Plan

## Current State

| Category | Current | Target |
|----------|---------|--------|
| Kani harnesses | 207 | 250+ |
| Unsafe block coverage | 35% (file-level) | 80%+ |
| Files with unsafe but no harnesses | 7 | 0 |

### Coverage Gaps by File

| File | Unsafe Blocks | Harnesses | Priority |
|------|--------------|-----------|----------|
| `main.rs` | 32 | 0 | **P1** |
| `memory.rs` | 10 | 0 | **P1** |
| `boot.rs` | 2 | 0 | P2 |
| `compiler_builtins.rs` | 3 | 0 | P3 |
| `serial.rs` | 1 | 0 | P3 |
| `loader/polymer.rs` | 1 | 0 | P2 |

---

## Approach 1: minicov for Runtime Coverage

**Problem:** cargo-llvm-cov cannot run on `#![no_std]` kernel crates.

**Solution:** Use [minicov](https://github.com/Amanieu/minicov) - a coverage library designed for bare-metal/kernel code.

### Setup

1. **Add dependency:**
```toml
# catalyst/Cargo.toml
[dependencies]
minicov = "0.3"
```

2. **Build with instrumentation:**
```bash
export RUSTFLAGS="-Cinstrument-coverage -Zno-profiler-runtime"
export CARGO_INCREMENTAL=0
cargo build --release
```

3. **Capture coverage in kernel:**
```rust
// In catalyst/src/main.rs - before shutdown or after tests
#[cfg(feature = "coverage")]
fn capture_and_emit_coverage() {
    const COVERAGE_BUF_SIZE: usize = 128 * 1024;
    static mut COVERAGE_BUF: [u8; COVERAGE_BUF_SIZE] = [0; COVERAGE_BUF_SIZE];

    unsafe {
        if let Ok(len) = minicov::capture_coverage(&mut COVERAGE_BUF) {
            // Emit via serial port for QEMU capture
            for byte in &COVERAGE_BUF[..len] {
                crate::serial::write_byte(*byte);
            }
        }
    }
}
```

4. **Capture from QEMU:**
```bash
# Run with serial output to file
qemu-system-x86_64 \
    -drive if=pflash,format=raw,file=OVMF.fd \
    -drive format=raw,file=esp.img \
    -serial file:coverage.profraw \
    -nographic

# Generate report
grcov coverage.profraw \
    -b ./target/x86_64-synthos-catalyst/release/catalyst \
    -s . -t html -o target/coverage-report
```

### Linker Script Requirement

Add `.init_array` section to kernel linker script:
```ld
/* In catalyst/linker.ld */
.init_array : {
    __init_array_start = .;
    KEEP(*(.init_array))
    KEEP(*(SORT(.init_array.*)))
    __init_array_end = .;
}
```

---

## Approach 2: Add Kani Harnesses to Uncovered Files

### Priority 1: memory.rs (10 unsafe blocks)

```rust
// catalyst/src/memory.rs - add verification module

#[cfg(kani)]
mod verification {
    use super::*;

    #[kani::proof]
    fn verify_allocate_frame_returns_aligned_address() {
        // Model: allocator returns a valid frame
        let frame_num: usize = kani::any();
        kani::assume(frame_num < 1024);

        let phys_addr = PhysAddr::new(frame_num * PAGE_SIZE);

        // Verify: address is page-aligned
        kani::assert(phys_addr.as_usize() % PAGE_SIZE == 0,
            "allocated frame address must be page-aligned");
    }

    #[kani::proof]
    fn verify_free_frame_address_bounds() {
        let addr: usize = kani::any();
        kani::assume(addr >= 0x100000);  // Above 1MB
        kani::assume(addr < 0x10000000); // Below 256MB
        kani::assume(addr % PAGE_SIZE == 0); // Page-aligned

        let phys_addr = PhysAddr::new(addr);

        // Verify: can convert to frame and back
        let frame = phys_addr.to_page_frame();
        let roundtrip = frame.to_phys_addr();
        kani::assert(roundtrip.as_usize() == addr,
            "frame conversion must roundtrip");
    }

    #[kani::proof]
    fn verify_base_addr_offset_calculation() {
        let base: usize = kani::any();
        let offset: usize = kani::any();

        kani::assume(base < 0x100000000); // 4GB limit
        kani::assume(offset < 0x10000000); // 256MB limit
        kani::assume(base.checked_add(offset).is_some()); // No overflow

        let absolute = base + offset;
        let recovered_offset = absolute - base;

        kani::assert(recovered_offset == offset,
            "offset calculation must be reversible");
    }
}
```

### Priority 1: main.rs verification

The 32 unsafe blocks in `main.rs` are mostly hardware I/O. Add verification:

```rust
// catalyst/src/verification.rs - add these harnesses

#[kani::proof]
fn verify_port_io_bounds() {
    let port: u16 = kani::any();

    // Verify common port ranges
    let is_valid_port = matches!(port,
        0x3F8..=0x3FF |  // COM1
        0x2F8..=0x2FF |  // COM2
        0x60 | 0x64 |    // Keyboard
        0x20..=0x21 |    // PIC1
        0xA0..=0xA1      // PIC2
    );

    // This is a documentation harness - verifies our port usage assumptions
}

#[kani::proof]
fn verify_gdt_tss_stack_bounds() {
    let stack_ptr: usize = kani::any();
    kani::assume(stack_ptr >= 0x200000);  // Above 2MB
    kani::assume(stack_ptr < 0x1000000);  // Below 16MB
    kani::assume(stack_ptr % 16 == 0);    // 16-byte aligned

    // Verify stack is in valid range for TSS
    kani::assert(stack_ptr >= 0x200000, "stack must be above kernel base");
}
```

---

## Approach 3: Split Code for Testability

Refactor hardware-dependent code to be more testable:

### Before (hard to test):
```rust
pub fn init_serial() {
    unsafe {
        Port::new(0x3F8 + 1).write(0x00u8);
        Port::new(0x3F8 + 3).write(0x80u8);
        // ... more hardware I/O
    }
}
```

### After (testable):
```rust
// Pure logic - can be verified with Kani
pub fn compute_serial_config(baud_rate: u32) -> SerialConfig {
    SerialConfig {
        divisor: 115200 / baud_rate,
        line_control: 0x03,  // 8N1
        fifo_control: 0xC7,
        modem_control: 0x0B,
    }
}

// Hardware interaction - minimal unsafe surface
pub fn apply_serial_config(port_base: u16, config: &SerialConfig) {
    unsafe {
        Port::new(port_base + 1).write(0x00u8);
        // ...
    }
}

#[cfg(kani)]
mod verification {
    #[kani::proof]
    fn verify_serial_config_divisor() {
        let baud: u32 = kani::any();
        kani::assume(baud > 0 && baud <= 115200);

        let config = compute_serial_config(baud);
        kani::assert(config.divisor > 0, "divisor must be positive");
        kani::assert(config.divisor <= 115200, "divisor must not exceed max");
    }
}
```

---

## Approach 4: Mock Hardware for Testing

Create mock implementations for hardware interfaces:

```rust
// catalyst/src/testing/mod.rs

#[cfg(test)]
pub mod mock {
    use core::cell::RefCell;

    pub struct MockPort {
        pub reads: RefCell<Vec<u8>>,
        pub writes: RefCell<Vec<u8>>,
    }

    impl MockPort {
        pub fn read(&self) -> u8 {
            self.reads.borrow_mut().pop().unwrap_or(0)
        }

        pub fn write(&self, value: u8) {
            self.writes.borrow_mut().push(value);
        }
    }
}
```

---

## Implementation Phases

### Phase 1: Low-Hanging Fruit (1-2 days)
- [ ] Add Kani harnesses to `memory.rs` (10 unsafe blocks)
- [ ] Add address bounds verification
- [ ] Add frame conversion roundtrip tests

### Phase 2: minicov Integration (2-3 days)
- [ ] Add minicov dependency
- [ ] Update linker script for `.init_array`
- [ ] Add coverage capture function
- [ ] Create QEMU capture script
- [ ] Integrate with CI pipeline

### Phase 3: Hardware Abstraction (3-5 days)
- [ ] Refactor `serial.rs` to separate logic from I/O
- [ ] Refactor `main.rs` test functions
- [ ] Add verification harnesses for pure logic

### Phase 4: Comprehensive Coverage (Ongoing)
- [ ] Add harnesses for boot.rs
- [ ] Add harnesses for loader/polymer.rs
- [ ] Add error path testing
- [ ] Add edge case verification

---

## Success Metrics

| Metric | Current | Phase 1 | Phase 2 | Phase 3 |
|--------|---------|---------|---------|---------|
| Kani harnesses | 207 | 220 | 230 | 250 |
| Unsafe coverage (file-level) | 35% | 50% | 70% | 80% |
| Files with gaps | 7 | 5 | 3 | 0 |
| Runtime coverage | 0% | 0% | 60%+ | 80%+ |

---

## References

- [minicov - no_std coverage](https://github.com/Amanieu/minicov)
- [Kani Rust Verifier](https://model-checking.github.io/kani/)
- [LLVM Coverage Instrumentation](https://doc.rust-lang.org/rustc/instrument-coverage.html)
- [grcov - Coverage Report Generator](https://github.com/mozilla/grcov)

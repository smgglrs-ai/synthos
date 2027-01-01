+++
title = "Kani Model Checking"
weight = 20
+++

SynthOS uses [Kani](https://model-checking.github.io/kani/) for bounded model checking of Rust code. Kani translates Rust functions into verification conditions and uses CBMC (C Bounded Model Checker) to exhaustively check all possible inputs within specified bounds. This catches memory safety violations, arithmetic overflows, assertion failures, and unreachable code in `unsafe` blocks.

## Harness Overview

The project contains 1,309 Kani harnesses (the debt-gate count at HEAD; `scripts/check-verification-coverage.sh` against `formal/contracts/coverage-baseline.yaml`) distributed across the harness-bearing packages:

| Crate | Harnesses | What is Verified |
|---|---|---|
| `catalyst` | 492 | Kernel implementation: boot memory setup, scheduler state, IPC message queues, paging operations, syscall dispatch, process management, VMA tracking |
| `libdatapath` | 327 | Verified packet dataplane: graph router termination and dispatch, IPv4 forwarding (TTL, checksum), longest-prefix FIB, ARP, conntrack, static NAT and NAPT (port allocation, incremental checksums, forward/reverse flows), ICMP errors, and end-to-end router behaviors |
| `catalyst-verified` | 306 | Pure safe Rust algorithms: typed pool allocator, compartment lifecycle, capability types, memory region properties, size-class allocator |
| `harness-stubs` | 95 | Stub types for verification |
| `libsynthos` | 44 | User-space syscall wrapper library |
| `interfaces` | 14 | Shared types (BootInfo, MemoryRegion) |
| `bootloader-uefi-verify` | 10 | UEFI bootloader: Polymer binary parsing, page table construction, memory map handling, boot parameter validation |
| `bootloader-uefi` | 9 | UEFI bootloader runtime |
| `polymer-format` | 6 | Polymer binary format parser |
| `polymer-format-verify` | 6 | Polymer binary format parser (verification build) |

### Verified Packages

When run without arguments, `run-kani.sh` verifies all packages that contain harnesses:

- `catalyst-verified` -- verified algorithm library
- `catalyst` -- microkernel
- `bootloader-uefi-verify` -- bootloader verification harnesses
- `polymer-format-verify` -- Polymer binary format parser
- `libdatapath` -- data path library

(`harness-stubs` is a flat stub-file corpus with no Cargo.toml — it is not a
sweep arm; its stub files are consumed by the packages above.)

The sweep is fail-closed (the #12 accounting): every package arm's real exit
code is captured, an arm that dies mid-run (watchdog kill, timeout wall) or
never starts is a loud `SWEEP-ARM-RED` and the sweep exits non-zero — an
unrun harness is a RED, never a silent skip. `KANI_PER_HARNESS=1` switches an
arm to per-harness isolation: each harness runs in its own memory-capped
process group (one giant's kill costs one recorded verdict, never the arm's
tail) and every discovered harness must end the run classified.

## How Harnesses Work

A Kani harness is a Rust function annotated with `#[kani::proof]` that sets up symbolic inputs, applies constraints with `kani::assume`, and asserts properties. Kani then exhaustively checks the assertion for all inputs satisfying the assumptions.

Example from `catalyst-verified/src/allocator.rs`:

```rust
#[cfg(kani)]
#[kani::proof]
fn verify_no_double_allocation_bounded() {
    let mut allocator = BitmapAllocator::new(KANI_NUM_FRAMES);
    let frame1 = allocator.allocate();
    let frame2 = allocator.allocate();

    if let (Some(f1), Some(f2)) = (frame1, frame2) {
        assert!(f1 != f2, "Two allocations must return different frames");
    }
}
```

This harness proves that the bitmap frame allocator never returns the same frame number from two successive allocations, regardless of the allocator's initial state.

Both the bounded `PageFrameAllocator` (Verus-proved, compile-time sized) and the `DynamicPageFrameAllocator` (runtime-sized bitmap) have Kani harnesses verifying the same properties: alloc bounded, exhaustion, free clears bit, conservation, free-enables-realloc, no double-alloc, and out-of-bounds safety. The dynamic variant uses a stack-allocated `[u64; 1]` as its bitmap backing in harnesses.

### Harness Patterns

Harnesses in SynthOS follow several patterns depending on what they verify:

**Conservation invariants** verify that a quantity is preserved across operations. These correspond to Noether-inspired conservation laws in the typed pool and compartment subsystems:

```rust
#[kani::proof]
fn verify_conservation_after_alloc() {
    // free_count + allocated_count == capacity, before and after alloc
}
```

**Safety properties** verify that unsafe operations do not cause undefined behavior:

```rust
#[kani::proof]
fn verify_memory_region_bounds() {
    // All returned addresses are within the declared region
}
```

**Type invariants** verify that data structure invariants hold after every operation:

```rust
#[kani::proof]
fn verify_handle_tracks_state() {
    // Allocated slot handles are always within valid range
}
```

## Runaway-Prevention Checklist

Every harness author must clear this list BEFORE the harness ever reaches a sweep.
The marathon-harness class (first-fit 8 h 35 m, the 082 grant harness,
`EdfQueue::insert`, the ~7 h symbolic-division family) was repeatedly discovered
DURING expensive sweeps; the 2026-12-23 [runaway audit](/verification/runaway-audit/)
killed it proactively. Keep it dead. When writing or reviewing a `#[kani::proof]`
harness:

1. **No loop over anything symbolic.** `for i in 0..x` where `x` derives from
   `kani::any()` — directly or through a helper's return value — chases the
   unwinder toward the type maximum. `assert!(x < n)` does NOT prune symex paths
   (asserts fail at the solver; only `kani::assume` prunes). Either `assume` the
   bound or restate the property loop-free.
2. **Every loop with a trip count above 10 carries `#[kani::unwind(n)]`.** Sweeps
   pin `--default-unwind 10`. Size `n` above the loop's ACTUAL trip count (house
   style: trip count + 1) and put the derivation in a comment: which loop, how
   many trips, why that bound. Check called functions too — the loop that needs
   the bound is often inside the code under test (`print_str`'s byte iteration,
   `alloc_slice`'s zeroing), not the harness body.
3. **Watch cfg(kani) const shrinkage — and declare it INSIDE `verus!{}`.** If the
   harness loops over a `MAX_*` const, confirm the cfg(kani) value, not the
   deployed one, and that the annotation (if any) matches it. `MAX_QUEUE_SIZE`
   is 64 deployed, 4 under Kani; `MAX_QUEUED` is 32 in BOTH. The shrink MUST be
   a `#[cfg(not(kani))]`/`#[cfg(kani)]` pair on the const INSIDE the `verus!{}`
   block — never an outer `#[cfg(kani)] mod consts` + `use consts::*;` pair: an
   exec const declared inside `verus!{}` shadows a same-named glob import at
   module scope, so an outer shrink is dead code in every mode (the #12 defect:
   13 modules ran fat models for months; ramfs's blew the sweep watchdog and
   silently unran ~235 harnesses).
4. **No symbolic-u64 division or modulo** in any reachable path (harness or
   callee). CBMC bit-blasts the divider: one symbolic divisor turned
   `verify_admission_accepts` into a 7-hour harness (1,446 s even after range
   bounds). Use concrete divisors that pin the interesting semantics
   (e.g. periods {3, 100}: non-exact floor + exact boundary) and let the Verus
   twin carry the symbolic-divisor general property.
5. **CAS/`compare_exchange` loops need an explicit bound.** Unbounded CAS loops
   diverge outright under 0.69 (the pml4 share-count precedent: 439+ unwinds in
   46 minutes). Annotate them like any other loop.
6. **Prefer re-scope over annotation for genuinely unbounded structure.** If the
   property needs a loop whose trip count is not a small known constant, the
   harness is a re-scope candidate: restate with concrete sequences
   (loop-free order properties, small fixed arrays), move the general property
   to a Verus twin, and record the coverage trade in the harness doc comment.
7. **Kani version semantics matter.** 0.67 silently truncated above the unwind
   bound (vacuous green); 0.69 fails loudly on the unwinding assertion. A new
   `unwinding assertion loop N` failure means the bound was wrong, not the
   kernel — but VERIFY that before dispositioning: sweep-070's two functional
   catches (`verify_init_ipi_encoding`, `verify_init_deassert_encoding`) were
   new harnesses failing on first sound contact with a real encoding bug.

## Why `run-kani.sh` Instead of `cargo kani`

The kernel workspace uses `.cargo/config.toml` with `build-std = ["core", "alloc"]` to build the standard library for the custom kernel target. This conflicts with Kani, which provides its own instrumented `core` library.

The `scripts/run-kani.sh` script resolves this by temporarily moving `.cargo/config.toml` out of the way during verification:

```bash
# From scripts/run-kani.sh
CONFIG_FILE="$PROJECT_ROOT/.cargo/config.toml"
BACKUP_FILE="$PROJECT_ROOT/.cargo/config.toml.kani-backup"

if [ -f "$CONFIG_FILE" ]; then
    mv "$CONFIG_FILE" "$BACKUP_FILE"
    trap "mv '$BACKUP_FILE' '$CONFIG_FILE'" EXIT
fi
```

The script also checks that the installed Kani version matches the expected version (currently 0.69.0, the source-built fishtank install; see the enablement notes in `scripts/run-kani.sh`) and restores the config file on exit via a trap handler.

## Running Harnesses

Verify all harnesses across all packages:

```bash
./scripts/run-kani.sh
```

Verify a specific package:

```bash
./scripts/run-kani.sh -p catalyst-verified
```

Verify a single harness by name:

```bash
./scripts/run-kani.sh -p catalyst-verified --harness verify_no_double_allocation_bounded
```

## Unsafe Coverage

Of the 79 unsafe blocks in verified source files, 38 (48%) are covered by Kani harnesses that exercise the code paths containing the unsafe operations. The remaining unsafe blocks are primarily in hardware interaction code (port I/O, page table manipulation) that requires runtime context not available during symbolic verification. These are covered by boot tests that run in QEMU and verify correct behavior through exit codes and serial output.

Run `./analyze-coverage.sh --kani` for a full source coverage report.

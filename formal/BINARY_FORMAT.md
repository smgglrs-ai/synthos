# SynthOS Polymer Binary Format (v0.1)

**Format Name:** Polymer Binary Format (`.poly`)
**Version:** 0.1 (Draft)
**Status:** Research & Design Phase
**Date:** 2025-10-28

## Overview

The Polymer Binary Format is a modern, security-focused executable format designed for SynthOS. It prioritizes:

- **Architecture Agnosticism**: Works across x86-64, ARM64, RISC-V, and future architectures
- **Capability-Native Design**: Capabilities are first-class citizens in the binary structure
- **Post-Quantum Security**: Cryptographic signing using NIST-standardized algorithms
- **Verification-Friendly**: One-pass validation with bounded complexity
- **Zero Legacy**: No backwards compatibility with outdated formats
- **Deterministic Execution**: Designed for reproducible, predictable behavior

## Design Principles

Informed by research into WebAssembly, CHERI, LLVM Bitcode, and modern OS research:

1. **Modular Sections** (WebAssembly): Self-describing sections with type tags
2. **One-Pass Verification** (WebAssembly): Validate during load without backtracking
3. **Tagged Capabilities** (CHERI): Hardware-enforceable permission metadata
4. **Bounded Complexity**: Reject excessively complex binaries (prevents verification DoS)
5. **No Dynamic Linking**: Position-independent code (PIC) only, all dependencies resolved at build time
6. **Explicit Resource Bounds**: Stack size, heap bounds, execution time limits declared upfront

## File Structure

```
┌─────────────────────────────────────┐
│ Magic Number (8 bytes)              │  0x00
├─────────────────────────────────────┤
│ Header (64 bytes fixed)             │  0x08
├─────────────────────────────────────┤
│ Section Table (variable)            │  0x48
├─────────────────────────────────────┤
│ Signature Section                   │
├─────────────────────────────────────┤
│ Capability Section                  │
├─────────────────────────────────────┤
│ Architecture Section                │
├─────────────────────────────────────┤
│ Code Sections (multiple)            │
├─────────────────────────────────────┤
│ Data Sections (multiple)            │
├─────────────────────────────────────┤
│ Resource Section                    │
├─────────────────────────────────────┤
│ Metadata Sections (debug, etc.)     │
└─────────────────────────────────────┘
```

## Detailed Specification

### 1. Magic Number (8 bytes)

```rust
// Little-endian
0x504F4C594D455221  // "POLYMER!" in ASCII
```

Rationale: Unique identifier, unlikely to collide with existing formats.

### 2. Header (64 bytes, fixed size)

```rust
struct PolymerHeader {
    magic: u64,                    // 0x504F4C594D455221
    version_major: u16,            // Format version (0 for now)
    version_minor: u16,            // Format minor version
    format_flags: u32,             // Bit flags for format features
    arch_target: u16,              // Primary architecture (0 = arch-agnostic)
    section_count: u16,            // Number of sections
    section_table_offset: u64,     // Offset to section table
    signature_offset: u64,         // Offset to signature section
    entry_point_section: u16,      // Section index containing entry point
    entry_point_offset: u64,       // Offset within section
    required_capabilities: u32,    // Capability requirements bitfield
    reserved: [u8; 16],            // Future use, must be zero
}
```

**Format Flags:**
- Bit 0: `REQUIRES_SIGNATURE` - Must verify signature before loading
- Bit 1: `POSITION_INDEPENDENT` - All code is position-independent
- Bit 2: `DETERMINISTIC` - Guarantees deterministic execution
- Bit 3: `CAPABILITY_NATIVE` - Uses capability-based addressing
- Bits 4-31: Reserved (must be zero)

**Architecture Target:**
- `0x0000`: Architecture-agnostic (requires JIT or interpreter)
- `0x0001`: x86-64
- `0x0002`: ARM64 (AArch64)
- `0x0003`: RISC-V 64-bit
- `0xFFFF`: Multi-architecture binary (contains arch-specific sections)

### 3. Section Table

```rust
struct SectionTableEntry {
    section_type: u32,       // Section type identifier
    section_flags: u32,      // Permission/attribute flags
    section_offset: u64,     // File offset to section data
    section_size: u64,       // Size in bytes
    section_align: u32,      // Required alignment (power of 2)
    section_name_offset: u32, // Optional: offset to name string
}
```

**Section Types:**
- `0x00`: Invalid/unused
- `0x01`: Signature (post-quantum signature)
- `0x02`: Capabilities (initial capability set)
- `0x03`: Architecture metadata
- `0x10`: Code (executable)
- `0x11`: Read-only data (.rodata)
- `0x12`: Read-write data (.data)
- `0x13`: Zero-initialized data (.bss)
- `0x20`: Resource limits
- `0x21`: Intent manifest (Phase 26)
- `0x30`: Debug symbols
- `0x31`: Source map
- `0xFF`: Custom/vendor-specific

**Section Flags:**
- Bit 0: `READABLE`
- Bit 1: `WRITABLE`
- Bit 2: `EXECUTABLE`
- Bit 3: `REQUIRED` (must be present for execution)
- Bit 4: `INTEGRITY_PROTECTED` (covered by signature)
- Bits 5-31: Reserved

### 4. Signature Section (Type 0x01)

Uses **NIST FIPS 204** (CRYSTALS-Dilithium) for post-quantum security.

```rust
struct SignatureSection {
    algorithm_id: u32,           // 0x01 = Dilithium2, 0x02 = Dilithium3, 0x03 = Dilithium5
    public_key_offset: u64,      // Offset to public key (1312 bytes for Dilithium2)
    signature_offset: u64,       // Offset to signature (2420 bytes for Dilithium2)
    signed_region_start: u64,    // File offset of signed region start
    signed_region_length: u64,   // Length of signed region
    signature_timestamp: u64,    // Unix timestamp (for replay prevention)
}
```

**Signature Coverage:**
- Header (excluding signature fields)
- All sections marked with `INTEGRITY_PROTECTED` flag
- Section table

**Verification Requirements:**
- MUST verify signature before executing any code
- MUST reject if signature invalid or missing (when `REQUIRES_SIGNATURE` flag set)
- MAY cache verification results based on file hash

**Algorithm Details:**
- **Dilithium2**: Security level 2 (128-bit), 1312-byte pubkey, 2420-byte signature
- **Dilithium3**: Security level 3 (192-bit), 1952-byte pubkey, 3293-byte signature
- **Dilithium5**: Security level 5 (256-bit), 2592-byte pubkey, 4595-byte signature

Rationale: Dilithium2 provides quantum-resistant 128-bit security with reasonable signature size.

### 5. Capability Section (Type 0x02)

Defines the initial capability set granted to the process at load time.

```rust
struct CapabilitySection {
    capability_count: u32,       // Number of capabilities
    capabilities: [CapabilityDescriptor; capability_count],
}

struct CapabilityDescriptor {
    capability_type: u32,        // IPC, Memory, IO, etc.
    permissions: u64,            // Permission bits (READ, WRITE, EXECUTE, etc.)
    base_address: u64,           // Base virtual address (or resource ID)
    length: u64,                 // Length in bytes (or capability range)
    metadata: u64,               // Capability-specific metadata
}
```

**Capability Types:**
- `0x01`: Memory capability (base + length define region)
- `0x02`: IPC endpoint capability
- `0x03`: I/O port capability (x86-specific)
- `0x04`: Interrupt capability
- `0x05`: Process management capability
- `0xFF`: Custom capability

**Permission Bits** (match SynthOS `Permissions`):
- Bit 0: `READ`
- Bit 1: `WRITE`
- Bit 2: `EXECUTE`
- Bit 3: `READ_WRITE` (derived)
- Bits 4-63: Reserved

**Rationale:**
- Capabilities embedded in binary = principle of least privilege from start
- Kernel validates capabilities during load
- No runtime "permission requests" - all permissions explicit upfront

### 6. Architecture Section (Type 0x03)

Describes architecture-specific requirements and code variants.

```rust
struct ArchitectureSection {
    primary_arch: u16,           // Primary architecture target
    minimum_isa_level: u16,      // Minimum ISA level (e.g., x86-64-v3)
    required_features: u64,      // Bitfield of required CPU features
    code_model: u16,             // Code model (PIC, absolute, etc.)
    variant_count: u16,          // Number of architecture variants
    variants: [ArchVariant; variant_count],
}

struct ArchVariant {
    arch: u16,                   // Architecture ID
    isa_level: u16,              // ISA level
    features: u64,               // Required features bitfield
    code_section_index: u16,     // Index of code section for this arch
}
```

**x86-64 ISA Levels:**
- `0x0001`: x86-64-v1 (baseline)
- `0x0002`: x86-64-v2 (SSE4.2, POPCNT)
- `0x0003`: x86-64-v3 (AVX2, BMI2, FMA) ← **SynthOS minimum**
- `0x0004`: x86-64-v4 (AVX-512)

**x86-64 Feature Bits:**
- Bit 0: AVX-512
- Bit 1: SHA extensions
- Bit 2: AES-NI
- Bit 3: RDRAND
- Bit 4: RDSEED
- Bit 5: TSX (transactional memory)

**ARM64 Feature Bits:**
- Bit 0: Neon (Advanced SIMD)
- Bit 1: CRC32
- Bit 2: AES (crypto extension)
- Bit 3: SHA1/SHA2 (crypto extension)
- Bit 4: SHA3/SHA512 (ARMv8.2+)
- Bit 5: SM3/SM4 (Chinese crypto, ARMv8.2+)
- Bit 6: SVE (Scalable Vector Extension, ARMv8.2+)
- Bit 7: SVE2 (ARMv9.0+)
- Bit 8: SME (Scalable Matrix Extension, ARMv9.2+)
- Bit 9: SME2 (ARMv9.2+)
- Bit 10: LSE (Large System Extensions, ARMv8.1+ - better atomics)
- Bit 11: LSE2 (ARMv8.4+ - unaligned atomics)
- Bit 12: MTE (Memory Tagging Extension, ARMv8.5+ - spatial safety)
- Bit 13: BTI (Branch Target Identification, ARMv8.5+ - control-flow integrity)
- Bit 14: PAC (Pointer Authentication, ARMv8.3+ - code integrity)
- Bit 15: DotProd (Dot product, ARMv8.2+)

**ARM64 ISA Levels** (ARMv8.x → ARMv9.x progression):
- `0x0001`: ARMv8.0-A (baseline: Neon, AES, SHA1/SHA2)
- `0x0002`: ARMv8.2-A (+ SVE, SHA3, DotProd) ← **Minimum for SynthOS**
- `0x0003`: ARMv8.5-A (+ MTE, BTI, PAC - security features)
- `0x0004`: ARMv9.0-A (+ SVE2)
- `0x0005`: ARMv9.2-A (+ SME - matrix operations)

**RISC-V Feature Bits:**
- Bit 0: RV64GC (baseline: IMAFD_Zicsr_Zifencei + Compressed)
- Bit 1: V extension (Vector)
- Bit 2: B extension (Bit manipulation)
- Bit 3: Zba/Zbb/Zbc (Address generation, basic bit-manipulation, carry-less multiply)
- Bit 4: K extension (Cryptography: AES, SHA, scalar crypto)
- Bit 5: Zkn/Zks (NIST crypto: AES, SHA2, SHA3)
- Bit 6: Hypervisor extension
- Bit 7: Zvbb (Vector bit manipulation)

**RISC-V ISA Levels** (analogous to x86-64 levels):
- `0x0001`: RV64GC (baseline)
- `0x0002`: RV64GC + V (Vector) ← **Recommended for SynthOS**
- `0x0003`: RV64GC + V + B + K (Vector + Bit-manip + Crypto)

**Code Models:**
- `0x01`: Position-independent (PIC) ← **SynthOS requires this**
- `0x02`: Absolute addressing (legacy, discouraged)

**Multi-Architecture Support:**
- Loader selects best variant for current CPU
- Falls back to lower ISA level if higher not available
- Rejects binary if minimum requirements not met

#### Architecture Security Comparison

The Polymer format supports three modern architectures with different security strengths:

**x86-64: Established Platform with Modern Extensions**
- **Strengths:**
  - Ubiquitous in servers and desktops
  - Mature tooling and ecosystem
  - Hardware crypto (AES-NI, SHA extensions)
  - Upcoming: CET (Control-flow Enforcement Technology)
- **Weaknesses:**
  - Heavy legacy baggage (compatibility layers)
  - No hardware memory tagging
  - No native capability support
  - Complex microarchitecture (harder to verify)
- **SynthOS Minimum:** x86-64-v3 (AVX2, BMI2, FMA)
- **Recommended:** x86-64-v3 + AES-NI + SHA + RDRAND
- **Best for:** Development, initial deployment, maximum compatibility

**ARM64: Security-First Modern Architecture**
- **Strengths:**
  - **MTE (Memory Tagging Extension):** Hardware spatial memory safety ✅
  - **BTI (Branch Target Identification):** Hardware control-flow integrity ✅
  - **PAC (Pointer Authentication):** Cryptographic pointer protection ✅
  - Mature crypto extensions (AES, SHA2, SHA3)
  - Scalable Vector Extensions (SVE/SVE2)
  - Energy efficient (mobile, embedded, servers)
  - ARM Morello (CHERI capabilities) in research
- **Weaknesses:**
  - Licensing costs (commercial deployment)
  - Ecosystem fragmentation (many vendors)
  - MTE/BTI/PAC only in ARMv8.5+ (newer hardware)
- **SynthOS Minimum:** ARMv8.2-A (SVE, SHA3, DotProd)
- **Recommended:** ARMv8.5-A (+ MTE, BTI, PAC) ← **Best security**
- **Best for:** Security-critical deployments, mobile, embedded systems

**RISC-V: Open, Extensible, Capability-Ready**
- **Strengths:**
  - **Open standard:** No licensing fees, vendor-neutral
  - **CHERI-RISC-V:** Mature hardware capability support ✅
  - Clean ISA (no legacy baggage)
  - Modular extensions (pick what you need)
  - Crypto extensions (K: AES, SHA, Zkn/Zks for NIST algorithms)
  - Vector extension (flexible SIMD)
  - Growing ecosystem
- **Weaknesses:**
  - Smaller ecosystem (compared to x86/ARM)
  - Less hardware availability (2024, improving rapidly)
  - Memory tagging not standardized yet
- **SynthOS Minimum:** RV64GC (baseline 64-bit)
- **Recommended:** RV64GC + V + K (Vector + Crypto)
- **Future:** CHERI-RISC-V (hardware capabilities!) ← **Best for capability-based OS**
- **Best for:** Research, embedded, future-proof deployments, capability security

#### Hardware Security Feature Matrix

| Security Feature | x86-64 | ARM64 | RISC-V | SynthOS Benefit |
|------------------|--------|-------|--------|-----------------|
| **Memory Tagging** | ❌ | ✅ MTE (ARMv8.5+) | 🔄 Proposed | Catches spatial memory bugs at hardware level |
| **Control-Flow Integrity** | 🔄 CET (Intel 11th+) | ✅ BTI (ARMv8.5+) | 🔄 Zicfiss | Prevents ROP/JOP attacks |
| **Pointer Authentication** | ❌ | ✅ PAC (ARMv8.3+) | ❌ | Protects return addresses, vtables |
| **Hardware Capabilities** | ❌ | 🔄 Morello (research) | ✅ CHERI-RISC-V | **Native capability enforcement** |
| **Crypto Acceleration** | ✅ AES-NI, SHA | ✅ AES, SHA2/3 | ✅ K-ext (Zkn/Zks) | Fast post-quantum signature verify |
| **Vector/SIMD** | ✅ AVX2/AVX-512 | ✅ Neon, SVE/SVE2 | ✅ V extension | Parallel processing |
| **Atomics** | ✅ LOCK prefix | ✅ LSE/LSE2 | ✅ A extension | Lock-free IPC/scheduler |
| **PMP/Memory Protection** | ✅ Paging only | ✅ Paging + MTE | ✅ PMP + sPMP | Process isolation |

**Legend:**
- ✅ Available in production hardware
- 🔄 In development or limited availability
- ❌ Not available

#### Alignment with SynthOS Goals

**Capability-Based Security:**
- **Best:** RISC-V (CHERI-RISC-V has native capability pointers)
- **Good:** ARM64 (software capabilities + MTE/PAC for defense-in-depth)
- **Fair:** x86-64 (software capabilities only, no hardware support)

**Post-Quantum Cryptography:**
- **Best:** RISC-V (K-ext includes Zkn/Zks for NIST algorithms)
- **Best:** ARM64 (SHA3, SM3/SM4, crypto extensions)
- **Good:** x86-64 (SHA extensions, but SHA3 in software)

**Deterministic Execution:**
- **Best:** RISC-V (simple, predictable ISA)
- **Good:** ARM64 (more complex than RISC-V, less than x86-64)
- **Fair:** x86-64 (variable instruction timing, microcode updates)

**Formal Verification:**
- **Best:** RISC-V (simplest ISA, formal specs available)
- **Good:** ARM64 (complex but well-documented)
- **Difficult:** x86-64 (most complex, undocumented behaviors)

#### Deployment Recommendations

**For SynthOS Development (2024-2025):**
```
Primary:   x86-64-v3 (development, testing, QEMU)
Secondary: ARM64 ARMv8.2+ (testing on real hardware)
Research:  RISC-V RV64GC (QEMU, spike simulator)
```

**For SynthOS Production (2026+):**
```
High Security:        ARM64 ARMv8.5+ (MTE + BTI + PAC)
Capability Research:  RISC-V + CHERI (hardware capabilities)
General Purpose:      x86-64-v3 (compatibility)
```

**For Multi-Architecture Binaries:**
```
universal-app.poly:
├─ x86-64-v3 section     (baseline compatibility)
├─ ARM64 ARMv8.5 section (+ MTE/BTI/PAC security)
└─ RISC-V RV64GC+V+K     (+ vector + crypto)

Loader detects CPU and picks best variant
One signature verifies all architectures
```

#### Future Directions

**Hardware Capability Support:**
- **ARM Morello (CHERI-ARM):** Research prototypes available, may influence ARMv10+
- **RISC-V CHERI:** Production-ready designs exist, waiting for silicon
- **x86 Capabilities:** No current roadmap (unlikely)

**Memory Safety Evolution:**
- **ARM MTE v2:** Enhanced tagging granularity (future ARMv9+)
- **RISC-V Tagged Memory:** Proposals in discussion
- **x86 LAM/UAM:** Limited address masking (not full tagging)

**Recommendation:** SynthOS should target ARM64 ARMv8.5+ for near-term production (best hardware security available today) while tracking RISC-V CHERI for long-term capability-native deployment.

### 7. Code Section (Type 0x10)

Contains executable machine code (architecture-specific) or intermediate representation.

```rust
struct CodeSection {
    code_format: u32,            // Format of code (native, IR, etc.)
    code_length: u64,            // Length in bytes
    code_data: [u8; code_length],
}
```

**Code Formats:**
- `0x01`: Native machine code (arch-specific)
- `0x02`: LLVM IR (architecture-agnostic, JIT compile)
- `0x03`: WebAssembly bytecode (architecture-agnostic, compile or interpret)
- `0xFF`: Custom format

**For SynthOS v0.1:** Use native x86-64 machine code (`0x01`), all position-independent.

**Future:** Consider LLVM IR for architecture portability, JIT compile on load.

### 8. Data Sections (Types 0x11-0x13)

**Read-Only Data (0x11):**
```rust
struct RoDataSection {
    data_length: u64,
    data: [u8; data_length],
}
```
- String literals, constants, lookup tables
- Mapped with READ-only permission

**Read-Write Data (0x12):**
```rust
struct DataSection {
    data_length: u64,
    data: [u8; data_length],
}
```
- Initialized global variables
- Mapped with READ+WRITE permission

**Zero-Initialized Data (0x13 / .bss):**
```rust
struct BssSection {
    zero_length: u64,            // Length of zero-initialized region
}
```
- No data in file (saves space)
- Allocate and zero on load
- Mapped with READ+WRITE permission

### 9. Resource Section (Type 0x20)

Declares resource limits for deterministic execution.

```rust
struct ResourceSection {
    stack_size: u64,             // Stack size in bytes (must be multiple of page size)
    heap_max: u64,               // Maximum heap allocation
    execution_quantum: u64,      // Suggested CPU time quantum (microseconds)
    memory_limit: u64,           // Total memory limit (code + data + stack + heap)
    ipc_queue_depth: u32,        // IPC message queue depth
    open_capabilities_max: u32,  // Maximum open capabilities
}
```

**Rationale:**
- Supports deterministic scheduling (known resource bounds)
- Prevents resource exhaustion attacks
- Enables static verification of resource safety

### 10. Debug Sections (Types 0x30-0x31)

**Debug Symbols (0x30):**
- DWARF-compatible debug info (for debugger integration)
- Optional, can be stripped for production

**Source Map (0x31):**
- Maps machine code offsets to source line numbers
- Useful for crash reporting
- Optional

## Encoding Conventions

- **Byte Order**: Little-endian (matches x86-64, ARM64, RISC-V defaults)
- **Alignment**: All sections must be aligned to `section_align` boundary
- **Strings**: UTF-8 encoded, null-terminated
- **Variable Integers**: LEB128 (unsigned) for compact encoding (future optimization)

## Loading Process

1. **Parse Header**: Read magic, version, validate format
2. **Load Section Table**: Parse all section descriptors
3. **Verify Signature** (if `REQUIRES_SIGNATURE`):
   - Read public key and signature from Signature Section
   - Verify signature covers Header + Section Table + all `INTEGRITY_PROTECTED` sections
   - Reject if invalid
4. **Select Architecture Variant**: Choose best match for current CPU
5. **Validate Capabilities**: Check Capability Section against security policy
6. **Allocate Memory**: Allocate regions for code, data, stack, heap
7. **Load Sections**:
   - Map Code Section with READ+EXECUTE
   - Map RoData Section with READ
   - Map Data Section with READ+WRITE, copy initialization data
   - Allocate BssSection with READ+WRITE, zero-initialize
8. **Grant Capabilities**: Install capabilities from Capability Section into process
9. **Validate Resource Limits**: Check Resource Section against system limits
10. **Transfer Control**: Jump to entry point

## Security Properties

1. **Code Integrity**: Post-quantum signature ensures code hasn't been tampered with
2. **Capability Confinement**: Process starts with minimal, explicitly-declared capabilities
3. **Memory Safety**: All sections have explicit bounds and permissions
4. **No Code Injection**: Signature covers all executable code
5. **Deterministic**: Resource limits enable deterministic execution
6. **One-Pass Verification**: Bounded-time verification prevents DoS

## Comparison with Existing Formats

| Feature | Polymer | ELF | PE | Mach-O | WebAssembly |
|---------|---------|-----|----|---------| ------------|
| Architecture-agnostic | ✅ | ❌ | ❌ | ❌ | ✅ |
| Post-quantum signatures | ✅ | ❌ | ❌ | ❌ | ❌ |
| Capability metadata | ✅ | ❌ | ❌ | ❌ | ❌ |
| Resource bounds | ✅ | ❌ | ❌ | ❌ | ✅ |
| One-pass verification | ✅ | ❌ | ❌ | ❌ | ✅ |
| No legacy baggage | ✅ | ❌ | ❌ | ❌ | ✅ |
| Native code execution | ✅ | ✅ | ✅ | ✅ | ❌ |

## Limitations & Future Work

### Current Limitations (v0.1):
- **No Dynamic Linking**: All dependencies must be statically linked or loaded via IPC
- **No Relocations**: Position-independent code (PIC) required
- **No Lazy Loading**: All sections loaded eagerly
- **No Compression**: File size not optimized (future: LZ4/Zstd per-section)

### Future Enhancements:
- **Incremental Verification**: Hash tree for partial verification
- **Compression**: Per-section compression with integrity
- **Lazy Loading**: Load sections on-demand with signature verification
- **LLVM IR Support**: True architecture independence via JIT
- **Capability Delegation Metadata**: Express capability transfer rules in binary
- **Formal Spec in TLA+**: Model loader behavior and security properties

## Toolchain Integration

### Compiler Support:
```bash
# Compile Rust to Polymer format
rustc --target=polymer-unknown-synthos \
      --emit=polymer \
      -C relocation-model=pic \
      -C code-model=small \
      --capability-manifest=caps.toml \
      main.rs -o app.poly

# Sign binary
polymer-sign --key=signing.key --algorithm=dilithium2 app.poly
```

### Loader Interface:
```rust
// In SynthOS kernel
pub fn load_polymer(
    binary: &[u8],
    verify_signature: bool,
    security_policy: &SecurityPolicy,
) -> Result<ProcessHandle, LoadError> {
    // Parse, verify, load binary
    // Return handle to new process
}
```

## References

- **WebAssembly Spec**: https://webassembly.github.io/spec/core/
- **CHERI Architecture**: https://www.cl.cam.ac.uk/research/security/ctsrd/cheri/
- **NIST Post-Quantum Cryptography**: https://csrc.nist.gov/projects/post-quantum-cryptography
- **FIPS 204 (Dilithium)**: https://nvlpubs.nist.gov/nistpubs/FIPS/NIST.FIPS.204.pdf
- **x86-64 ISA Levels**: https://en.wikipedia.org/wiki/X86-64#Microarchitecture_levels

---

**Status**: Draft specification, subject to revision based on implementation experience.

**Next Steps**:
1. Implement proof-of-concept loader in SynthOS kernel
2. Build Rust compiler target for Polymer format
3. Create signing tool with Dilithium support
4. Develop TLA+ formal spec for loader verification
5. Benchmark load time vs ELF

**Feedback Welcome**: This is a research OS project. Design decisions are open for discussion.

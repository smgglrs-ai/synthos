//! Polymer Binary Format Type Definitions
//!
//! These types match the specification in formal/BINARY_FORMAT.md

/// Polymer magic number: "POLYMER!" in ASCII (little-endian)
pub const POLYMER_MAGIC: u64 = 0x504F4C594D455221;

/// Current format version
pub const POLYMER_VERSION_MAJOR: u16 = 1;
pub const POLYMER_VERSION_MINOR: u16 = 0;

/// Size constants
pub const HEADER_SIZE: usize = 64;
pub const SECTION_ENTRY_SIZE: usize = 40;

/// Polymer binary header (64 bytes)
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct PolymerHeader {
    pub magic: u64,                    // 0x504F4C594D455221  
    pub version_major: u16,            // Format version
    pub version_minor: u16,
    pub format_flags: u32,             // Bit flags
    pub arch_target: u16,              // Architecture
    pub section_count: u16,            // Number of sections
    pub section_table_offset: u64,     // Offset to section table
    pub signature_offset: u64,         // Offset to signature
    pub entry_point_section: u16,      // Section with entry point
    pub entry_point_offset: u64,       // Entry offset in section
    pub required_capabilities: u32,    // Capability requirements
    pub reserved: [u8; 14],            // Reserved (14 bytes for 64 total)
}

/// Architecture identifiers
#[repr(u16)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Architecture {
    Agnostic = 0x0000,
    X86_64 = 0x0001,
    ARM64 = 0x0002,
    RiscV64 = 0x0003,
    MultiArch = 0xFFFF,
}

impl Architecture {
    pub fn from_u16(val: u16) -> Option<Self> {
        match val {
            0x0000 => Some(Architecture::Agnostic),
            0x0001 => Some(Architecture::X86_64),
            0x0002 => Some(Architecture::ARM64),
            0x0003 => Some(Architecture::RiscV64),
            0xFFFF => Some(Architecture::MultiArch),
            _ => None,
        }
    }
}

/// Section table entry (40 bytes)
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct SectionTableEntry {
    pub section_type: u32,
    pub section_flags: u32,
    pub section_offset: u64,
    pub section_size: u64,
    pub virtual_addr: u64,      // Virtual address where section should be loaded
    pub section_align: u32,
    pub section_name_offset: u32,
}

/// Section types
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SectionType {
    Invalid = 0x00,
    Signature = 0x01,
    Capabilities = 0x02,
    Architecture = 0x03,
    Code = 0x10,
    RoData = 0x11,
    Data = 0x12,
    Bss = 0x13,
    Resource = 0x20,
    Manifest = 0x21,
    DebugSymbols = 0x30,
    SourceMap = 0x31,
    Custom = 0xFF,
}

impl SectionType {
    pub fn from_u32(val: u32) -> Option<Self> {
        match val {
            0x00 => Some(SectionType::Invalid),
            0x01 => Some(SectionType::Signature),
            0x02 => Some(SectionType::Capabilities),
            0x03 => Some(SectionType::Architecture),
            0x10 => Some(SectionType::Code),
            0x11 => Some(SectionType::RoData),
            0x12 => Some(SectionType::Data),
            0x13 => Some(SectionType::Bss),
            0x20 => Some(SectionType::Resource),
            0x21 => Some(SectionType::Manifest),
            0x30 => Some(SectionType::DebugSymbols),
            0x31 => Some(SectionType::SourceMap),
            0xFF => Some(SectionType::Custom),
            _ => None,
        }
    }
}

/// Resource limits from Resource section
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct ResourceLimits {
    pub stack_size: u64,
    pub heap_max: u64,
    pub execution_quantum: u64,
    pub memory_limit: u64,
    pub ipc_queue_depth: u32,
    pub open_capabilities_max: u32,
}

impl ResourceLimits {
    /// Parse resource limits from section data
    pub fn from_bytes(data: &[u8]) -> Option<Self> {
        if data.len() < 40 {
            return None;
        }

        Some(ResourceLimits {
            stack_size: u64::from_le_bytes(data[0..8].try_into().ok()?),
            heap_max: u64::from_le_bytes(data[8..16].try_into().ok()?),
            execution_quantum: u64::from_le_bytes(data[16..24].try_into().ok()?),
            memory_limit: u64::from_le_bytes(data[24..32].try_into().ok()?),
            ipc_queue_depth: u32::from_le_bytes(data[32..36].try_into().ok()?),
            open_capabilities_max: u32::from_le_bytes(data[36..40].try_into().ok()?),
        })
    }
}

// --- Intent Enforcement Manifest (Phase 26) ---

// SYNTHOS-093 (cfg(kani) slim, 2026-12-25): these in-memory arrays
// are the dominant mass of the kernel's ProcessEntry (ProcessManifest
// = 712 of its 1232 bytes, measured on main e46652d) and the SAT
// phase of verify_multiple_process_registration dies on that width
// (50G+ RSS at capacity 9, both 32G and 48G caps watchdog-killed it
// — a structural giant). NO Kani harness reaches manifest-parsing or
// -validation code (grepped 2026-12-25: catalyst/manifest.rs loops
// are count-bounded against these consts; polymer-format-verify,
// bootloader-uefi-verify, harness-stubs, libsynthos and libdatapath
// carry zero manifest references), so under Kani the model sees
// bounded 1-element instances through identical code paths. Host
// tests (cfg(test)) and the real kernel keep the full capacities.
#[cfg(not(kani))]
pub const MAX_MANIFEST_IPC_TARGETS: usize = 16;
#[cfg(kani)]
pub const MAX_MANIFEST_IPC_TARGETS: usize = 1;

#[cfg(not(kani))]
pub const MAX_MANIFEST_CAP_TYPES: usize = 8;
#[cfg(kani)]
pub const MAX_MANIFEST_CAP_TYPES: usize = 1;

#[cfg(not(kani))]
pub const MAX_MANIFEST_SERVICES: usize = 8;
#[cfg(kani)]
pub const MAX_MANIFEST_SERVICES: usize = 1;

pub const MANIFEST_FLAG_PRIVILEGED: u16 = 0x0001;
pub const MANIFEST_FLAG_SESSION_INDEPENDENT: u16 = 0x0002;
pub const MANIFEST_FLAG_HAS_SERVICE_GRAPH: u16 = 0x0004;

#[cfg(not(kani))]
pub const MAX_SERVICE_REQUIRES: usize = 8;
#[cfg(kani)]
pub const MAX_SERVICE_REQUIRES: usize = 1;

#[cfg(not(kani))]
pub const MAX_SERVICE_WANTS: usize = 4;
#[cfg(kani)]
pub const MAX_SERVICE_WANTS: usize = 1;

pub const MANIFEST_DIR_SEND: u8 = 0x01;
pub const MANIFEST_DIR_RECEIVE: u8 = 0x02;
pub const MANIFEST_DIR_BOTH: u8 = 0x03;

pub const MANIFEST_CAP_MEMORY: u8 = 0x01;
pub const MANIFEST_CAP_IO_PORT: u8 = 0x02;
pub const MANIFEST_CAP_INTERRUPT: u8 = 0x03;

/// Allowed IPC target (20 bytes)
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct ManifestIpcTarget {
    pub target_name: [u8; 16],
    pub target_pid: u16,
    pub direction: u8,
    pub reserved: u8,
}

impl ManifestIpcTarget {
    pub const fn zeroed() -> Self {
        ManifestIpcTarget {
            target_name: [0; 16],
            target_pid: 0,
            direction: 0,
            reserved: 0,
        }
    }
}

/// Allowed capability type (4 bytes)
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct ManifestCapType {
    pub cap_type: u8,
    pub max_permissions: u8,
    pub max_count: u8,
    pub reserved: u8,
}

impl ManifestCapType {
    pub const fn zeroed() -> Self {
        ManifestCapType {
            cap_type: 0,
            max_permissions: 0,
            max_count: 0,
            reserved: 0,
        }
    }
}

const MANIFEST_HEADER_SIZE: usize = 16; // 8 base + 8 security_label
const MANIFEST_IPC_TARGET_SIZE: usize = 20;
const MANIFEST_CAP_TYPE_SIZE: usize = 4;
const MANIFEST_SERVICE_SIZE: usize = 16;

/// Process intent manifest
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct ProcessManifest {
    pub version: u16,
    pub flags: u16,
    pub ipc_target_count: u8,
    pub cap_type_count: u8,
    pub service_count: u8,
    pub reserved: u8,
    /// Mandatory security label — bitfield of security categories.
    /// Set by the PolicyServer at spawn time. IPC send enforces:
    /// sender.label ⊆ receiver.label (Bell-LaPadula no-write-down).
    pub security_label: u64,
    pub ipc_targets: [ManifestIpcTarget; MAX_MANIFEST_IPC_TARGETS],
    pub cap_types: [ManifestCapType; MAX_MANIFEST_CAP_TYPES],
    pub services: [[u8; 16]; MAX_MANIFEST_SERVICES],
    pub service_provides: [u8; 16],
    pub service_requires: [[u8; 16]; MAX_SERVICE_REQUIRES],
    pub service_requires_count: u8,
    pub service_wants: [[u8; 16]; MAX_SERVICE_WANTS],
    pub service_wants_count: u8,
    pub service_optional: bool,
}

impl ProcessManifest {
    pub const fn empty() -> Self {
        ProcessManifest {
            version: 1,
            flags: 0,
            ipc_target_count: 0,
            cap_type_count: 0,
            service_count: 0,
            reserved: 0,
            security_label: 0,
            ipc_targets: [ManifestIpcTarget::zeroed(); MAX_MANIFEST_IPC_TARGETS],
            cap_types: [ManifestCapType::zeroed(); MAX_MANIFEST_CAP_TYPES],
            services: [[0u8; 16]; MAX_MANIFEST_SERVICES],
            service_provides: [0; 16],
            service_requires: [[0; 16]; MAX_SERVICE_REQUIRES],
            service_requires_count: 0,
            service_wants: [[0; 16]; MAX_SERVICE_WANTS],
            service_wants_count: 0,
            service_optional: false,
        }
    }

    pub fn has_service_graph(&self) -> bool {
        self.flags & MANIFEST_FLAG_HAS_SERVICE_GRAPH != 0
    }

    pub fn is_privileged(&self) -> bool {
        self.flags & MANIFEST_FLAG_PRIVILEGED != 0
    }

    pub fn is_session_independent(&self) -> bool {
        self.flags & MANIFEST_FLAG_SESSION_INDEPENDENT != 0
    }

    /// Parse manifest from section data
    pub fn from_bytes(data: &[u8]) -> Option<Self> {
        if data.len() < MANIFEST_HEADER_SIZE {
            return None;
        }

        let version = u16::from_le_bytes(data[0..2].try_into().ok()?);
        let flags = u16::from_le_bytes(data[2..4].try_into().ok()?);
        let ipc_target_count = data[4];
        let cap_type_count = data[5];
        let service_count = data[6];

        let security_label = if data.len() >= 16 {
            u64::from_le_bytes(data[8..16].try_into().ok()?)
        } else {
            0 // backward compatible: old manifests without label = unclassified
        };

        if ipc_target_count as usize > MAX_MANIFEST_IPC_TARGETS
            || cap_type_count as usize > MAX_MANIFEST_CAP_TYPES
            || service_count as usize > MAX_MANIFEST_SERVICES
        {
            return None;
        }

        let ipc_start = MANIFEST_HEADER_SIZE;
        let ipc_end = ipc_start + ipc_target_count as usize * MANIFEST_IPC_TARGET_SIZE;
        let cap_start = ipc_end;
        let cap_end = cap_start + cap_type_count as usize * MANIFEST_CAP_TYPE_SIZE;
        let svc_start = cap_end;
        let svc_end = svc_start + service_count as usize * MANIFEST_SERVICE_SIZE;

        if data.len() < svc_end {
            return None;
        }

        let mut manifest = ProcessManifest::empty();
        manifest.version = version;
        manifest.flags = flags;
        manifest.ipc_target_count = ipc_target_count;
        manifest.cap_type_count = cap_type_count;
        manifest.service_count = service_count;
        manifest.security_label = security_label;

        for i in 0..ipc_target_count as usize {
            let off = ipc_start + i * MANIFEST_IPC_TARGET_SIZE;
            let mut name = [0u8; 16];
            name.copy_from_slice(&data[off..off + 16]);
            manifest.ipc_targets[i] = ManifestIpcTarget {
                target_name: name,
                target_pid: u16::from_le_bytes(data[off + 16..off + 18].try_into().ok()?),
                direction: data[off + 18],
                reserved: 0,
            };
        }

        for i in 0..cap_type_count as usize {
            let off = cap_start + i * MANIFEST_CAP_TYPE_SIZE;
            manifest.cap_types[i] = ManifestCapType {
                cap_type: data[off],
                max_permissions: data[off + 1],
                max_count: data[off + 2],
                reserved: 0,
            };
        }

        for i in 0..service_count as usize {
            let off = svc_start + i * MANIFEST_SERVICE_SIZE;
            manifest.services[i].copy_from_slice(&data[off..off + 16]);
        }

        if flags & MANIFEST_FLAG_HAS_SERVICE_GRAPH != 0 {
            let sg_start = svc_end;
            // Service graph trailer: provides[16] + requires_count[1] + wants_count[1] + optional[1] + reserved[1]
            let sg_header_size = 16 + 4;
            if data.len() < sg_start + sg_header_size {
                return None;
            }
            manifest.service_provides.copy_from_slice(&data[sg_start..sg_start + 16]);
            let req_count = data[sg_start + 16];
            let want_count = data[sg_start + 17];
            let optional = data[sg_start + 18] != 0;

            if req_count as usize > MAX_SERVICE_REQUIRES || want_count as usize > MAX_SERVICE_WANTS {
                return None;
            }

            let req_start = sg_start + sg_header_size;
            let req_end = req_start + req_count as usize * 16;
            let want_start = req_end;
            let want_end = want_start + want_count as usize * 16;

            if data.len() < want_end {
                return None;
            }

            for i in 0..req_count as usize {
                let off = req_start + i * 16;
                manifest.service_requires[i].copy_from_slice(&data[off..off + 16]);
            }
            for i in 0..want_count as usize {
                let off = want_start + i * 16;
                manifest.service_wants[i].copy_from_slice(&data[off..off + 16]);
            }
            manifest.service_requires_count = req_count;
            manifest.service_wants_count = want_count;
            manifest.service_optional = optional;
        }

        Some(manifest)
    }

    /// Serialize manifest to bytes (max 700 bytes)
    pub fn to_bytes(&self) -> [u8; 700] {
        let mut buf = [0u8; 700];
        buf[0..2].copy_from_slice(&self.version.to_le_bytes());
        buf[2..4].copy_from_slice(&self.flags.to_le_bytes());
        buf[4] = self.ipc_target_count;
        buf[5] = self.cap_type_count;
        buf[6] = self.service_count;
        buf[7] = 0;
        buf[8..16].copy_from_slice(&self.security_label.to_le_bytes());

        let mut off = MANIFEST_HEADER_SIZE;
        for i in 0..self.ipc_target_count as usize {
            let t = &self.ipc_targets[i];
            buf[off..off + 16].copy_from_slice(&t.target_name);
            buf[off + 16..off + 18].copy_from_slice(&t.target_pid.to_le_bytes());
            buf[off + 18] = t.direction;
            buf[off + 19] = 0;
            off += MANIFEST_IPC_TARGET_SIZE;
        }

        for i in 0..self.cap_type_count as usize {
            let c = &self.cap_types[i];
            buf[off] = c.cap_type;
            buf[off + 1] = c.max_permissions;
            buf[off + 2] = c.max_count;
            buf[off + 3] = 0;
            off += MANIFEST_CAP_TYPE_SIZE;
        }

        for i in 0..self.service_count as usize {
            buf[off..off + 16].copy_from_slice(&self.services[i]);
            off += MANIFEST_SERVICE_SIZE;
        }

        if self.has_service_graph() {
            buf[off..off + 16].copy_from_slice(&self.service_provides);
            buf[off + 16] = self.service_requires_count;
            buf[off + 17] = self.service_wants_count;
            buf[off + 18] = if self.service_optional { 1 } else { 0 };
            buf[off + 19] = 0;
            off += 20;

            for i in 0..self.service_requires_count as usize {
                buf[off..off + 16].copy_from_slice(&self.service_requires[i]);
                off += 16;
            }
            for i in 0..self.service_wants_count as usize {
                buf[off..off + 16].copy_from_slice(&self.service_wants[i]);
                off += 16;
            }
        }

        buf
    }

    /// Actual byte size of the serialized manifest (header + entries + service graph)
    pub fn byte_size(&self) -> usize {
        let base = MANIFEST_HEADER_SIZE
            + self.ipc_target_count as usize * MANIFEST_IPC_TARGET_SIZE
            + self.cap_type_count as usize * MANIFEST_CAP_TYPE_SIZE
            + self.service_count as usize * MANIFEST_SERVICE_SIZE;
        if self.has_service_graph() {
            base + 20
                + self.service_requires_count as usize * 16
                + self.service_wants_count as usize * 16
        } else {
            base
        }
    }
}

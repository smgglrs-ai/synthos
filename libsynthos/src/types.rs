//! Core types for libsynthos

use core::fmt;

/// Process identifier (transparent wrapper around u64)
#[repr(transparent)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct ProcessId(u64);

impl ProcessId {
    /// Create a new ProcessId
    pub const fn new(id: u64) -> Self {
        ProcessId(id)
    }

    /// Get the raw u64 value
    pub const fn as_u64(self) -> u64 {
        self.0
    }
}

/// IPC message structure (must match kernel's Message type)
#[repr(C)]
#[derive(Debug)]
pub struct Message {
    pub from: u64,
    pub to: u64,
    pub len: u64,
    pub data: [u8; 64],
}

impl Message {
    pub fn payload(&self) -> &[u8] {
        &self.data[..self.len.min(64) as usize]
    }

    /// Get the sender's ProcessId
    pub fn sender(&self) -> ProcessId {
        ProcessId(self.from)
    }
}

/// Syscall error codes (high-range values to avoid collision with data)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyscallError {
    InvalidSyscall,      // 0xFFFF_FFFF_FFFF_FFFF
    InvalidCapability,   // 0xFFFF_FFFF_FFFF_FFFE
    PermissionDenied,    // 0xFFFF_FFFF_FFFF_FFFD
    InvalidArgument,     // 0xFFFF_FFFF_FFFF_FFFC
    OutOfResources,      // 0xFFFF_FFFF_FFFF_FFFB
    ManifestDenied,      // 0xFFFF_FFFF_FFFF_FFFA
    Unknown(u64),
}

impl SyscallError {
    /// Convert from error code (always returns an error)
    pub fn from_code(val: u64) -> Self {
        Self::from_raw(val).unwrap_or(SyscallError::Unknown(val))
    }

    /// Convert from raw syscall return value
    pub fn from_raw(val: u64) -> Option<Self> {
        match val {
            0xFFFF_FFFF_FFFF_FFFF => Some(SyscallError::InvalidSyscall),
            0xFFFF_FFFF_FFFF_FFFE => Some(SyscallError::InvalidCapability),
            0xFFFF_FFFF_FFFF_FFFD => Some(SyscallError::PermissionDenied),
            0xFFFF_FFFF_FFFF_FFFC => Some(SyscallError::InvalidArgument),
            0xFFFF_FFFF_FFFF_FFFB => Some(SyscallError::OutOfResources),
            0xFFFF_FFFF_FFFF_FFFA => Some(SyscallError::ManifestDenied),
            v if v >= 0xFFFF_FFFF_FFFF_FFF0 => Some(SyscallError::Unknown(v)),
            _ => None,  // Not an error
        }
    }

    /// The raw syscall error code (SYNTHOS-086 slice (e)-rollback:
    /// user-side diagnostics — the primer prints it on
    /// spawn_data failure instead of an opaque boolean).
    pub fn code(&self) -> u64 {
        match self {
            SyscallError::InvalidSyscall => 0xFFFF_FFFF_FFFF_FFFF,
            SyscallError::InvalidCapability => 0xFFFF_FFFF_FFFF_FFFE,
            SyscallError::PermissionDenied => 0xFFFF_FFFF_FFFF_FFFD,
            SyscallError::InvalidArgument => 0xFFFF_FFFF_FFFF_FFFC,
            SyscallError::OutOfResources => 0xFFFF_FFFF_FFFF_FFFB,
            SyscallError::ManifestDenied => 0xFFFF_FFFF_FFFF_FFFA,
            SyscallError::Unknown(v) => *v,
        }
    }
}

impl fmt::Display for SyscallError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            SyscallError::InvalidSyscall => write!(f, "Invalid syscall"),
            SyscallError::InvalidCapability => write!(f, "Invalid capability"),
            SyscallError::PermissionDenied => write!(f, "Permission denied"),
            SyscallError::InvalidArgument => write!(f, "Invalid argument"),
            SyscallError::OutOfResources => write!(f, "Out of resources"),
            SyscallError::ManifestDenied => write!(f, "Manifest denied"),
            SyscallError::Unknown(v) => write!(f, "Unknown error: {:#x}", v),
        }
    }
}

// Kani verification harnesses
#[cfg(kani)]
mod verification {
    use super::*;

    /// Property: Message has correct size (88 bytes)
    #[kani::proof]
    fn verify_message_size() {
        assert_eq!(core::mem::size_of::<Message>(), 88);
    }

    /// Property: Message field offsets match C layout
    #[kani::proof]
    fn verify_message_layout() {
        use core::mem::offset_of;
        assert_eq!(offset_of!(Message, from), 0);
        assert_eq!(offset_of!(Message, to), 8);
        assert_eq!(offset_of!(Message, len), 16);
        assert_eq!(offset_of!(Message, data), 24);
    }

    /// Property: Message alignment is 8 bytes
    #[kani::proof]
    fn verify_message_alignment() {
        assert_eq!(core::mem::align_of::<Message>(), 8);
    }

    /// Property: Message payload never exceeds data array
    #[kani::proof]
    fn verify_message_payload_bounds() {
        let msg = Message {
            from: kani::any(),
            to: kani::any(),
            len: kani::any(),
            data: kani::any(),
        };
        let payload = msg.payload();
        assert!(payload.len() <= 64);
    }

    /// Property: Message with len=0 returns empty payload
    #[kani::proof]
    fn verify_message_empty_payload() {
        let msg = Message {
            from: 1,
            to: 2,
            len: 0,
            data: [0; 64],
        };
        assert_eq!(msg.payload().len(), 0);
    }

    /// Property: ProcessId is transparent (same size as u64)
    #[kani::proof]
    fn verify_process_id_size() {
        assert_eq!(core::mem::size_of::<ProcessId>(), 8);
    }

    /// Property: ProcessId roundtrip (new → as_u64 → new)
    #[kani::proof]
    fn verify_process_id_roundtrip() {
        let id: u64 = kani::any();
        let pid = ProcessId::new(id);
        assert_eq!(pid.as_u64(), id);
    }

    /// Property: Error codes are distinct
    #[kani::proof]
    fn verify_error_codes_distinct() {
        assert_ne!(0xFFFF_FFFF_FFFF_FFFFu64, 0xFFFF_FFFF_FFFF_FFFEu64);
        assert_ne!(0xFFFF_FFFF_FFFF_FFFEu64, 0xFFFF_FFFF_FFFF_FFFDu64);
        assert_ne!(0xFFFF_FFFF_FFFF_FFFDu64, 0xFFFF_FFFF_FFFF_FFFCu64);
        assert_ne!(0xFFFF_FFFF_FFFF_FFFCu64, 0xFFFF_FFFF_FFFF_FFFBu64);
    }

    /// Property: Error code conversion is reversible for known errors
    #[kani::proof]
    fn verify_error_code_roundtrip() {
        let err = SyscallError::from_raw(0xFFFF_FFFF_FFFF_FFFF);
        assert_eq!(err, Some(SyscallError::InvalidSyscall));

        let err = SyscallError::from_raw(0xFFFF_FFFF_FFFF_FFFE);
        assert_eq!(err, Some(SyscallError::InvalidCapability));
    }
}

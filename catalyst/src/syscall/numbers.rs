#![allow(dead_code)]
//! Syscall Numbers
//!
//! Defines all syscall numbers organized by functionality.

/// Process Management (0x00-0x0F)
pub const SYS_EXIT: u64 = 0x00;           // Terminate process
pub const SYS_YIELD: u64 = 0x01;          // Yield to scheduler
pub const SYS_SLEEP: u64 = 0x02;          // Sleep for duration
pub const SYS_GET_PID: u64 = 0x03;        // Get process ID
pub const SYS_SPAWN: u64 = 0x04;          // Spawn new process (from boot info)
pub const SYS_SPAWN_DATA: u64 = 0x05;    // Spawn from .poly binary in caller's memory

/// Real-time scheduling (SYNTHOS-082, 0x06-0x0F)
pub const SYS_RT_ADMIT: u64 = 0x06;       // Admit caller as hard-RT (EDF + deadline guarantee)
pub const SYS_RT_RELEASE: u64 = 0x07;     // Release caller's RT status
pub const SYS_RT_UTILIZATION: u64 = 0x08; // Total admitted RT utilization (Q32.32)

/// IPC (0x10-0x2F)
pub const SYS_SEND: u64 = 0x10;           // Send message (requires Send capability)
pub const SYS_RECEIVE: u64 = 0x11;        // Receive message (requires Receive capability)
pub const SYS_CALL: u64 = 0x12;           // Synchronous call (Send + Receive)
pub const SYS_REPLY: u64 = 0x13;          // Reply to caller

/// Memory Management (0x30-0x4F)
pub const SYS_MAP: u64 = 0x30;            // Map memory (requires Memory capability)
pub const SYS_UNMAP: u64 = 0x31;          // Unmap memory
pub const SYS_GRANT: u64 = 0x32;          // Grant memory capability
pub const SYS_REVOKE: u64 = 0x33;         // Revoke memory capability
pub const SYS_SHM_CREATE: u64 = 0x34;     // Create shared memory region with capability

/// Capability Management (0x50-0x6F)
pub const SYS_CAP_DERIVE: u64 = 0x50;     // Derive new capability
pub const SYS_CAP_GRANT: u64 = 0x51;      // Grant capability to process
pub const SYS_CAP_REVOKE: u64 = 0x52;     // Revoke capability
pub const SYS_CAP_IDENTIFY: u64 = 0x53;   // Get capability info

/// Debug/Info (0xF0-0xFF)
pub const SYS_DEBUG_PRINT: u64 = 0xF0;    // Debug output (removed in release)
pub const SYS_GET_TIME: u64 = 0xF1;       // Get system time
pub const SYS_GET_INFO: u64 = 0xF2;       // Get system info

/// I/O Port Access (0x70-0x7F)
pub const SYS_IO_IN: u64 = 0x70;
pub const SYS_IO_OUT: u64 = 0x71;
pub const SYS_IRQ_REGISTER: u64 = 0x72;
pub const SYS_IRQ_ACK: u64 = 0x73;
pub const SYS_IRQ_WAIT: u64 = 0x74;
pub const SYS_WAIT_EVENTS: u64 = 0x75;

/// Filesystem (0x80-0x8F)
pub const SYS_OPEN: u64 = 0x80;
pub const SYS_READ: u64 = 0x81;
pub const SYS_WRITE: u64 = 0x82;
pub const SYS_CLOSE: u64 = 0x83;
pub const SYS_STAT: u64 = 0x84;

/// SYS_GET_INFO subcommands
pub const INFO_REGISTER_SERVICE: u64 = 0x01;
pub const INFO_LOOKUP_SERVICE: u64 = 0x02;
pub const INFO_REQUEST_IO_PORTS: u64 = 0x03;
pub const INFO_PROGRAM_COUNT: u64 = 0x10;
pub const INFO_PROGRAM_NAME: u64 = 0x11;
pub const INFO_PROGRAM_MANIFEST: u64 = 0x12;
pub const INFO_SET_TRACE_MODE: u64 = 0x20;
pub const INFO_GET_TRACE_MODE: u64 = 0x21;
pub const INFO_SET_MANIFEST: u64 = 0x30;
pub const INFO_GET_MANIFEST: u64 = 0x31;
pub const INFO_RESUME_PROCESS: u64 = 0x32;
pub const INFO_REGISTER_POLICY_SERVER: u64 = 0x33;
pub const INFO_SET_SECURITY_LABEL: u64 = 0x34;
pub const INFO_GET_SECURITY_LABEL: u64 = 0x35;
pub const INFO_GET_PROCESS_STATE: u64 = 0x36;

pub const INFO_IS_SYSTEM_IDLE: u64 = 0x37;
pub const INFO_GET_POLICY_SERVER_PID: u64 = 0x38;
pub const INFO_TRANSFER_SERVICE: u64 = 0x39;
/// SYNTHOS-086 slice (c2b): stage a SIGNED kernel .poly for the
/// next cell rotation (arg2 = ptr, arg3 = len). The kernel image
/// is verified, parsed, copied onto cell 1's grant, and given its
/// own PML4; the rotation sequence points the trampoline at it.
pub const INFO_STAGE_CELL_IMAGE: u64 = 0x3A;
/// SYNTHOS-086 slice (c2c): rotate cell 1 onto the staged (patched)
/// image. Requires a successful stage first; the sequence is the
/// c1 rotation with the trampoline CR3/entry slots overwritten.
pub const INFO_ROTATE_CELL: u64 = 0x3B;
/// SYNTHOS-086 slice (c3): migrate a process out of cell 0 into
/// the shared-region migration slot, ready for the replacement
/// image's intake at the next rotation (arg2 = pid). The process
/// is quiesced (forced Blocked if runnable), snapshotted (cr3,
/// saved context, stacks, labels), and detached WITHOUT resource
/// cleanup — the frames become the new image's.
pub const INFO_MIGRATE_PROCESS: u64 = 0x3C;
/// SYNTHOS-086 slice (d2): register the caller as the live-patch
/// control-plane authority. First process to register wins (later
/// registrations refused with an error); the stage/rotate/migrate
/// subcommands above are then callable ONLY by that PID. Mirrors
/// INFO_REGISTER_POLICY_SERVER's first-registered-wins semantics.
pub const INFO_REGISTER_PATCH_AUTHORITY: u64 = 0x3D;

/// PCI device discovery (0x40-0x4F)
pub const INFO_PCI_DEVICE_COUNT: u64 = 0x40;
pub const INFO_PCI_DEVICE_INFO: u64 = 0x41;
pub const INFO_PCI_BAR_INFO: u64 = 0x42;
pub const INFO_REQUEST_MMIO: u64 = 0x43;
pub const INFO_REQUEST_MSIX: u64 = 0x44;
pub const INFO_PCI_CONFIG_READ: u64 = 0x48;
pub const INFO_PCI_BAR_SIZE: u64 = 0x49;
/// SYNTHOS-092: FPU/SIMD context discipline readout (the 092
/// gauntlet's mechanism assertion). arg2 = user buffer for five
/// u64s: mode, area_size, save_count, restore_count,
/// areas_allocated. Read-only, ungated.
pub const INFO_FPU_STATS: u64 = 0x47;

/// Display (0x50-0x5F)
pub const INFO_GET_FRAMEBUFFER: u64 = 0x50;
pub const INFO_MAP_FRAMEBUFFER: u64 = 0x51;

/// Error codes (high values to avoid confusion with success)
pub const ERR_INVALID_SYSCALL: u64 = 0xFFFF_FFFF_FFFF_FFFF;
pub const ERR_INVALID_CAPABILITY: u64 = 0xFFFF_FFFF_FFFF_FFFE;
pub const ERR_PERMISSION_DENIED: u64 = 0xFFFF_FFFF_FFFF_FFFD;
pub const ERR_INVALID_ARGUMENT: u64 = 0xFFFF_FFFF_FFFF_FFFC;
pub const ERR_OUT_OF_RESOURCES: u64 = 0xFFFF_FFFF_FFFF_FFFB;
pub const ERR_MANIFEST_DENIED: u64 = 0xFFFF_FFFF_FFFF_FFFA;

/// Convert syscall number to string (for debugging)
pub fn syscall_name(num: u64) -> &'static str {
    match num {
        SYS_EXIT => "exit",
        SYS_YIELD => "yield",
        SYS_SLEEP => "sleep",
        SYS_GET_PID => "get_pid",
        SYS_SEND => "send",
        SYS_RECEIVE => "receive",
        SYS_CALL => "call",
        SYS_REPLY => "reply",
        SYS_MAP => "map",
        SYS_UNMAP => "unmap",
        SYS_GRANT => "grant",
        SYS_REVOKE => "revoke",
        SYS_SHM_CREATE => "shm_create",
        SYS_CAP_DERIVE => "cap_derive",
        SYS_CAP_GRANT => "cap_grant",
        SYS_CAP_REVOKE => "cap_revoke",
        SYS_CAP_IDENTIFY => "cap_identify",
        SYS_DEBUG_PRINT => "debug_print",
        SYS_GET_TIME => "get_time",
        SYS_GET_INFO => "get_info",
        SYS_IO_IN => "io_in",
        SYS_IO_OUT => "io_out",
        SYS_IRQ_REGISTER => "irq_register",
        SYS_IRQ_ACK => "irq_ack",
        SYS_SPAWN => "spawn",
        SYS_RT_ADMIT => "rt_admit",
        SYS_RT_RELEASE => "rt_release",
        SYS_RT_UTILIZATION => "rt_utilization",
        SYS_OPEN => "open",
        SYS_READ => "read",
        SYS_WRITE => "write",
        SYS_CLOSE => "close",
        SYS_STAT => "stat",
        _ => "unknown",
    }
}

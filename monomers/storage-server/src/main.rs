//! StorageServer monomer
//!
//! User-space filesystem server implementing a content-addressed filesystem
//! with B-tree indexes, circular metadata journal, and crash recovery.
//! Bridges file syscalls (open/read/write/close/stat) to the NVMe block device.

#![no_std]
#![no_main]

mod format;
mod blkio;

use libsynthos::{process, ipc, services};
use format::{Superblock, BTreeNodeHeader, BLOCK_SIZE};

fn print_str(s: &[u8]) {
    process::debug_print(s).ok();
}

fn print_u64(val: u64) {
    let mut buf = [b'0'; 20];
    let mut v = val;
    if v == 0 {
        process::debug_print(b"0").ok();
        return;
    }
    let mut i = 19;
    while v > 0 {
        buf[i] = b'0' + (v % 10) as u8;
        v /= 10;
        if i == 0 { break; }
        i -= 1;
    }
    process::debug_print(&buf[i + 1..]).ok();
}

fn print_hex(val: u64) {
    let mut buf = [b'0'; 16];
    for i in (0..16).rev() {
        let nibble = ((val >> (i * 4)) & 0xF) as u8;
        buf[15 - i] = if nibble < 10 { b'0' + nibble } else { b'a' + nibble - 10 };
    }
    process::debug_print(b"0x").ok();
    let start = buf.iter().position(|&b| b != b'0').unwrap_or(15);
    process::debug_print(&buf[start..]).ok();
}

/// Format the disk with an empty SynthFS filesystem.
fn mkfs(bio: &blkio::BlockIO) -> Result<Superblock, &'static str> {
    let disk_sectors = bio.capacity();
    // Convert 512-byte sector count to 4KB block count
    let total_blocks = disk_sectors / 8;

    if total_blocks < 2048 {
        return Err("disk too small (need at least 8MB)");
    }

    print_str(b"[FS] mkfs: ");
    print_u64(total_blocks);
    print_str(b" blocks (");
    print_u64(total_blocks * 4);
    print_str(b" KB)\n");

    let mut sb = Superblock::init(total_blocks);

    // 1. Zero the journal region
    print_str(b"[FS] Zeroing journal (");
    print_u64(sb.journal_size_blocks);
    print_str(b" blocks)...\n");

    let mut zeroed: u64 = 0;
    while zeroed < sb.journal_size_blocks {
        let batch = ((sb.journal_size_blocks - zeroed) as u16).min(256);
        bio.write_zeroes_blocks(sb.journal_start_lba + zeroed, batch)?;
        zeroed += batch as u64;
    }

    // 2. Write empty catalog root B-tree node
    print_str(b"[FS] Writing empty catalog root at LBA ");
    print_u64(sb.catalog_root_lba);
    print_str(b"\n");

    unsafe {
        core::ptr::write_bytes(bio.io_buf_mut(), 0, BLOCK_SIZE);
        let header = bio.io_buf_mut() as *mut BTreeNodeHeader;
        core::ptr::write(header, BTreeNodeHeader::new_leaf());
    }
    bio.write_block(sb.catalog_root_lba)?;

    // 3. Write empty blob index root B-tree node
    print_str(b"[FS] Writing empty blob index root at LBA ");
    print_u64(sb.blob_index_root_lba);
    print_str(b"\n");

    unsafe {
        core::ptr::write_bytes(bio.io_buf_mut(), 0, BLOCK_SIZE);
        let header = bio.io_buf_mut() as *mut BTreeNodeHeader;
        core::ptr::write(header, BTreeNodeHeader::new_leaf());
    }
    bio.write_block(sb.blob_index_root_lba)?;

    // 4. Initialize free bitmap (mark metadata regions as used)
    print_str(b"[FS] Initializing free bitmap at LBA ");
    print_u64(sb.free_bitmap_start_lba);
    print_str(b"\n");

    let bitmap_blocks = sb.data_pool_start_lba - sb.free_bitmap_start_lba;
    let metadata_blocks = sb.data_pool_start_lba; // blocks 0..data_pool_start are metadata

    // Zero the bitmap first
    let mut zeroed: u64 = 0;
    while zeroed < bitmap_blocks {
        let batch = ((bitmap_blocks - zeroed) as u16).min(256);
        bio.write_zeroes_blocks(sb.free_bitmap_start_lba + zeroed, batch)?;
        zeroed += batch as u64;
    }

    // Set bits for metadata blocks (blocks 0..data_pool_start)
    // Each byte covers 8 blocks, each 4KB bitmap block covers 32768 blocks
    let full_bytes = (metadata_blocks / 8) as usize;
    let remaining_bits = (metadata_blocks % 8) as u8;

    unsafe {
        core::ptr::write_bytes(bio.io_buf_mut(), 0, BLOCK_SIZE);
    }

    // Fill full bytes with 0xFF (all used)
    let bytes_in_first_block = full_bytes.min(BLOCK_SIZE);
    unsafe {
        core::ptr::write_bytes(bio.io_buf_mut(), 0xFF, bytes_in_first_block);
    }

    // Handle the partial byte
    if remaining_bits > 0 && full_bytes < BLOCK_SIZE {
        let partial = (1u8 << remaining_bits) - 1;
        unsafe {
            core::ptr::write(bio.io_buf_mut().add(full_bytes), partial);
        }
    }

    bio.write_block(sb.free_bitmap_start_lba)?;

    // 5. Write superblock with CRC
    print_str(b"[FS] Writing superblock\n");
    sb.crc32 = sb.compute_crc();
    bio.fill_io_buf(sb.as_bytes());
    bio.write_block(0)?;

    print_str(b"[FS] mkfs complete: data pool starts at LBA ");
    print_u64(sb.data_pool_start_lba);
    print_str(b" (");
    print_u64(total_blocks - sb.data_pool_start_lba);
    print_str(b" free blocks)\n");

    Ok(sb)
}

/// Try to mount an existing filesystem by reading and validating the superblock.
fn mount(bio: &blkio::BlockIO) -> Result<Superblock, &'static str> {
    bio.read_block(0)?;

    let mut sb = Superblock::zeroed();
    bio.read_io_buf(sb.as_bytes_mut());

    if !sb.validate() {
        return Err("invalid superblock");
    }

    let expected_crc = sb.compute_crc();
    if sb.crc32 != expected_crc {
        return Err("superblock CRC mismatch");
    }

    sb.mount_count += 1;

    // Write updated mount count back
    sb.crc32 = sb.compute_crc();
    bio.fill_io_buf(sb.as_bytes());
    bio.write_block(0)?;

    print_str(b"[FS] Mounted (mount #");
    print_u64(sb.mount_count as u64);
    print_str(b")\n");

    Ok(sb)
}

// IPC command codes for file operations
const FS_CMD_OPEN: u8 = 1;
const FS_CMD_READ: u8 = 2;
const FS_CMD_WRITE: u8 = 3;
const FS_CMD_CLOSE: u8 = 4;
const FS_CMD_STAT: u8 = 5;
const FS_CMD_MKFS: u8 = 10;

#[no_mangle]
pub extern "C" fn _start() -> ! {
    print_str(b"[FS] StorageServer starting\n");

    let bio = blkio::BlockIO::init().unwrap_or_else(|e| {
        print_str(b"[FS] FAIL: BlockIO init: ");
        print_str(e.as_bytes());
        print_str(b"\n");
        process::exit(1);
    });

    print_str(b"[FS] Disk capacity: ");
    print_u64(bio.capacity());
    print_str(b" sectors (");
    print_u64(bio.capacity() / 2048);
    print_str(b" MB)\n");

    // Try to mount, fall back to mkfs
    let _sb = match mount(&bio) {
        Ok(sb) => {
            print_str(b"[FS] Existing filesystem found\n");
            sb
        }
        Err(_) => {
            print_str(b"[FS] No filesystem found, formatting...\n");
            mkfs(&bio).unwrap_or_else(|e| {
                print_str(b"[FS] FAIL: mkfs: ");
                print_str(e.as_bytes());
                print_str(b"\n");
                process::exit(1);
            })
        }
    };

    // Register as filesystem service
    services::register(b"fs").unwrap_or_else(|_| {
        print_str(b"[FS] FAIL: register service\n");
        process::exit(1);
    });

    print_str(b"[FS] Registered as 'fs', entering service loop\n");

    // Service loop — Phase 2 handles mkfs; read/write/open/close/stat
    // are stubs that will be implemented in later phases
    loop {
        let msg = match ipc::receive() {
            Ok(m) => m,
            Err(_) => continue,
        };

        let caller = libsynthos::ProcessId::new(msg.from);
        let cmd = msg.data[0];

        match cmd {
            FS_CMD_MKFS => {
                match mkfs(&bio) {
                    Ok(_) => ipc::reply(caller, &[0]).ok(),
                    Err(_) => ipc::reply(caller, &[1]).ok(),
                };
            }
            FS_CMD_OPEN | FS_CMD_READ | FS_CMD_WRITE | FS_CMD_CLOSE | FS_CMD_STAT => {
                // Stubs — will be implemented in Phase 3 (read) and Phase 4 (write)
                ipc::reply(caller, &[0xFF]).ok(); // not implemented
            }
            _ => {
                ipc::reply(caller, &[0xFF]).ok();
            }
        }
    }
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    print_str(b"[FS] PANIC!\n");
    loop { core::hint::spin_loop(); }
}

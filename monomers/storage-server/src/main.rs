//! StorageServer monomer
//!
//! User-space filesystem server implementing a content-addressed filesystem
//! with B-tree indexes, circular metadata journal, and crash recovery.
//! Bridges file syscalls (open/read/write/close/stat) to the NVMe block device.

#![no_std]
#![no_main]
#![allow(static_mut_refs)]

mod bitmap;
mod blkio;
mod blob;
mod catalog;
mod fdtable;
mod format;
mod hash;

use format::{BTreeNodeHeader, Superblock, BLOCK_SIZE, CATALOG_FLAG_INLINE};
use libsynthos::untyped::{Pod, UntypedRegion};
use libsynthos::{ipc, memory, process, services};

unsafe impl Pod for BTreeNodeHeader {}
unsafe impl Pod for format::JournalEntry {}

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
        if i == 0 {
            break;
        }
        i -= 1;
    }
    process::debug_print(&buf[i + 1..]).ok();
}

/// Format the disk with an empty SynthFS filesystem.
fn mkfs(bio: &blkio::BlockIO) -> Result<Superblock, &'static str> {
    let disk_sectors = bio.capacity();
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

    // Zero the journal region
    print_str(b"[FS] Zeroing journal...\n");
    let mut zeroed: u64 = 0;
    while zeroed < sb.journal_size_blocks {
        let batch = ((sb.journal_size_blocks - zeroed) as u16).min(256);
        bio.write_zeroes_blocks(sb.journal_start_lba + zeroed, batch)?;
        zeroed += batch as u64;
    }
    print_str(b"[FS] Journal zeroed OK\n");

    // Write empty catalog root B-tree node
    print_str(b"[FS] Writing catalog root...\n");
    bio.io_region().zero();
    bio.io_region()
        .write_val::<BTreeNodeHeader>(0, BTreeNodeHeader::new_leaf());
    bio.write_block(sb.catalog_root_lba)?;

    // Write empty blob index root B-tree node
    bio.io_region().zero();
    bio.io_region()
        .write_val::<BTreeNodeHeader>(0, BTreeNodeHeader::new_leaf());
    bio.write_block(sb.blob_index_root_lba)?;

    // Initialize free bitmap
    let bitmap_blocks = sb.data_pool_start_lba - sb.free_bitmap_start_lba;
    let metadata_blocks = sb.data_pool_start_lba;

    let mut zeroed: u64 = 0;
    while zeroed < bitmap_blocks {
        let batch = ((bitmap_blocks - zeroed) as u16).min(256);
        bio.write_zeroes_blocks(sb.free_bitmap_start_lba + zeroed, batch)?;
        zeroed += batch as u64;
    }

    let full_bytes = (metadata_blocks / 8) as usize;
    let remaining_bits = (metadata_blocks % 8) as u8;

    bio.io_region().zero();
    let fill = [0xFFu8; BLOCK_SIZE];
    bio.io_region()
        .write_bytes(0, &fill[..full_bytes.min(BLOCK_SIZE)]);

    if remaining_bits > 0 && full_bytes < BLOCK_SIZE {
        let partial = (1u8 << remaining_bits) - 1;
        bio.io_region().write_val::<u8>(full_bytes, partial);
    }

    bio.write_block(sb.free_bitmap_start_lba)?;

    // Write superblock with CRC
    sb.crc32 = sb.compute_crc();
    bio.fill_io_buf(sb.as_bytes());
    bio.write_block(0)?;

    print_str(b"[FS] mkfs complete: ");
    print_u64(total_blocks - sb.data_pool_start_lba);
    print_str(b" free blocks\n");

    Ok(sb)
}

/// Replay journal entries to recover from a crash.
/// Idempotent: re-applying an already-applied entry is harmless because
/// catalog::insert on an existing name is a no-op and catalog::remove
/// on a missing name is a no-op.
fn replay_journal(bio: &blkio::BlockIO, sb: &mut Superblock) -> u64 {
    let mut replayed = 0u64;
    let mut pos = sb.journal_head;

    while pos < sb.journal_tail {
        let slot = pos % sb.journal_size_blocks;
        let lba = sb.journal_start_lba + slot;

        if bio.read_block(lba).is_err() {
            pos += 1;
            continue;
        }

        let je: format::JournalEntry = bio.io_region().read_val(0);

        if !je.is_valid() {
            pos += 1;
            continue;
        }

        let name = &je.name[..je.name_len as usize];

        match je.operation {
            format::JOURNAL_OP_CREATE => {
                if let Ok(None) = catalog::lookup(bio, sb.catalog_root_lba, name) {
                    let mut entry = catalog::CatalogEntry::empty();
                    entry.name_hash = je.name_hash;
                    entry.name_len = je.name_len;
                    entry.name[..je.name_len as usize].copy_from_slice(name);
                    entry.size = je.size;
                    entry.content_hash = je.content_hash;
                    let _ = catalog::insert(bio, sb.catalog_root_lba, &entry);
                    replayed += 1;
                }
            }
            format::JOURNAL_OP_DELETE => {
                if let Ok(Some(_)) = catalog::lookup(bio, sb.catalog_root_lba, name) {
                    let _ = catalog::remove(bio, sb.catalog_root_lba, name);
                    replayed += 1;
                }
            }
            _ => {}
        }

        pos += 1;
    }

    sb.journal_head = sb.journal_tail;
    replayed
}

/// Try to mount an existing filesystem.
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

    // Replay journal to recover from crash
    if sb.journal_head < sb.journal_tail {
        let replayed = replay_journal(bio, &mut sb);
        if replayed > 0 {
            print_str(b"[FS] Journal replay: ");
            print_u64(replayed);
            print_str(b" entries recovered\n");
        }
    }

    sb.mount_count += 1;
    sb.crc32 = sb.compute_crc();
    bio.fill_io_buf(sb.as_bytes());
    bio.write_block(0)?;

    print_str(b"[FS] Mounted (mount #");
    print_u64(sb.mount_count as u64);
    print_str(b")\n");

    Ok(sb)
}

// IPC command codes
// Open: cmd(1) + name_len(1) + name(up to 62 bytes)
// Reply: status(1) + fd(1)
const FS_CMD_OPEN: u8 = 1;

// Read: cmd(1) + fd(1) + max_len(2)
// Reply: status(1) + len(2) + data(up to 61 bytes)
const FS_CMD_READ: u8 = 2;

// Write: cmd(1) + fd(1) + len(2) + data(up to 60 bytes)
// Reply: status(1) + written(2)
const FS_CMD_WRITE: u8 = 3;

// Close: cmd(1) + fd(1)
// Reply: status(1)
const FS_CMD_CLOSE: u8 = 4;

// Stat: cmd(1) + fd(1)
// Reply: status(1) + size(8) + mtime(8) + flags(2)
const FS_CMD_STAT: u8 = 5;

const FS_CMD_MKFS: u8 = 10;

// Create: cmd(1) + name_len(1) + name(N) + data_len(2) + data(M)
// Reply: status(1)
const FS_CMD_CREATE: u8 = 11;

// Delete: cmd(1) + name_len(1) + name(up to 62 bytes)
// Reply: status(1)
const FS_CMD_DELETE: u8 = 12;

// Readdir: cmd(1) + prefix_len(1) + prefix(up to 60 bytes) + skip(1)
// Reply: status(1) + count(1) + entries: [name_len(1) + name(N)]...
// Returns up to N entries matching the prefix, starting after `skip` matches.
const FS_CMD_READDIR: u8 = 13;

// Read file contents into a shared physical page (zero-copy bulk read)
// Request: cmd(1) + fd(1) + phys_addr(8) + max_len(4)
// The caller must grant its SHM capability to the StorageServer first.
// Reply: status(1) + bytes_read(4)
const FS_CMD_READ_INTO: u8 = 14;

static mut FD_TABLE: fdtable::FdTable = fdtable::FdTable::new();

fn handle_open(
    bio: &blkio::BlockIO,
    sb: &Superblock,
    caller_pid: u64,
    msg: &libsynthos::types::Message,
) -> [u8; 2] {
    let name_len = msg.data[1] as usize;
    if name_len == 0 || name_len > 62 {
        return [1, 0]; // invalid name
    }
    let name = &msg.data[2..2 + name_len];

    match catalog::lookup(bio, sb.catalog_root_lba, name) {
        Ok(Some(entry)) => {
            // Resolve blob LBA at open time (avoids repeated lookup on each read)
            let disk_lba = if !entry.is_inline() {
                match blob::lookup(bio, sb.blob_index_root_lba, &entry.content_hash) {
                    Ok(Some((lba, _))) => lba,
                    _ => return [4, 0],
                }
            } else {
                0
            };

            let fd_table = unsafe { &mut FD_TABLE };
            match fd_table.open(caller_pid, &entry) {
                Some(fd) => {
                    if disk_lba > 0 {
                        fd_table.get_mut(fd).unwrap().disk_lba = disk_lba;
                    }
                    [0, fd]
                }
                None => [2, 0],
            }
        }
        Ok(None) => [3, 0],
        Err(_) => [4, 0],
    }
}

fn handle_read(
    bio: &blkio::BlockIO,
    _sb: &Superblock,
    msg: &libsynthos::types::Message,
) -> ([u8; 64], usize) {
    let fd_idx = msg.data[1];
    let max_len = u16::from_le_bytes([msg.data[2], msg.data[3]]) as usize;

    let fd_table = unsafe { &mut FD_TABLE };
    let fd = match fd_table.get_mut(fd_idx) {
        Some(f) => f,
        None => {
            let mut reply = [0u8; 64];
            reply[0] = 1;
            return (reply, 1);
        }
    };

    let remaining = fd.size.saturating_sub(fd.offset) as usize;
    let to_read = max_len.min(remaining).min(61);

    if to_read == 0 {
        let mut reply = [0u8; 64];
        reply[0] = 0;
        reply[1] = 0;
        reply[2] = 0;
        return (reply, 3);
    }

    let mut reply = [0u8; 64];

    if fd.inline_len > 0 {
        let start = fd.offset as usize;
        reply[0] = 0;
        reply[1..3].copy_from_slice(&(to_read as u16).to_le_bytes());
        reply[3..3 + to_read].copy_from_slice(&fd.inline_data[start..start + to_read]);
        fd.offset += to_read as u64;
        return (reply, 3 + to_read);
    }

    // Non-inline: read from cached disk_lba (resolved at open time)
    if fd.disk_lba == 0 {
        reply[0] = 3;
        return (reply, 1);
    }

    {
        let disk_lba = fd.disk_lba;
        let block_offset = fd.offset / BLOCK_SIZE as u64;
        let byte_offset = (fd.offset % BLOCK_SIZE as u64) as usize;

        // Only re-read if we crossed a block boundary
        // (the shared DMA buffer already has the current block if
        //  the previous read was from the same block of the same file)
        if bio.read_block(disk_lba + block_offset).is_err() {
            reply[0] = 4;
            return (reply, 1);
        }

        let avail = BLOCK_SIZE - byte_offset;
        let to_read = to_read.min(avail);

        reply[0] = 0;
        reply[1..3].copy_from_slice(&(to_read as u16).to_le_bytes());
        bio.io_region()
            .read_bytes(byte_offset, &mut reply[3..3 + to_read]);
        fd.offset += to_read as u64;
        (reply, 3 + to_read)
    }
}

fn handle_stat(msg: &libsynthos::types::Message) -> ([u8; 64], usize) {
    let fd_idx = msg.data[1];

    let fd_table = unsafe { &FD_TABLE };
    let fd = match fd_table.get(fd_idx) {
        Some(f) => f,
        None => {
            let mut reply = [0u8; 64];
            reply[0] = 1;
            return (reply, 1);
        }
    };

    let mut reply = [0u8; 64];
    reply[0] = 0; // success
    reply[1..9].copy_from_slice(&fd.size.to_le_bytes());
    reply[9..17].copy_from_slice(&0u64.to_le_bytes()); // mtime (not tracked in FD)
    reply[17..19].copy_from_slice(&fd.flags.to_le_bytes());
    (reply, 19)
}

fn handle_close(msg: &libsynthos::types::Message) -> u8 {
    let fd_idx = msg.data[1];
    let fd_table = unsafe { &mut FD_TABLE };
    if fd_table.close(fd_idx) {
        0
    } else {
        1
    }
}

fn handle_delete(bio: &blkio::BlockIO, sb: &mut Superblock, name: &[u8]) -> u8 {
    // Remove from catalog
    let removed = match catalog::remove(bio, sb.catalog_root_lba, name) {
        Ok(Some(entry)) => entry,
        Ok(None) => return 3, // not found
        Err(_) => return 4,   // I/O error
    };

    // Journal the deletion
    let seq = sb.next_seq;
    sb.next_seq += 1;

    let mut je = format::JournalEntry::zeroed();
    je.sequence_number = seq;
    je.operation = format::JOURNAL_OP_DELETE;
    je.name_hash = removed.name_hash;
    je.name_len = removed.name_len;
    je.name[..removed.name_len as usize]
        .copy_from_slice(&removed.name[..removed.name_len as usize]);
    je.entry_crc = je.compute_crc();

    let journal_slot = sb.journal_tail % sb.journal_size_blocks;
    let journal_lba = sb.journal_start_lba + journal_slot;

    bio.io_region().zero();
    bio.io_region().write_val::<format::JournalEntry>(0, je);
    if bio.write_block(journal_lba).is_err() {
        return 4;
    }
    sb.journal_tail += 1;

    // Free the data block if non-inline
    if !removed.is_inline() {
        // Look up blob to find the disk LBA, then free it
        if let Ok(Some((disk_lba, _))) =
            blob::lookup(bio, sb.blob_index_root_lba, &removed.content_hash)
        {
            let alloc = bitmap::BitmapAllocator::new(
                sb.free_bitmap_start_lba,
                sb.data_pool_start_lba,
                sb.total_blocks,
            );
            alloc.free_block(bio, disk_lba).ok();
        }
    }

    // Update superblock
    sb.crc32 = sb.compute_crc();
    bio.fill_io_buf(sb.as_bytes());
    if bio.write_block(0).is_err() {
        return 6;
    }

    0
}

fn handle_create(
    bio: &blkio::BlockIO,
    sb: &mut Superblock,
    msg: &libsynthos::types::Message,
) -> u8 {
    let name_len = msg.data[1] as usize;
    if name_len == 0 || name_len > 48 {
        return 1; // name too long for create (need room for data)
    }

    let name = &msg.data[2..2 + name_len];
    let data_off = 2 + name_len;
    let data_len = u16::from_le_bytes([msg.data[data_off], msg.data[data_off + 1]]) as usize;
    let data_start = data_off + 2;

    if data_start + data_len > 64 {
        return 2; // data too large for IPC message
    }

    // Check if file already exists
    match catalog::lookup(bio, sb.catalog_root_lba, name) {
        Ok(Some(_)) => return 3, // already exists
        Ok(None) => {}
        Err(_) => return 4, // I/O error
    }

    // Build catalog entry
    let mut entry = catalog::CatalogEntry::empty();
    entry.name_hash = catalog::name_hash(name);
    entry.name_len = name_len as u8;
    entry.name[..name_len].copy_from_slice(name);
    entry.size = data_len as u64;

    // Compute content hash
    let content = &msg.data[data_start..data_start + data_len];
    entry.content_hash = hash::content_hash(content);

    if data_len <= 2048 {
        // Inline storage
        entry.flags = CATALOG_FLAG_INLINE;
        entry.inline_data[..data_len].copy_from_slice(content);
        entry.inline_len = data_len;
    } else {
        // Non-inline: allocate a data block, write content, add to blob index
        let alloc = bitmap::BitmapAllocator::new(
            sb.free_bitmap_start_lba,
            sb.data_pool_start_lba,
            sb.total_blocks,
        );
        let disk_lba = match alloc.alloc_block(bio) {
            Ok(lba) => lba,
            Err(_) => return 7, // no free space
        };

        // Write data to the allocated block
        bio.io_region().zero();
        bio.io_region().write_bytes(0, content);
        if bio.write_block(disk_lba).is_err() {
            return 4;
        }

        // Insert into blob B-tree
        if blob::insert(
            bio,
            sb.blob_index_root_lba,
            &entry.content_hash,
            disk_lba,
            data_len as u32,
        )
        .is_err()
        {
            return 8;
        }
    }

    // Journal append
    let seq = sb.next_seq;
    sb.next_seq += 1;

    let mut je = format::JournalEntry::zeroed();
    je.sequence_number = seq;
    je.operation = format::JOURNAL_OP_CREATE;
    je.name_hash = entry.name_hash;
    je.size = entry.size;
    je.name_len = entry.name_len;
    je.name[..name_len].copy_from_slice(name);
    je.entry_crc = je.compute_crc();

    // Write journal entry to disk
    let journal_slot = sb.journal_tail % sb.journal_size_blocks;
    let journal_lba = sb.journal_start_lba + journal_slot;

    bio.io_region().zero();
    bio.io_region().write_val::<format::JournalEntry>(0, je);
    if bio.write_block(journal_lba).is_err() {
        return 4;
    }
    sb.journal_tail += 1;

    // Apply to catalog B-tree
    if catalog::insert(bio, sb.catalog_root_lba, &entry).is_err() {
        return 5;
    }

    // Update superblock
    sb.crc32 = sb.compute_crc();
    bio.fill_io_buf(sb.as_bytes());
    if bio.write_block(0).is_err() {
        return 6;
    }

    0 // success
}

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

    let mut sb = match mount(&bio) {
        Ok(sb) => sb,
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

    // Verify: read back catalog root to confirm DMA works
    if bio.read_block(sb.catalog_root_lba).is_ok() {
        let val = bio.io_region().read_val::<u64>(0);
        print_str(b"[FS] Readback u64: ");
        print_u64(val);
        print_str(b" (expect ");
        print_u64(format::BTREE_NODE_MAGIC as u64);
        print_str(b")\n");
    } else {
        print_str(b"[FS] Catalog root readback FAILED\n");
    }

    services::register(b"fs").unwrap_or_else(|_| {
        print_str(b"[FS] FAIL: register service\n");
        process::exit(1);
    });

    print_str(b"[FS] Registered as 'fs', entering service loop\n");

    loop {
        let msg = match ipc::receive() {
            Ok(m) => m,
            Err(_) => continue,
        };

        let caller = libsynthos::ProcessId::new(msg.from);
        let cmd = msg.data[0];

        match cmd {
            FS_CMD_OPEN => {
                let reply = handle_open(&bio, &sb, msg.from, &msg);
                ipc::reply(caller, &reply).ok();
            }
            FS_CMD_READ => {
                let (reply, len) = handle_read(&bio, &sb, &msg);
                ipc::reply(caller, &reply[..len]).ok();
            }
            FS_CMD_STAT => {
                let (reply, len) = handle_stat(&msg);
                ipc::reply(caller, &reply[..len]).ok();
            }
            FS_CMD_CLOSE => {
                let status = handle_close(&msg);
                ipc::reply(caller, &[status]).ok();
            }
            FS_CMD_CREATE => {
                let status = handle_create(&bio, &mut sb, &msg);
                ipc::reply(caller, &[status]).ok();
            }
            FS_CMD_DELETE => {
                let name_len = msg.data[1] as usize;
                if name_len == 0 || name_len > 62 {
                    ipc::reply(caller, &[1]).ok();
                } else {
                    let name = &msg.data[2..2 + name_len];
                    let status = handle_delete(&bio, &mut sb, name);
                    ipc::reply(caller, &[status]).ok();
                }
            }
            FS_CMD_READ_INTO => {
                let fd_idx = msg.data[1];
                let phys_addr = u64::from_le_bytes(msg.data[2..10].try_into().unwrap());
                let max_len = u32::from_le_bytes(msg.data[10..14].try_into().unwrap()) as usize;
                let cap_idx = u16::from_le_bytes([msg.data[14], msg.data[15]]);

                // Map the caller's physical page into our address space
                // Use a high user address to avoid conflicting with identity-mapped 2MB pages
                // SYNTHOS-086 slice (e)-rollback: moved 0x2100000 ->
                // 0x2300000. The old base COLLIDED with the NVMe DMA
                // buffer's fixed mapping (blkio::SHARED_BUF_VADDR =
                // 0x2200000): any file >= 256 pages (1MB) extended the
                // transfer window OVER the DMA vaddr — the map loop
                // re-pointed it at the caller's frames (tail blocks
                // read garbage) and the unmap cleanup DESTROYED the
                // DMA mapping (the next block read page-faulted the
                // server). Found by the rollback gauntlet: its patch
                // agent is ~1.2MB (two embedded kernel images) — the
                // first file ever to cross 256 pages. 0x2300000 leaves
                // 13MB of window below the 48MB user-hole ceiling —
                // far beyond the primer's 384-page per-file cap.
                const XFER_VADDR: u64 = 0x230_0000;
                let num_pages = ((max_len + 4095) / 4096) as u64;
                let frame_idx = phys_addr / 4096;
                let flags: u64 = 0x8000000000000007; // PRESENT | WRITABLE | USER | NO_EXECUTE

                let mut map_ok = true;
                for p in 0..num_pages {
                    if memory::map_page(XFER_VADDR + p * 4096, frame_idx + p, flags, cap_idx as u64)
                        .is_err()
                    {
                        map_ok = false;
                        break;
                    }
                }

                let result = if !map_ok {
                    0
                } else {
                    let xfer = unsafe {
                        UntypedRegion::new(XFER_VADDR as usize, (num_pages as usize) * 4096)
                    };
                    let fd_table = unsafe { &mut FD_TABLE };
                    if let Some(fd) = fd_table.get_mut(fd_idx) {
                        if fd.disk_lba == 0 && fd.inline_len > 0 {
                            let copy_len = fd.inline_len.min(max_len);
                            xfer.write_bytes(0, &fd.inline_data[..copy_len]);
                            copy_len
                        } else if fd.disk_lba > 0 {
                            let file_size = fd.size as usize;
                            let total = file_size.min(max_len);
                            let num_blocks = (total + format::BLOCK_SIZE - 1) / format::BLOCK_SIZE;
                            let mut copied = 0usize;

                            for blk in 0..num_blocks {
                                if bio.read_block(fd.disk_lba + blk as u64).is_err() {
                                    break;
                                }
                                let chunk = format::BLOCK_SIZE.min(total - copied);
                                let mut tmp = [0u8; format::BLOCK_SIZE];
                                bio.io_region().read_bytes(0, &mut tmp[..chunk]);
                                xfer.write_bytes(copied, &tmp[..chunk]);
                                copied += chunk;
                            }
                            copied
                        } else {
                            0
                        }
                    } else {
                        0
                    }
                };

                // Unmap the transfer pages
                for p in 0..num_pages {
                    memory::unmap_page(XFER_VADDR + p * 4096, cap_idx as u64).ok();
                }

                let mut reply_buf = [0u8; 5];
                reply_buf[0] = if result > 0 { 0 } else { 4 };
                reply_buf[1..5].copy_from_slice(&(result as u32).to_le_bytes());
                ipc::reply(caller, &reply_buf).ok();
            }
            FS_CMD_WRITE => {
                ipc::reply(caller, &[0xFF]).ok(); // append writes deferred
            }
            FS_CMD_READDIR => {
                let prefix_len = msg.data[1] as usize;
                let prefix = &msg.data[2..2 + prefix_len.min(60)];
                let skip = msg.data[2 + prefix_len.min(60)];
                let mut reply = [0u8; 64];
                reply[0] = 0; // status
                match catalog::list_prefix_into(
                    &bio,
                    sb.catalog_root_lba,
                    prefix,
                    skip,
                    &mut reply[1..],
                ) {
                    Ok(len) => ipc::reply(caller, &reply[..1 + len]).ok(),
                    Err(_) => {
                        reply[0] = 4;
                        ipc::reply(caller, &reply[..1]).ok()
                    }
                };
            }
            FS_CMD_MKFS => {
                match mkfs(&bio) {
                    Ok(new_sb) => {
                        sb = new_sb;
                        ipc::reply(caller, &[0]).ok();
                    }
                    Err(_) => {
                        ipc::reply(caller, &[1]).ok();
                    }
                };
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
    loop {
        core::hint::spin_loop();
    }
}

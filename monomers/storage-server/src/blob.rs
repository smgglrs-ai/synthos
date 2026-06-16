//! Blob index B-tree operations
//!
//! Maps content hashes (BLAKE3, 32 bytes) to disk locations.
//! Leaf entries are fixed-size (48 bytes): hash(32) + lba(8) + size(4) + flags(4).

use crate::blkio::BlockIO;
use crate::format::{BTreeNodeHeader, BlobEntry, BLOCK_SIZE, BTREE_NODE_MAGIC};

const HEADER_SIZE: usize = core::mem::size_of::<BTreeNodeHeader>();
const ENTRY_SIZE: usize = core::mem::size_of::<BlobEntry>(); // 48 bytes
const MAX_LEAF_ENTRIES: usize = (BLOCK_SIZE - HEADER_SIZE) / ENTRY_SIZE;

/// Look up a blob by its content hash.
/// Returns the disk LBA and size if found.
pub fn lookup(bio: &BlockIO, root_lba: u64, hash: &[u8; 32]) -> Result<Option<(u64, u32)>, &'static str> {
    let mut current_lba = root_lba;

    loop {
        bio.read_block(current_lba)?;

        let header = unsafe {
            core::ptr::read(bio.io_buf() as *const BTreeNodeHeader)
        };

        if !header.is_valid() {
            return Err("corrupt blob B-tree node");
        }

        if header.level == 0 {
            // Leaf — scan entries
            for i in 0..header.count as usize {
                let off = HEADER_SIZE + i * ENTRY_SIZE;
                let entry = unsafe {
                    core::ptr::read(bio.io_buf().add(off) as *const BlobEntry)
                };
                if &entry.content_hash == hash {
                    return Ok(Some((entry.disk_lba, entry.size)));
                }
            }
            return Ok(None);
        } else {
            // Internal node — find child
            // Internal entries: key_hash(32) + child_lba(8) = 40 bytes
            let mut child_lba = 0u64;
            for i in 0..header.count as usize {
                let off = HEADER_SIZE + i * 40;
                let key = unsafe {
                    core::slice::from_raw_parts(bio.io_buf().add(off), 32)
                };
                let lba = unsafe {
                    core::ptr::read(bio.io_buf().add(off + 32) as *const u64)
                };
                if hash_less_than(hash, key) {
                    break;
                }
                child_lba = lba;
            }
            if child_lba == 0 {
                return Ok(None);
            }
            current_lba = child_lba;
        }
    }
}

/// Insert a blob entry into the B-tree leaf.
pub fn insert(bio: &BlockIO, root_lba: u64, hash: &[u8; 32], disk_lba: u64, size: u32) -> Result<(), &'static str> {
    bio.read_block(root_lba)?;

    let mut header = unsafe {
        core::ptr::read(bio.io_buf() as *const BTreeNodeHeader)
    };

    if !header.is_valid() || header.level != 0 {
        return Err("can only insert into leaf");
    }

    if header.count as usize >= MAX_LEAF_ENTRIES {
        return Err("blob leaf full (split not implemented)");
    }

    // Check for duplicate
    for i in 0..header.count as usize {
        let off = HEADER_SIZE + i * ENTRY_SIZE;
        let existing = unsafe {
            core::ptr::read(bio.io_buf().add(off) as *const BlobEntry)
        };
        if &existing.content_hash == hash {
            return Ok(()); // dedup — already exists
        }
    }

    // Find insertion point (sorted by hash)
    let mut insert_idx = header.count as usize;
    for i in 0..header.count as usize {
        let off = HEADER_SIZE + i * ENTRY_SIZE;
        let existing_hash = unsafe {
            core::slice::from_raw_parts(bio.io_buf().add(off), 32)
        };
        if hash_less_than(hash, existing_hash) {
            insert_idx = i;
            break;
        }
    }

    // Shift entries to make room
    let shift_count = header.count as usize - insert_idx;
    if shift_count > 0 {
        let src = HEADER_SIZE + insert_idx * ENTRY_SIZE;
        let dst = HEADER_SIZE + (insert_idx + 1) * ENTRY_SIZE;
        unsafe {
            core::ptr::copy(
                bio.io_buf().add(src),
                bio.io_buf_mut().add(dst),
                shift_count * ENTRY_SIZE,
            );
        }
    }

    // Write new entry
    let entry = BlobEntry {
        content_hash: *hash,
        disk_lba,
        size,
        flags: 0,
    };
    let off = HEADER_SIZE + insert_idx * ENTRY_SIZE;
    unsafe {
        core::ptr::write(bio.io_buf_mut().add(off) as *mut BlobEntry, entry);
    }

    header.count += 1;
    unsafe {
        core::ptr::write(bio.io_buf_mut() as *mut BTreeNodeHeader, header);
    }

    bio.write_block(root_lba)?;
    Ok(())
}

fn hash_less_than(a: &[u8], b: &[u8]) -> bool {
    for i in 0..a.len().min(b.len()) {
        if a[i] < b[i] { return true; }
        if a[i] > b[i] { return false; }
    }
    false
}

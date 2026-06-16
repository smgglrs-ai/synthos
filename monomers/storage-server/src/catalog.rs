//! Catalog B-tree operations
//!
//! The catalog maps file names to metadata (hash, size, flags).
//! Keys are 8-byte BLAKE3 name hashes for ordering, with full names
//! stored in leaf entries for collision resolution.

use crate::blkio::BlockIO;
use crate::format::{BTreeNodeHeader, BLOCK_SIZE, BTREE_NODE_MAGIC,
                    CATALOG_FLAG_INLINE, CATALOG_ENTRY_INLINE_MAX};

const HEADER_SIZE: usize = core::mem::size_of::<BTreeNodeHeader>();

// Catalog leaf entry (variable-size, packed after header)
// Layout: name_hash(8) + name_len(1) + name(name_len) + flags(2) +
//         size(8) + mtime(8) + content_hash(32) + [inline_data(size) if INLINE]
const ENTRY_FIXED_OVERHEAD: usize = 8 + 1 + 2 + 8 + 8 + 32; // 59 bytes + name

pub struct CatalogEntry {
    pub name_hash: u64,
    pub name_len: u8,
    pub name: [u8; 255],
    pub flags: u16,
    pub size: u64,
    pub mtime: u64,
    pub content_hash: [u8; 32],
    pub inline_data: [u8; CATALOG_ENTRY_INLINE_MAX],
    pub inline_len: usize,
}

impl CatalogEntry {
    pub const fn empty() -> Self {
        CatalogEntry {
            name_hash: 0,
            name_len: 0,
            name: [0; 255],
            flags: 0,
            size: 0,
            mtime: 0,
            content_hash: [0; 32],
            inline_data: [0; CATALOG_ENTRY_INLINE_MAX],
            inline_len: 0,
        }
    }

    pub fn is_inline(&self) -> bool {
        self.flags & CATALOG_FLAG_INLINE != 0
    }

    fn entry_size(&self) -> usize {
        let base = ENTRY_FIXED_OVERHEAD + self.name_len as usize;
        if self.is_inline() {
            base + self.inline_len
        } else {
            base
        }
    }

    fn write_to(&self, buf: &mut [u8]) -> usize {
        let mut off = 0;
        buf[off..off + 8].copy_from_slice(&self.name_hash.to_le_bytes());
        off += 8;
        buf[off] = self.name_len;
        off += 1;
        buf[off..off + self.name_len as usize].copy_from_slice(&self.name[..self.name_len as usize]);
        off += self.name_len as usize;
        buf[off..off + 2].copy_from_slice(&self.flags.to_le_bytes());
        off += 2;
        buf[off..off + 8].copy_from_slice(&self.size.to_le_bytes());
        off += 8;
        buf[off..off + 8].copy_from_slice(&self.mtime.to_le_bytes());
        off += 8;
        buf[off..off + 32].copy_from_slice(&self.content_hash);
        off += 32;
        if self.is_inline() {
            buf[off..off + self.inline_len].copy_from_slice(&self.inline_data[..self.inline_len]);
            off += self.inline_len;
        }
        off
    }

    fn read_from(buf: &[u8]) -> Option<(Self, usize)> {
        if buf.len() < ENTRY_FIXED_OVERHEAD + 1 {
            return None;
        }
        let mut entry = CatalogEntry::empty();
        let mut off = 0;

        entry.name_hash = u64::from_le_bytes(buf[off..off + 8].try_into().ok()?);
        off += 8;
        entry.name_len = buf[off];
        off += 1;
        if off + entry.name_len as usize > buf.len() {
            return None;
        }
        entry.name[..entry.name_len as usize].copy_from_slice(&buf[off..off + entry.name_len as usize]);
        off += entry.name_len as usize;
        entry.flags = u16::from_le_bytes(buf[off..off + 2].try_into().ok()?);
        off += 2;
        entry.size = u64::from_le_bytes(buf[off..off + 8].try_into().ok()?);
        off += 8;
        entry.mtime = u64::from_le_bytes(buf[off..off + 8].try_into().ok()?);
        off += 8;
        entry.content_hash.copy_from_slice(&buf[off..off + 32]);
        off += 32;

        if entry.is_inline() {
            let inline_len = entry.size as usize;
            if inline_len > CATALOG_ENTRY_INLINE_MAX || off + inline_len > buf.len() {
                return None;
            }
            entry.inline_data[..inline_len].copy_from_slice(&buf[off..off + inline_len]);
            entry.inline_len = inline_len;
            off += inline_len;
        }

        Some((entry, off))
    }
}

/// List catalog entries matching prefix into a reply buffer.
/// Writes: count(1) + [name_len(1) + name(N)]...
/// Returns the number of bytes written.
pub fn list_prefix_into(
    bio: &BlockIO, root_lba: u64, prefix: &[u8], skip: u8, buf: &mut [u8],
) -> Result<usize, &'static str> {
    bio.read_block(root_lba)?;

    let header = unsafe {
        core::ptr::read(bio.io_buf() as *const BTreeNodeHeader)
    };
    if !header.is_valid() {
        return Err("corrupt B-tree node");
    }

    let mut off = HEADER_SIZE;
    let mut matched = 0u8;
    let mut skipped = 0u8;
    let mut write_off = 1usize; // leave byte 0 for count

    for _ in 0..header.count {
        let entry_buf = unsafe {
            core::slice::from_raw_parts(bio.io_buf().add(off), BLOCK_SIZE - off)
        };
        match CatalogEntry::read_from(entry_buf) {
            Some((entry, consumed)) => {
                let name = &entry.name[..entry.name_len as usize];
                if prefix.is_empty() || (name.len() >= prefix.len() && &name[..prefix.len()] == prefix) {
                    if skipped < skip {
                        skipped += 1;
                    } else if write_off + 1 + entry.name_len as usize <= buf.len() {
                        buf[write_off] = entry.name_len;
                        write_off += 1;
                        buf[write_off..write_off + entry.name_len as usize]
                            .copy_from_slice(&entry.name[..entry.name_len as usize]);
                        write_off += entry.name_len as usize;
                        matched += 1;
                    }
                }
                off += consumed;
            }
            None => break,
        }
    }

    buf[0] = matched;
    Ok(write_off)
}

/// Simple name hash using FNV-1a (fast, no_std, good distribution for B-tree ordering).
/// BLAKE3 is used for content hashing; this is just for catalog key ordering.
pub fn name_hash(name: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for &b in name {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

/// Look up a file by name in the catalog B-tree.
/// Returns the catalog entry if found.
pub fn lookup(bio: &BlockIO, root_lba: u64, name: &[u8]) -> Result<Option<CatalogEntry>, &'static str> {
    let target_hash = name_hash(name);
    let mut current_lba = root_lba;

    loop {
        bio.read_block(current_lba)?;

        let header = unsafe {
            core::ptr::read(bio.io_buf() as *const BTreeNodeHeader)
        };

        if !header.is_valid() {
            return Err("corrupt B-tree node");
        }

        if header.level == 0 {
            // Leaf node — scan entries
            let mut off = HEADER_SIZE;
            for _ in 0..header.count {
                let buf = unsafe {
                    core::slice::from_raw_parts(bio.io_buf().add(off), BLOCK_SIZE - off)
                };
                match CatalogEntry::read_from(buf) {
                    Some((entry, consumed)) => {
                        if entry.name_hash == target_hash
                            && entry.name_len == name.len() as u8
                            && &entry.name[..entry.name_len as usize] == name
                        {
                            return Ok(Some(entry));
                        }
                        off += consumed;
                    }
                    None => break,
                }
            }
            return Ok(None);
        } else {
            // Internal node — binary search for the child pointer
            // Internal entries: key(8 bytes) + child_lba(8 bytes) = 16 bytes each
            let entries_start = HEADER_SIZE;
            let mut child_lba = 0u64;

            for i in 0..header.count as usize {
                let entry_off = entries_start + i * 16;
                let key = unsafe {
                    let ptr = bio.io_buf().add(entry_off) as *const u64;
                    core::ptr::read(ptr)
                };
                let lba = unsafe {
                    let ptr = bio.io_buf().add(entry_off + 8) as *const u64;
                    core::ptr::read(ptr)
                };

                if target_hash < key {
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

/// Remove a file from the catalog B-tree leaf by name.
/// Returns the removed entry if found (caller needs the hash for blob GC).
pub fn remove(bio: &BlockIO, root_lba: u64, name: &[u8]) -> Result<Option<CatalogEntry>, &'static str> {
    let target_hash = name_hash(name);

    bio.read_block(root_lba)?;

    let mut header = unsafe {
        core::ptr::read(bio.io_buf() as *const BTreeNodeHeader)
    };

    if !header.is_valid() || header.level != 0 {
        return Err("can only remove from leaf");
    }

    let mut off = HEADER_SIZE;
    for i in 0..header.count as usize {
        let buf = unsafe {
            core::slice::from_raw_parts(bio.io_buf().add(off), BLOCK_SIZE - off)
        };
        match CatalogEntry::read_from(buf) {
            Some((entry, consumed)) => {
                if entry.name_hash == target_hash
                    && entry.name_len == name.len() as u8
                    && &entry.name[..entry.name_len as usize] == name
                {
                    // Found — shift remaining entries back
                    let remaining_start = off + consumed;
                    let entries_end = {
                        let mut end = remaining_start;
                        for _ in (i + 1)..header.count as usize {
                            let buf2 = unsafe {
                                core::slice::from_raw_parts(bio.io_buf().add(end), BLOCK_SIZE - end)
                            };
                            match CatalogEntry::read_from(buf2) {
                                Some((_, c)) => end += c,
                                None => break,
                            }
                        }
                        end
                    };

                    let shift_len = entries_end - remaining_start;
                    if shift_len > 0 {
                        unsafe {
                            core::ptr::copy(
                                bio.io_buf().add(remaining_start),
                                bio.io_buf_mut().add(off),
                                shift_len,
                            );
                        }
                    }
                    // Zero the freed tail
                    unsafe {
                        core::ptr::write_bytes(
                            bio.io_buf_mut().add(off + shift_len),
                            0,
                            consumed,
                        );
                    }

                    header.count -= 1;
                    unsafe {
                        core::ptr::write(bio.io_buf_mut() as *mut BTreeNodeHeader, header);
                    }
                    bio.write_block(root_lba)?;

                    return Ok(Some(entry));
                }
                off += consumed;
            }
            None => break,
        }
    }

    Ok(None)
}

/// Insert a catalog entry into the B-tree leaf node at root_lba.
/// For Phase 4 — only handles the single-leaf case (no splits).
pub fn insert(bio: &BlockIO, root_lba: u64, entry: &CatalogEntry) -> Result<(), &'static str> {
    bio.read_block(root_lba)?;

    let mut header = unsafe {
        core::ptr::read(bio.io_buf() as *const BTreeNodeHeader)
    };

    if !header.is_valid() || header.level != 0 {
        return Err("can only insert into leaf");
    }

    // Find insertion point and current end of entries
    let mut off = HEADER_SIZE;
    let mut insert_at = HEADER_SIZE;
    let mut found_spot = false;

    for _ in 0..header.count {
        let buf = unsafe {
            core::slice::from_raw_parts(bio.io_buf().add(off), BLOCK_SIZE - off)
        };
        match CatalogEntry::read_from(buf) {
            Some((existing, consumed)) => {
                if !found_spot && entry.name_hash <= existing.name_hash {
                    insert_at = off;
                    found_spot = true;
                }
                off += consumed;
            }
            None => break,
        }
    }
    if !found_spot {
        insert_at = off;
    }

    let entry_size = entry.entry_size();
    if off + entry_size > BLOCK_SIZE {
        return Err("leaf full (split not implemented)");
    }

    // Shift existing entries to make room
    let shift_len = off - insert_at;
    unsafe {
        let buf = bio.io_buf_mut();
        if shift_len > 0 {
            core::ptr::copy(
                buf.add(insert_at),
                buf.add(insert_at + entry_size),
                shift_len,
            );
        }
    }

    // Write entry
    let buf = unsafe {
        core::slice::from_raw_parts_mut(bio.io_buf_mut().add(insert_at), entry_size)
    };
    entry.write_to(buf);

    // Update header
    header.count += 1;
    unsafe {
        core::ptr::write(bio.io_buf_mut() as *mut BTreeNodeHeader, header);
    }

    bio.write_block(root_lba)?;
    Ok(())
}

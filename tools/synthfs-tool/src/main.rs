//! synthfs-tool — host-side SynthFS disk image builder
//!
//! Creates a raw disk image with a SynthFS filesystem containing
//! pre-loaded files. The image can be used directly as an NVMe disk
//! in QEMU for SynthOS boot.
//!
//! Usage:
//!   synthfs-tool create <image> --size <MB>
//!   synthfs-tool add <image> <name> <file>
//!   synthfs-tool list <image>

use std::fs::{File, OpenOptions};
use std::io::{Read, Write, Seek, SeekFrom};
use std::env;
use std::process;

const BLOCK_SIZE: usize = 4096;
const MAGIC: [u8; 8] = *b"SYNTHFS\0";
const BTREE_NODE_MAGIC: u32 = 0x42545245;
const DEFAULT_JOURNAL_BLOCKS: u64 = 1024;
const CATALOG_FLAG_INLINE: u16 = 1 << 0;
const ENTRY_FIXED_OVERHEAD: usize = 8 + 1 + 2 + 8 + 8 + 32; // 59 bytes

#[repr(C)]
struct Superblock {
    magic: [u8; 8],
    version_major: u16,
    version_minor: u16,
    block_size: u32,
    total_blocks: u64,
    journal_start_lba: u64,
    journal_size_blocks: u64,
    catalog_root_lba: u64,
    blob_index_root_lba: u64,
    free_bitmap_start_lba: u64,
    data_pool_start_lba: u64,
    journal_head: u64,
    journal_tail: u64,
    mount_count: u32,
    hash_algorithm: u32,
    last_checkpoint_ts: u64,
    last_checkpoint_hash: [u8; 32],
    next_seq: u64,
    _reserved: [u8; 3948],
    crc32: u32,
}

const _: () = assert!(std::mem::size_of::<Superblock>() == BLOCK_SIZE);

impl Superblock {
    fn as_bytes(&self) -> &[u8; BLOCK_SIZE] {
        unsafe { &*(self as *const Superblock as *const [u8; BLOCK_SIZE]) }
    }
    fn as_bytes_mut(&mut self) -> &mut [u8; BLOCK_SIZE] {
        unsafe { &mut *(self as *mut Superblock as *mut [u8; BLOCK_SIZE]) }
    }
    fn compute_crc(&self) -> u32 {
        crc32(&self.as_bytes()[..BLOCK_SIZE - 4])
    }
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFFFFFF;
    for &byte in data {
        crc ^= byte as u32;
        for _ in 0..8 {
            if crc & 1 != 0 { crc = (crc >> 1) ^ 0xEDB88320; }
            else { crc >>= 1; }
        }
    }
    !crc
}

fn name_hash(name: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for &b in name {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

fn content_hash(data: &[u8]) -> [u8; 32] {
    let mut h0: u64 = 0xcbf29ce484222325;
    let mut h1: u64 = 0x6c62272e07bb0142;
    let mut h2: u64 = 0xe73e32d235d4f4b5;
    let mut h3: u64 = 0x8b51d7d846899f1a;
    for (i, &b) in data.iter().enumerate() {
        match i & 3 {
            0 => { h0 ^= b as u64; h0 = h0.wrapping_mul(0x100000001b3); }
            1 => { h1 ^= b as u64; h1 = h1.wrapping_mul(0x100000001b3); }
            2 => { h2 ^= b as u64; h2 = h2.wrapping_mul(0x100000001b3); }
            _ => { h3 ^= b as u64; h3 = h3.wrapping_mul(0x100000001b3); }
        }
    }
    let len = data.len() as u64;
    h0 ^= len; h0 = h0.wrapping_mul(0x100000001b3);
    h1 ^= len; h1 = h1.wrapping_mul(0x100000001b3);
    h2 ^= len; h2 = h2.wrapping_mul(0x100000001b3);
    h3 ^= len; h3 = h3.wrapping_mul(0x100000001b3);
    let mut result = [0u8; 32];
    result[0..8].copy_from_slice(&h0.to_le_bytes());
    result[8..16].copy_from_slice(&h1.to_le_bytes());
    result[16..24].copy_from_slice(&h2.to_le_bytes());
    result[24..32].copy_from_slice(&h3.to_le_bytes());
    result
}

fn read_block(f: &mut File, lba: u64) -> [u8; BLOCK_SIZE] {
    let mut buf = [0u8; BLOCK_SIZE];
    f.seek(SeekFrom::Start(lba * BLOCK_SIZE as u64)).unwrap();
    f.read_exact(&mut buf).unwrap();
    buf
}

fn write_block(f: &mut File, lba: u64, data: &[u8; BLOCK_SIZE]) {
    f.seek(SeekFrom::Start(lba * BLOCK_SIZE as u64)).unwrap();
    f.write_all(data).unwrap();
}

fn read_superblock(f: &mut File) -> Superblock {
    let buf = read_block(f, 0);
    unsafe { std::ptr::read(buf.as_ptr() as *const Superblock) }
}

fn write_superblock(f: &mut File, sb: &mut Superblock) {
    sb.crc32 = sb.compute_crc();
    write_block(f, 0, sb.as_bytes());
}

fn cmd_create(image_path: &str, size_mb: u64) {
    let total_bytes = size_mb * 1024 * 1024;
    let total_blocks = total_bytes / BLOCK_SIZE as u64;

    if total_blocks < 2048 {
        eprintln!("Error: minimum size is 8MB");
        process::exit(1);
    }

    // Create the image file
    let mut f = File::create(image_path).unwrap();
    f.set_len(total_bytes).unwrap();

    // Build superblock
    let journal_start: u64 = 1;
    let journal_size = DEFAULT_JOURNAL_BLOCKS;
    let catalog_root = journal_start + journal_size;
    let blob_root = catalog_root + 1;
    let free_bitmap_start = blob_root + 1;
    let free_bitmap_blocks = (total_blocks + (BLOCK_SIZE as u64 * 8) - 1)
        / (BLOCK_SIZE as u64 * 8);
    let data_pool_start = free_bitmap_start + free_bitmap_blocks;

    let mut sb = unsafe { std::mem::zeroed::<Superblock>() };
    sb.magic = MAGIC;
    sb.version_major = 1;
    sb.version_minor = 0;
    sb.block_size = BLOCK_SIZE as u32;
    sb.total_blocks = total_blocks;
    sb.journal_start_lba = journal_start;
    sb.journal_size_blocks = journal_size;
    sb.catalog_root_lba = catalog_root;
    sb.blob_index_root_lba = blob_root;
    sb.free_bitmap_start_lba = free_bitmap_start;
    sb.data_pool_start_lba = data_pool_start;
    sb.hash_algorithm = 1; // BLAKE3 (placeholder)
    sb.next_seq = 1;

    write_superblock(&mut f, &mut sb);

    // Write empty catalog root
    let mut block = [0u8; BLOCK_SIZE];
    block[0..4].copy_from_slice(&BTREE_NODE_MAGIC.to_le_bytes());
    // level=0, count=0, next_lba=0 (already zero)
    write_block(&mut f, catalog_root, &block);

    // Write empty blob index root
    write_block(&mut f, blob_root, &block);

    // Initialize free bitmap (mark metadata as used)
    let metadata_blocks = data_pool_start;
    let full_bytes = (metadata_blocks / 8) as usize;
    let remaining_bits = (metadata_blocks % 8) as u8;

    let mut bitmap = [0u8; BLOCK_SIZE];
    let fill = full_bytes.min(BLOCK_SIZE);
    bitmap[..fill].fill(0xFF);
    if remaining_bits > 0 && full_bytes < BLOCK_SIZE {
        bitmap[full_bytes] = (1u8 << remaining_bits) - 1;
    }
    write_block(&mut f, free_bitmap_start, &bitmap);

    println!("Created {} ({} MB, {} blocks)", image_path, size_mb, total_blocks);
    println!("  Data pool: LBA {} ({} free blocks)",
             data_pool_start, total_blocks - data_pool_start);
}

fn alloc_block(f: &mut File, sb: &Superblock) -> Option<u64> {
    let pool_size = sb.total_blocks - sb.data_pool_start_lba;
    let bits_per_block = (BLOCK_SIZE * 8) as u64;
    let bitmap_blocks = (sb.total_blocks + bits_per_block - 1) / bits_per_block;

    for bmap_idx in 0..bitmap_blocks {
        let bmap_lba = sb.free_bitmap_start_lba + bmap_idx;
        let mut bitmap = read_block(f, bmap_lba);
        let bit_base = bmap_idx * bits_per_block;

        for byte_off in 0..BLOCK_SIZE {
            if bitmap[byte_off] == 0xFF { continue; }
            for bit in 0..8u8 {
                if bitmap[byte_off] & (1 << bit) == 0 {
                    let block_idx = bit_base + (byte_off as u64) * 8 + bit as u64;
                    if block_idx < sb.data_pool_start_lba { continue; }
                    if block_idx >= sb.total_blocks { return None; }
                    bitmap[byte_off] |= 1 << bit;
                    write_block(f, bmap_lba, &bitmap);
                    return Some(block_idx);
                }
            }
        }
    }
    None
}

fn cmd_add(image_path: &str, name: &str, file_path: &str) {
    let mut f = OpenOptions::new().read(true).write(true).open(image_path).unwrap();
    let mut sb = read_superblock(&mut f);

    if sb.magic != MAGIC {
        eprintln!("Error: not a SynthFS image");
        process::exit(1);
    }

    // Read the file to add
    let mut content = Vec::new();
    File::open(file_path).unwrap().read_to_end(&mut content).unwrap();

    let nhash = name_hash(name.as_bytes());
    let chash = content_hash(&content);
    let name_bytes = name.as_bytes();
    let name_len = name_bytes.len().min(255);
    let mut is_inline = content.len() <= 2048;

    // Check if inline entry would fit in the catalog block
    if is_inline {
        let cat_block = read_block(&mut f, sb.catalog_root_lba);
        let cat_count = u16::from_le_bytes([cat_block[6], cat_block[7]]);
        let mut off = 16usize; // header
        for _ in 0..cat_count {
            let nlen = cat_block[off + 8] as usize;
            let flags = u16::from_le_bytes([cat_block[off + 9 + nlen], cat_block[off + 10 + nlen]]);
            let mut entry_size = ENTRY_FIXED_OVERHEAD + nlen;
            if flags & CATALOG_FLAG_INLINE != 0 {
                let inline_size = u64::from_le_bytes(
                    cat_block[off + 9 + nlen + 2..off + 9 + nlen + 2 + 8].try_into().unwrap()
                ) as usize;
                entry_size += inline_size;
            }
            off += entry_size;
        }
        let needed = ENTRY_FIXED_OVERHEAD + name_len + content.len();
        if off + needed > BLOCK_SIZE {
            is_inline = false;
        }
    }

    // If non-inline, allocate contiguous data blocks and write content
    let mut disk_lba = 0u64;
    if !is_inline {
        let num_blocks = (content.len() + BLOCK_SIZE - 1) / BLOCK_SIZE;
        // Allocate contiguous blocks (first block becomes disk_lba)
        let first_lba = alloc_block(&mut f, &sb).expect("no free blocks");
        disk_lba = first_lba;
        for i in 1..num_blocks {
            let _ = alloc_block(&mut f, &sb).expect("no free blocks");
            // Note: alloc_block returns consecutive blocks from the bitmap scanner
        }
        // Write content across all allocated blocks
        for i in 0..num_blocks {
            let mut data_block = [0u8; BLOCK_SIZE];
            let start = i * BLOCK_SIZE;
            let end = (start + BLOCK_SIZE).min(content.len());
            data_block[..end - start].copy_from_slice(&content[start..end]);
            write_block(&mut f, first_lba + i as u64, &data_block);
        }

        // Add to blob B-tree
        let mut blob_block = read_block(&mut f, sb.blob_index_root_lba);
        let blob_count = u16::from_le_bytes([blob_block[6], blob_block[7]]);
        let header_size = 16; // magic(4) + level(2) + count(2) + next_lba(8)
        let blob_entry_size = 48; // hash(32) + lba(8) + size(4) + flags(4)
        let off = header_size + blob_count as usize * blob_entry_size;

        blob_block[off..off+32].copy_from_slice(&chash);
        blob_block[off+32..off+40].copy_from_slice(&disk_lba.to_le_bytes());
        blob_block[off+40..off+44].copy_from_slice(&(content.len() as u32).to_le_bytes());
        // flags = 0 (already zero)

        let new_count = blob_count + 1;
        blob_block[6..8].copy_from_slice(&new_count.to_le_bytes());
        write_block(&mut f, sb.blob_index_root_lba, &blob_block);
    }

    // Add catalog entry
    let mut cat_block = read_block(&mut f, sb.catalog_root_lba);
    let cat_count = u16::from_le_bytes([cat_block[6], cat_block[7]]);
    let header_size = 16;

    // Find end of existing entries
    let mut off = header_size;
    for _ in 0..cat_count {
        // Skip existing entry: name_hash(8) + name_len(1) + name(N) + flags(2) + size(8) + mtime(8) + content_hash(32) + [inline_data]
        let nlen = cat_block[off + 8] as usize;
        let flags = u16::from_le_bytes([cat_block[off + 9 + nlen], cat_block[off + 10 + nlen]]);
        let esize = cat_block[off + 9 + nlen + 2 + 8] as usize; // size field (first byte)
        let mut entry_size = ENTRY_FIXED_OVERHEAD + nlen;
        if flags & CATALOG_FLAG_INLINE != 0 {
            let inline_size = u64::from_le_bytes(
                cat_block[off + 9 + nlen + 2..off + 9 + nlen + 2 + 8].try_into().unwrap()
            ) as usize;
            entry_size += inline_size;
        }
        off += entry_size;
    }

    // Write catalog entry
    cat_block[off..off+8].copy_from_slice(&nhash.to_le_bytes());
    off += 8;
    cat_block[off] = name_len as u8;
    off += 1;
    cat_block[off..off+name_len].copy_from_slice(&name_bytes[..name_len]);
    off += name_len;

    let flags: u16 = if is_inline { CATALOG_FLAG_INLINE } else { 0 };
    cat_block[off..off+2].copy_from_slice(&flags.to_le_bytes());
    off += 2;
    cat_block[off..off+8].copy_from_slice(&(content.len() as u64).to_le_bytes());
    off += 8;
    cat_block[off..off+8].copy_from_slice(&0u64.to_le_bytes()); // mtime
    off += 8;
    cat_block[off..off+32].copy_from_slice(&chash);
    off += 32;

    if is_inline {
        cat_block[off..off+content.len()].copy_from_slice(&content);
    }

    let new_count = cat_count + 1;
    cat_block[6..8].copy_from_slice(&new_count.to_le_bytes());
    write_block(&mut f, sb.catalog_root_lba, &cat_block);

    // Update superblock seq
    sb.next_seq += 1;
    write_superblock(&mut f, &mut sb);

    let storage = if is_inline { "inline" } else { &format!("block {}", disk_lba) };
    println!("  Added: {} ({} bytes, {})", name, content.len(), storage);
}

fn cmd_list(image_path: &str) {
    let mut f = File::open(image_path).unwrap();
    let sb = read_superblock(&mut f);

    if sb.magic != MAGIC {
        eprintln!("Error: not a SynthFS image");
        process::exit(1);
    }

    println!("SynthFS image: {} blocks ({} KB)", sb.total_blocks, sb.total_blocks * 4);
    println!("  Data pool: LBA {} ({} free blocks)",
             sb.data_pool_start_lba, sb.total_blocks - sb.data_pool_start_lba);
    println!("  Mount count: {}", sb.mount_count);
    println!("  Seq: {}", sb.next_seq);
    println!();

    let cat_block = read_block(&mut f, sb.catalog_root_lba);
    let count = u16::from_le_bytes([cat_block[6], cat_block[7]]);
    println!("Catalog ({} entries):", count);

    let header_size = 16;
    let mut off = header_size;
    for _ in 0..count {
        let _nhash = u64::from_le_bytes(cat_block[off..off+8].try_into().unwrap());
        off += 8;
        let nlen = cat_block[off] as usize;
        off += 1;
        let name = std::str::from_utf8(&cat_block[off..off+nlen]).unwrap_or("???");
        off += nlen;
        let flags = u16::from_le_bytes([cat_block[off], cat_block[off+1]]);
        off += 2;
        let size = u64::from_le_bytes(cat_block[off..off+8].try_into().unwrap());
        off += 8;
        off += 8; // mtime
        off += 32; // content_hash

        let tag = if flags & CATALOG_FLAG_INLINE != 0 {
            off += size as usize; // skip inline data
            "inline"
        } else {
            "block"
        };

        println!("  {} ({} bytes, {})", name, size, tag);
    }
}

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() < 3 {
        eprintln!("Usage:");
        eprintln!("  synthfs-tool create <image> --size <MB>");
        eprintln!("  synthfs-tool add <image> <name> <file>");
        eprintln!("  synthfs-tool list <image>");
        process::exit(1);
    }

    match args[1].as_str() {
        "create" => {
            let image = &args[2];
            let size_mb = if args.len() >= 5 && args[3] == "--size" {
                args[4].parse::<u64>().expect("invalid size")
            } else {
                16
            };
            cmd_create(image, size_mb);
        }
        "add" => {
            if args.len() < 5 {
                eprintln!("Usage: synthfs-tool add <image> <name> <file>");
                process::exit(1);
            }
            cmd_add(&args[2], &args[3], &args[4]);
        }
        "list" => {
            cmd_list(&args[2]);
        }
        _ => {
            eprintln!("Unknown command: {}", args[1]);
            process::exit(1);
        }
    }
}

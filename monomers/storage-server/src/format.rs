//! SynthFS on-disk format structures
//!
//! All structures are little-endian, repr(C) for stable layout.
//! Block size is 4KB throughout.

pub const BLOCK_SIZE: usize = 4096;
pub const MAGIC: [u8; 8] = *b"SYNTHFS\0";
pub const VERSION_MAJOR: u16 = 1;
pub const VERSION_MINOR: u16 = 0;
pub const HASH_ALGO_BLAKE3: u32 = 1;

pub const DEFAULT_JOURNAL_BLOCKS: u64 = 1024; // 4 MB

pub const CATALOG_ENTRY_INLINE_MAX: usize = 2048;

pub const CATALOG_FLAG_INLINE: u16 = 1 << 0;
#[allow(dead_code)]
pub const CATALOG_FLAG_PACKED: u16 = 1 << 1;
#[allow(dead_code)]
pub const CATALOG_FLAG_CHUNKED: u16 = 1 << 2;
#[allow(dead_code)]
pub const CATALOG_FLAG_SECURE_DELETE: u16 = 1 << 3;

pub const JOURNAL_OP_CREATE: u8 = 1;
pub const JOURNAL_OP_WRITE: u8 = 2;
pub const JOURNAL_OP_DELETE: u8 = 3;
pub const JOURNAL_OP_RENAME: u8 = 4;

#[repr(C)]
pub struct Superblock {
    pub magic: [u8; 8],
    pub version_major: u16,
    pub version_minor: u16,
    pub block_size: u32,
    pub total_blocks: u64,
    pub journal_start_lba: u64,
    pub journal_size_blocks: u64,
    pub catalog_root_lba: u64,
    pub blob_index_root_lba: u64,
    pub free_bitmap_start_lba: u64,
    pub data_pool_start_lba: u64,
    pub journal_head: u64,
    pub journal_tail: u64,
    pub mount_count: u32,
    pub hash_algorithm: u32,
    pub last_checkpoint_ts: u64,
    pub last_checkpoint_hash: [u8; 32],
    pub next_seq: u64,
    // Padding to fill 4KB — ML-DSA signature and chunk map go here
    // but are deferred to later phases
    _reserved: [u8; 3948],
    pub crc32: u32,
}

const _: () = assert!(core::mem::size_of::<Superblock>() == BLOCK_SIZE);

impl Superblock {
    pub const fn zeroed() -> Self {
        Superblock {
            magic: [0; 8],
            version_major: 0,
            version_minor: 0,
            block_size: 0,
            total_blocks: 0,
            journal_start_lba: 0,
            journal_size_blocks: 0,
            catalog_root_lba: 0,
            blob_index_root_lba: 0,
            free_bitmap_start_lba: 0,
            data_pool_start_lba: 0,
            journal_head: 0,
            journal_tail: 0,
            mount_count: 0,
            hash_algorithm: 0,
            last_checkpoint_ts: 0,
            last_checkpoint_hash: [0; 32],
            next_seq: 0,
            _reserved: [0; 3948],
            crc32: 0,
        }
    }

    pub fn init(total_blocks: u64) -> Self {
        // Layout: superblock(1) + journal(1024) + catalog_root(1) +
        //         blob_root(1) + free_bitmap(N) + data_pool(rest)
        let journal_start: u64 = 1;
        let journal_size = DEFAULT_JOURNAL_BLOCKS;
        let catalog_root = journal_start + journal_size;
        let blob_root = catalog_root + 1;
        let free_bitmap_start = blob_root + 1;
        let free_bitmap_blocks =
            (total_blocks + (BLOCK_SIZE as u64 * 8) - 1) / (BLOCK_SIZE as u64 * 8);
        let data_pool_start = free_bitmap_start + free_bitmap_blocks;

        let mut sb = Superblock::zeroed();
        sb.magic = MAGIC;
        sb.version_major = VERSION_MAJOR;
        sb.version_minor = VERSION_MINOR;
        sb.block_size = BLOCK_SIZE as u32;
        sb.total_blocks = total_blocks;
        sb.journal_start_lba = journal_start;
        sb.journal_size_blocks = journal_size;
        sb.catalog_root_lba = catalog_root;
        sb.blob_index_root_lba = blob_root;
        sb.free_bitmap_start_lba = free_bitmap_start;
        sb.data_pool_start_lba = data_pool_start;
        sb.journal_head = 0;
        sb.journal_tail = 0;
        sb.mount_count = 0;
        sb.hash_algorithm = HASH_ALGO_BLAKE3;
        sb.last_checkpoint_ts = 0;
        sb.last_checkpoint_hash = [0; 32];
        sb.next_seq = 1;
        sb.crc32 = 0; // computed by caller before writing
        sb
    }

    pub fn validate(&self) -> bool {
        self.magic == MAGIC
            && self.block_size == BLOCK_SIZE as u32
            && self.total_blocks > 0
            && self.hash_algorithm == HASH_ALGO_BLAKE3
    }

    pub fn as_bytes(&self) -> &[u8; BLOCK_SIZE] {
        unsafe { &*(self as *const Superblock as *const [u8; BLOCK_SIZE]) }
    }

    pub fn as_bytes_mut(&mut self) -> &mut [u8; BLOCK_SIZE] {
        unsafe { &mut *(self as *mut Superblock as *mut [u8; BLOCK_SIZE]) }
    }

    pub fn compute_crc(&self) -> u32 {
        let bytes = self.as_bytes();
        // CRC32 over everything except the last 4 bytes (the crc field itself)
        crc32(&bytes[..BLOCK_SIZE - 4])
    }
}

#[derive(Copy, Clone)]
#[repr(C)]
pub struct JournalEntry {
    pub sequence_number: u64,
    pub operation: u8,
    pub name_hash: u64,
    pub content_hash: [u8; 32],
    pub size: u64,
    pub mtime: u64,
    pub name_len: u8,
    pub name: [u8; 255],
    pub entry_crc: u32,
}

impl JournalEntry {
    pub const fn zeroed() -> Self {
        JournalEntry {
            sequence_number: 0,
            operation: 0,
            name_hash: 0,
            content_hash: [0; 32],
            size: 0,
            mtime: 0,
            name_len: 0,
            name: [0; 255],
            entry_crc: 0,
        }
    }

    pub fn as_bytes(&self) -> &[u8] {
        unsafe {
            core::slice::from_raw_parts(self as *const _ as *const u8, core::mem::size_of::<Self>())
        }
    }

    pub fn compute_crc(&self) -> u32 {
        let bytes = self.as_bytes();
        crc32(&bytes[..bytes.len() - 4])
    }

    pub fn is_valid(&self) -> bool {
        self.sequence_number > 0
            && matches!(
                self.operation,
                JOURNAL_OP_CREATE | JOURNAL_OP_WRITE | JOURNAL_OP_DELETE | JOURNAL_OP_RENAME
            )
            && self.entry_crc == self.compute_crc()
    }
}

#[derive(Copy, Clone)]
#[repr(C)]
pub struct BTreeNodeHeader {
    pub magic: u32,
    pub level: u16,    // 0 = leaf, >0 = internal
    pub count: u16,    // number of entries
    pub next_lba: u64, // sibling pointer (0 if none)
}

pub const BTREE_NODE_MAGIC: u32 = 0x42545245; // "BTRE"

impl BTreeNodeHeader {
    pub const fn new_leaf() -> Self {
        BTreeNodeHeader {
            magic: BTREE_NODE_MAGIC,
            level: 0,
            count: 0,
            next_lba: 0,
        }
    }

    #[allow(dead_code)]
    pub fn is_leaf(&self) -> bool {
        self.level == 0
    }

    pub fn is_valid(&self) -> bool {
        self.magic == BTREE_NODE_MAGIC
    }
}

#[repr(C)]
pub struct BlobEntry {
    pub content_hash: [u8; 32],
    pub disk_lba: u64,
    pub size: u32,
    pub flags: u32,
}

impl BlobEntry {
    #[allow(dead_code)]
    pub const fn zeroed() -> Self {
        BlobEntry {
            content_hash: [0; 32],
            disk_lba: 0,
            size: 0,
            flags: 0,
        }
    }
}

pub fn crc32(data: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFFFFFF;
    for &byte in data {
        crc ^= byte as u32;
        for _ in 0..8 {
            if crc & 1 != 0 {
                crc = (crc >> 1) ^ 0xEDB88320;
            } else {
                crc >>= 1;
            }
        }
    }
    !crc
}

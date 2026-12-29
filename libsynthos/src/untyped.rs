//! Untyped memory regions — safe volatile access to hardware-facing memory
//!
//! Memory that hardware or external agents can mutate must never be accessed
//! via &T or &mut T (violates Rust aliasing invariants). UntypedRegion
//! provides bounds-checked volatile access only.

use core::marker::PhantomData;

/// Marker trait for types that can safely cross the hardware boundary.
///
/// A type is Pod if it is Copy, has no padding bytes, no interior mutability,
/// and no references. This is implemented manually for primitive types.
///
/// # Safety
/// Implementors must ensure the type is valid for any bit pattern within
/// its representation size (no niches, no padding, no references).
pub unsafe trait Pod: Copy {}

unsafe impl Pod for u8 {}
unsafe impl Pod for u16 {}
unsafe impl Pod for u32 {}
unsafe impl Pod for u64 {}
unsafe impl Pod for i8 {}
unsafe impl Pod for i16 {}
unsafe impl Pod for i32 {}
unsafe impl Pod for i64 {}
unsafe impl Pod for usize {}

/// An opaque region of memory accessed only through volatile operations.
///
/// No methods return `&T` or `&mut T`. All access is through `read_val`,
/// `write_val`, `read_bytes`, and `write_bytes`.
pub struct UntypedRegion {
    base: usize,
    len: usize,
}

impl UntypedRegion {
    /// Create a new untyped region.
    ///
    /// # Safety
    /// Caller must ensure `base..base+len` is validly mapped and that no
    /// safe references to this memory exist.
    pub const unsafe fn new(base: usize, len: usize) -> Self {
        UntypedRegion { base, len }
    }

    pub fn base(&self) -> usize {
        self.base
    }

    pub fn len(&self) -> usize {
        self.len
    }

    /// Read a Pod value at byte offset. Panics if out of bounds.
    pub fn read_val<T: Pod>(&self, offset: usize) -> T {
        let size = core::mem::size_of::<T>();
        assert!(offset + size <= self.len, "UntypedRegion::read_val OOB");
        unsafe { core::ptr::read_volatile((self.base + offset) as *const T) }
    }

    /// Write a Pod value at byte offset. Panics if out of bounds.
    pub fn write_val<T: Pod>(&self, offset: usize, val: T) {
        let size = core::mem::size_of::<T>();
        assert!(offset + size <= self.len, "UntypedRegion::write_val OOB");
        unsafe { core::ptr::write_volatile((self.base + offset) as *mut T, val) }
    }

    /// Read bytes from the region into a buffer.
    pub fn read_bytes(&self, offset: usize, buf: &mut [u8]) {
        assert!(
            offset + buf.len() <= self.len,
            "UntypedRegion::read_bytes OOB"
        );
        for (i, b) in buf.iter_mut().enumerate() {
            *b = unsafe { core::ptr::read_volatile((self.base + offset + i) as *const u8) };
        }
    }

    /// Write bytes from a buffer into the region.
    pub fn write_bytes(&self, offset: usize, buf: &[u8]) {
        assert!(
            offset + buf.len() <= self.len,
            "UntypedRegion::write_bytes OOB"
        );
        for (i, &b) in buf.iter().enumerate() {
            unsafe { core::ptr::write_volatile((self.base + offset + i) as *mut u8, b) };
        }
    }

    /// Zero-fill the entire region using volatile writes.
    pub fn zero(&self) {
        for i in 0..self.len {
            unsafe { core::ptr::write_volatile((self.base + i) as *mut u8, 0) };
        }
    }
}

/// DMA direction markers (zero-variant sealed enums).
pub enum ToDevice {}
pub enum FromDevice {}
pub enum Bidirectional {}

/// Sealed trait for DMA direction — only the three markers implement it.
pub trait DmaDirection: private::Sealed {}
impl DmaDirection for ToDevice {}
impl DmaDirection for FromDevice {}
impl DmaDirection for Bidirectional {}

mod private {
    pub trait Sealed {}
    impl Sealed for super::ToDevice {}
    impl Sealed for super::FromDevice {}
    impl Sealed for super::Bidirectional {}
}

/// Trait for types that allow writing to a DMA buffer.
pub trait CanWrite: DmaDirection {}
impl CanWrite for ToDevice {}
impl CanWrite for Bidirectional {}

/// Trait for types that allow reading from a DMA buffer.
pub trait CanRead: DmaDirection {}
impl CanRead for FromDevice {}
impl CanRead for Bidirectional {}

/// A direction-typed DMA buffer with volatile-only access.
///
/// `D` controls which operations are available:
/// - `ToDevice` — write_val/write_bytes only (host → device)
/// - `FromDevice` — read_val/read_bytes only (device → host)
/// - `Bidirectional` — both (explicit opt-in)
pub struct TypedDmaBuffer<D: DmaDirection> {
    region: UntypedRegion,
    paddr: u64,
    num_pages: usize,
    cap_idx: usize,
    _dir: PhantomData<D>,
}

impl<D: DmaDirection> TypedDmaBuffer<D> {
    /// Wrap an existing DmaBuffer with a direction marker.
    ///
    /// # Safety
    /// The buffer must be validly allocated DMA memory.
    pub unsafe fn from_raw(vaddr: usize, paddr: u64, num_pages: usize, cap_idx: usize) -> Self {
        let len = num_pages * 4096;
        TypedDmaBuffer {
            region: UntypedRegion::new(vaddr, len),
            paddr,
            num_pages,
            cap_idx,
            _dir: PhantomData,
        }
    }

    pub fn vaddr(&self) -> usize {
        self.region.base()
    }

    pub fn paddr(&self) -> u64 {
        self.paddr
    }

    pub fn cap_idx(&self) -> usize {
        self.cap_idx
    }

    pub fn size(&self) -> usize {
        self.num_pages * 4096
    }

    pub fn zero(&self) {
        self.region.zero();
    }
}

impl<D: CanRead> TypedDmaBuffer<D> {
    pub fn read_val<T: Pod>(&self, offset: usize) -> T {
        self.region.read_val(offset)
    }

    pub fn read_bytes(&self, offset: usize, buf: &mut [u8]) {
        self.region.read_bytes(offset, buf)
    }
}

impl<D: CanWrite> TypedDmaBuffer<D> {
    pub fn write_val<T: Pod>(&self, offset: usize, val: T) {
        self.region.write_val(offset, val)
    }

    pub fn write_bytes(&self, offset: usize, buf: &[u8]) {
        self.region.write_bytes(offset, buf)
    }
}

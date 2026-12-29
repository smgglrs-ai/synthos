use crate::syscall;
use crate::types::SyscallError;

const SYS_GET_INFO: u64 = 0xF2;
const INFO_GET_FRAMEBUFFER: u64 = 0x50;
const INFO_MAP_FRAMEBUFFER: u64 = 0x51;

#[derive(Debug, Clone, Copy)]
#[repr(C)]
pub struct FramebufferInfo {
    pub base_addr: u64,
    pub stride: u32,
    pub width: u32,
    pub height: u32,
    pub bpp: u8,
    pub pixel_format: u8,
}

pub const PIXEL_FORMAT_RGB: u8 = 0;
pub const PIXEL_FORMAT_BGR: u8 = 1;

pub fn query_info() -> Result<FramebufferInfo, SyscallError> {
    let mut buf = [0u8; 24];
    let ret = unsafe {
        syscall::invoke(
            SYS_GET_INFO,
            INFO_GET_FRAMEBUFFER,
            buf.as_mut_ptr() as u64,
            0,
            0,
            0,
            0,
        )
    };
    if ret != 0 {
        return Err(SyscallError::from_code(ret));
    }
    Ok(FramebufferInfo {
        base_addr: u64::from_le_bytes([
            buf[0], buf[1], buf[2], buf[3], buf[4], buf[5], buf[6], buf[7],
        ]),
        stride: u32::from_le_bytes([buf[8], buf[9], buf[10], buf[11]]),
        width: u32::from_le_bytes([buf[12], buf[13], buf[14], buf[15]]),
        height: u32::from_le_bytes([buf[16], buf[17], buf[18], buf[19]]),
        bpp: buf[20],
        pixel_format: buf[21],
    })
}

pub struct Framebuffer {
    pub info: FramebufferInfo,
    virt_addr: u64,
}

impl Framebuffer {
    /// Open the GOP framebuffer: query info from kernel, then ask
    /// the kernel to map the physical pages at `map_vaddr`.
    pub fn open(map_vaddr: u64) -> Result<Self, SyscallError> {
        // Step 1: query framebuffer info
        let mut buf = [0u8; 24];
        let ret = unsafe {
            syscall::invoke(
                SYS_GET_INFO,
                INFO_GET_FRAMEBUFFER,
                buf.as_mut_ptr() as u64,
                0,
                0,
                0,
                0,
            )
        };
        if ret != 0 {
            return Err(SyscallError::from_code(ret));
        }

        let info = FramebufferInfo {
            base_addr: u64::from_le_bytes([
                buf[0], buf[1], buf[2], buf[3], buf[4], buf[5], buf[6], buf[7],
            ]),
            stride: u32::from_le_bytes([buf[8], buf[9], buf[10], buf[11]]),
            width: u32::from_le_bytes([buf[12], buf[13], buf[14], buf[15]]),
            height: u32::from_le_bytes([buf[16], buf[17], buf[18], buf[19]]),
            bpp: buf[20],
            pixel_format: buf[21],
        };

        // Step 2: ask kernel to map framebuffer pages into our address space
        let ret =
            unsafe { syscall::invoke(SYS_GET_INFO, INFO_MAP_FRAMEBUFFER, map_vaddr, 0, 0, 0, 0) };
        if ret >= 0xFFFF_FFFF_FFFF_FFF0 {
            return Err(SyscallError::from_code(ret));
        }

        Ok(Framebuffer {
            info,
            virt_addr: map_vaddr,
        })
    }

    pub fn put_pixel(&self, x: u32, y: u32, r: u8, g: u8, b: u8) {
        if !pixel_in_bounds(x, y, self.info.width, self.info.height) {
            return;
        }
        let offset = pixel_offset(x, y, self.info.stride);
        let ptr = self.virt_addr as *mut u8;
        unsafe {
            if self.info.pixel_format == PIXEL_FORMAT_BGR {
                core::ptr::write_volatile(ptr.add(offset), b);
                core::ptr::write_volatile(ptr.add(offset + 1), g);
                core::ptr::write_volatile(ptr.add(offset + 2), r);
            } else {
                core::ptr::write_volatile(ptr.add(offset), r);
                core::ptr::write_volatile(ptr.add(offset + 1), g);
                core::ptr::write_volatile(ptr.add(offset + 2), b);
            }
        }
    }

    pub fn fill_rect(&self, x: u32, y: u32, w: u32, h: u32, r: u8, g: u8, b: u8) {
        let (x_end, y_end) = clip_rect(x, y, w, h, self.info.width, self.info.height);
        let mut py = y;
        while py < y_end {
            let mut px = x;
            while px < x_end {
                self.put_pixel(px, py, r, g, b);
                px += 1;
            }
            py += 1;
        }
    }

    pub fn width(&self) -> u32 {
        self.info.width
    }
    pub fn height(&self) -> u32 {
        self.info.height
    }
}

pub fn pixel_offset(x: u32, y: u32, stride: u32) -> usize {
    (y as usize) * (stride as usize) + (x as usize) * 4
}

pub fn pixel_in_bounds(x: u32, y: u32, width: u32, height: u32) -> bool {
    x < width && y < height
}

pub fn clip_rect(x: u32, y: u32, w: u32, h: u32, fb_w: u32, fb_h: u32) -> (u32, u32) {
    ((x + w).min(fb_w), (y + h).min(fb_h))
}

// Kani proofs for pixel_offset, pixel_in_bounds, clip_rect live in
// catalyst-verified/src/framebuffer.rs (identical implementations,
// verified under Kani's model checker).

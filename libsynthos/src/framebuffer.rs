use crate::syscall;
use crate::types::SyscallError;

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
                syscall::SYS_GET_INFO,
                INFO_GET_FRAMEBUFFER,
                buf.as_mut_ptr() as u64,
                0, 0, 0, 0,
            )
        };
        if ret != 0 {
            return Err(SyscallError::from_code(ret));
        }

        let info = FramebufferInfo {
            base_addr: u64::from_le_bytes([buf[0], buf[1], buf[2], buf[3], buf[4], buf[5], buf[6], buf[7]]),
            stride: u32::from_le_bytes([buf[8], buf[9], buf[10], buf[11]]),
            width: u32::from_le_bytes([buf[12], buf[13], buf[14], buf[15]]),
            height: u32::from_le_bytes([buf[16], buf[17], buf[18], buf[19]]),
            bpp: buf[20],
            pixel_format: buf[21],
        };

        // Step 2: ask kernel to map framebuffer pages into our address space
        let ret = unsafe {
            syscall::invoke(
                syscall::SYS_GET_INFO,
                INFO_MAP_FRAMEBUFFER,
                map_vaddr,
                0, 0, 0, 0,
            )
        };
        if ret >= 0xFFFF_FFFF_FFFF_FFF0 {
            return Err(SyscallError::from_code(ret));
        }

        Ok(Framebuffer { info, virt_addr: map_vaddr })
    }

    pub fn put_pixel(&self, x: u32, y: u32, r: u8, g: u8, b: u8) {
        if x >= self.info.width || y >= self.info.height {
            return;
        }
        let offset = (y as usize) * (self.info.stride as usize) + (x as usize) * 4;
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
        let x_end = (x + w).min(self.info.width);
        let y_end = (y + h).min(self.info.height);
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

    pub fn width(&self) -> u32 { self.info.width }
    pub fn height(&self) -> u32 { self.info.height }
}

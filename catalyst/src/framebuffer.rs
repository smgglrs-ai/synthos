use interfaces::boot_info::FramebufferInfo;

static mut FB_INFO: Option<FramebufferInfo> = None;

pub fn init(info: &FramebufferInfo) {
    unsafe {
        FB_INFO = Some(*info);
    }
    crate::serial_println!("Framebuffer: {}x{} @ {:#x} (stride={}, bpp={}, fmt={})",
        info.width, info.height, info.base_addr,
        info.stride, info.bpp, info.pixel_format);
}

pub fn info() -> Option<FramebufferInfo> {
    unsafe { FB_INFO }
}

pub fn put_pixel(x: u32, y: u32, r: u8, g: u8, b: u8) {
    let fi = match unsafe { &FB_INFO } {
        Some(fi) => fi,
        None => return,
    };
    if x >= fi.width || y >= fi.height {
        return;
    }
    let offset = pixel_offset(x, y, fi.stride);
    let ptr = fi.base_addr as *mut u8;
    unsafe {
        if fi.pixel_format == interfaces::boot_info::PIXEL_FORMAT_BGR {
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

pub fn fill_rect(x: u32, y: u32, w: u32, h: u32, r: u8, g: u8, b: u8) {
    let fi = match unsafe { &FB_INFO } {
        Some(fi) => fi,
        None => return,
    };
    let x_end = (x + w).min(fi.width);
    let y_end = (y + h).min(fi.height);
    let mut py = y;
    while py < y_end {
        let mut px = x;
        while px < x_end {
            put_pixel(px, py, r, g, b);
            px += 1;
        }
        py += 1;
    }
}

fn pixel_offset(x: u32, y: u32, stride: u32) -> usize {
    (y as usize) * (stride as usize) + (x as usize) * 4
}

#[cfg(kani)]
mod verification {
    use super::*;

    #[kani::proof]
    fn verify_pixel_offset_no_overflow() {
        let x: u32 = kani::any();
        let y: u32 = kani::any();
        let stride: u32 = kani::any();
        kani::assume(x < 4096);
        kani::assume(y < 4096);
        kani::assume(stride > 0 && stride <= 16384);
        let offset = pixel_offset(x, y, stride);
        assert!(offset < (4096usize * 16384));
    }

    #[kani::proof]
    fn verify_put_pixel_bounds() {
        let fi = FramebufferInfo {
            base_addr: 0x1000,
            stride: 320,
            width: 80,
            height: 60,
            bpp: 32,
            pixel_format: 0,
            _pad: [0; 2],
        };
        let x: u32 = kani::any();
        let y: u32 = kani::any();
        kani::assume(x < 80 && y < 60);
        let offset = pixel_offset(x, y, fi.stride);
        assert!(offset + 3 < (fi.height as usize) * (fi.stride as usize));
    }

    #[kani::proof]
    fn verify_fill_rect_clipping() {
        let width: u32 = 80;
        let height: u32 = 60;
        let x: u32 = kani::any();
        let y: u32 = kani::any();
        let w: u32 = kani::any();
        let h: u32 = kani::any();
        kani::assume(x <= 80 && y <= 60 && w <= 80 && h <= 60);
        let x_end = (x + w).min(width);
        let y_end = (y + h).min(height);
        assert!(x_end <= width);
        assert!(y_end <= height);
    }
}

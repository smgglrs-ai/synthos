use interfaces::boot_info::FramebufferInfo;

static mut FB_INFO: Option<FramebufferInfo> = None;

pub fn init(info: &FramebufferInfo) {
    unsafe {
        FB_INFO = Some(*info);
    }
    crate::serial_println!(
        "Framebuffer: {}x{} phys={:#x} stride={} bpp={} fmt={}",
        info.width,
        info.height,
        info.base_addr,
        info.stride,
        info.bpp,
        info.pixel_format
    );
}

pub fn info() -> Option<FramebufferInfo> {
    unsafe { FB_INFO }
}

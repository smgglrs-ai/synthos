//! Render target — abstracts framebuffer vs compositor surface

use libsynthos::framebuffer::Framebuffer;
use crate::surface::ConsoleSurface;

pub enum RenderTarget {
    Direct(Framebuffer),
    Compositor(ConsoleSurface),
}

impl RenderTarget {
    pub fn put_pixel(&self, x: u32, y: u32, r: u8, g: u8, b: u8) {
        match self {
            RenderTarget::Direct(fb) => fb.put_pixel(x, y, r, g, b),
            RenderTarget::Compositor(s) => s.put_pixel(x, y, r, g, b),
        }
    }

    pub fn fill_rect(&self, x: u32, y: u32, w: u32, h: u32, r: u8, g: u8, b: u8) {
        match self {
            RenderTarget::Direct(fb) => fb.fill_rect(x, y, w, h, r, g, b),
            RenderTarget::Compositor(s) => {
                for py in y..y + h {
                    for px in x..x + w {
                        s.put_pixel(px, py, r, g, b);
                    }
                }
            }
        }
    }

    pub fn width(&self) -> u32 {
        match self {
            RenderTarget::Direct(fb) => fb.width(),
            RenderTarget::Compositor(s) => s.width(),
        }
    }

    pub fn height(&self) -> u32 {
        match self {
            RenderTarget::Direct(fb) => fb.height(),
            RenderTarget::Compositor(s) => s.height(),
        }
    }

    pub fn flush(&self) {
        // No-op during render — commit is done explicitly by the main loop
        // after replying to the client, to avoid nested IPC calls.
    }

    pub fn commit_if_dirty(&self) {
        match self {
            RenderTarget::Direct(_) => {}
            RenderTarget::Compositor(s) => s.commit(),
        }
    }
}

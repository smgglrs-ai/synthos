//! Console surface — renders text to an SHM pixel buffer for the compositor

use libsynthos::display::{DamageRect, DisplayClient, SurfaceId, PIXEL_FORMAT_XRGB8888};
use libsynthos::types::ProcessId;
use libsynthos::untyped::UntypedRegion;
use libsynthos::{capabilities, ipc, memory};

const SHM_VADDR: u64 = 0x6E00_0000_0000;

pub struct ConsoleSurface {
    client: DisplayClient,
    surface: SurfaceId,
    buf: UntypedRegion,
    width: u32,
    height: u32,
    stride: u32,
    pixel_format: u8,
}

impl ConsoleSurface {
    pub fn create(width: u32, height: u32) -> Option<Self> {
        let client = match DisplayClient::connect() {
            Ok(c) => c,
            Err(_) => {
                libsynthos::print::str(b"[CONSOLE] surface: display connect failed\n");
                return None;
            }
        };

        let surface = match client.surface_create() {
            Ok(s) => s,
            Err(_) => {
                libsynthos::print::str(b"[CONSOLE] surface: create failed\n");
                return None;
            }
        };

        let stride = width * 4;
        let buf_size = stride as u64 * height as u64;
        let pages = (buf_size + 4095) / 4096;

        let (cap_idx, _phys) = match memory::shm_create(SHM_VADDR, pages) {
            Ok(r) => r,
            Err(_) => {
                libsynthos::print::str(b"[CONSOLE] surface: shm_create failed (");
                libsynthos::print::u64(pages);
                libsynthos::print::str(b" pages)\n");
                return None;
            }
        };

        let compositor_pid = client.pid();
        let granted_idx = match capabilities::grant(cap_idx as u64, compositor_pid) {
            Ok(i) => i as u32,
            Err(_) => {
                libsynthos::print::str(b"[CONSOLE] surface: grant failed\n");
                return None;
            }
        };

        client
            .set_buffer(
                surface,
                granted_idx,
                width as u16,
                height as u16,
                stride as u16,
                PIXEL_FORMAT_XRGB8888,
            )
            .ok()?;

        client.set_transform(surface, 0, 0, width, height, 0).ok()?;

        let buf = unsafe { UntypedRegion::new(SHM_VADDR as usize, buf_size as usize) };
        buf.zero();

        Some(ConsoleSurface {
            client,
            surface,
            buf,
            width,
            height,
            stride,
            pixel_format: PIXEL_FORMAT_XRGB8888,
        })
    }

    pub fn put_pixel(&self, x: u32, y: u32, r: u8, g: u8, b: u8) {
        if x >= self.width || y >= self.height {
            return;
        }
        let offset = (y as usize) * (self.stride as usize) + (x as usize) * 4;
        self.buf.write_val::<u8>(offset, b);
        self.buf.write_val::<u8>(offset + 1, g);
        self.buf.write_val::<u8>(offset + 2, r);
        self.buf.write_val::<u8>(offset + 3, 0xFF);
    }

    pub fn commit(&self) {
        self.client
            .damage_full(self.surface, self.width as u16, self.height as u16)
            .ok();
        self.client.commit(self.surface).ok();
    }

    pub fn width(&self) -> u32 {
        self.width
    }
    pub fn height(&self) -> u32 {
        self.height
    }
}

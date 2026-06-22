pub fn pixel_offset(x: u32, y: u32, stride: u32) -> usize {
    (y as usize) * (stride as usize) + (x as usize) * 4
}

pub fn pixel_in_bounds(x: u32, y: u32, width: u32, height: u32) -> bool {
    x < width && y < height
}

pub fn clip_rect(x: u32, y: u32, w: u32, h: u32, fb_w: u32, fb_h: u32) -> (u32, u32) {
    ((x + w).min(fb_w), (y + h).min(fb_h))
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
    fn verify_pixel_in_bounds_within() {
        let x: u32 = kani::any();
        let y: u32 = kani::any();
        let w: u32 = kani::any();
        let h: u32 = kani::any();
        kani::assume(w > 0 && w <= 4096);
        kani::assume(h > 0 && h <= 4096);
        kani::assume(x < w && y < h);
        assert!(pixel_in_bounds(x, y, w, h));
    }

    #[kani::proof]
    fn verify_pixel_in_bounds_rejects_edge() {
        let w: u32 = kani::any();
        let h: u32 = kani::any();
        kani::assume(w > 0 && w <= 4096);
        kani::assume(h > 0 && h <= 4096);
        assert!(!pixel_in_bounds(w, 0, w, h));
        assert!(!pixel_in_bounds(0, h, w, h));
    }

    #[kani::proof]
    fn verify_pixel_offset_within_fb() {
        let x: u32 = kani::any();
        let y: u32 = kani::any();
        let stride: u32 = kani::any();
        let width: u32 = kani::any();
        let height: u32 = kani::any();
        kani::assume(width > 0 && width <= 2048);
        kani::assume(height > 0 && height <= 2048);
        kani::assume(stride >= width * 4);
        kani::assume(stride <= 8192);
        kani::assume(x < width && y < height);
        let offset = pixel_offset(x, y, stride);
        let fb_size = (height as usize) * (stride as usize);
        assert!(offset + 3 < fb_size);
    }

    #[kani::proof]
    fn verify_clip_rect_bounded() {
        let x: u32 = kani::any();
        let y: u32 = kani::any();
        let w: u32 = kani::any();
        let h: u32 = kani::any();
        let fb_w: u32 = kani::any();
        let fb_h: u32 = kani::any();
        kani::assume(fb_w > 0 && fb_w <= 4096);
        kani::assume(fb_h > 0 && fb_h <= 4096);
        kani::assume(x <= fb_w && y <= fb_h);
        kani::assume(w <= fb_w && h <= fb_h);
        let (x_end, y_end) = clip_rect(x, y, w, h, fb_w, fb_h);
        assert!(x_end <= fb_w);
        assert!(y_end <= fb_h);
    }
}

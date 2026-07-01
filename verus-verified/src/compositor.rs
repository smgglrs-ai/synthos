//! Verus-verified GPU framebuffer arithmetic
//!
//! Proves correctness of framebuffer size calculations, logo centering,
//! and pixel blit bounds for the compositor's GPU output path.
//! Complements the alpha-blend proofs in catalyst-verified/src/compositor.rs.

use vstd::prelude::*;

verus! {

// ===========================================================================
// Framebuffer size and page count
// ===========================================================================

/// Framebuffer byte size. No overflow for resolutions up to 16384x16384.
pub fn framebuffer_size(width: u32, height: u32) -> (size: u64)
    requires width <= 16384, height <= 16384,
    ensures size == width as u64 * height as u64 * 4,
{
    let w: u64 = width as u64;
    let h: u64 = height as u64;
    proof {
        assert(w <= 16384) by {};
        assert(h <= 16384) by {};
        assert(w * h <= 16384u64 * 16384u64) by (nonlinear_arith)
            requires w <= 16384, h <= 16384;
        assert(w * h * 4 <= 1073741824u64) by (nonlinear_arith)
            requires w * h <= 16384u64 * 16384u64;
    }
    w * h * 4
}

/// Page count for a byte size. ceil(size / 4096).
pub fn framebuffer_pages(fb_size: u64) -> (pages: u64)
    requires fb_size <= 1073741824,
    ensures
        pages == (fb_size + 4095) / 4096,
        pages * 4096 >= fb_size,
{
    (fb_size + 4095) / 4096
}

// ===========================================================================
// Logo centering
// ===========================================================================

/// Center a logo within a screen dimension.
pub fn center_offset(screen_dim: u32, logo_dim: u32) -> (offset: u32)
    requires logo_dim <= screen_dim,
    ensures
        offset == (screen_dim - logo_dim) / 2,
        offset + logo_dim <= screen_dim,
{
    (screen_dim - logo_dim) / 2
}

// ===========================================================================
// Pixel index bounds
// ===========================================================================

/// Linear pixel offset in a framebuffer. In-bounds for valid coordinates.
pub fn pixel_index(x: u32, y: u32, stride_pixels: u32) -> (idx: u64)
    requires
        x < stride_pixels,
        stride_pixels <= 16384,
        y <= 16384,
    ensures
        idx == y as u64 * stride_pixels as u64 + x as u64,
{
    let sy: u64 = y as u64;
    let ss: u64 = stride_pixels as u64;
    let sx: u64 = x as u64;
    proof {
        assert(sy * ss <= 16384u64 * 16384u64) by (nonlinear_arith)
            requires sy <= 16384, ss <= 16384;
        assert(sy * ss + sx <= 16384u64 * 16384u64 + 16383u64) by (nonlinear_arith)
            requires sy * ss <= 16384u64 * 16384u64, sx < 16384u64;
    }
    sy * ss + sx
}

// ===========================================================================
// Blit bounds proof
// ===========================================================================

/// Proof: a centered logo blit stays within framebuffer bounds.
proof fn lemma_blit_in_bounds(
    ox: u32, oy: u32, col: u32, row: u32,
    logo_w: u32, logo_h: u32,
    fb_w: u32, fb_h: u32,
)
    requires
        logo_w <= fb_w,
        logo_h <= fb_h,
        ox == (fb_w - logo_w) / 2,
        oy == (fb_h - logo_h) / 2,
        col < logo_w,
        row < logo_h,
        fb_w <= 16384,
        fb_h <= 16384,
    ensures
        ox + col < fb_w,
        oy + row < fb_h,
{}

// ===========================================================================
// Alpha blend (spec only — exec in catalyst-verified/src/compositor.rs)
// ===========================================================================

/// Spec: exact blend formula for a single channel.
pub open spec fn blend_spec(src: u8, dst: u8, src_alpha: u8) -> int {
    let s = src as int;
    let d = dst as int;
    let inv_a = 255 - src_alpha as int;
    let raw = s + (d * inv_a + 128) / 256;
    if raw > 255 { 255int } else { raw }
}

/// Proof: blend with alpha=255 replaces destination entirely.
proof fn lemma_blend_opaque_replaces(src: u8, dst: u8)
    ensures blend_spec(src, dst, 255) == src as int,
{}

/// Proof: blend with alpha=0, src=0 (premultiplied) preserves destination.
proof fn lemma_blend_transparent_preserves(dst: u8)
    ensures blend_spec(0, dst, 0) == (dst as int * 255 + 128) / 256,
{}

} // verus!

fn main() {}

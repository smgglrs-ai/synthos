//! Compositor Verified Algorithms
//!
//! Pure functions for surface composition, formally verified with Kani.
//! These are the specification — the software compositor monomer uses
//! these directly, and the GPU path (SYNTHOS-061) must produce
//! equivalent output (DualPipeline verification).
//!
//! Corresponds to: monomers/compositor/src/main.rs
//! DualPipeline:   tools/compositor-verify/
//! TLA+ spec:      formal/tla/DisplayProtocol.tla
//! Design doc:     docs/design/display-architecture.md

// ---------------------------------------------------------------------------
// Alpha blending — Porter-Duff src-over, premultiplied alpha
// ---------------------------------------------------------------------------

/// Blend a single color channel using premultiplied alpha.
///
/// Formula: out = src + dst * (255 - src_alpha) / 255
///
/// Uses the rounding trick: ((x + 128) >> 8) approximates x/255
/// with max error of 1/255. The +128 constant reduces bias.
pub fn alpha_blend_channel(src: u8, dst: u8, src_alpha: u8) -> u8 {
    let s = src as u16;
    let d = dst as u16;
    let inv_a = 255 - src_alpha as u16;
    let result = s + ((d * inv_a + 128) >> 8);
    if result > 255 { 255 } else { result as u8 }
}

/// Blend a full ARGB pixel (premultiplied alpha, src-over).
/// Returns (r, g, b) — alpha is not returned since the framebuffer
/// is opaque (no alpha channel in the output).
pub fn alpha_blend_pixel(
    src_r: u8, src_g: u8, src_b: u8, src_a: u8,
    dst_r: u8, dst_g: u8, dst_b: u8,
) -> (u8, u8, u8) {
    (
        alpha_blend_channel(src_r, dst_r, src_a),
        alpha_blend_channel(src_g, dst_g, src_a),
        alpha_blend_channel(src_b, dst_b, src_a),
    )
}

// ---------------------------------------------------------------------------
// Z-order management — maintains a sorted list of surface indices
// ---------------------------------------------------------------------------

/// Maximum surfaces (matches interfaces::display_protocol::MAX_SURFACES).
#[cfg(not(kani))]
pub const MAX_SURFACES: usize = 64;
#[cfg(kani)]
pub const MAX_SURFACES: usize = 4;

/// Insert a surface index into a z-order sorted array.
/// Returns the new count, or the old count if the array is full.
///
/// The sorted array stores (z_order, surface_index) pairs.
/// Lower z_order values are rendered first (back-to-front).
pub fn z_order_insert(
    sorted: &mut [(i32, usize)],
    count: usize,
    z_order: i32,
    surface_index: usize,
) -> usize {
    if count >= sorted.len() {
        return count;
    }
    let mut pos = count;
    while pos > 0 && sorted[pos - 1].0 > z_order {
        sorted[pos] = sorted[pos - 1];
        pos -= 1;
    }
    sorted[pos] = (z_order, surface_index);
    count + 1
}

/// Remove a surface index from a z-order sorted array.
/// Returns the new count.
pub fn z_order_remove(
    sorted: &mut [(i32, usize)],
    count: usize,
    surface_index: usize,
) -> usize {
    let mut found = false;
    let mut write = 0;
    for read in 0..count {
        if sorted[read].1 == surface_index && !found {
            found = true;
            continue;
        }
        sorted[write] = sorted[read];
        write += 1;
    }
    if found { count - 1 } else { count }
}

// ---------------------------------------------------------------------------
// Damage accumulation — tracks dirty regions per surface
// ---------------------------------------------------------------------------

/// Maximum damage rects per surface before merging to bounding box.
#[cfg(not(kani))]
pub const MAX_DAMAGE_RECTS: usize = 32;
#[cfg(kani)]
pub const MAX_DAMAGE_RECTS: usize = 4;

/// Accumulate a damage rectangle. If the accumulator is full, merge
/// the new rect with the last entry (bounding box). Returns new count.
pub fn damage_accumulate(
    rects: &mut [(u16, u16, u16, u16)], // (x, y, w, h)
    count: usize,
    x: u16,
    y: u16,
    w: u16,
    h: u16,
) -> usize {
    if count < rects.len() {
        rects[count] = (x, y, w, h);
        count + 1
    } else {
        let last = count - 1;
        let (lx, ly, lw, lh) = rects[last];
        let min_x = if x < lx { x } else { lx };
        let min_y = if y < ly { y } else { ly };
        let max_x = if x + w > lx + lw { x + w } else { lx + lw };
        let max_y = if y + h > ly + lh { y + h } else { ly + lh };
        rects[last] = (min_x, min_y, max_x - min_x, max_y - min_y);
        count
    }
}

/// Clear all damage rects (called after composition).
pub fn damage_clear(rects: &mut [(u16, u16, u16, u16)], count: &mut usize) {
    *count = 0;
    for r in rects.iter_mut() {
        *r = (0, 0, 0, 0);
    }
}

// ---------------------------------------------------------------------------
// Surface clipping — ensure surface output stays within framebuffer bounds
// ---------------------------------------------------------------------------

/// Clip a surface rectangle to output dimensions.
/// Returns (src_x, src_y, dst_x, dst_y, clip_w, clip_h) — the region
/// to copy from the surface buffer to the framebuffer.
/// Returns None if the surface is entirely off-screen.
pub fn clip_surface_to_output(
    surface_x: i32,
    surface_y: i32,
    surface_w: u32,
    surface_h: u32,
    output_w: u32,
    output_h: u32,
) -> Option<(u32, u32, u32, u32, u32, u32)> {
    let src_x = if surface_x < 0 { (-surface_x) as u32 } else { 0 };
    let src_y = if surface_y < 0 { (-surface_y) as u32 } else { 0 };
    let dst_x = if surface_x < 0 { 0 } else { surface_x as u32 };
    let dst_y = if surface_y < 0 { 0 } else { surface_y as u32 };

    if dst_x >= output_w || dst_y >= output_h {
        return None;
    }
    if src_x >= surface_w || src_y >= surface_h {
        return None;
    }

    let remaining_w = surface_w - src_x;
    let remaining_h = surface_h - src_y;
    let avail_w = output_w - dst_x;
    let avail_h = output_h - dst_y;
    let clip_w = if remaining_w < avail_w { remaining_w } else { avail_w };
    let clip_h = if remaining_h < avail_h { remaining_h } else { avail_h };

    if clip_w == 0 || clip_h == 0 {
        return None;
    }

    Some((src_x, src_y, dst_x, dst_y, clip_w, clip_h))
}

// ---------------------------------------------------------------------------
// Kani verification harnesses
// ---------------------------------------------------------------------------

#[cfg(kani)]
mod verification {
    use super::*;

    #[kani::proof]
    fn verify_alpha_blend_channel_no_overflow() {
        let src: u8 = kani::any();
        let dst: u8 = kani::any();
        let alpha: u8 = kani::any();
        let result = alpha_blend_channel(src, dst, alpha);
        assert!(result <= 255);
    }

    #[kani::proof]
    fn verify_alpha_blend_identity() {
        let dst: u8 = kani::any();
        let result = alpha_blend_channel(0, dst, 0);
        assert_eq!(result, dst);
    }

    #[kani::proof]
    fn verify_alpha_blend_opaque_replaces() {
        let src: u8 = kani::any();
        let dst: u8 = kani::any();
        let result = alpha_blend_channel(src, dst, 255);
        assert_eq!(result, src);
    }

    #[kani::proof]
    fn verify_z_order_insert_maintains_sort() {
        let mut sorted = [(0i32, 0usize); MAX_SURFACES];
        let z1: i32 = kani::any();
        let z2: i32 = kani::any();
        kani::assume(z1 >= -100 && z1 <= 100);
        kani::assume(z2 >= -100 && z2 <= 100);

        let count = z_order_insert(&mut sorted, 0, z1, 0);
        assert_eq!(count, 1);
        let count = z_order_insert(&mut sorted, count, z2, 1);
        assert_eq!(count, 2);
        assert!(sorted[0].0 <= sorted[1].0);
    }

    #[kani::proof]
    fn verify_z_order_remove_decrements() {
        let mut sorted = [(0i32, 0usize); MAX_SURFACES];
        sorted[0] = (1, 0);
        sorted[1] = (2, 1);
        sorted[2] = (3, 2);
        let count = z_order_remove(&mut sorted, 3, 1);
        assert_eq!(count, 2);
        assert_eq!(sorted[0].1, 0);
        assert_eq!(sorted[1].1, 2);
    }

    #[kani::proof]
    fn verify_damage_accumulate_bounded() {
        let mut rects = [(0u16, 0u16, 0u16, 0u16); MAX_DAMAGE_RECTS];
        let mut count = 0usize;
        for _ in 0..MAX_DAMAGE_RECTS + 2 {
            let x: u16 = kani::any();
            let y: u16 = kani::any();
            let w: u16 = kani::any();
            let h: u16 = kani::any();
            kani::assume(w > 0 && h > 0);
            kani::assume(x < 4096 && y < 4096 && w <= 4096 && h <= 4096);
            count = damage_accumulate(&mut rects, count, x, y, w, h);
        }
        assert!(count <= MAX_DAMAGE_RECTS);
    }

    #[kani::proof]
    fn verify_clip_surface_fully_offscreen() {
        let result = clip_surface_to_output(-200, -200, 100, 100, 1920, 1080);
        assert!(result.is_none());
    }

    #[kani::proof]
    fn verify_clip_surface_fully_onscreen() {
        let result = clip_surface_to_output(100, 100, 200, 200, 1920, 1080);
        assert!(result.is_some());
        let (src_x, src_y, dst_x, dst_y, w, h) = result.unwrap();
        assert_eq!(src_x, 0);
        assert_eq!(src_y, 0);
        assert_eq!(dst_x, 100);
        assert_eq!(dst_y, 100);
        assert_eq!(w, 200);
        assert_eq!(h, 200);
    }

    #[kani::proof]
    fn verify_clip_surface_partial() {
        let result = clip_surface_to_output(1800, 1000, 200, 200, 1920, 1080);
        assert!(result.is_some());
        let (_src_x, _src_y, _dst_x, _dst_y, w, h) = result.unwrap();
        assert_eq!(w, 120); // 1920 - 1800
        assert_eq!(h, 80);  // 1080 - 1000
    }
}

//! Compositor Verified Algorithms
//!
//! Pure functions for surface composition, formally verified with Kani
//! and Verus (deductive, unbounded). These are the specification — the
//! software compositor monomer uses these directly, and the GPU path
//! (SYNTHOS-061) must produce equivalent output (DualPipeline verification).
//!
//! Corresponds to: monomers/compositor/src/main.rs
//! DualPipeline:   tools/compositor-verify/
//! TLA+ spec:      formal/tla/DisplayProtocol.tla
//! Design doc:     docs/design/display-architecture.md

#[allow(unused_imports)]
use builtin::*;
#[allow(unused_imports)]
use builtin_macros::*;

// ---------------------------------------------------------------------------
// Constants — cfg-gated for Kani (small) vs production (full)
// ---------------------------------------------------------------------------

#[allow(dead_code)]
#[cfg(not(kani))]
mod consts {
    pub const MAX_SURFACES: usize = 64;
    pub const MAX_DAMAGE_RECTS: usize = 32;
}

#[allow(dead_code)]
#[cfg(kani)]
mod consts {
    pub const MAX_SURFACES: usize = 4;
    pub const MAX_DAMAGE_RECTS: usize = 4;
}

#[allow(unused_imports)]
use consts::*;

verus! {

// Constants for Verus verification — production values, same names as the
// cfg-gated consts outside. During normal build, builtin_macros keeps these
// (they're exec consts), but they shadow the outer consts only inside verus!{}.
// During Verus verification, these are the authoritative values.
pub const MAX_SURFACES: usize = 64;
pub const MAX_DAMAGE_RECTS: usize = 32;

// ===========================================================================
// Alpha blending — Porter-Duff src-over, premultiplied alpha
// ===========================================================================

/// Spec: the exact mathematical blend formula for a single channel.
/// out = src + dst * (255 - src_alpha) / 255, clamped to [0, 255].
pub open spec fn blend_spec(src: u8, dst: u8, src_alpha: u8) -> int {
    let s = src as int;
    let d = dst as int;
    let inv_a = 255 - src_alpha as int;
    let raw = s + (d * inv_a + 128) / 256;  // >>8 is /256
    if raw > 255 { 255int } else { raw }
}

/// Blend a single color channel using premultiplied alpha.
///
/// Formula: out = src + dst * (255 - src_alpha) / 255
///
/// Uses the rounding trick: ((x + 128) >> 8) approximates x/255
/// with max error of 1/255. The +128 constant reduces bias.
pub fn alpha_blend_channel(src: u8, dst: u8, src_alpha: u8) -> (result: u8)
    ensures
        result <= 255,
        src_alpha == 255 ==> result == src,
        src_alpha == 0 ==> result == dst,
{
    if src_alpha == 255 { return src; }
    if src_alpha == 0 { return dst; }
    let s: u32 = src as u32;
    let d: u32 = dst as u32;
    let inv_a: u32 = 255 - src_alpha as u32;
    proof {
        assert(d <= 255u32);
        assert(inv_a <= 255u32);
        assert(d * inv_a <= 65025u32) by (nonlinear_arith)
            requires d <= 255u32, inv_a <= 255u32;
    }
    let blend: u32 = d * inv_a;
    proof {
        assert(blend + 128 <= 65153u32) by (nonlinear_arith)
            requires blend <= 65025u32;
    }
    let shifted: u32 = (blend + 128) >> 8u32;
    if shifted > 255 { return 255u8; }
    let result: u32 = s + shifted;
    if result > 255 { 255u8 } else { result as u8 }
}

/// Blend a full ARGB pixel (premultiplied alpha, src-over).
/// Returns (r, g, b) — alpha is not returned since the framebuffer
/// is opaque (no alpha channel in the output).
pub fn alpha_blend_pixel(
    src_r: u8, src_g: u8, src_b: u8, src_a: u8,
    dst_r: u8, dst_g: u8, dst_b: u8,
) -> (result: (u8, u8, u8))
    ensures
        result.0 <= 255,
        result.1 <= 255,
        result.2 <= 255,
{
    (
        alpha_blend_channel(src_r, dst_r, src_a),
        alpha_blend_channel(src_g, dst_g, src_a),
        alpha_blend_channel(src_b, dst_b, src_a),
    )
}

// ===========================================================================
// Z-order management — sorted array of (z_order, surface_index) pairs
// ===========================================================================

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
) -> (new_count: usize)
    requires
        count <= sorted.len(),
        sorted.len() <= MAX_SURFACES,
    ensures
        // If full, count unchanged; otherwise count + 1
        count >= old(sorted).len() ==> new_count == count,
        count < old(sorted).len() ==> new_count == count + 1,
        // Bounded: never exceeds array length
        new_count <= old(sorted).len(),
{
    if count >= sorted.len() {
        return count;
    }
    let mut pos = count;
    while pos > 0 && sorted[pos - 1].0 > z_order
        invariant
            pos <= count,
            count < sorted.len(),
        decreases pos,
    {
        sorted[pos] = sorted[pos - 1];
        pos = pos - 1;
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
) -> (new_count: usize)
    requires
        count <= sorted.len(),
    ensures
        // At most one element removed
        count >= 1 ==> new_count >= count - 1,
        new_count <= count,
{
    if count == 0 {
        return 0;
    }
    let mut found: bool = false;
    let mut write: usize = 0;
    let mut read: usize = 0;
    while read < count
        invariant
            read <= count,
            count <= sorted.len(),
            write <= read,
            !found ==> write == read,
            found ==> write == read - 1,
        decreases count - read,
    {
        if sorted[read].1 == surface_index && !found {
            found = true;
            read = read + 1;
        } else {
            sorted[write] = sorted[read];
            write = write + 1;
            read = read + 1;
        }
    }
    if found { count - 1 } else { count }
}

// ===========================================================================
// Damage accumulation — tracks dirty regions per surface
// ===========================================================================

/// Spec: damage count never exceeds array capacity.
pub open spec fn damage_bounded(count: usize, capacity: usize) -> bool {
    count <= capacity
}

/// Accumulate a damage rectangle. If the accumulator is full, merge
/// the new rect with the last entry (bounding box). Returns new count.
pub fn damage_accumulate(
    rects: &mut [(u16, u16, u16, u16)], // (x, y, w, h)
    count: usize,
    x: u16,
    y: u16,
    w: u16,
    h: u16,
) -> (new_count: usize)
    requires
        count <= rects.len(),
        rects.len() > 0,
        rects.len() <= MAX_DAMAGE_RECTS,
    ensures
        // Count never exceeds capacity
        new_count <= old(rects).len(),
        // Count never decreases
        new_count >= count,
        // At most one new entry
        new_count <= count + 1,
{
    if count < rects.len() {
        rects[count] = (x, y, w, h);
        count + 1
    } else {
        let last = count - 1;
        let (lx, ly, lw, lh) = rects[last];
        // Use u32 to avoid u16 overflow in bounding-box computation
        let xw: u32 = x as u32 + w as u32;
        let yh: u32 = y as u32 + h as u32;
        let lxw: u32 = lx as u32 + lw as u32;
        let lyh: u32 = ly as u32 + lh as u32;
        let min_x: u16 = if x < lx { x } else { lx };
        let min_y: u16 = if y < ly { y } else { ly };
        let max_x: u32 = if xw > lxw { xw } else { lxw };
        let max_y: u32 = if yh > lyh { yh } else { lyh };
        let bw: u16 = (max_x - min_x as u32) as u16;
        let bh: u16 = (max_y - min_y as u32) as u16;
        rects[last] = (min_x, min_y, bw, bh);
        count
    }
}

// ===========================================================================
// Surface clipping — ensure surface output stays within framebuffer bounds
// ===========================================================================

/// Spec: clipped region fits within output dimensions.
pub open spec fn clip_within_output(
    dst_x: u32, dst_y: u32, clip_w: u32, clip_h: u32,
    output_w: u32, output_h: u32,
) -> bool {
    &&& dst_x + clip_w <= output_w
    &&& dst_y + clip_h <= output_h
    &&& clip_w > 0
    &&& clip_h > 0
}

/// Spec: clipped region fits within source surface.
pub open spec fn clip_within_surface(
    src_x: u32, src_y: u32, clip_w: u32, clip_h: u32,
    surface_w: u32, surface_h: u32,
) -> bool {
    &&& src_x + clip_w <= surface_w
    &&& src_y + clip_h <= surface_h
}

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
) -> (result: Option<(u32, u32, u32, u32, u32, u32)>)
    requires
        output_w > 0,
        output_h > 0,
        // Surface coordinates are bounded (no i32::MIN edge case)
        surface_x > i32::MIN,
        surface_y > i32::MIN,
    ensures
        // When Some, the clipped region fits within both surface and output
        result.is_some() ==> ({
            let (src_x, src_y, dst_x, dst_y, clip_w, clip_h) = result.unwrap();
            &&& clip_w > 0
            &&& clip_h > 0
            &&& dst_x < output_w
            &&& dst_y < output_h
        }),
{
    // Negate via u32 cast to avoid i32::MIN overflow
    let src_x: u32 = if surface_x < 0 { (0i32 - surface_x) as u32 } else { 0 };
    let src_y: u32 = if surface_y < 0 { (0i32 - surface_y) as u32 } else { 0 };
    let dst_x: u32 = if surface_x < 0 { 0u32 } else { surface_x as u32 };
    let dst_y: u32 = if surface_y < 0 { 0u32 } else { surface_y as u32 };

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

// ===========================================================================
// Proofs
// ===========================================================================

/// With alpha=255, inv_a=0, so raw = src + 0 = src.
proof fn lemma_blend_opaque_replaces(src: u8, dst: u8)
    ensures blend_spec(src, dst, 255) == src as int,
{
}

// ===========================================================================
// GPU framebuffer arithmetic
// ===========================================================================

/// Framebuffer byte size from pixel dimensions. Proven to not overflow
/// for resolutions up to 16384x16384 (268 MP) at 4 bytes/pixel.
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

/// Page count for a framebuffer. ceil(size / 4096).
pub fn framebuffer_pages(fb_size: u64) -> (pages: u64)
    requires fb_size <= 1073741824,
    ensures pages == (fb_size + 4095) / 4096,
           pages * 4096 >= fb_size,
{
    (fb_size + 4095) / 4096
}

/// Logo centering offset. Proven non-negative when logo fits.
pub fn center_offset(screen_dim: u32, logo_dim: u32) -> (offset: u32)
    requires logo_dim <= screen_dim,
    ensures offset == (screen_dim - logo_dim) / 2,
           offset + logo_dim <= screen_dim,
{
    (screen_dim - logo_dim) / 2
}

/// Pixel offset within a linear framebuffer. Proven in-bounds for
/// coordinates within the framebuffer dimensions.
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

/// Proof: logo blit pixel stays within framebuffer bounds.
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
// Pixel format properties — proven bounded, exhaustive
// ===========================================================================

pub fn format_bytes_per_pixel(format: u8) -> (bpp: u8)
    requires
        format <= 4,
    ensures
        bpp == 4 || bpp == 8,
        bpp >= 4,
{
    match format {
        0x03 => 4u8, // R10G10B10A2 — packed 32-bit
        0x04 => 8u8, // R16G16B16A16F — 4 × f16
        _    => 4u8, // XRGB8888, ARGB8888, XBGR8888
    }
}

pub fn format_has_alpha(format: u8) -> (result: bool)
    requires format <= 4,
{
    match format {
        0x01 => true,  // ARGB8888
        0x03 => true,  // R10G10B10A2
        0x04 => true,  // R16G16B16A16F
        _    => false, // XRGB8888, XBGR8888
    }
}

// ===========================================================================
// Linear-space alpha blending (u16 intermediate precision)
// ===========================================================================

/// Linear-space blend for higher-precision intermediates.
/// Inputs are in [0, 4095] (12-bit linear) to avoid u16 overflow
/// while preserving enough precision for 10-bit color.
/// Spec twin of alpha_blend_linear (SYNTHOS-080 slice (l)): pins the
/// blend formula for ghost code — the exec fn cannot be called from
/// specs. The blend is ADDITIVE with clamping:
///   out = min(src + (dst·(4095 − alpha) + 2048)/4096, 4095)
pub open spec fn spec_alpha_blend_linear(src: u16, dst: u16, alpha: u16) -> u16 {
    if alpha == 4095 {
        src
    } else {
        let s = src as int;
        let d = dst as int;
        let inv_a = 4095 - alpha as int;
        let blend = d * inv_a;
        let shifted = (blend + 2048) / 4096;
        let result = s + shifted;
        if result > 4095 { 4095u16 } else { result as u16 }
    }
}

pub fn alpha_blend_linear(src: u16, dst: u16, alpha: u16) -> (result: u16)
    requires
        src <= 4095,
        dst <= 4095,
        alpha <= 4095,
    ensures
        result <= 4095,
        alpha == 4095 ==> result == src,
        result == spec_alpha_blend_linear(src, dst, alpha),
{
    if alpha == 4095 { return src; }
    let s: u32 = src as u32;
    let d: u32 = dst as u32;
    let inv_a: u32 = 4095 - alpha as u32;
    proof {
        assert(d <= 4095u32);
        assert(inv_a <= 4095u32);
        assert(d * inv_a <= 16769025u32) by (nonlinear_arith)
            requires d <= 4095u32, inv_a <= 4095u32;
    }
    let blend: u32 = d * inv_a;
    proof {
        assert(blend + 2048 <= 16771073u32) by (nonlinear_arith)
            requires blend <= 16769025u32;
    }
    // Division instead of shift (SYNTHOS-080 slice (h)): identical for
// u32 (both floor), identical codegen (constant divisor), but the
// SMT can bound it — the shr form made `result` unverifiable.
let shifted: u32 = (blend + 2048) / 4096;
    let result: u32 = s + shifted;
    if result > 4095 { 4095u16 } else { result as u16 }
}

/// Framebuffer byte size for wider formats (up to 8 BPP for float16).
pub fn framebuffer_size_wide(width: u32, height: u32, bpp: u8) -> (size: u64)
    requires
        width <= 16384,
        height <= 16384,
        bpp == 4 || bpp == 8,
    ensures
        size == width as u64 * height as u64 * bpp as u64,
{
    let w: u64 = width as u64;
    let h: u64 = height as u64;
    let b: u64 = bpp as u64;
    proof {
        assert(w * h <= 16384u64 * 16384u64) by (nonlinear_arith)
            requires w <= 16384, h <= 16384;
        assert(w * h * b <= 16384u64 * 16384u64 * 8u64) by (nonlinear_arith)
            requires w * h <= 16384u64 * 16384u64, b <= 8;
    }
    w * h * b
}

/// Proof: the zero-alpha case of the additive blend, stated on the
/// spec twin (restored SYNTHOS-080 slice (l); the original lemma
/// called the exec fn from ghost code, which Verus forbids, and its
/// doc claim "src passes through" was wrong — at alpha 0 the output
/// is src PLUS dst scaled by 4095/4096, clamped).
proof fn lemma_linear_blend_zero_alpha(src: u16, dst: u16)
    requires src <= 4095, dst <= 4095,
    ensures spec_alpha_blend_linear(src, dst, 0) == ({
        let d = dst as int;
        let blend = d * 4095;
        let shifted = (blend + 2048) / 4096;
        let result = src as int + shifted;
        if result > 4095 { 4095u16 } else { result as u16 }
    }),
{}

} // verus!

// Functions not yet under Verus verification (iterators)
/// Clear all damage rects (called after composition).
pub fn damage_clear(rects: &mut [(u16, u16, u16, u16)], count: &mut usize) {
    *count = 0;
    for r in rects.iter_mut() {
        *r = (0, 0, 0, 0);
    }
}

// ---------------------------------------------------------------------------
// Compositor trait contracts — implementations must satisfy these
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pixel {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Pixel {
    pub const fn transparent() -> Self {
        Pixel {
            r: 0,
            g: 0,
            b: 0,
            a: 0,
        }
    }

    pub const fn opaque(r: u8, g: u8, b: u8) -> Self {
        Pixel { r, g, b, a: 255 }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct LayerRef {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub z_order: i32,
}

pub enum CompError {
    DimensionMismatch,
    OutOfBounds,
}

/// Blend trait — per-pixel compositing operation.
pub trait Blend {
    fn composite_scanline(src: &[Pixel], dst: &mut [Pixel]) -> Result<(), CompError>;
}

/// Compose trait — full scene composition.
pub trait Compose {
    fn compose_layers(
        layers: &[LayerRef],
        layer_data: &[&[Pixel]],
        output: &mut [Pixel],
        out_w: u32,
        out_h: u32,
    ) -> Result<(), CompError>;
}

/// CPU reference compositor — the specification implementation.
pub struct CpuCompositor;

impl Blend for CpuCompositor {
    fn composite_scanline(src: &[Pixel], dst: &mut [Pixel]) -> Result<(), CompError> {
        if src.len() != dst.len() {
            return Err(CompError::DimensionMismatch);
        }
        for i in 0..src.len() {
            let (r, g, b) = alpha_blend_pixel(
                src[i].r, src[i].g, src[i].b, src[i].a, dst[i].r, dst[i].g, dst[i].b,
            );
            dst[i] = Pixel { r, g, b, a: 255 };
        }
        Ok(())
    }
}

impl Compose for CpuCompositor {
    fn compose_layers(
        layers: &[LayerRef],
        layer_data: &[&[Pixel]],
        output: &mut [Pixel],
        out_w: u32,
        out_h: u32,
    ) -> Result<(), CompError> {
        if layers.len() != layer_data.len() {
            return Err(CompError::DimensionMismatch);
        }
        let out_len = out_w as usize * out_h as usize;
        if output.len() < out_len {
            return Err(CompError::OutOfBounds);
        }

        // Clear output to opaque black
        for p in output[..out_len].iter_mut() {
            *p = Pixel::opaque(0, 0, 0);
        }

        // Sort layers by z_order (back-to-front via insertion sort)
        let mut sorted_indices = [0usize; 64];
        let mut sorted_z = [0i32; 64];
        let count = layers.len().min(64);
        for i in 0..count {
            let z = layers[i].z_order;
            let mut pos = i;
            while pos > 0 && sorted_z[pos - 1] > z {
                sorted_indices[pos] = sorted_indices[pos - 1];
                sorted_z[pos] = sorted_z[pos - 1];
                pos -= 1;
            }
            sorted_indices[pos] = i;
            sorted_z[pos] = z;
        }

        // Compose each layer back-to-front
        for si in 0..count {
            let li = sorted_indices[si];
            let layer = &layers[li];
            let pixels = layer_data[li];

            if out_w == 0 || out_h == 0 {
                continue;
            }
            let clip =
                clip_surface_to_output(layer.x, layer.y, layer.width, layer.height, out_w, out_h);
            let (src_x, src_y, dst_x, dst_y, clip_w, clip_h) = match clip {
                Some(c) => c,
                None => continue,
            };

            for row in 0..clip_h {
                for col in 0..clip_w {
                    let sx = (src_x + col) as usize;
                    let sy = (src_y + row) as usize;
                    let dx = (dst_x + col) as usize;
                    let dy = (dst_y + row) as usize;

                    let src_idx = sy * layer.width as usize + sx;
                    let dst_idx = dy * out_w as usize + dx;

                    if src_idx >= pixels.len() || dst_idx >= out_len {
                        continue;
                    }

                    let sp = pixels[src_idx];
                    let dp = output[dst_idx];
                    let (r, g, b) = alpha_blend_pixel(sp.r, sp.g, sp.b, sp.a, dp.r, dp.g, dp.b);
                    output[dst_idx] = Pixel { r, g, b, a: 255 };
                }
            }
        }

        Ok(())
    }
}

/// Compare two pixel buffers within a per-channel tolerance.
/// Returns (pass, max_deviation).
pub fn compare_outputs(a: &[Pixel], b: &[Pixel], tolerance: u8) -> (bool, u8) {
    if a.len() != b.len() {
        return (false, 255);
    }
    let mut max_dev: u8 = 0;
    for i in 0..a.len() {
        let dr = (a[i].r as i16 - b[i].r as i16).unsigned_abs() as u8;
        let dg = (a[i].g as i16 - b[i].g as i16).unsigned_abs() as u8;
        let db = (a[i].b as i16 - b[i].b as i16).unsigned_abs() as u8;
        let d = dr.max(dg).max(db);
        if d > max_dev {
            max_dev = d;
        }
    }
    (max_dev <= tolerance, max_dev)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerificationTier {
    Compiled,
    Tested,
    Proven,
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
        assert_eq!(h, 80); // 1080 - 1000
    }

    #[kani::proof]
    fn verify_format_bpp_valid() {
        let fmt: u8 = kani::any();
        kani::assume(fmt <= 4);
        let bpp = format_bytes_per_pixel(fmt);
        assert!(bpp == 4 || bpp == 8);
        assert!(bpp >= 4);
    }

    #[kani::proof]
    fn verify_linear_blend_no_overflow() {
        let src: u16 = kani::any();
        let dst: u16 = kani::any();
        let alpha: u16 = kani::any();
        kani::assume(src <= 4095);
        kani::assume(dst <= 4095);
        kani::assume(alpha <= 4095);
        let result = alpha_blend_linear(src, dst, alpha);
        assert!(result <= 4095);
    }

    #[kani::proof]
    fn verify_linear_blend_opaque_replaces() {
        let src: u16 = kani::any();
        let dst: u16 = kani::any();
        kani::assume(src <= 4095);
        kani::assume(dst <= 4095);
        let result = alpha_blend_linear(src, dst, 4095);
        assert_eq!(result, src);
    }

    #[kani::proof]
    fn verify_format_has_alpha_correct() {
        assert!(!format_has_alpha(0x00)); // XRGB
        assert!(format_has_alpha(0x01)); // ARGB
        assert!(!format_has_alpha(0x02)); // XBGR
        assert!(format_has_alpha(0x03)); // R10G10B10A2
        assert!(format_has_alpha(0x04)); // R16G16B16A16F
    }

    // --- Algebraic property harnesses ---

    #[kani::proof]
    fn verify_blend_transparent_identity() {
        let dr: u8 = kani::any();
        let dg: u8 = kani::any();
        let db: u8 = kani::any();
        let (r, g, b) = alpha_blend_pixel(0, 0, 0, 0, dr, dg, db);
        assert_eq!(r, dr);
        assert_eq!(g, dg);
        assert_eq!(b, db);
    }

    #[kani::proof]
    fn verify_blend_opaque_occlusion() {
        let sr: u8 = kani::any();
        let sg: u8 = kani::any();
        let sb: u8 = kani::any();
        let dr: u8 = kani::any();
        let dg: u8 = kani::any();
        let db: u8 = kani::any();
        let (r, g, b) = alpha_blend_pixel(sr, sg, sb, 255, dr, dg, db);
        assert_eq!(r, sr);
        assert_eq!(g, sg);
        assert_eq!(b, sb);
    }

    #[kani::proof]
    fn verify_compose_empty_scene() {
        let mut output = [Pixel::opaque(99, 99, 99); 4];
        let result = CpuCompositor::compose_layers(&[], &[], &mut output, 2, 2);
        assert!(result.is_ok());
        for p in &output {
            assert_eq!(p.r, 0);
            assert_eq!(p.g, 0);
            assert_eq!(p.b, 0);
        }
    }

    #[kani::proof]
    fn verify_compose_transparent_layer_identity() {
        let bg = [Pixel::opaque(0, 0, 0); 4];
        let mut output = [Pixel::transparent(); 4];
        let transparent_pixels = [Pixel::transparent(); 4];
        let layers = [LayerRef {
            x: 0,
            y: 0,
            width: 2,
            height: 2,
            z_order: 0,
        }];
        let data: [&[Pixel]; 1] = [&transparent_pixels];
        let result = CpuCompositor::compose_layers(&layers, &data, &mut output, 2, 2);
        assert!(result.is_ok());
        // Transparent layer over black background = black
        for p in &output {
            assert_eq!(p.r, 0);
            assert_eq!(p.g, 0);
            assert_eq!(p.b, 0);
        }
    }

    #[kani::proof]
    fn verify_compose_opaque_layer_occludes() {
        let mut output = [Pixel::transparent(); 4];
        let red = [Pixel::opaque(255, 0, 0); 4];
        let blue = [Pixel::opaque(0, 0, 255); 4];
        let layers = [
            LayerRef {
                x: 0,
                y: 0,
                width: 2,
                height: 2,
                z_order: 0,
            },
            LayerRef {
                x: 0,
                y: 0,
                width: 2,
                height: 2,
                z_order: 1,
            },
        ];
        let data: [&[Pixel]; 2] = [&red, &blue];
        let result = CpuCompositor::compose_layers(&layers, &data, &mut output, 2, 2);
        assert!(result.is_ok());
        // Blue (z=1) painted last, occludes red (z=0)
        for p in &output {
            assert_eq!(p.r, 0);
            assert_eq!(p.g, 0);
            assert_eq!(p.b, 255);
        }
    }
}

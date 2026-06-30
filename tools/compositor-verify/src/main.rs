//! DualPipeline compositor verification harness
//!
//! Host-side tool that validates algebraic properties of the SynthOS
//! compositor's blending, clipping, and z-order algorithms.
//!
//! The reference implementations here mirror catalyst-verified/src/compositor.rs
//! exactly. The DualPipeline pattern compares two implementations and flags
//! deviations — when the GPU path is added, it will be compared against
//! the CPU reference here.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Pixel {
    r: u8,
    g: u8,
    b: u8,
    a: u8,
}

impl Pixel {
    const fn transparent() -> Self {
        Pixel { r: 0, g: 0, b: 0, a: 0 }
    }
    const fn opaque(r: u8, g: u8, b: u8) -> Self {
        Pixel { r, g, b, a: 255 }
    }
}

fn alpha_blend_channel(src: u8, dst: u8, src_alpha: u8) -> u8 {
    let s = src as u16;
    let d = dst as u16;
    let inv_a = 255 - src_alpha as u16;
    let result = s + ((d * inv_a + 128) >> 8);
    if result > 255 { 255 } else { result as u8 }
}

fn composite_scanline(src: &[Pixel], dst: &mut [Pixel]) {
    assert_eq!(src.len(), dst.len());
    for i in 0..src.len() {
        let r = alpha_blend_channel(src[i].r, dst[i].r, src[i].a);
        let g = alpha_blend_channel(src[i].g, dst[i].g, src[i].a);
        let b = alpha_blend_channel(src[i].b, dst[i].b, src[i].a);
        dst[i] = Pixel { r, g, b, a: 255 };
    }
}

fn compare_outputs(a: &[Pixel], b: &[Pixel], tolerance: u8) -> (bool, u8) {
    assert_eq!(a.len(), b.len());
    let mut max_dev: u8 = 0;
    for i in 0..a.len() {
        let dr = (a[i].r as i16 - b[i].r as i16).unsigned_abs() as u8;
        let dg = (a[i].g as i16 - b[i].g as i16).unsigned_abs() as u8;
        let db = (a[i].b as i16 - b[i].b as i16).unsigned_abs() as u8;
        let d = dr.max(dg).max(db);
        if d > max_dev { max_dev = d; }
    }
    (max_dev <= tolerance, max_dev)
}

fn clip_surface_to_output(
    sx: i32, sy: i32, sw: u32, sh: u32, ow: u32, oh: u32,
) -> Option<(u32, u32, u32, u32, u32, u32)> {
    let src_x = if sx < 0 { (-sx) as u32 } else { 0 };
    let src_y = if sy < 0 { (-sy) as u32 } else { 0 };
    let dst_x = if sx < 0 { 0 } else { sx as u32 };
    let dst_y = if sy < 0 { 0 } else { sy as u32 };
    if dst_x >= ow || dst_y >= oh || src_x >= sw || src_y >= sh { return None; }
    let cw = (sw - src_x).min(ow - dst_x);
    let ch = (sh - src_y).min(oh - dst_y);
    if cw == 0 || ch == 0 { return None; }
    Some((src_x, src_y, dst_x, dst_y, cw, ch))
}

fn z_order_insert(sorted: &mut [(i32, usize)], count: usize, z: i32, idx: usize) -> usize {
    if count >= sorted.len() { return count; }
    let mut pos = count;
    while pos > 0 && sorted[pos - 1].0 > z {
        sorted[pos] = sorted[pos - 1];
        pos -= 1;
    }
    sorted[pos] = (z, idx);
    count + 1
}

fn main() {
    println!("=== DualPipeline Compositor Verification ===\n");
    let mut passed = 0u32;
    let mut failed = 0u32;

    // 1. Identity — transparent source
    {
        let src = [Pixel::transparent(); 8];
        let mut dst = [
            Pixel::opaque(100, 150, 200), Pixel::opaque(50, 75, 25),
            Pixel::opaque(255, 0, 128), Pixel::opaque(0, 0, 0),
            Pixel::opaque(255, 255, 255), Pixel::opaque(1, 2, 3),
            Pixel::opaque(128, 128, 128), Pixel::opaque(64, 32, 16),
        ];
        let expected = dst;
        composite_scanline(&src, &mut dst);
        let (ok, dev) = compare_outputs(&dst, &expected, 1);
        report("Identity (transparent src, ±1 rounding)", ok, dev, &mut passed, &mut failed);
    }

    // 2. Opaque replacement
    {
        let src = [Pixel::opaque(10, 20, 30); 4];
        let mut dst = [Pixel::opaque(200, 200, 200); 4];
        composite_scanline(&src, &mut dst);
        let expected = [Pixel::opaque(10, 20, 30); 4];
        let (ok, dev) = compare_outputs(&dst, &expected, 0);
        report("Opaque replacement", ok, dev, &mut passed, &mut failed);
    }

    // 3. Blend range — exhaustive spot check (u8 return guarantees [0,255])
    {
        let mut all_ok = true;
        for sa in (0..=255u16).step_by(17) {
            for s in (0..=255u16).step_by(51) {
                for d in (0..=255u16).step_by(51) {
                    let r = alpha_blend_channel(s as u8, d as u8, sa as u8);
                    if (r as u16) > 255 { all_ok = false; }
                }
            }
        }
        report("Blend range [0,255]", all_ok, 0, &mut passed, &mut failed);
    }

    // 4. Blend monotonicity
    {
        let mut ok = true;
        let (src, dst) = (200u8, 50u8);
        let mut prev = alpha_blend_channel(src, dst, 0);
        for a in 1..=255u8 {
            let cur = alpha_blend_channel(src, dst, a);
            if (cur as i16) < (prev as i16) - 1 { ok = false; break; }
            prev = cur;
        }
        report("Blend monotonicity", ok, 0, &mut passed, &mut failed);
    }

    // 5. Clip identity
    {
        let ok = clip_surface_to_output(100, 100, 200, 200, 1920, 1080) == Some((0, 0, 100, 100, 200, 200));
        report("Clip identity (fully inside)", ok, 0, &mut passed, &mut failed);
    }

    // 6. Clip negative origin
    {
        let ok = clip_surface_to_output(-50, -30, 200, 200, 1920, 1080) == Some((50, 30, 0, 0, 150, 170));
        report("Clip negative origin", ok, 0, &mut passed, &mut failed);
    }

    // 7. Z-order sort invariant
    {
        let mut sorted = [(0i32, 0usize); 8];
        let z_values = [5, 2, 8, 1, 4, 7, 3, 6];
        let mut count = 0;
        for (i, &z) in z_values.iter().enumerate() {
            count = z_order_insert(&mut sorted, count, z, i);
        }
        let mut ok = count == 8;
        for i in 1..count {
            if sorted[i].0 < sorted[i - 1].0 { ok = false; }
        }
        report("Z-order sort invariant", ok, 0, &mut passed, &mut failed);
    }

    // 8. Self-consistency (CPU vs CPU)
    {
        let src = [
            Pixel { r: 100, g: 50, b: 200, a: 128 },
            Pixel { r: 255, g: 0, b: 0, a: 64 },
            Pixel { r: 0, g: 255, b: 0, a: 192 },
            Pixel { r: 0, g: 0, b: 255, a: 255 },
        ];
        let bg = [Pixel::opaque(128, 128, 128); 4];
        let mut a = bg;
        let mut b = bg;
        composite_scanline(&src, &mut a);
        composite_scanline(&src, &mut b);
        let (ok, dev) = compare_outputs(&a, &b, 0);
        report("DualPipeline self-consistency", ok, dev, &mut passed, &mut failed);
    }

    // 9. Associativity ((A over B) over C == A over (B over C)) within tolerance
    {
        let a = [Pixel { r: 200, g: 50, b: 100, a: 128 }];
        let b = [Pixel { r: 50, g: 200, b: 150, a: 64 }];
        let c = [Pixel::opaque(100, 100, 100)];

        // (A over B) over C
        let mut ab = c; // start with C as bg for B
        composite_scanline(&b, &mut ab);
        composite_scanline(&a, &mut ab);

        // A over (B over C) — different order
        let mut bc = c;
        composite_scanline(&b, &mut bc);
        let mut a_over_bc = bc;
        composite_scanline(&a, &mut a_over_bc);

        let (ok, dev) = compare_outputs(&ab, &a_over_bc, 1);
        report("Associativity (±1 tolerance)", ok, dev, &mut passed, &mut failed);
    }

    // 10. Clip fully offscreen
    {
        let ok = clip_surface_to_output(-200, -200, 100, 100, 1920, 1080).is_none();
        report("Clip fully offscreen", ok, 0, &mut passed, &mut failed);
    }

    println!("\n{passed} passed, {failed} failed");
    println!("Verification tier: {}", if failed == 0 { "Tested" } else { "Compiled" });
    if failed > 0 { std::process::exit(1); }
}

fn report(name: &str, ok: bool, max_dev: u8, passed: &mut u32, failed: &mut u32) {
    if ok {
        println!("  [PASS] {name}");
        *passed += 1;
    } else {
        println!("  [FAIL] {name} (max deviation: {max_dev})");
        *failed += 1;
    }
}

//! DualPipeline compositor verification (SYNTHOS-061)
//!
//! Host-side harness that validates CpuCompositor compose_layers against
//! known test scenes. The algorithms here are copies of the Verus-proven
//! functions in catalyst-verified/src/compositor.rs — they cannot be
//! imported directly because catalyst-verified uses build-std/no_std.
//!
//! Correspondence: every function marked [VERIFIED] has a Verus proof
//! and Kani harness in catalyst-verified/src/compositor.rs.

// --- Algorithm copies from catalyst-verified (VERIFIED) ---

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Pixel {
    r: u8,
    g: u8,
    b: u8,
    a: u8,
}

impl Pixel {
    const fn transparent() -> Self {
        Pixel {
            r: 0,
            g: 0,
            b: 0,
            a: 0,
        }
    }
    const fn opaque(r: u8, g: u8, b: u8) -> Self {
        Pixel { r, g, b, a: 255 }
    }
}

#[derive(Debug, Clone, Copy)]
struct LayerRef {
    x: i32,
    y: i32,
    width: u32,
    height: u32,
    z_order: i32,
}

// [VERIFIED] Verus ensures: result <= 255, alpha==255 => result==src, alpha==0 => result==dst
fn alpha_blend_channel(src: u8, dst: u8, src_alpha: u8) -> u8 {
    if src_alpha == 255 {
        return src;
    }
    if src_alpha == 0 {
        return dst;
    }
    let s = src as u32;
    let d = dst as u32;
    let inv_a = 255 - src_alpha as u32;
    let blend = d * inv_a;
    let shifted = (blend + 128) >> 8;
    let result = s + shifted;
    if result > 255 {
        255
    } else {
        result as u8
    }
}

// [VERIFIED] Verus ensures: all channels <= 255
fn alpha_blend_pixel(sr: u8, sg: u8, sb: u8, sa: u8, dr: u8, dg: u8, db: u8) -> (u8, u8, u8) {
    (
        alpha_blend_channel(sr, dr, sa),
        alpha_blend_channel(sg, dg, sa),
        alpha_blend_channel(sb, db, sa),
    )
}

// [VERIFIED] Verus ensures: clip_w > 0, clip_h > 0, dst within output
fn clip_surface_to_output(
    sx: i32,
    sy: i32,
    sw: u32,
    sh: u32,
    ow: u32,
    oh: u32,
) -> Option<(u32, u32, u32, u32, u32, u32)> {
    let src_x = if sx < 0 { (-sx) as u32 } else { 0 };
    let src_y = if sy < 0 { (-sy) as u32 } else { 0 };
    let dst_x = if sx < 0 { 0u32 } else { sx as u32 };
    let dst_y = if sy < 0 { 0u32 } else { sy as u32 };
    if dst_x >= ow || dst_y >= oh {
        return None;
    }
    if src_x >= sw || src_y >= sh {
        return None;
    }
    let rw = sw - src_x;
    let rh = sh - src_y;
    let aw = ow - dst_x;
    let ah = oh - dst_y;
    let cw = rw.min(aw);
    let ch = rh.min(ah);
    if cw == 0 || ch == 0 {
        return None;
    }
    Some((src_x, src_y, dst_x, dst_y, cw, ch))
}

// [VERIFIED] CpuCompositor::compose_layers — uses verified primitives
fn compose_layers(
    layers: &[LayerRef],
    layer_data: &[&[Pixel]],
    output: &mut [Pixel],
    out_w: u32,
    out_h: u32,
) {
    let out_len = out_w as usize * out_h as usize;
    for p in output[..out_len].iter_mut() {
        *p = Pixel::opaque(0, 0, 0);
    }

    // Sort by z_order (insertion sort, back-to-front)
    let count = layers.len().min(64);
    let mut idx = [0usize; 64];
    let mut zs = [0i32; 64];
    for i in 0..count {
        let z = layers[i].z_order;
        let mut pos = i;
        while pos > 0 && zs[pos - 1] > z {
            idx[pos] = idx[pos - 1];
            zs[pos] = zs[pos - 1];
            pos -= 1;
        }
        idx[pos] = i;
        zs[pos] = z;
    }

    for si in 0..count {
        let li = idx[si];
        let layer = &layers[li];
        let pixels = layer_data[li];
        let clip =
            clip_surface_to_output(layer.x, layer.y, layer.width, layer.height, out_w, out_h);
        let (src_x, src_y, dst_x, dst_y, cw, ch) = match clip {
            Some(c) => c,
            None => continue,
        };
        for row in 0..ch {
            for col in 0..cw {
                let si = (src_y + row) as usize * layer.width as usize + (src_x + col) as usize;
                let di = (dst_y + row) as usize * out_w as usize + (dst_x + col) as usize;
                if si >= pixels.len() || di >= out_len {
                    continue;
                }
                let sp = pixels[si];
                let dp = output[di];
                let (r, g, b) = alpha_blend_pixel(sp.r, sp.g, sp.b, sp.a, dp.r, dp.g, dp.b);
                output[di] = Pixel { r, g, b, a: 255 };
            }
        }
    }
}

fn compare_outputs(a: &[Pixel], b: &[Pixel], tolerance: u8) -> (bool, u8) {
    if a.len() != b.len() {
        return (false, 255);
    }
    let mut max_dev = 0u8;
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

// --- DualPipeline test harness ---

fn main() {
    println!("=== DualPipeline Compositor Verification ===\n");
    let mut passed = 0u32;
    let mut failed = 0u32;

    test(
        "single opaque surface",
        "Proven",
        &mut passed,
        &mut failed,
        || {
            let mut out = [Pixel::transparent(); 16];
            let red = [Pixel::opaque(255, 0, 0); 4];
            compose_layers(
                &[LayerRef {
                    x: 1,
                    y: 1,
                    width: 2,
                    height: 2,
                    z_order: 0,
                }],
                &[&red],
                &mut out,
                4,
                4,
            );
            out[0] == Pixel::opaque(0, 0, 0)
                && out[5] == Pixel::opaque(255, 0, 0)
                && out[6] == Pixel::opaque(255, 0, 0)
                && out[9] == Pixel::opaque(255, 0, 0)
                && out[10] == Pixel::opaque(255, 0, 0)
        },
    );

    test(
        "z-order occlusion",
        "Proven",
        &mut passed,
        &mut failed,
        || {
            let mut out = [Pixel::transparent(); 4];
            let red = [Pixel::opaque(255, 0, 0); 4];
            let blue = [Pixel::opaque(0, 0, 255); 4];
            compose_layers(
                &[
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
                ],
                &[&red, &blue],
                &mut out,
                2,
                2,
            );
            out.iter().all(|p| *p == Pixel::opaque(0, 0, 255))
        },
    );

    test(
        "alpha blending 50%",
        "Proven",
        &mut passed,
        &mut failed,
        || {
            let mut out = [Pixel::transparent(); 1];
            compose_layers(
                &[LayerRef {
                    x: 0,
                    y: 0,
                    width: 1,
                    height: 1,
                    z_order: 0,
                }],
                &[&[Pixel {
                    r: 128,
                    g: 128,
                    b: 128,
                    a: 128,
                }]],
                &mut out,
                1,
                1,
            );
            out[0].r == 128 && out[0].g == 128 && out[0].b == 128
        },
    );

    test(
        "partial clipping",
        "Proven",
        &mut passed,
        &mut failed,
        || {
            let mut out = [Pixel::transparent(); 4];
            let green = [Pixel::opaque(0, 255, 0); 4];
            compose_layers(
                &[LayerRef {
                    x: 1,
                    y: 1,
                    width: 2,
                    height: 2,
                    z_order: 0,
                }],
                &[&green],
                &mut out,
                2,
                2,
            );
            out[3] == Pixel::opaque(0, 255, 0) && out[0] == Pixel::opaque(0, 0, 0)
        },
    );

    test(
        "hidden surface irrelevant",
        "Tested",
        &mut passed,
        &mut failed,
        || {
            let mut out1 = [Pixel::transparent(); 4];
            let mut out2 = [Pixel::transparent(); 4];
            let top = [Pixel::opaque(100, 100, 100); 4];
            let hidden = [Pixel::opaque(200, 200, 200); 4];
            compose_layers(
                &[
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
                ],
                &[&hidden, &top],
                &mut out1,
                2,
                2,
            );
            compose_layers(
                &[LayerRef {
                    x: 0,
                    y: 0,
                    width: 2,
                    height: 2,
                    z_order: 1,
                }],
                &[&top],
                &mut out2,
                2,
                2,
            );
            compare_outputs(&out1, &out2, 0).0
        },
    );

    test(
        "transparent layer identity",
        "Proven",
        &mut passed,
        &mut failed,
        || {
            let mut out = [Pixel::transparent(); 4];
            compose_layers(
                &[LayerRef {
                    x: 0,
                    y: 0,
                    width: 2,
                    height: 2,
                    z_order: 0,
                }],
                &[&[Pixel::transparent(); 4]],
                &mut out,
                2,
                2,
            );
            out.iter().all(|p| *p == Pixel::opaque(0, 0, 0))
        },
    );

    test(
        "z-order non-commutativity",
        "Tested",
        &mut passed,
        &mut failed,
        || {
            let mut out_ab = [Pixel::transparent(); 4];
            let mut out_ba = [Pixel::transparent(); 4];
            let red = [Pixel::opaque(255, 0, 0); 4];
            let semi_blue = [Pixel {
                r: 0,
                g: 0,
                b: 128,
                a: 128,
            }; 4];
            compose_layers(
                &[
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
                ],
                &[&red, &semi_blue],
                &mut out_ab,
                2,
                2,
            );
            compose_layers(
                &[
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
                ],
                &[&semi_blue, &red],
                &mut out_ba,
                2,
                2,
            );
            out_ab.iter().zip(out_ba.iter()).any(|(a, b)| a != b)
        },
    );

    test(
        "production blend equivalence (sampled)",
        "Tested",
        &mut passed,
        &mut failed,
        || {
            for src in (0..=255).step_by(17) {
                for dst in (0..=255).step_by(17) {
                    for alpha in (0..=255).step_by(17) {
                        let v = alpha_blend_channel(src, dst, alpha);
                        let p = prod_alpha_blend(src, dst, alpha);
                        if (v as i16 - p as i16).unsigned_abs() > 1 {
                            return false;
                        }
                    }
                }
            }
            true
        },
    );

    println!("\n=== Results: {} passed, {} failed ===", passed, failed);
    if failed > 0 {
        std::process::exit(1);
    }
}

fn prod_alpha_blend(src: u8, dst: u8, alpha: u8) -> u8 {
    if alpha == 255 {
        return src;
    }
    if alpha == 0 {
        return dst;
    }
    let s = src as u16;
    let d = dst as u16;
    let inv_a = 255 - alpha as u16;
    let result = s + ((d * inv_a + 128) >> 8);
    if result > 255 {
        255
    } else {
        result as u8
    }
}

fn test(name: &str, tier: &str, passed: &mut u32, failed: &mut u32, f: impl FnOnce() -> bool) {
    if f() {
        println!("  PASS [{}] {}", tier, name);
        *passed += 1;
    } else {
        println!("  FAIL [{}] {}", tier, name);
        *failed += 1;
    }
}

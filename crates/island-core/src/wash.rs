//! Renders the blurred album-cover wash masked to the exact anti-aliased island silhouette
//! (rounded Pill corners or concave Notch ears + rounded bottom) with the vertical contrast shade
//! baked in, so it needs no Win32 `SetWindowRgn` clip (#23, #29).

/// Analytical 1-px anti-aliased coverage `[0, 1]` at `(x, y)` inside a `wf × hf` silhouette box.
/// Matches `IslandView::silhouette`: body spans `[ear, wf - ear]`, concave ears flare into `[0, ear]`
/// and `[wf - ear, wf]` along the top when `ear > 0`, otherwise top corners round by `top`.
fn coverage(x: f32, y: f32, wf: f32, hf: f32, ear: f32, top: f32, bottom: f32) -> f32 {
    let x0 = ear;
    let x1 = wf - ear;
    let mut sd = if x < x0 {
        if y < ear {
            (x * x + (y - ear) * (y - ear)).sqrt() - ear
        } else {
            x - x0
        }
    } else if x > x1 {
        let rx = wf - x;
        if y < ear {
            (rx * rx + (y - ear) * (y - ear)).sqrt() - ear
        } else {
            x1 - x
        }
    } else {
        let mut d = 1.0f32;
        if ear > 0.0 && y >= ear {
            d = d.min(x - x0).min(x1 - x);
        }
        d
    };

    if ear == 0.0 && top > 0.0 && y < top {
        if x < x0 + top {
            let (dx, dy) = (x0 + top - x, top - y);
            sd = sd.min(top - (dx * dx + dy * dy).sqrt());
        } else if x > x1 - top {
            let (dx, dy) = (x - (x1 - top), top - y);
            sd = sd.min(top - (dx * dx + dy * dy).sqrt());
        }
    }

    if bottom > 0.0 && y > hf - bottom {
        if x < x0 + bottom {
            let (dx, dy) = (x0 + bottom - x, y - (hf - bottom));
            sd = sd.min(bottom - (dx * dx + dy * dy).sqrt());
        } else if x > x1 - bottom {
            let (dx, dy) = (x - (x1 - bottom), y - (hf - bottom));
            sd = sd.min(bottom - (dx * dx + dy * dy).sqrt());
        }
    }

    (sd + 0.5).clamp(0.0, 1.0)
}

/// Center-crops straight-BGRA `src` (`sw × sh`) to fill `w × h` (`ObjectFit::Cover`), applies the
/// top-to-bottom dark shade (`0x38` -> `0xcc`), and masks alpha to the anti-aliased silhouette.
pub fn render(
    src: &[u8],
    sw: u32,
    sh: u32,
    w: u32,
    h: u32,
    ear: f32,
    top: f32,
    bottom: f32,
) -> Option<Vec<u8>> {
    let needed = (sw as usize).checked_mul(sh as usize)?.checked_mul(4)?;
    if sw == 0 || sh == 0 || w == 0 || h == 0 || src.len() < needed {
        return None;
    }
    let (wf, hf) = (w as f32, h as f32);
    let e = ear.max(0.0).min(wf * 0.45).min(hf);
    let body_w = (wf - 2.0 * e).max(0.0);
    let t = if e > 0.0 { 0.0 } else { top.max(0.0).min(body_w * 0.5).min(hf * 0.5) };
    let u = bottom.max(0.0).min(body_w * 0.5).min(hf * 0.5);

    let src_ar = sw as f32 / sh as f32;
    let dst_ar = wf / hf;
    let (u0, u_span, v0, v_span) = if src_ar > dst_ar {
        let span = dst_ar / src_ar;
        ((1.0 - span) * 0.5, span, 0.0, 1.0)
    } else {
        let span = src_ar / dst_ar;
        (0.0, 1.0, (1.0 - span) * 0.5, span)
    };

    let (swf, shf) = (sw as f32, sh as f32);
    let (max_sx, max_sy) = (sw - 1, sh - 1);
    let sw_us = sw as usize;

    // Precompute x bilinear sample indices and weights once (identical on every scanline).
    let mut xs = Vec::with_capacity(w as usize);
    for px in 0..w {
        let fx = ((u0 + ((px as f32 + 0.5) / wf) * u_span) * swf - 0.5).clamp(0.0, max_sx as f32);
        let x0 = fx.floor() as u32;
        let x1 = (x0 + 1).min(max_sx);
        xs.push((x0 as usize, x1 as usize, fx - x0 as f32));
    }

    let mut out = vec![0u8; (w as usize) * (h as usize) * 4];
    for py in 0..h {
        let yc = py as f32 + 0.5;
        let fy = ((v0 + (yc / hf) * v_span) * shf - 0.5).clamp(0.0, max_sy as f32);
        let y0 = fy.floor() as u32;
        let y1 = (y0 + 1).min(max_sy);
        let ty = fy - y0 as f32;
        let row0 = (y0 as usize) * sw_us;
        let row1 = (y1 as usize) * sw_us;

        // Vertical dark contrast scrim: rgba(0x00000038) at top -> rgba(0x000000cc) at bottom.
        let scrim = (56.0 + (204.0 - 56.0) * (yc / hf)) / 255.0;
        let mul = 1.0 - scrim;

        let out_row = (py as usize) * (w as usize) * 4;
        for (px, &(sx0, sx1, tx)) in xs.iter().enumerate() {
            let cov = coverage(px as f32 + 0.5, yc, wf, hf, e, t, u);
            if cov <= 0.0 {
                continue;
            }
            let i00 = (row0 + sx0) * 4;
            let i10 = (row0 + sx1) * 4;
            let i01 = (row1 + sx0) * 4;
            let i11 = (row1 + sx1) * 4;
            let w00 = (1.0 - tx) * (1.0 - ty);
            let w10 = tx * (1.0 - ty);
            let w01 = (1.0 - tx) * ty;
            let w11 = tx * ty;

            let b = src[i00] as f32 * w00 + src[i10] as f32 * w10 + src[i01] as f32 * w01 + src[i11] as f32 * w11;
            let g = src[i00 + 1] as f32 * w00 + src[i10 + 1] as f32 * w10 + src[i01 + 1] as f32 * w01 + src[i11 + 1] as f32 * w11;
            let r = src[i00 + 2] as f32 * w00 + src[i10 + 2] as f32 * w10 + src[i01 + 2] as f32 * w01 + src[i11 + 2] as f32 * w11;
            let a = src[i00 + 3] as f32 * w00 + src[i10 + 3] as f32 * w10 + src[i01 + 3] as f32 * w01 + src[i11 + 3] as f32 * w11;

            let sa = a / 255.0;
            let b = (b * sa + 14.0 * (1.0 - sa)) * mul;
            let g = (g * sa + 11.0 * (1.0 - sa)) * mul;
            let r = (r * sa + 11.0 * (1.0 - sa)) * mul;

            let o = out_row + px * 4;
            out[o] = b.round().clamp(0.0, 255.0) as u8;
            out[o + 1] = g.round().clamp(0.0, 255.0) as u8;
            out[o + 2] = r.round().clamp(0.0, 255.0) as u8;
            out[o + 3] = (cov * 255.0).round().clamp(0.0, 255.0) as u8;
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid_bgra(w: u32, h: u32, b: u8, g: u8, r: u8) -> Vec<u8> {
        let mut out = Vec::with_capacity((w * h * 4) as usize);
        for _ in 0..(w * h) {
            out.extend_from_slice(&[b, g, r, 255]);
        }
        out
    }

    fn alpha(buf: &[u8], w: u32, x: u32, y: u32) -> u8 {
        buf[((y * w + x) * 4 + 3) as usize]
    }

    #[test]
    fn pill_cuts_all_four_corners_and_shades_top_to_bottom() {
        let src = solid_bgra(16, 16, 0, 200, 255);
        let buf = render(&src, 16, 16, 120, 60, 0.0, 18.0, 18.0).unwrap();
        assert_eq!(alpha(&buf, 120, 0, 0), 0);
        assert_eq!(alpha(&buf, 120, 119, 0), 0);
        assert_eq!(alpha(&buf, 120, 0, 59), 0);
        assert_eq!(alpha(&buf, 120, 119, 59), 0);
        assert_eq!(alpha(&buf, 120, 60, 30), 255);
        assert_eq!(alpha(&buf, 120, 0, 30), 255);
        // Top is brighter than bottom because the scrim darkens downward.
        let top_r = buf[((2 * 120 + 60) * 4 + 2) as usize];
        let bot_r = buf[((57 * 120 + 60) * 4 + 2) as usize];
        assert!(top_r > bot_r, "top_r={top_r} should exceed bot_r={bot_r}");
    }

    #[test]
    fn notch_keeps_concave_ears_and_clears_under_them() {
        let src = solid_bgra(16, 16, 40, 180, 240);
        let buf = render(&src, 16, 16, 140, 60, 12.0, 0.0, 16.0).unwrap();
        // Top-inner ear area is filled; area beneath the ear cutout is completely transparent.
        assert_eq!(alpha(&buf, 140, 11, 1), 255);
        assert_eq!(alpha(&buf, 140, 128, 1), 255);
        assert_eq!(alpha(&buf, 140, 2, 11), 0);
        assert_eq!(alpha(&buf, 140, 2, 30), 0);
        assert_eq!(alpha(&buf, 140, 137, 30), 0);
        // Bottom corners of the body are rounded off.
        assert_eq!(alpha(&buf, 140, 12, 59), 0);
        assert_eq!(alpha(&buf, 140, 127, 59), 0);
        // Body centre is fully opaque.
        assert_eq!(alpha(&buf, 140, 70, 30), 255);
    }

    #[test]
    fn rejects_empty_and_handles_wide_and_tall_sources() {
        assert!(render(&[], 0, 0, 10, 10, 0.0, 0.0, 0.0).is_none());
        let wide = solid_bgra(32, 16, 10, 20, 30);
        let tall = solid_bgra(16, 32, 10, 20, 30);
        assert_eq!(render(&wide, 32, 16, 80, 40, 0.0, 8.0, 8.0).unwrap().len(), 80 * 40 * 4);
        assert_eq!(render(&tall, 16, 32, 80, 40, 8.0, 0.0, 8.0).unwrap().len(), 80 * 40 * 4);
    }
}

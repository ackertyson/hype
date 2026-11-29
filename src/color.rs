/// Perceptual luminance (BT.601), scaled by 1000 to stay in exact integers.
pub fn lum1000(r: u8, g: u8, b: u8) -> u32 {
    299 * r as u32 + 587 * g as u32 + 114 * b as u32
}

/// The 6×6×6 color cube levels.
pub const CUBE_LEVELS: [u8; 6] = [0, 0x5f, 0x87, 0xaf, 0xd7, 0xff];

/// Snap a single channel to the nearest cube level index (0–5).
pub fn nearest_cube_index(v: u8) -> usize {
    match v {
        0..=0x2f => 0,
        0x30..=0x72 => 1,
        0x73..=0x9b => 2,
        0x9c..=0xc3 => 3,
        0xc4..=0xeb => 4,
        _ => 5,
    }
}

/// The nearest ANSI 256-color index for an RGB value under `color_dist`,
/// from the 6×6×6 cube (16–231) and the 24-step gray ramp (232–255). Each
/// candidate is exact: the distance is a weighted sum over channels, so the
/// nearest cube color is the nearest level per channel, and the nearest
/// gray is the ramp step nearest the gray that minimizes it, the weighted
/// mean (2r + 4g + 3b) / 9.
pub fn nearest_ansi256(r: u8, g: u8, b: u8) -> u8 {
    let ri = nearest_cube_index(r);
    let gi = nearest_cube_index(g);
    let bi = nearest_cube_index(b);
    let cube_idx = 16 + (ri * 36 + gi * 6 + bi) as u8;
    let (cr, cg, cb) = (CUBE_LEVELS[ri], CUBE_LEVELS[gi], CUBE_LEVELS[bi]);
    let cube_dist = color_dist(r, g, b, cr, cg, cb);

    // Steps are 8 + 10k; with m = 9 × the mean, k = round((m / 9 - 8) / 10).
    let m = 2 * r as u32 + 4 * g as u32 + 3 * b as u32;
    let gray_step = (m.saturating_sub(27) / 90).min(23) as u8;
    let gray_idx = 232 + gray_step;
    let gv = 8 + 10 * gray_step;
    let gray_dist = color_dist(r, g, b, gv, gv, gv);

    if gray_dist < cube_dist {
        gray_idx
    } else {
        cube_idx
    }
}

/// The RGB value of an ANSI 256-color index (cube or grayscale ramp).
pub fn ansi256_rgb(i: u8) -> (u8, u8, u8) {
    match i {
        16..=231 => {
            let i = (i - 16) as usize;
            (
                CUBE_LEVELS[i / 36],
                CUBE_LEVELS[i / 6 % 6],
                CUBE_LEVELS[i % 6],
            )
        }
        232.. => {
            let v = 8 + 10 * (i - 232);
            (v, v, v)
        }
        _ => (0, 0, 0),
    }
}

/// Weighted Euclidean distance (perceptual weighting).
pub fn color_dist(r1: u8, g1: u8, b1: u8, r2: u8, g2: u8, b2: u8) -> u32 {
    let dr = r1 as i32 - r2 as i32;
    let dg = g1 as i32 - g2 as i32;
    let db = b1 as i32 - b2 as i32;
    // Weight green more heavily (perceptual)
    (2 * dr * dr + 4 * dg * dg + 3 * db * db) as u32
}

/// Alpha-blend a foreground pixel over an opaque background color ("over"),
/// rounded to nearest in exact integers. Rounding also makes it commute with
/// inversion, which `--light` relies on: 255 − blend(f, a, white) is exactly
/// blend(255 − f, a, black), as 255 is odd and so the sum never falls on a
/// tie.
pub fn alpha_blend(fr: u8, fg: u8, fb: u8, fa: u8, br: u8, bg: u8, bb: u8) -> (u8, u8, u8) {
    let (a, inv) = (fa as u32, 255 - fa as u32);
    let mix = |f: u8, b: u8| ((f as u32 * a + b as u32 * inv + 127) / 255) as u8;
    (mix(fr, br), mix(fg, bg), mix(fb, bb))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nearest_ansi256_pure_red() {
        // Pure red (255,0,0) → cube index 16 + 5*36 = 196
        assert_eq!(nearest_ansi256(255, 0, 0), 196);
    }

    #[test]
    fn nearest_ansi256_pure_green() {
        // Pure green (0,255,0) → cube index 16 + 5*6 = 46
        assert_eq!(nearest_ansi256(0, 255, 0), 46);
    }

    #[test]
    fn nearest_ansi256_pure_blue() {
        // Pure blue (0,0,255) → cube index 16 + 5 = 21
        assert_eq!(nearest_ansi256(0, 0, 255), 21);
    }

    #[test]
    fn nearest_ansi256_white() {
        // Pure white (255,255,255) → cube 16+5*36+5*6+5=231 or grayscale 255=231
        let idx = nearest_ansi256(255, 255, 255);
        // Should pick cube 231 or grayscale — both are valid white
        assert!(idx == 231 || idx == 255);
    }

    #[test]
    fn nearest_ansi256_mid_gray_prefers_grayscale() {
        // A neutral gray like (128,128,128) should prefer the grayscale ramp
        // over the color cube, since grayscale has finer steps for grays
        let idx = nearest_ansi256(128, 128, 128);
        assert!(idx >= 232, "mid gray should use grayscale ramp, got {idx}");
    }

    #[test]
    fn nearest_ansi256_near_cube_prefers_cube() {
        // A saturated color like (0x5f, 0, 0xaf) should match the cube exactly
        // Cube: ri=1, gi=0, bi=3 → 16 + 1*36 + 0*6 + 3 = 55
        assert_eq!(nearest_ansi256(0x5f, 0, 0xaf), 55);
    }

    #[test]
    fn ansi256_rgb_round_trips() {
        for i in 16..=255u8 {
            let (r, g, b) = ansi256_rgb(i);
            assert_eq!(
                ansi256_rgb(nearest_ansi256(r, g, b)),
                (r, g, b),
                "index {i}"
            );
        }
    }

    #[test]
    fn nearest_ansi256_is_nearest() {
        // Against every palette entry, over a lattice of colors and every
        // gray; distances are compared, as ties may pick either.
        let near = |r, g, b| {
            let (pr, pg, pb) = ansi256_rgb(nearest_ansi256(r, g, b));
            let best = (16..=255u8)
                .map(ansi256_rgb)
                .map(|(qr, qg, qb)| color_dist(r, g, b, qr, qg, qb))
                .min()
                .unwrap();
            assert_eq!(color_dist(r, g, b, pr, pg, pb), best, "({r}, {g}, {b})");
        };
        for r in (0..=255).step_by(15) {
            for g in (0..=255).step_by(15) {
                for b in (0..=255).step_by(15) {
                    near(r, g, b);
                }
            }
        }
        (0..=255).for_each(|v| near(v, v, v));
    }

    #[test]
    fn alpha_blend_commutes_with_inversion() {
        for f in 0..=255u8 {
            for a in 0..=255u8 {
                let light = alpha_blend(f, f, f, a, 255, 255, 255).0;
                let dark = alpha_blend(255 - f, 0, 0, a, 0, 0, 0).0;
                assert_eq!(255 - light, dark, "f {f}, a {a}");
            }
        }
    }

    #[test]
    fn alpha_blend_fully_opaque() {
        assert_eq!(alpha_blend(100, 150, 200, 255, 0, 0, 0), (100, 150, 200));
    }

    #[test]
    fn alpha_blend_fully_transparent() {
        assert_eq!(alpha_blend(100, 150, 200, 0, 10, 20, 30), (10, 20, 30));
    }

    #[test]
    fn alpha_blend_half() {
        let (r, g, b) = alpha_blend(200, 100, 0, 128, 0, 0, 0);
        // ~50% blend: 200*0.502 + 0*0.498 ≈ 100
        assert!((r as i16 - 100).unsigned_abs() <= 2, "r={r}");
        assert!((g as i16 - 50).unsigned_abs() <= 2, "g={g}");
        assert_eq!(b, 0);
    }

    #[test]
    fn alpha_blend_over_white() {
        let (r, g, b) = alpha_blend(0, 0, 0, 128, 255, 255, 255);
        // ~50% black over white ≈ 127
        assert!((r as i16 - 127).unsigned_abs() <= 2, "r={r}");
        assert!((g as i16 - 127).unsigned_abs() <= 2, "g={g}");
        assert!((b as i16 - 127).unsigned_abs() <= 2, "b={b}");
    }
}

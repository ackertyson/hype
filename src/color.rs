/// An opaque color.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Rgb {
    pub const BLACK: Rgb = Rgb::gray(0);
    pub const WHITE: Rgb = Rgb::gray(255);

    pub const fn gray(v: u8) -> Rgb {
        Rgb { r: v, g: v, b: v }
    }

    /// The negative, as `--light` draws: see `render::flatten`.
    pub fn inverted(self) -> Rgb {
        Rgb {
            r: 255 - self.r,
            g: 255 - self.g,
            b: 255 - self.b,
        }
    }

    /// The gray of the same luminance.
    pub fn to_gray(self) -> Rgb {
        Rgb::gray(((lum1000(self) + 500) / 1000) as u8)
    }
}

/// A color with straight (not premultiplied) alpha.
#[derive(Clone, Copy)]
pub struct Pixel {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Pixel {
    pub fn opaque(c: Rgb) -> Pixel {
        Pixel {
            r: c.r,
            g: c.g,
            b: c.b,
            a: 255,
        }
    }

    /// The color, ignoring alpha.
    pub fn rgb(self) -> Rgb {
        Rgb {
            r: self.r,
            g: self.g,
            b: self.b,
        }
    }
}

/// Perceptual luminance (BT.601), scaled by 1000 to stay in exact integers.
pub fn lum1000(c: Rgb) -> u32 {
    299 * c.r as u32 + 587 * c.g as u32 + 114 * c.b as u32
}

/// The 6×6×6 color cube levels.
const CUBE_LEVELS: [u8; 6] = [0, 0x5f, 0x87, 0xaf, 0xd7, 0xff];

/// Snap a single channel to the nearest cube level index (0–5).
fn nearest_cube_index(v: u8) -> usize {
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
pub fn nearest_ansi256(c: Rgb) -> u8 {
    let ri = nearest_cube_index(c.r);
    let gi = nearest_cube_index(c.g);
    let bi = nearest_cube_index(c.b);
    let cube_idx = 16 + (ri * 36 + gi * 6 + bi) as u8;
    let cube = Rgb {
        r: CUBE_LEVELS[ri],
        g: CUBE_LEVELS[gi],
        b: CUBE_LEVELS[bi],
    };

    // Steps are 8 + 10k; with m = 9 × the mean, k = round((m / 9 - 8) / 10).
    let m = 2 * c.r as u32 + 4 * c.g as u32 + 3 * c.b as u32;
    let gray_step = (m.saturating_sub(27) / 90).min(23) as u8;
    let gray = Rgb::gray(8 + 10 * gray_step);

    if color_dist(c, gray) < color_dist(c, cube) {
        232 + gray_step
    } else {
        cube_idx
    }
}

/// The RGB value of an ANSI 256-color index (cube or grayscale ramp).
pub fn ansi256_rgb(i: u8) -> Rgb {
    match i {
        16..=231 => {
            let i = (i - 16) as usize;
            Rgb {
                r: CUBE_LEVELS[i / 36],
                g: CUBE_LEVELS[i / 6 % 6],
                b: CUBE_LEVELS[i % 6],
            }
        }
        232.. => Rgb::gray(8 + 10 * (i - 232)),
        _ => Rgb::BLACK,
    }
}

/// Weighted Euclidean distance (perceptual weighting).
pub fn color_dist(a: Rgb, b: Rgb) -> u32 {
    let dr = a.r as i32 - b.r as i32;
    let dg = a.g as i32 - b.g as i32;
    let db = a.b as i32 - b.b as i32;
    // Weight green more heavily (perceptual)
    (2 * dr * dr + 4 * dg * dg + 3 * db * db) as u32
}

/// Alpha-blend `p` over an opaque background color ("over"), rounded to
/// nearest in exact integers. Rounding also makes it commute with inversion,
/// which `--light` relies on: 255 − blend(f, a, white) is exactly
/// blend(255 − f, a, black), as 255 is odd and so the sum never falls on a
/// tie.
///
/// `p` is borrowed, though `Copy`: in the per-pixel loops, copying it whole
/// (`*p`) kept LLVM from vectorizing them, and braille ran ~10% slower.
pub fn alpha_blend(p: &Pixel, bg: Rgb) -> Rgb {
    let (a, inv) = (p.a as u32, 255 - p.a as u32);
    let mix = |f: u8, b: u8| ((f as u32 * a + b as u32 * inv + 127) / 255) as u8;
    Rgb {
        r: mix(p.r, bg.r),
        g: mix(p.g, bg.g),
        b: mix(p.b, bg.b),
    }
}

/// `src` over `dst`, both translucent, in exact integers scaled by 255².
pub fn over(src: Pixel, dst: Pixel) -> Pixel {
    match src.a {
        255 => return src,
        0 => return dst,
        _ => {}
    }
    let (sa, da) = (src.a as u32 * 255, dst.a as u32 * (255 - src.a as u32));
    let a = sa + da;
    let c = |s: u8, d: u8| ((s as u32 * sa + d as u32 * da + a / 2) / a) as u8;
    Pixel {
        r: c(src.r, dst.r),
        g: c(src.g, dst.g),
        b: c(src.b, dst.b),
        a: ((a + 127) / 255) as u8,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rgb(r: u8, g: u8, b: u8) -> Rgb {
        Rgb { r, g, b }
    }

    fn px(r: u8, g: u8, b: u8, a: u8) -> Pixel {
        Pixel { r, g, b, a }
    }

    #[test]
    fn nearest_ansi256_pure_red() {
        // Pure red (255,0,0) → cube index 16 + 5*36 = 196
        assert_eq!(nearest_ansi256(rgb(255, 0, 0)), 196);
    }

    #[test]
    fn nearest_ansi256_pure_green() {
        // Pure green (0,255,0) → cube index 16 + 5*6 = 46
        assert_eq!(nearest_ansi256(rgb(0, 255, 0)), 46);
    }

    #[test]
    fn nearest_ansi256_pure_blue() {
        // Pure blue (0,0,255) → cube index 16 + 5 = 21
        assert_eq!(nearest_ansi256(rgb(0, 0, 255)), 21);
    }

    #[test]
    fn nearest_ansi256_white() {
        // Pure white (255,255,255) → cube 16+5*36+5*6+5=231 or grayscale 255=231
        let idx = nearest_ansi256(Rgb::WHITE);
        // Should pick cube 231 or grayscale — both are valid white
        assert!(idx == 231 || idx == 255);
    }

    #[test]
    fn nearest_ansi256_mid_gray_prefers_grayscale() {
        // A neutral gray like (128,128,128) should prefer the grayscale ramp
        // over the color cube, since grayscale has finer steps for grays
        let idx = nearest_ansi256(Rgb::gray(128));
        assert!(idx >= 232, "mid gray should use grayscale ramp, got {idx}");
    }

    #[test]
    fn nearest_ansi256_near_cube_prefers_cube() {
        // A saturated color like (0x5f, 0, 0xaf) should match the cube exactly
        // Cube: ri=1, gi=0, bi=3 → 16 + 1*36 + 0*6 + 3 = 55
        assert_eq!(nearest_ansi256(rgb(0x5f, 0, 0xaf)), 55);
    }

    #[test]
    fn ansi256_rgb_round_trips() {
        for i in 16..=255u8 {
            let c = ansi256_rgb(i);
            assert_eq!(ansi256_rgb(nearest_ansi256(c)), c, "index {i}");
        }
    }

    #[test]
    fn nearest_ansi256_is_nearest() {
        // Against every palette entry, over a lattice of colors and every
        // gray; distances are compared, as ties may pick either.
        let near = |c: Rgb| {
            let p = ansi256_rgb(nearest_ansi256(c));
            let best = (16..=255u8)
                .map(|q| color_dist(c, ansi256_rgb(q)))
                .min()
                .unwrap();
            assert_eq!(color_dist(c, p), best, "{c:?}");
        };
        for r in (0..=255).step_by(15) {
            for g in (0..=255).step_by(15) {
                for b in (0..=255).step_by(15) {
                    near(rgb(r, g, b));
                }
            }
        }
        (0..=255).for_each(|v| near(Rgb::gray(v)));
    }

    #[test]
    fn alpha_blend_commutes_with_inversion() {
        for f in 0..=255u8 {
            for a in 0..=255u8 {
                let light = alpha_blend(&px(f, f, f, a), Rgb::WHITE);
                let dark = alpha_blend(&px(255 - f, 0, 0, a), Rgb::BLACK);
                assert_eq!(255 - light.r, dark.r, "f {f}, a {a}");
            }
        }
    }

    #[test]
    fn alpha_blend_fully_opaque() {
        let c = alpha_blend(&px(100, 150, 200, 255), Rgb::BLACK);
        assert_eq!(c, rgb(100, 150, 200));
    }

    #[test]
    fn alpha_blend_fully_transparent() {
        let c = alpha_blend(&px(100, 150, 200, 0), rgb(10, 20, 30));
        assert_eq!(c, rgb(10, 20, 30));
    }

    #[test]
    fn alpha_blend_half() {
        let Rgb { r, g, b } = alpha_blend(&px(200, 100, 0, 128), Rgb::BLACK);
        // ~50% blend: 200*0.502 + 0*0.498 ≈ 100
        assert!((r as i16 - 100).unsigned_abs() <= 2, "r={r}");
        assert!((g as i16 - 50).unsigned_abs() <= 2, "g={g}");
        assert_eq!(b, 0);
    }

    #[test]
    fn alpha_blend_over_white() {
        let Rgb { r, g, b } = alpha_blend(&px(0, 0, 0, 128), Rgb::WHITE);
        // ~50% black over white ≈ 127
        assert!((r as i16 - 127).unsigned_abs() <= 2, "r={r}");
        assert!((g as i16 - 127).unsigned_abs() <= 2, "g={g}");
        assert!((b as i16 - 127).unsigned_abs() <= 2, "b={b}");
    }

    #[test]
    fn over_blends_straight_alpha() {
        let half_red = px(255, 0, 0, 128);
        // Opaque destination: a plain mix, staying opaque.
        let p = over(half_red, px(0, 0, 255, 255));
        assert_eq!((p.r, p.g, p.b, p.a), (128, 0, 127, 255));
        // Transparent destination: the source unchanged.
        let p = over(half_red, px(0, 0, 0, 0));
        assert_eq!((p.r, p.g, p.b, p.a), (255, 0, 0, 128));
        // Two halves make three quarters, two parts top to one part below.
        let p = over(half_red, px(0, 0, 255, 128));
        assert_eq!((p.r, p.g, p.b, p.a), (170, 0, 85, 192));
    }
}

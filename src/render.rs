use crate::color::{Pixel, Rgb, alpha_blend, ansi256_rgb, lum1000, nearest_ansi256};
use crate::image::Image;
use crate::text::{Placed, Text, vertical_form};

/// Color output mode.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ColorMode {
    True,
    Ansi256,
    Gray,
}

/// What the output is shown over.
#[derive(Clone, Copy)]
pub struct Backdrop {
    /// Flatten transparency onto this color (`--bg`).
    pub bg: Option<Rgb>,
    /// The background is light (`--light`: a light terminal theme, or
    /// paper) rather than the usual dark.
    pub light: bool,
}

impl Backdrop {
    /// The assumed background color.
    pub(crate) fn paper(self) -> Rgb {
        if self.light { Rgb::WHITE } else { Rgb::BLACK }
    }

    /// What transparency is flattened onto: `--bg`, else the paper.
    fn flat(self) -> Rgb {
        self.bg.unwrap_or(self.paper())
    }
}

/// No color set: the terminal default.
const DEFAULT: u32 = u32::MAX;

/// Tracks the current SGR state and emits only what changes, combining
/// foreground and background into a single escape sequence.
struct Sgr {
    mode: ColorMode,
    /// Colors are given inverted (see `flatten`) and emitted as their inverse.
    invert: bool,
    fg: u32,
    bg: u32,
}

impl Sgr {
    fn new(mode: ColorMode, invert: bool) -> Self {
        Sgr {
            mode,
            invert,
            fg: DEFAULT,
            bg: DEFAULT,
        }
    }

    /// Reduce a color to what is actually emitted, so colors that map to the
    /// same 256-color index are not re-sent.
    fn key(&self, c: Rgb) -> u32 {
        let c = if self.invert { c.inverted() } else { c };
        match self.mode {
            ColorMode::True => (c.r as u32) << 16 | (c.g as u32) << 8 | c.b as u32,
            ColorMode::Ansi256 => nearest_ansi256(c) as u32,
            ColorMode::Gray => nearest_ansi256(c.to_gray()) as u32,
        }
    }

    /// The color the terminal will actually display for `c`.
    fn shown(&self, c: Rgb) -> Rgb {
        match self.mode {
            ColorMode::True => c,
            _ => ansi256_rgb(self.key(c) as u8),
        }
    }

    /// Switch to `fg` (if given) and `bg` (`DEFAULT` for terminal default).
    fn set(&mut self, out: &mut Vec<u8>, fg: Option<u32>, bg: u32) {
        let fg = fg.filter(|&f| f != self.fg);
        let bg = (bg != self.bg).then_some(bg);
        if fg.is_none() && bg.is_none() {
            return;
        }
        out.extend_from_slice(b"\x1b[");
        if let Some(f) = fg {
            self.param(out, b"38", b"39", f);
            self.fg = f;
        }
        if let Some(b) = bg {
            if fg.is_some() {
                out.push(b';');
            }
            self.param(out, b"48", b"49", b);
            self.bg = b;
        }
        out.push(b'm');
    }

    /// One layer's parameters: `set` and the color, or `reset` for `DEFAULT`.
    fn param(&self, out: &mut Vec<u8>, set: &[u8], reset: &[u8], key: u32) {
        if key == DEFAULT {
            out.extend_from_slice(reset);
            return;
        }
        out.extend_from_slice(set);
        if self.mode == ColorMode::True {
            out.extend_from_slice(b";2;");
            push_dec(out, (key >> 16) as u8);
            out.push(b';');
            push_dec(out, (key >> 8) as u8);
            out.push(b';');
            push_dec(out, key as u8);
        } else {
            out.extend_from_slice(b";5;");
            push_dec(out, key as u8);
        }
    }

    /// Reset at end of line so each line stands alone and no background
    /// color bleeds past the image edge.
    fn end_line(&mut self, out: &mut Vec<u8>) {
        if self.fg != DEFAULT || self.bg != DEFAULT {
            out.extend_from_slice(b"\x1b[0m");
        }
        self.fg = DEFAULT;
        self.bg = DEFAULT;
    }
}

/// Decimal digits for 0–255, precomputed: (bytes, len).
const DEC: [([u8; 3], u8); 256] = {
    let mut t = [([0u8; 3], 0u8); 256];
    let mut i = 0;
    while i < 256 {
        let v = i as u8;
        t[i] = if v >= 100 {
            ([b'0' + v / 100, b'0' + v / 10 % 10, b'0' + v % 10], 3)
        } else if v >= 10 {
            ([b'0' + v / 10, b'0' + v % 10, 0], 2)
        } else {
            ([b'0' + v, 0, 0], 1)
        };
        i += 1;
    }
    t
};

fn push_dec(out: &mut Vec<u8>, v: u8) {
    let (d, n) = &DEC[v as usize];
    out.extend_from_slice(&d[..*n as usize]);
}

fn push_char(out: &mut Vec<u8>, c: char) {
    let mut b = [0; 4];
    out.extend_from_slice(c.encode_utf8(&mut b).as_bytes());
}

fn newline(out: &mut Vec<u8>, row: usize, rows: usize) {
    if row + 1 < rows {
        out.push(b'\n');
    }
}

/// Two-region block glyphs as subpixel masks: (mask, glyph drawing the mask
/// in the foreground, glyph drawing its complement in the foreground).
const SHAPES: [(u8, char, char); 7] = [
    (0x0f, '▀', '▄'),
    (0x55, '▌', '▐'),
    (0x05, '▘', '▟'),
    (0x0a, '▝', '▙'),
    (0x50, '▖', '▜'),
    (0xa0, '▗', '▛'),
    (0xa5, '▚', '▞'),
];

/// The sum of some subpixels' colors, and their number.
#[derive(Clone, Copy, Default)]
struct Sum {
    r: u32,
    g: u32,
    b: u32,
    n: u32,
}

impl Sum {
    /// Over the subpixels in `mask`.
    fn of(sub: &[Pixel; 8], mask: u8) -> Sum {
        let (mut r, mut g, mut b) = (0, 0, 0);
        for (i, p) in sub.iter().enumerate() {
            let on = (mask >> i & 1) as u32;
            (r, g, b) = (
                r + on * p.r as u32,
                g + on * p.g as u32,
                b + on * p.b as u32,
            );
        }
        let n = mask.count_ones();
        Sum { r, g, b, n }
    }

    fn plus(self, s: &Sum) -> Sum {
        Sum {
            r: self.r + s.r,
            g: self.g + s.g,
            b: self.b + s.b,
            n: self.n + s.n,
        }
    }

    /// The mean color; there must be some subpixels.
    fn mean(self) -> Rgb {
        let q = |v: u32| ((v + self.n / 2) / self.n) as u8;
        Rgb {
            r: q(self.r),
            g: q(self.g),
            b: q(self.b),
        }
    }

    /// The total `color_dist` of the subpixels to `c`, less that to black:
    /// expanding the squares, Σ(p - c)² - Σp² is n·c² - 2c·Σp, so the
    /// subpixels themselves aren't needed.
    fn dist(self, c: Rgb) -> i32 {
        let ch = |c: u8, sum: u32| c as i32 * (self.n as i32 * c as i32 - 2 * sum as i32);
        2 * ch(c.r, self.r) + 4 * ch(c.g, self.g) + 3 * ch(c.b, self.b)
    }
}

/// Mean color of the subpixels in `mask` (which must be non-empty).
pub(crate) fn mean(sub: &[Pixel; 8], mask: u8) -> Rgb {
    Sum::of(sub, mask).mean()
}

/// Best two-color shape for a fully opaque cell: each side gets its mean
/// color as the terminal will actually show it (`shown`), and the shape with
/// the least perceptual error over the subpixels wins.
fn fit(sub: &[Pixel; 8], shown: impl Fn(Rgb) -> Rgb) -> (char, char, Rgb, Rgb) {
    // Every shape is a union of the cell's quadrants.
    let quadrants = [0x05, 0x0a, 0x50, 0xa0].map(|q| (q, Sum::of(sub, q)));
    let union = |mask: u8| {
        quadrants
            .iter()
            .filter(|(q, _)| mask & q != 0)
            .fold(Sum::default(), |s, (_, q)| s.plus(q))
    };
    SHAPES
        .iter()
        .map(|&(mask, g1, g0)| {
            let (on, off) = (union(mask), union(!mask));
            let (a, b) = (shown(on.mean()), shown(off.mean()));
            // Less the cell's distance to black, the same for every shape.
            (on.dist(a) + off.dist(b), g1, g0, a, b)
        })
        .min_by_key(|t| t.0)
        .map(|(_, g1, g0, a, b)| (g1, g0, a, b))
        .unwrap()
}

/// Emit a two-color cell: `g1` draws `a` in the foreground over `b`, and
/// `g0` is the same picture with the colors swapped. Pick whichever needs
/// fewer color changes; a uniform cell is a background-colored space.
fn two_color(out: &mut Vec<u8>, sgr: &mut Sgr, g1: char, g0: char, a: u32, b: u32) {
    if a == b {
        sgr.set(out, None, a);
        out.push(b' ');
        return;
    }
    let keep = (sgr.fg != a) as u8 + (sgr.bg != b) as u8;
    let swap = (sgr.fg != b) as u8 + (sgr.bg != a) as u8;
    if swap < keep {
        sgr.set(out, Some(b), a);
        push_char(out, g0);
    } else {
        sgr.set(out, Some(a), b);
        push_char(out, g1);
    }
}

/// Render an image as block characters: per cell, the half-block or
/// quadrant shape and two colors that best fit its subpixels.
pub fn render_block(img: &mut Image, color_mode: ColorMode, backdrop: Backdrop, out: &mut Vec<u8>) {
    // `--bg` flattens transparency onto its color. Without it, transparent
    // areas show the terminal background, so translucent edges are only
    // faded toward it (as braille and ascii assume) to keep silhouettes
    // antialiased rather than ending in a full-color rim.
    let flat = backdrop.flat();
    for p in &mut img.pixels {
        let a = if backdrop.bg.is_some() { 255 } else { p.a };
        *p = Pixel {
            a,
            ..Pixel::opaque(alpha_blend(p, flat))
        };
    }

    let mut sgr = Sgr::new(color_mode, false);
    let rows = img.rows();
    for row in 0..rows {
        for col in 0..img.cols() {
            let sub = img.cell(col, row);
            let opaque = (0..8).fold(0u8, |m, i| m | ((sub[i].a > 127) as u8) << i);
            match opaque {
                0xff => {
                    let (g1, g0, a, b) = fit(&sub, |c| sgr.shown(c));
                    let (a, b) = (sgr.key(a), sgr.key(b));
                    two_color(out, &mut sgr, g1, g0, a, b);
                }
                0 => {
                    sgr.set(out, None, DEFAULT);
                    out.push(b' ');
                }
                _ => {
                    // Partly transparent: draw the shape closest to the opaque
                    // subpixels in their mean color over the terminal default.
                    let (_, mask, glyph) = SHAPES
                        .iter()
                        .flat_map(|&(m, g1, g0)| [(m, g1), (!m, g0)])
                        .map(|(m, g)| ((m ^ opaque).count_ones(), m, g))
                        .min_by_key(|&(d, _, _)| d)
                        .unwrap();
                    let ink = if mask & opaque != 0 {
                        mask & opaque
                    } else {
                        opaque
                    };
                    let c = mean(&sub, ink);
                    sgr.set(out, Some(sgr.key(c)), DEFAULT);
                    push_char(out, glyph);
                }
            }
        }
        sgr.end_line(out);
        newline(out, row, rows);
    }
}

/// Braille and ASCII draw one color per cell over the terminal background,
/// and their logic assumes it is black. So first show translucent pixels as
/// they would look over the background (`--bg`, else the assumed one). On a
/// light background, then invert the image: what the dark-background logic
/// sees as brightness is then ink, and `Sgr` inverts the colors back on
/// output. Every decision carries over exactly, as `color_dist` depends only
/// on channel differences and `lum1000` is linear.
pub(crate) fn flatten(img: &mut Image, backdrop: Backdrop) {
    let flat = backdrop.flat();
    for p in &mut img.pixels {
        let c = alpha_blend(p, flat);
        *p = Pixel::opaque(if backdrop.light { c.inverted() } else { c });
    }
}

/// Which subpixels to draw in a cell's single foreground color, leaving the
/// rest to the background (black, after `flatten`). Starting from those
/// brighter than `limit`, a subpixel stays lit only if the lit subpixels'
/// mean color represents it better than black does.
pub(crate) fn lit_mask(sub: &[Pixel; 8], limit: u32) -> u8 {
    let bright = (0..8).fold(0u8, |m, i| m | ((lum1000(sub[i].rgb()) > limit) as u8) << i);
    let mut mask = bright;
    for _ in 0..2 {
        if mask == 0 {
            break;
        }
        let closer = closer_than_black(sub, mean(sub, mask)) & bright;
        if closer == mask {
            break;
        }
        mask = closer;
    }
    mask
}

/// The subpixels nearer to `c` than to black. Expanding `color_dist`'s
/// squares, p² cancels: (p - c)² < p² where c² < 2p·c.
fn closer_than_black(sub: &[Pixel; 8], c: Rgb) -> u8 {
    let (r, g, b) = (2 * c.r as u32, 4 * c.g as u32, 3 * c.b as u32);
    let square = r * c.r as u32 + g * c.g as u32 + b * c.b as u32;
    (0..8).fold(0u8, |m, i| {
        let p = &sub[i];
        let dot = r * p.r as u32 + g * p.g as u32 + b * p.b as u32;
        m | ((2 * dot > square) as u8) << i
    })
}

/// Render an image as braille characters.
pub fn render_braille(
    img: &mut Image,
    color_mode: ColorMode,
    threshold: u8,
    backdrop: Backdrop,
    out: &mut Vec<u8>,
) {
    flatten(img, backdrop);
    let mut sgr = Sgr::new(color_mode, backdrop.light);
    let limit = threshold as u32 * 1000;

    // Braille dot bit for each subpixel index y * 2 + x:
    //   0 3
    //   1 4
    //   2 5
    //   6 7
    const DOT: [u8; 8] = [0x01, 0x08, 0x02, 0x10, 0x04, 0x20, 0x40, 0x80];

    let rows = img.rows();
    for row in 0..rows {
        for col in 0..img.cols() {
            let sub = img.cell(col, row);
            let mask = lit_mask(&sub, limit);
            let pattern = (0..8)
                .filter(|i| mask >> i & 1 == 1)
                .fold(0u8, |pat, i| pat | DOT[i]);

            // Blank cells need no color.
            if mask != 0 && color_mode != ColorMode::Gray {
                let k = sgr.key(mean(&sub, mask));
                sgr.set(out, Some(k), DEFAULT);
            }
            // U+2800 + pattern, UTF-8 encoded directly.
            let cp = 0x2800 | pattern as u32;
            out.extend_from_slice(&[
                0xe0 | (cp >> 12) as u8,
                0x80 | ((cp >> 6) & 0x3f) as u8,
                0x80 | (cp & 0x3f) as u8,
            ]);
        }
        sgr.end_line(out);
        newline(out, row, rows);
    }
}

/// A glyph and its ink coverage over a cell's 2×4 subpixels.
type Glyph = (u8, [u8; 8]);

/// ASCII density ramp: each glyph's ink coverage (0–255) over a cell's 2×4
/// subpixels, measured from Menlo, SF Mono and Monaco and averaged, then
/// scaled so the densest glyph reads as full brightness; by total coverage.
const GLYPHS: [Glyph; 69] = [
    (b' ', [0, 0, 0, 0, 0, 0, 0, 0]),
    (b'`', [98, 22, 5, 36, 0, 0, 0, 0]),
    (b'.', [0, 0, 0, 0, 98, 72, 53, 47]),
    (b'\'', [47, 54, 117, 105, 0, 0, 0, 0]),
    (b'-', [0, 0, 0, 0, 181, 183, 0, 0]),
    (b',', [0, 0, 0, 0, 73, 58, 194, 86]),
    (b'_', [0, 0, 0, 0, 0, 0, 214, 212]),
    (b':', [0, 0, 124, 111, 76, 65, 50, 47]),
    (b'~', [0, 0, 101, 10, 174, 251, 0, 0]),
    (b'"', [81, 79, 200, 210, 0, 0, 0, 0]),
    (b'!', [31, 43, 127, 164, 80, 100, 39, 47]),
    (b';', [0, 0, 129, 106, 73, 58, 184, 85]),
    (b'^', [36, 39, 238, 235, 46, 46, 0, 0]),
    (b'/', [0, 83, 19, 246, 252, 19, 98, 0]),
    (b'+', [0, 0, 82, 108, 255, 255, 10, 11]),
    (b'>', [0, 0, 190, 78, 208, 251, 20, 0]),
    (b'<', [0, 0, 79, 188, 250, 210, 0, 20]),
    (b'|', [32, 56, 96, 154, 96, 154, 62, 111]),
    (b'?', [108, 102, 79, 255, 145, 63, 61, 21]),
    (b'r', [0, 0, 231, 237, 255, 5, 83, 29]),
    (b'L', [71, 0, 255, 0, 255, 42, 118, 142]),
    (b'(', [15, 128, 255, 31, 255, 23, 54, 136]),
    (b'c', [0, 0, 204, 185, 255, 54, 69, 134]),
    (b't', [31, 1, 255, 162, 255, 43, 28, 131]),
    (b')', [131, 13, 34, 255, 30, 252, 136, 56]),
    (b'i', [53, 67, 173, 105, 109, 188, 91, 136]),
    (b'v', [0, 0, 173, 164, 255, 255, 39, 39]),
    (b'*', [19, 21, 255, 255, 203, 194, 7, 5]),
    (b'l', [178, 42, 143, 127, 136, 165, 60, 128]),
    (b'J', [77, 121, 12, 255, 69, 255, 142, 64]),
    (b'x', [0, 0, 193, 179, 255, 255, 62, 65]),
    (b'f', [27, 188, 255, 215, 234, 37, 49, 6]),
    (b'Y', [77, 73, 255, 255, 144, 158, 27, 30]),
    (b'u', [0, 0, 164, 161, 255, 255, 115, 103]),
    (b'z', [0, 0, 161, 255, 241, 132, 135, 131]),
    (b'C', [80, 149, 255, 58, 255, 65, 67, 136]),
    (b'w', [0, 0, 225, 219, 255, 255, 64, 63]),
    (b'j', [2, 112, 141, 189, 4, 255, 179, 201]),
    (b'{', [21, 182, 137, 159, 206, 137, 41, 214]),
    (b'}', [179, 28, 152, 143, 128, 213, 212, 47]),
    (b'[', [95, 169, 196, 73, 196, 73, 143, 158]),
    (b']', [150, 117, 40, 230, 40, 230, 144, 160]),
    (b'n', [0, 0, 255, 238, 255, 255, 55, 54]),
    (b'1', [62, 55, 187, 225, 81, 252, 124, 154]),
    (b'a', [0, 0, 185, 231, 255, 255, 121, 97]),
    (b'o', [0, 0, 230, 230, 255, 255, 95, 98]),
    (b'm', [0, 0, 255, 255, 255, 255, 74, 77]),
    (b'k', [95, 0, 255, 195, 255, 255, 55, 69]),
    (b'I', [138, 139, 154, 167, 166, 178, 121, 122]),
    (b'h', [93, 0, 255, 239, 255, 255, 55, 54]),
    (b'#', [35, 63, 255, 255, 255, 255, 55, 37]),
    (b'Z', [148, 168, 49, 255, 255, 66, 150, 150]),
    (b'%', [106, 28, 255, 242, 237, 255, 34, 108]),
    (b'X', [78, 72, 255, 255, 255, 255, 62, 65]),
    (b'd', [0, 91, 229, 255, 255, 255, 111, 105]),
    (b'W', [81, 77, 255, 255, 255, 255, 65, 64]),
    (b'M', [94, 91, 255, 255, 255, 255, 52, 54]),
    (b'b', [94, 0, 255, 242, 255, 255, 131, 92]),
    (b'&', [116, 60, 255, 134, 255, 255, 134, 131]),
    (b'$', [66, 107, 255, 240, 172, 255, 120, 136]),
    (b'p', [0, 0, 255, 241, 255, 255, 255, 92]),
    (b'q', [0, 0, 228, 255, 255, 255, 110, 255]),
    (b'U', [72, 68, 255, 255, 255, 255, 103, 99]),
    (b'0', [100, 99, 255, 255, 255, 255, 93, 92]),
    (b'O', [110, 111, 255, 255, 255, 255, 94, 97]),
    (b'8', [107, 118, 255, 255, 255, 255, 104, 108]),
    (b'@', [73, 89, 255, 255, 255, 255, 165, 126]),
    (b'B', [151, 94, 255, 255, 255, 255, 137, 87]),
    (b'Q', [110, 111, 255, 255, 255, 255, 93, 255]),
];

/// Render an image as ASCII characters: the density ramp in flat areas, and
/// at edges the glyph whose shape best matches the cell's subpixel brightness.
pub fn render_ascii(img: &mut Image, color_mode: ColorMode, backdrop: Backdrop, out: &mut Vec<u8>) {
    flatten(img, backdrop);
    let mut sgr = Sgr::new(color_mode, backdrop.light);
    let ramp = match color_mode {
        ColorMode::Gray => &ASCII_GRAY,
        _ => &ASCII,
    };
    let comp = Compensation::new(ramp, FILL_THIN);

    let rows = img.rows();
    for row in 0..rows {
        for col in 0..img.cols() {
            let sub = img.cell(col, row);
            let (&(ch, ink), pick) = ascii_glyph(&sub, ramp, row * img.cols() + col);
            if color_mode != ColorMode::Gray && ch != b' ' {
                let k = sgr.key(comp.color(&sub, &ink, &pick));
                sgr.set(out, Some(k), DEFAULT);
            }
            out.push(ch);
        }
        sgr.end_line(out);
        newline(out, row, rows);
    }
}

/// The colors of ascii mode's glyphs where color carries the tone: each is
/// compensated for its ink (`gain`), so glyphs of a tone differ only in shape.
pub(crate) struct Compensation<'a, L> {
    fill: &'a [(L, [u8; 8])],
    /// Per fill glyph, once (powf per cell cost ~2%), in 1/256.
    gains: Vec<u32>,
    /// For edges, by ink ratio in 1/64 steps up to 4, in 1/256.
    edge_gains: [u32; 256],
    /// Total coverage of the densest edge glyph.
    dense: u32,
}

impl<'a, L> Compensation<'a, L> {
    /// For glyphs picked from `ramp`, whose `glyphs` and `fill` must both be
    /// sorted by total coverage. Every fill glyph shows its cell as bright as
    /// the densest would, but none is brightened more than one of `thin` ink.
    pub(crate) fn new(ramp: &Ramp<'a, L>, thin: u32) -> Self {
        let densest = |glyphs: &[(L, [u8; 8])]| ink_total(&glyphs[glyphs.len() - 1].1);
        let reference = densest(ramp.fill);
        let fixed = |k: f32| (k * 256.0).round() as u32;
        Compensation {
            fill: ramp.fill,
            gains: ramp
                .fill
                .iter()
                .map(|(_, ink)| fixed(gain(ink, reference, thin)))
                .collect(),
            edge_gains: std::array::from_fn(|i| fixed((i as f32 / 64.0).powf(1.0 / 2.2))),
            dense: densest(ramp.glyphs),
        }
    }

    /// The color of a cell drawn in a (nonblank) glyph of coverage `ink`,
    /// chosen by `pick`.
    pub(crate) fn color(&self, sub: &[Pixel; 8], ink: &[u8; 8], pick: &Pick) -> Rgb {
        match *pick {
            Pick::Fill(t) => brighten_fixed(ink_mean(sub, &self.fill[t].1), self.gains[t]),
            // As bright as a glyph with the shape's own ink would show it, a
            // fully lit cell taking the densest glyph's (as flat cells do the
            // densest fill glyph's), so the tone is in the color, whichever
            // glyph of the shape is drawn.
            Pick::Edge(want) => {
                let r = want * self.dense * 64 / (8 * 255 * ink_total(ink));
                brighten_fixed(ink_mean(sub, ink), self.edge_gains[r.min(255) as usize])
            }
        }
    }
}

/// A glyph's total coverage, its ink.
pub(crate) const fn ink_total(cov: &[u8]) -> u32 {
    let (mut s, mut j, n) = (0, 0, cov.len());
    while j < n {
        s += cov[j] as u32;
        j += 1;
    }
    s
}

/// Glyphs for ASCII mode, each (label, coverage); only the coverage is read,
/// so a label can carry more than the character (svg.rs adds the font
/// weight). Edges are shape-matched against all of `glyphs`; flat areas
/// ("fill") take one of `fill`, which must include a blank.
pub(crate) struct Ramp<'a, L> {
    glyphs: &'a [(L, [u8; 8])],
    fill: &'a [(L, [u8; 8])],
    /// For each mean luminance (0–255), the run of `fill` glyphs (start,
    /// length) a flat cell picks from: those within the spread of the tone
    /// curve's coverage, else the nearest; and the nearest, which sets the
    /// cell's color whichever is picked. Coverage is on a scale where white
    /// is the densest fill glyph. Coverage steps are uneven, so indexing by
    /// luminance would not be; searching per cell made ascii mode ~25%
    /// slower.
    flat: [(u16, u16, u16); 256],
    /// Where color carries tone (a `floor`), the floor's luminance: below
    /// it a subpixel counts as background, and an edge cell's mean from it
    /// up is matched on shape alone. Below, luminance is matched as
    /// coverage, so faint antialiasing stays blank (amplified, it drew '`'
    /// above every letter). Else 256: luminance is the coverage, as coverage
    /// is the tone, and every split cell is an edge.
    dark: u32,
    /// Whether glyphs of an edge's shape may vary (with a `spread`).
    vary: bool,
}

impl<'a, L> Ramp<'a, L> {
    /// With `lift`, fill coverage follows √luminance rather than luminance:
    /// the glyph's color already carries the cell's tone, so coverage in
    /// proportion to it darkened midtones twice over. A `spread` (percent of
    /// the curve's coverage) lets a flat cell take any fill glyph that
    /// close, so an area is not one glyph repeated; it needs `fill` sorted
    /// by total coverage. With none, the nearest alone, in any order
    /// (svg.rs's ramp is sorted before rounding, so its totals dip by a
    /// unit or two in places). A `floor` (luminance, percent) keeps coverage,
    /// from that luminance up, at or above that percent of the densest's.
    pub(crate) const fn new(
        glyphs: &'a [(L, [u8; 8])],
        fill: &'a [(L, [u8; 8])],
        lift: bool,
        spread: u64,
        floor: (usize, u64),
    ) -> Self {
        assert!(spread == 0 || glyphs.len() <= MAX_VARY);
        let mut dense = 0;
        let mut i = 0;
        while i < fill.len() {
            let c = ink_total(&fill[i].1) as u64;
            if c > dense {
                dense = c;
            }
            i += 1;
        }
        let mut flat = [(0, 1, 0); 256];
        let mut v = 0;
        while v < 256 {
            // Coverage and target both scaled by 256.
            let mut t = if lift {
                (dense * dense * v as u64 * 65536 / 255).isqrt()
            } else {
                dense * v as u64 * 256 / 255
            };
            let least = dense * 256 * floor.1 / 100;
            if v >= floor.0 && t < least {
                t = least;
            }
            let (mut best, mut start, mut len) = (u64::MAX, 0, 0);
            i = 0;
            while i < fill.len() {
                let d = (ink_total(&fill[i].1) as u64 * 256).abs_diff(t);
                if d < best {
                    best = d;
                    (flat[v].0, flat[v].2) = (i as u16, i as u16);
                }
                if spread > 0 && t > 0 && d * 100 <= t * spread {
                    if len == 0 {
                        start = i;
                    }
                    len += 1;
                }
                i += 1;
            }
            if len > 0 {
                (flat[v].0, flat[v].1) = (start as u16, len as u16);
            }
            v += 1;
        }
        Ramp {
            glyphs,
            fill,
            flat,
            dark: if floor.1 > 0 { floor.0 as u32 } else { 256 },
            vary: spread > 0,
        }
    }
}

/// Fill glyphs, for flat areas, generated by `build/fill.py`: every
/// printable ASCII glyph whose ink spreads evenly over the cell (variation
/// over a 4×8 grid at most 1.35 of its mean, measured in Menlo, SF Mono and
/// Monaco and averaged), leaving out narrow ones (side-to-side variation
/// over 0.5), whose empty sides tile into stripes (| ! i l). Nothing is even
/// below ~8% ink, so the darkest steps are dots. Many glyphs at each tone
/// keep an area from reading as one repeated glyph. Coverage as `GLYPHS`
/// measures it, but unclipped (largest subpixel 255), so totals stay in
/// proportion to real ink: clipped, g out-inked @. Real ink in a cell runs
/// from 3% (.) to 26% (N). By total coverage, as `Ramp`'s spread requires.
pub(crate) const FILL: [Glyph; 52] = [
    (b' ', [0, 0, 0, 0, 0, 0, 0, 0]),
    (b'.', [0, 0, 0, 0, 45, 33, 18, 14]),
    (b':', [0, 0, 62, 48, 41, 31, 18, 14]),
    (b'=', [0, 0, 60, 60, 113, 113, 0, 0]),
    (b'c', [0, 0, 92, 89, 143, 34, 26, 51]),
    (b'*', [6, 6, 124, 122, 89, 88, 2, 2]),
    (b'u', [0, 0, 63, 68, 125, 147, 46, 33]),
    (b'n', [0, 0, 117, 109, 120, 107, 16, 15]),
    (b'Y', [33, 32, 139, 133, 72, 72, 10, 10]),
    (b'y', [0, 0, 77, 74, 122, 123, 114, 29]),
    (b'C', [34, 65, 151, 37, 152, 43, 28, 57]),
    (b'o', [0, 0, 106, 106, 141, 141, 37, 37]),
    (b'k', [36, 0, 123, 84, 166, 123, 16, 21]),
    (b'h', [36, 0, 168, 108, 120, 107, 16, 15]),
    (b'2', [56, 47, 35, 145, 128, 71, 45, 45]),
    (b'e', [0, 0, 95, 101, 183, 121, 33, 49]),
    (b'V', [31, 31, 138, 133, 123, 119, 12, 12]),
    (b'3', [59, 44, 61, 153, 42, 157, 55, 36]),
    (b'a', [0, 0, 78, 102, 149, 193, 50, 35]),
    (b'w', [0, 0, 102, 101, 191, 192, 20, 20]),
    (b'Z', [71, 75, 29, 148, 160, 50, 46, 50]),
    (b'X', [33, 32, 132, 125, 135, 142, 20, 20]),
    (b'S', [47, 57, 170, 55, 48, 171, 52, 42]),
    (b'p', [0, 0, 112, 111, 134, 138, 113, 37]),
    (b'd', [0, 33, 102, 154, 141, 142, 44, 32]),
    (b'P', [65, 45, 145, 162, 168, 50, 18, 0]),
    (b'b', [33, 0, 157, 113, 134, 142, 42, 37]),
    (b'q', [0, 0, 102, 115, 141, 152, 43, 115]),
    (b'5', [63, 62, 166, 83, 52, 156, 55, 34]),
    (b'A', [19, 19, 124, 128, 173, 177, 18, 18]),
    (b'E', [64, 69, 179, 70, 167, 49, 40, 44]),
    (b'K', [30, 32, 187, 103, 163, 143, 18, 22]),
    (b'6', [26, 48, 171, 81, 155, 140, 37, 42]),
    (b'G', [37, 61, 151, 43, 152, 173, 30, 55]),
    (b'9', [50, 44, 136, 159, 84, 170, 42, 17]),
    (b'm', [0, 0, 157, 139, 179, 179, 24, 24]),
    (b'%', [44, 11, 200, 103, 101, 199, 10, 39]),
    (b'$', [24, 39, 176, 104, 81, 210, 41, 48]),
    (b'#', [16, 27, 153, 173, 173, 152, 19, 12]),
    (b'g', [0, 0, 104, 109, 146, 144, 113, 133]),
    (b'O', [47, 47, 147, 147, 145, 145, 38, 38]),
    (b'D', [71, 29, 142, 153, 152, 157, 45, 19]),
    (b'&', [54, 26, 167, 57, 168, 216, 54, 45]),
    (b'8', [46, 49, 151, 147, 155, 163, 44, 44]),
    (b'R', [71, 39, 168, 156, 179, 150, 20, 22]),
    (b'@', [29, 39, 153, 171, 166, 148, 64, 51]),
    (b'B', [69, 42, 172, 157, 156, 169, 43, 29]),
    (b'Q', [47, 47, 146, 145, 145, 163, 38, 113]),
    (b'M', [39, 38, 211, 208, 164, 166, 15, 16]),
    (b'W', [32, 32, 191, 188, 192, 197, 19, 19]),
    (b'0', [44, 44, 148, 209, 205, 147, 38, 38]),
    (b'N', [42, 30, 255, 138, 157, 234, 20, 23]),
];

/// The terminal's ramp: a flat cell takes any fill glyph within 10% of its
/// tone's coverage (compensation evens out the rest). Few light glyphs are
/// even enough for fill, so dark areas would be nearly all '=' and 'c'; as
/// color carries their tone, they take the midtones' letters instead, down to
/// the darkest, which fade out in dots.
const ASCII: Ramp<u8> = Ramp::new(&GLYPHS, &FILL, true, SPREAD, FLOOR);

/// Without color, coverage is the only tone, so it follows the whole curve.
const ASCII_GRAY: Ramp<u8> = Ramp::new(&GLYPHS, &FILL, true, SPREAD, (0, 0));

/// `ASCII`'s spread and floor, which SVG's `--strong` shares.
pub(crate) const SPREAD: u64 = 10;
pub(crate) const FLOOR: (usize, u64) = (25, 60);

/// `Compensation`'s `thin`: the ink of `c`, the lightest fill letter, as the
/// darkest dots, fully brightened, glowed.
const FILL_THIN: u32 = {
    let mut i = 0;
    while FILL[i].0 != b'c' {
        i += 1;
    }
    ink_total(&FILL[i].1)
};

/// How `ascii_glyph` chose a cell's glyph, which sets its color.
pub(crate) enum Pick {
    /// A flat cell: the fill glyph (index) its color is taken under, the
    /// tone's nearest whichever is picked, so neighbors of one tone share a
    /// color (per glyph, nearly every cell changed color, and output grew
    /// by two thirds).
    Fill(usize),
    /// An edge: the total coverage the cell asked for.
    Edge(u32),
}

/// ASCII mode's glyph for a cell, from a density `ramp`, and how it was
/// chosen. `at` (the cell's index) picks among glyphs of the same tone or
/// shape, by a hash, so output stays deterministic.
pub(crate) fn ascii_glyph<'a, L>(
    sub: &[Pixel; 8],
    ramp: &Ramp<'a, L>,
    at: usize,
) -> (&'a (L, [u8; 8]), Pick) {
    let lum = sub.map(|p| lum1000(p.rgb()));
    let mean = (lum.iter().sum::<u32>() + 4000) / 8000;
    // An edge is a cell the dark-background fit splits in two, part of it
    // background (below `dark`). A cell lit throughout is fill, its color
    // blending its colors: no glyph shape shows a boundary between two lit
    // colors in one color, and they drew as ',' '_' between letters.
    let background = lum.iter().any(|&l| l < ramp.dark * 1000);
    if background && !matches!(lit_mask(sub, 0), 0 | 0xff) {
        // Edges get the glyph whose shape best matches the cell. On shape
        // alone, its brightest subpixel taken as full coverage, where color
        // carries the tone: matching luminance as coverage drew dim edges
        // as thin glyphs (',' 'u') in a dim color, darkened twice over.
        let max = *lum.iter().max().unwrap();
        let target = lum.map(|l| match mean >= ramp.dark {
            true => (l * 255 / max) as i32,
            false => (l / 1000) as i32,
        });
        let err = |cov: &[u8; 8]| {
            (0..8)
                .map(|i| (target[i] - cov[i] as i32).pow(2))
                .sum::<i32>()
        };
        let want = target.iter().sum::<i32>() as u32;
        if !ramp.vary {
            let best = ramp.glyphs.iter().min_by_key(|(_, cov)| err(cov)).unwrap();
            return (best, Pick::Edge(want));
        }
        // Any glyph matching nearly as well may be drawn: at 2×4, u o a w x
        // are all "top quarter empty", and a straight edge was otherwise one
        // glyph repeated. "Nearly" is in proportion to the best's ink (a
        // sixteenth), as a difference is seen relative to the ink there: by
        // error alone, a blank and a faint '`' tied, and '`' spread over
        // every faint edge; at an eighth, ascenders and '$' '@' broke up the
        // tops of letters.
        let mut errs = [0; MAX_VARY];
        let mut best = 0;
        for (i, (_, cov)) in ramp.glyphs.iter().enumerate() {
            errs[i] = err(cov);
            if errs[i] < errs[best] {
                best = i;
            }
        }
        let ink = ink_total(&ramp.glyphs[best].1) as i32;
        let limit = errs[best] + ink * ink / 256;
        let near = &errs[..ramp.glyphs.len()];
        let n = near.iter().filter(|&&e| e <= limit).count() as u32;
        let k = (hash(at) % n) as usize;
        let i = (0..near.len())
            .filter(|&i| near[i] <= limit)
            .nth(k)
            .unwrap();
        (&ramp.glyphs[i], Pick::Edge(want))
    } else {
        // Flat areas use the density ramp on the cell's mean luminance.
        let (start, len, tone) = ramp.flat[mean as usize];
        let g = &ramp.fill[start as usize + (hash(at) % len as u32) as usize];
        (g, Pick::Fill(tone as usize))
    }
}

/// The most glyphs a ramp that varies its edges may have: their errors are
/// kept on the stack (scoring each glyph several times cost ~2%).
const MAX_VARY: usize = 128;

/// An integer hash (lowbias32) of a cell's index, so neighbors' picks look
/// unrelated.
fn hash(at: usize) -> u32 {
    let mut h = at as u32;
    h ^= h >> 16;
    h = h.wrapping_mul(0x7feb352d);
    h ^= h >> 15;
    h = h.wrapping_mul(0x846ca68b);
    h ^= h >> 16;
    h
}

/// The cell's color under a glyph's ink, weighting subpixels by coverage:
/// a cell's 2×4 subpixels, or a full-width cell's 4×4. The glyph must have
/// some ink.
pub(crate) fn ink_mean(sub: &[Pixel], ink: &[u8]) -> Rgb {
    let w = ink_total(ink);
    let avg = |f: fn(&Pixel) -> u8| {
        let s: u32 = sub
            .iter()
            .zip(ink)
            .map(|(p, &c)| f(p) as u32 * c as u32)
            .sum();
        ((s + w / 2) / w) as u8
    };
    Rgb {
        r: avg(|p| p.r),
        g: avg(|p| p.g),
        b: avg(|p| p.b),
    }
}

/// A full-width cell's 4×4 subpixels, row by row: cell `a` beside cell `b`.
pub(crate) fn wide_cell(a: &[Pixel; 8], b: &[Pixel; 8]) -> [Pixel; 16] {
    std::array::from_fn(|i| {
        let (row, x) = (i / 4, i % 4);
        if x < 2 {
            a[row * 2 + x]
        } else {
            b[row * 2 + x - 2]
        }
    })
}

/// Mean color of all of `sub`'s subpixels (of one cell or two).
pub(crate) fn mean_all(sub: &[Pixel]) -> Rgb {
    ink_mean(sub, &[1; 16][..sub.len()])
}

/// Total ink of an average and of the thinnest lowercase letter in `table`:
/// text is shown as bright as an average letter would be in the cell's
/// color, but no glyph is brightened more than the thinnest letter.
const fn letter_inks(table: &[Glyph]) -> (u32, u32) {
    let (mut sum, mut n, mut thin, mut i) = (0, 0, u32::MAX, 0);
    while i < table.len() {
        if table[i].0.is_ascii_lowercase() {
            let ink = ink_total(&table[i].1);
            sum += ink;
            if ink < thin {
                thin = ink;
            }
            n += 1;
        }
        i += 1;
    }
    (sum / n, thin)
}

const LETTER_INKS: (u32, u32) = letter_inks(&GLYPHS);

/// How much to `brighten` a glyph with `ink`, so it looks as bright as one
/// with `ref_ink` would: thin glyphs are brightened and heavy ones dimmed.
/// The light is scaled, not the encoded value: with display gamma 2.2,
/// scaling a value by k scales its light by k^2.2, so a '.' (a fifth of a
/// letter's ink) scaled by 5 gave off about 7× a letter's light. A glyph is
/// taken to have at least `thin` ink (the thinnest letter's), as even
/// light-matched, small punctuation stood out brighter than the letters
/// around it.
pub(crate) fn gain(ink: &[u8], ref_ink: u32, thin: u32) -> f32 {
    let cov = ink_total(ink).max(thin);
    (ref_ink as f32 / cov as f32).powf(1.0 / 2.2)
}

/// Scale `c` by `k`, or only until its largest channel reaches 255, so the
/// hue is kept. On a light background `c` is inverted (`flatten`), so this
/// darkens the ink drawn.
pub(crate) fn brighten(c: Rgb, k: f32) -> Rgb {
    let max = c.r.max(c.g).max(c.b) as f32;
    let k = k.min(255.0 / max);
    // Saturating: max · k is 255 at most, up to float error.
    let s = |v: u8| (v as f32 * k).round() as u8;
    Rgb {
        r: s(c.r),
        g: s(c.g),
        b: s(c.b),
    }
}

/// `brighten` in integers, by `k`/256: per fill cell, the float version
/// cost ~4% of an ascii run. Only the rare capped case divides.
fn brighten_fixed(c: Rgb, k: u32) -> Rgb {
    let max = c.r.max(c.g).max(c.b) as u32;
    let s = |v: u8| {
        if max * k <= 255 << 8 {
            ((v as u32 * k + 128) >> 8) as u8
        } else {
            ((v as u32 * 255 + max / 2) / max) as u8
        }
    };
    Rgb {
        r: s(c.r),
        g: s(c.g),
        b: s(c.b),
    }
}

/// Render an image as the given text: each cell that ASCII mode would not
/// leave blank takes the next character (`Text::place`, in the text's own
/// direction), colored by the image under its ink and brightness-compensated
/// for its coverage. The terminal draws italics upright, and vertical text's
/// punctuation in its vertical presentation forms.
pub fn render_text(
    img: &mut Image,
    color_mode: ColorMode,
    backdrop: Backdrop,
    text: &Text,
    out: &mut Vec<u8>,
) {
    flatten(img, backdrop);
    let mut sgr = Sgr::new(color_mode, backdrop.light);
    let (cols, rows) = (img.cols(), img.rows());
    let sub = |col, row| img.cell(col, row);
    let lit: Vec<bool> = (0..rows * cols)
        .map(|i| ascii_glyph(&sub(i % cols, i / cols), &ASCII, i).0.0 != b' ')
        .collect();
    // Each measured glyph's ink and its compensation, by character: found and
    // worked out once, not per cell.
    let mut measured = [None; 128];
    for (g, ink) in &GLYPHS {
        measured[*g as usize] = Some((ink, gain(ink, LETTER_INKS.0, LETTER_INKS.1)));
    }
    // What each cell shows, as laid out; None for unlit cells and the second
    // cell of a full-width character.
    let mut grid: Vec<Option<Placed>> = vec![None; rows * cols];
    text.place(
        cols,
        rows,
        |c, r| lit[r * cols + c],
        |p| {
            grid[p.row * cols + p.col] = Some(p);
        },
    );

    for row in 0..rows {
        let mut col = 0;
        while col < cols {
            let Some(p) = grid[row * cols + col] else {
                out.push(b' ');
                col += 1;
                continue;
            };
            col += 1 + p.is_wide() as usize;
            if p.is_space() {
                out.extend_from_slice(&b"  "[..1 + p.is_wide() as usize]);
                continue;
            }
            if color_mode != ColorMode::Gray {
                let s = sub(p.col, row);
                let c = if p.is_wide() {
                    // No measured coverage: the plain mean of both cells.
                    mean_all(&wide_cell(&s, &sub(p.col + 1, row)))
                } else {
                    // Glyphs not in the measured table get the plain cell
                    // mean, unscaled: about right for a letter, as the
                    // average letter's ink is.
                    match measured.get(p.ch as usize).copied().flatten() {
                        Some((ink, k)) => brighten(ink_mean(&s, ink), k),
                        None => mean(&s, 0xff),
                    }
                };
                let k = sgr.key(c);
                sgr.set(out, Some(k), DEFAULT);
            }
            let ch = if text.is_vertical() {
                vertical_form(p.ch)
            } else {
                p.ch
            };
            push_char(out, ch);
        }
        sgr.end_line(out);
        newline(out, row, rows);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::color_dist;

    fn px(r: u8, g: u8, b: u8, a: u8) -> Pixel {
        Pixel { r, g, b, a }
    }

    /// Build a `cols`×1-cell image from per-cell subpixel patterns: `#` is
    /// `on`, `.` is `off`, read row by row (2 wide, 4 tall).
    fn cells(patterns: &[&str], on: Pixel, off: Pixel) -> Vec<Pixel> {
        let w = patterns.len() * 2;
        let mut v = vec![off; w * 4];
        for (c, pat) in patterns.iter().enumerate() {
            for (i, ch) in pat.chars().enumerate() {
                if ch == '#' {
                    v[(i / 2) * w + c * 2 + i % 2] = on;
                }
            }
        }
        v
    }

    const DARK: Backdrop = Backdrop {
        bg: None,
        light: false,
    };
    const LIGHT: Backdrop = Backdrop {
        bg: None,
        light: true,
    };

    /// A `cols`×1-cell image of `pixels`.
    fn image(pixels: &[Pixel], cols: usize) -> Image {
        Image {
            pixels: pixels.to_vec(),
            width: cols * 2,
            height: 4,
        }
    }

    fn block_on(pixels: &[Pixel], cols: usize, backdrop: Backdrop) -> String {
        let mut out = Vec::new();
        render_block(
            &mut image(pixels, cols),
            ColorMode::True,
            backdrop,
            &mut out,
        );
        String::from_utf8(out).unwrap()
    }

    fn block(pixels: &[Pixel], cols: usize) -> String {
        block_on(pixels, cols, DARK)
    }

    fn invert(pixels: &[Pixel]) -> Vec<Pixel> {
        pixels
            .iter()
            .map(|&p| Pixel {
                a: p.a,
                ..Pixel::opaque(p.rgb().inverted())
            })
            .collect()
    }

    const RED: Pixel = Pixel {
        r: 255,
        g: 0,
        b: 0,
        a: 255,
    };
    const BLUE: Pixel = Pixel {
        r: 0,
        g: 0,
        b: 255,
        a: 255,
    };
    const CLEAR: Pixel = Pixel {
        r: 0,
        g: 0,
        b: 0,
        a: 0,
    };

    #[test]
    fn dec_table() {
        for v in [0u8, 7, 10, 99, 100, 255] {
            let mut out = Vec::new();
            push_dec(&mut out, v);
            assert_eq!(out, v.to_string().as_bytes());
        }
    }

    #[test]
    fn block_half_combines_fg_and_bg() {
        let s = block(&cells(&["####...."], RED, BLUE), 1);
        assert_eq!(s, "\x1b[38;2;255;0;0;48;2;0;0;255m▀\x1b[0m");
    }

    #[test]
    fn block_uniform_cell_uses_bg_space() {
        let s = block(&cells(&["########"], RED, BLUE), 1);
        assert_eq!(s, "\x1b[48;2;255;0;0m \x1b[0m");
    }

    #[test]
    fn block_fits_every_shape() {
        // Each pattern is one SHAPES mask; the matching glyph must be chosen
        // (or its complement with colors swapped).
        for (pat, g1, g0) in [
            ("#.#.#.#.", '▌', '▐'),
            ("#.#.....", '▘', '▟'),
            (".#.#....", '▝', '▙'),
            ("....#.#.", '▖', '▜'),
            (".....#.#", '▗', '▛'),
            ("#.#..#.#", '▚', '▞'),
        ] {
            let s = block(&cells(&[pat], RED, BLUE), 1);
            assert!(s.contains(g1) || s.contains(g0), "{pat}: {s:?}");
        }
    }

    #[test]
    fn expanded_distances_are_color_dist() {
        // `Sum::dist` and `closer_than_black` against `color_dist` itself.
        for seed in 0..500u32 {
            let v = |i: u32| (hash((seed * 32 + i) as usize) >> 8) as u8;
            let sub: [Pixel; 8] = std::array::from_fn(|i| {
                let i = i as u32 * 3;
                px(v(i), v(i + 1), v(i + 2), 255)
            });
            let (mask, c) = (v(24), px(v(25), v(26), v(27), 255).rgb());
            let on = |i: usize| mask >> i & 1 == 1;
            let dist = |c| -> i32 {
                let lit = (0..8).filter(|&i| on(i));
                lit.map(|i| color_dist(sub[i].rgb(), c) as i32).sum()
            };
            let sum = Sum::of(&sub, mask);
            assert_eq!(sum.dist(c), dist(c) - dist(Rgb::BLACK));
            let closer = closer_than_black(&sub, c);
            for (i, p) in sub.iter().enumerate() {
                let want = color_dist(p.rgb(), c) < color_dist(p.rgb(), Rgb::BLACK);
                assert_eq!(closer >> i & 1 == 1, want);
            }
        }
    }

    #[test]
    fn block_picks_glyph_with_fewer_changes() {
        // Second cell is the first flipped: ▄ reuses both colors.
        let s = block(&cells(&["####....", "....####"], RED, BLUE), 2);
        assert_eq!(s, "\x1b[38;2;255;0;0;48;2;0;0;255m▀▄\x1b[0m");
    }

    #[test]
    fn block_transparent() {
        assert_eq!(block(&cells(&["........"], RED, CLEAR), 1), " ");
        let s = block(&cells(&["....####"], RED, CLEAR), 1);
        assert_eq!(s, "\x1b[38;2;255;0;0m▄\x1b[0m");
        let s = block(&cells(&["#.#....."], RED, CLEAR), 1);
        assert_eq!(s, "\x1b[38;2;255;0;0m▘\x1b[0m");
    }

    #[test]
    fn block_translucent_fades_toward_dark() {
        // A translucent edge is antialiased against the assumed-dark terminal.
        let s = block(&cells(&["####...."], px(255, 0, 0, 191), CLEAR), 1);
        assert_eq!(s, "\x1b[38;2;191;0;0m▀\x1b[0m");
    }

    #[test]
    fn block_translucent_fades_toward_light() {
        // With --light, the same edge is antialiased against white instead.
        let s = block_on(&cells(&["####...."], px(255, 0, 0, 191), CLEAR), 1, LIGHT);
        assert_eq!(s, "\x1b[38;2;255;64;64m▀\x1b[0m");
    }

    fn braille_on(pixels: &[Pixel], cols: usize, backdrop: Backdrop) -> String {
        let mut out = Vec::new();
        let mut img = image(pixels, cols);
        render_braille(&mut img, ColorMode::True, 40, backdrop, &mut out);
        String::from_utf8(out).unwrap()
    }

    fn braille(pixels: &[Pixel], cols: usize) -> String {
        braille_on(pixels, cols, DARK)
    }

    #[test]
    fn braille_light_inks_dark_dots() {
        // On a light background dark pixels are the ink, in their own color,
        // and white is left as blank paper.
        let ink = px(40, 40, 90, 255);
        let white = px(255, 255, 255, 255);
        let s = braille_on(&cells(&["########", "........"], ink, white), 2, LIGHT);
        assert_eq!(s, "\x1b[38;2;40;40;90m\u{28ff}\u{2800}\x1b[0m");
        // Transparency is paper too.
        let s = braille_on(&cells(&["#.#.#.#."], ink, CLEAR), 1, LIGHT);
        assert_eq!(s, "\x1b[38;2;40;40;90m\u{2847}\x1b[0m");
    }

    #[test]
    fn light_is_dark_logic_on_the_inverse() {
        // A light-background render picks exactly the glyphs a dark one picks
        // for the inverted image, in the inverted colors, translucent
        // pixels included.
        let img: Vec<Pixel> = (0..6 * 2 * 4)
            .map(|i| {
                let v = (i * 37 % 256) as u8;
                px(v, v / 2 + 60, 255 - v, [255, 200, 90][i % 3])
            })
            .collect();
        let glyphs = |s: String| -> String {
            let mut v = Vec::new();
            let mut esc = false;
            for c in s.chars() {
                match c {
                    '\x1b' => esc = true,
                    'm' if esc => esc = false,
                    _ if !esc => v.push(c),
                    _ => {}
                }
            }
            v.into_iter().collect()
        };
        assert_eq!(
            glyphs(braille_on(&img, 6, LIGHT)),
            glyphs(braille(&invert(&img), 6))
        );
        assert_eq!(ascii_on(&img, 6, LIGHT), ascii_on(&invert(&img), 6, DARK));
    }

    #[test]
    fn braille_full_and_empty() {
        let white = px(255, 255, 255, 255);
        let black = px(0, 0, 0, 255);
        let s = braille(&cells(&["########", "........"], white, black), 2);
        assert_eq!(s, "\x1b[38;2;255;255;255m\u{28ff}\u{2800}\x1b[0m");
    }

    #[test]
    fn braille_dark_side_of_edge_stays_unlit() {
        // Navy text on white: navy is above the global threshold, but black
        // represents it better than the cell color, so it stays unlit.
        let s = braille(
            &cells(&[".#.#.#.#"], px(255, 255, 255, 255), px(40, 40, 90, 255)),
            1,
        );
        assert_eq!(s, "\x1b[38;2;255;255;255m\u{28b8}\x1b[0m");
    }

    #[test]
    fn braille_bright_neighbors_stay_lit() {
        // Blue beside white is not "dark": lighting both beats a black hole.
        let s = braille(
            &cells(&[".#.#.#.#"], px(255, 255, 255, 255), px(51, 85, 255, 255)),
            1,
        );
        assert!(s.contains('\u{28ff}'), "{s:?}");
    }

    fn ascii_on(pixels: &[Pixel], cols: usize, backdrop: Backdrop) -> Vec<u8> {
        let mut out = Vec::new();
        render_ascii(
            &mut image(pixels, cols),
            ColorMode::Gray,
            backdrop,
            &mut out,
        );
        out
    }

    fn ascii(pixels: &[Pixel], cols: usize) -> Vec<u8> {
        ascii_on(pixels, cols, DARK)
    }

    #[test]
    fn ascii_light_is_space_and_dark_is_dense() {
        let white = px(255, 255, 255, 255);
        let black = px(0, 0, 0, 255);
        let out = ascii_on(&cells(&["........", "########"], black, white), 2, LIGHT);
        assert_eq!(out[0], b' ');
        let (_, cov) = GLYPHS.iter().find(|(c, _)| *c == out[1]).unwrap();
        let mean = ink_total(cov) / 8;
        assert!(mean > 160, "{} has mean coverage {mean}", out[1] as char);
        // Ink only in the bottom row still reads as an underscore.
        assert_eq!(
            ascii_on(&cells(&["......##"], black, white), 1, LIGHT),
            b"_"
        );
    }

    #[test]
    fn ascii_dark_is_space_and_bright_is_dense() {
        let white = px(255, 255, 255, 255);
        let black = px(0, 0, 0, 255);
        let out = ascii(&cells(&["........", "########"], white, black), 2);
        assert_eq!(out[0], b' ');
        let (_, cov) = GLYPHS.iter().find(|(c, _)| *c == out[1]).unwrap();
        let mean = ink_total(cov) / 8;
        assert!(mean > 160, "{} has mean coverage {mean}", out[1] as char);
    }

    #[test]
    fn ascii_flat_tone_never_reverses() {
        // Each level's run of fill glyphs starts and ends no lighter than
        // the last level's; black is blank and white the densest.
        for runs in [ASCII.flat, ASCII_GRAY.flat] {
            assert!(runs.windows(2).all(|w| {
                let ((s0, n0, t0), (s1, n1, t1)) = (w[0], w[1]);
                s0 <= s1 && s0 + n0 <= s1 + n1 && t0 <= t1
            }));
            assert_eq!(runs[0], (0, 1, 0));
            assert_eq!(runs[255].0 + runs[255].1, FILL.len() as u16);
        }
    }

    #[test]
    fn ascii_flat_area_varies_its_glyphs() {
        let gray = px(128, 128, 128, 255);
        let out = ascii(&[gray; 2 * 4 * 40], 40);
        let mut seen: Vec<u8> = out.clone();
        seen.sort();
        seen.dedup();
        assert!(seen.len() > 3, "{}", String::from_utf8_lossy(&out));
        assert_eq!(out, ascii(&[gray; 2 * 4 * 40], 40), "deterministic");
        // In color, so do dark areas, down to the dots.
        assert!(ASCII.flat[25..].iter().all(|&(_, n, _)| n > 3));
    }

    #[test]
    fn ascii_matches_shape() {
        let white = px(255, 255, 255, 255);
        let black = px(0, 0, 0, 255);
        // Ink only in the bottom row reads as an underscore.
        assert_eq!(ascii(&cells(&["......##"], white, black), 1), b"_");
    }

    /// A one-row image drawn with `text`.
    fn drawn(pixels: &[Pixel], cols: usize, color: ColorMode, bd: Backdrop, text: &Text) -> String {
        let mut out = Vec::new();
        render_text(&mut image(pixels, cols), color, bd, text, &mut out);
        String::from_utf8(out).unwrap()
    }

    fn text_on(pixels: &[Pixel], cols: usize, color: ColorMode, bd: Backdrop, s: &str) -> String {
        drawn(pixels, cols, color, bd, &Text::raw(s, false))
    }

    fn text(pixels: &[Pixel], cols: usize, color: ColorMode, s: &str) -> String {
        text_on(pixels, cols, color, DARK, s)
    }

    #[test]
    fn vertical_text_runs_from_the_right_in_vertical_forms() {
        let white = px(255, 255, 255, 255);
        let img = cells(&["########"; 6], white, CLEAR);
        // One row: squares from the right, so the text reads right to left;
        // 「」 and 、 in their vertical presentation forms.
        let t = Text::raw("「一、」", true);
        assert_eq!(drawn(&img, 6, ColorMode::Gray, DARK, &t), "︑一﹁");
    }

    #[test]
    fn text_puts_wide_characters_in_two_lit_cells() {
        let white = px(255, 255, 255, 255);
        let black = px(0, 0, 0, 255);
        let (lit, dark) = ("########", "........");
        // 親 takes two cells, a one; then the joining space, and at the row's
        // last cell 親 has no room, so the cell is a space.
        let img = cells(&[lit; 5], white, black);
        assert_eq!(text(&img, 5, ColorMode::Gray, "親a "), "親a  ");
        // A lit cell beside a dark one can't take it either; the text waits.
        let img = cells(&[lit, dark, lit, lit], white, black);
        assert_eq!(text(&img, 4, ColorMode::Gray, "親"), "  親");
        // A full-width space is two plain spaces.
        let img = cells(&[lit; 6], white, black);
        assert_eq!(text(&img, 6, ColorMode::Gray, "一\u{3000}二"), "一  二");
        // In color, the two cells' mean.
        let img = cells(&[lit, lit], px(100, 0, 200, 255), black);
        assert_eq!(
            text(&img, 2, ColorMode::True, "親"),
            "\x1b[38;2;100;0;200m親\x1b[0m"
        );
    }

    #[test]
    fn text_light_compensates_with_darker_ink() {
        // On paper a thin glyph needs darker ink than a heavy one to read as
        // the same gray, and a black cell is capped at black.
        let gray = cells(&["########"], px(100, 100, 100, 255), CLEAR);
        let thin = text_on(&gray, 1, ColorMode::True, LIGHT, "i");
        let heavy = text_on(&gray, 1, ColorMode::True, LIGHT, "@");
        let level = |s: &str| s[7..].split(';').next().unwrap().parse::<u32>().unwrap();
        assert!(
            level(&thin) < 100 && level(&heavy) > 100,
            "{thin:?} {heavy:?}"
        );

        let black = cells(&["########"], px(0, 0, 0, 255), CLEAR);
        assert_eq!(
            text_on(&black, 1, ColorMode::True, LIGHT, "."),
            "\x1b[38;2;0;0;0m.\x1b[0m"
        );
    }

    #[test]
    fn text_advances_only_in_lit_cells_and_repeats() {
        let white = px(255, 255, 255, 255);
        let black = px(0, 0, 0, 255);
        let lit = "########";
        let dark = "........";
        let img = cells(&[lit, dark, lit, lit, dark, lit], white, black);
        // Lit cells take a, b, the joining space, then the text repeats.
        assert_eq!(text(&img, 6, ColorMode::Gray, "ab "), "a b  a");
    }

    #[test]
    fn text_compensates_coverage() {
        // On the same gray, a thin glyph is drawn brighter than a heavy one,
        // and a bright cell is capped at full white rather than wrapping.
        let gray = cells(&["########"], px(100, 100, 100, 255), px(0, 0, 0, 255));
        let thin = text(&gray, 1, ColorMode::True, "i");
        let heavy = text(&gray, 1, ColorMode::True, "@");
        let level = |s: &str| s[7..].split(';').next().unwrap().parse::<u32>().unwrap();
        assert!(
            level(&thin) > 100 && level(&heavy) < 100,
            "{thin:?} {heavy:?}"
        );
        // Punctuation is brightened no more than the thinnest letter.
        let (_, thin_ink) = LETTER_INKS;
        let thinnest = GLYPHS
            .iter()
            .find(|(g, ink)| g.is_ascii_lowercase() && ink_total(ink) == thin_ink)
            .unwrap()
            .0 as char;
        let dot = text(&gray, 1, ColorMode::True, ".");
        let letter = text(&gray, 1, ColorMode::True, &thinnest.to_string());
        assert_eq!(level(&dot), level(&letter), "{dot:?} {letter:?}");
        assert!(level(&dot) > 100, "{dot:?}");

        let white = cells(&["########"], px(255, 255, 255, 255), px(0, 0, 0, 255));
        assert_eq!(
            text(&white, 1, ColorMode::True, "."),
            "\x1b[38;2;255;255;255m.\x1b[0m"
        );
    }
}

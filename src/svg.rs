//! SVG output (cargo feature `svg`): ascii, `--text` and braille drawn as
//! vector shapes, with glyph outlines and coverage from the Recursive font
//! (`recursive.rs`). The glyph and dot decisions are the terminal modes'
//! own; only the drawing differs.
//!
//! Each cell is 1×2 user units. Every shape used is defined once in
//! `<defs>`, scaled to the cell, and each drawn cell is a `<use>` of it in
//! its color, so output grows by one short element per non-blank cell.
//!
//! Glyphs come in several weights (`recursive::WEIGHTS`), merged into one
//! ramp: the density ramp and shape matching pick the weight along with the
//! glyph, so dark (on paper) areas get heavy strokes and light ones regular.
//! `--strong` keeps only the heaviest weight, so tone is in shape and color.
//! `--text` italics use Recursive's true italics, and full-width characters
//! the `--lang` glyph data (`cjk::Font`), with its vertical alternates in
//! vertical text.

use crate::cjk::Font;
use crate::color::{Pixel, Rgb, ansi256_rgb, nearest_ansi256};
use crate::image::Image;
// RAMP is the density ramp of all weights, as `render::GLYPHS` is for the
// terminal; OTHER and ITALICS are every other printable glyph at each
// weight, upright and italic, for `--text`. TRANSFORM maps outlines onto the
// 1×2 cell, precomputed as text: formatting floats here added 13 KB of code.
use crate::recursive::{HEAVY_INK, ITALIC_PATHS, ITALICS, OTHER, PATHS, RAMP, TRANSFORM, WEIGHTS};
use crate::render::{self, Backdrop, ColorMode};
use crate::text::{Placed, Text};
use std::io::Write;

mod pdf;

/// A glyph, labeled (character, index into `WEIGHTS`), and its coverage.
type Glyph = ((u8, u8), [u8; 8]);

/// The ramp of all weights, whose ink picks `--text`'s weights.
const FULL: render::Ramp<(u8, u8)> = render::Ramp::new(&RAMP, &RAMP, false, 0, (0, 0));

/// `render::letter_inks` for each weight, upright and italic: text in a
/// cell is shown as bright as an average lowercase letter of the weight and
/// style drawn there, but no glyph is brightened more than the thinnest.
const INKS: LetterInks = letter_inks(&RAMP);
const ITALIC_INKS: LetterInks = letter_inks(&ITALICS);

/// Total ink of an average and of the thinnest lowercase letter, by weight.
type LetterInks = ([u32; WEIGHTS.len()], [u32; WEIGHTS.len()]);

/// `LetterInks` of the lowercase letters in `ramp`.
const fn letter_inks(ramp: &[Glyph]) -> LetterInks {
    let mut sums = [0; WEIGHTS.len()];
    let mut thin = [u32::MAX; WEIGHTS.len()];
    let mut counts = [0; WEIGHTS.len()];
    let mut i = 0;
    while i < ramp.len() {
        let ((ch, w), cov) = ramp[i];
        let w = w as usize;
        if ch.is_ascii_lowercase() {
            let ink = render::ink_total(&cov);
            sums[w] += ink;
            if ink < thin[w] {
                thin[w] = ink;
            }
            counts[w] += 1;
        }
        i += 1;
    }
    let mut w = 0;
    while w < WEIGHTS.len() {
        sums[w] /= counts[w];
        w += 1;
    }
    (sums, thin)
}

/// Coverage of each visible ASCII glyph ('!' to '~'), indexed by
/// `ch - b'!'` and weight: `--text` looks one up per character, and
/// searching the generated tables for it took ~12% of the run.
type ByChar = [[[u8; 8]; WEIGHTS.len()]; 94];
static UPRIGHT: ByChar = by_char(&[&RAMP, &OTHER]);
static ITALIC: ByChar = by_char(&[&ITALICS]);

/// `ByChar` from `tables`, which must together hold every visible glyph at
/// every weight (checked at compile time).
const fn by_char(tables: &[&[Glyph]]) -> ByChar {
    let mut out = [[[0; 8]; WEIGHTS.len()]; 94];
    let mut found = [[false; WEIGHTS.len()]; 94];
    let mut t = 0;
    while t < tables.len() {
        let mut i = 0;
        while i < tables[t].len() {
            let ((ch, w), cov) = tables[t][i];
            if ch != b' ' {
                out[(ch - b'!') as usize][w as usize] = cov;
                found[(ch - b'!') as usize][w as usize] = true;
            }
            i += 1;
        }
        t += 1;
    }
    let mut c = 0;
    while c < 94 {
        let mut w = 0;
        while w < WEIGHTS.len() {
            assert!(found[c][w], "a visible glyph is missing at some weight");
            w += 1;
        }
        c += 1;
    }
    out
}

/// Braille dot radius, in cells (a subpixel is 0.5 across).
const DOT_R: &str = "0.22";
/// A dot's coverage of its subpixel, of 255: π·0.22² / 0.5².
const DOT_COV: u8 = 155;
/// Subpixel centers, in cells: x by column, y by row.
const DOT_X: [&str; 2] = ["0.25", "0.75"];
const DOT_Y: [&str; 4] = ["0.25", "0.75", "1.25", "1.75"];

/// A drawn cell, or two side by side for a full-width character.
struct Mark {
    col: usize,
    row: usize,
    wide: bool,
    /// None: tint only.
    shape: Option<Shape>,
    /// None: the single ink color.
    color: Option<Rgb>,
    /// Background tint.
    tint: Option<Rgb>,
}

/// Background tint for a cell (in `flatten`ed space, like `ink`): the share
/// of the cell's tone its glyph cannot carry, spread over the uncovered
/// area, but at most `strength`/100 of the ink in each channel so the glyph
/// stays legible. `sub` and `cov` are the cell's subpixels and the glyph's
/// coverage of them (zeros for none): 2×4, or 4×4 for a full-width cell.
/// None if nothing would show.
fn tint(sub: &[Pixel], cov: &[u8], ink: Rgb, strength: u32) -> Option<Rgb> {
    let covered = render::ink_total(cov);
    let open = cov.len() as u32 * 255 - covered;
    if open == 0 || strength == 0 {
        return None;
    }
    let ch = |f: fn(&Pixel) -> u8, ink: u8| {
        let want: u32 = sub.iter().map(|p| f(p) as u32 * 255).sum();
        let deficit = want.saturating_sub(covered * ink as u32) / open;
        deficit.min(ink as u32 * strength / 100) as u8
    };
    let t = Rgb {
        r: ch(|p| p.r, ink.r),
        g: ch(|p| p.g, ink.g),
        b: ch(|p| p.b, ink.b),
    };
    (t != Rgb::BLACK).then_some(t)
}

/// A glyph by its (character, weight index), upright or italic, a
/// full-width glyph, or a braille cell by its subpixel mask.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Shape {
    Glyph((u8, u8)),
    Italic((u8, u8)),
    Wide(Wide),
    Dots(u8),
}

/// A full-width glyph: its `Font::index` and weight index, and its
/// character (or vertical alternate). Ordered by index and weight, as the
/// glyphs are stored, and so defined in `<defs>`.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Wide {
    index: usize,
    weight: usize,
    code: u32,
    vertical: bool,
}

/// The shapes `marks` use, each once, in order.
fn used_shapes(marks: &[Mark]) -> Vec<Shape> {
    let mut used: Vec<Shape> = marks.iter().filter_map(|m| m.shape).collect();
    used.sort_unstable();
    used.dedup();
    used
}

/// A glyph's outline in `paths` (`PATHS` or `ITALIC_PATHS`).
fn outline(paths: &[((u8, u8), &'static str)], glyph: (u8, u8)) -> &'static str {
    paths.iter().find(|p| p.0 == glyph).unwrap().1
}

/// The centers of a braille cell's lit dots, in cells.
fn dots(mask: u8) -> impl Iterator<Item = (&'static str, &'static str)> {
    let lit = (0..8).filter(move |i| mask >> i & 1 == 1);
    lit.map(|i| (DOT_X[i % 2], DOT_Y[i / 2]))
}

/// A shape's element id: `g<weight index>-<char code>` for a glyph,
/// `i<weight index>-<char code>` for an italic one, `j<weight
/// index>-<char code>` for a full-width one (`v` for its vertical
/// alternate), `b<mask>` for braille dots.
struct Id(Shape);

impl std::fmt::Display for Id {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self.0 {
            Shape::Glyph((ch, w)) => write!(f, "g{w}-{ch}"),
            Shape::Italic((ch, w)) => write!(f, "i{w}-{ch}"),
            Shape::Wide(g) => {
                let (kind, w, code) = (if g.vertical { 'v' } else { 'j' }, g.weight, g.code);
                write!(f, "{kind}{w}-{code}")
            }
            Shape::Dots(mask) => write!(f, "b{mask}"),
        }
    }
}

/// How the image is drawn: the color mode, the backdrop, the tint strength
/// (`--tint`, percent), the `--mask` text, if any, and its rotation
/// (`--mask-rotate`, degrees clockwise), whether glyphs are all in the
/// heaviest weight (`--strong`), whether the document is a PDF (`--pdf`)
/// instead of SVG, and the PDF's page width and height in points, if given
/// (`--print-width`, `--print-height`).
#[derive(Clone, Copy)]
pub struct Style<'a> {
    pub color: ColorMode,
    pub backdrop: Backdrop,
    pub tint: u32,
    pub mask: Option<(&'a str, f64)>,
    pub strong: bool,
    pub pdf: bool,
    pub page: (Option<f64>, Option<f64>),
}

impl Style<'_> {
    /// The ink a `--text` glyph's weight is chosen for: ascii mode's `ink`,
    /// or with `--strong` more than any weight has, so the heaviest. Tone is
    /// then carried by color alone: its ink already matches the image, so a
    /// lighter weight only lets paper (or the dark background) through, and
    /// on paper washes out pale and light saturated colors.
    fn text_ink(&self, ink: u32) -> u32 {
        if self.strong { u32::MAX } else { ink }
    }

    /// The color to draw `c` (from a `flatten`ed image) in: inverted back on
    /// a light background, and as the terminal would show it for `-c 256`.
    /// Gray draws everything in one ink color, as the terminal modes then
    /// emit no color at all.
    fn ink(&self, c: Rgb) -> Option<Rgb> {
        let c = if self.backdrop.light { c.inverted() } else { c };
        match self.color {
            ColorMode::True => Some(c),
            ColorMode::Ansi256 => Some(ansi256_rgb(nearest_ansi256(c))),
            ColorMode::Gray => None,
        }
    }

    /// `tint`, drawn as `ink` draws colors; in gray the ink is solid, so
    /// the tint is gray.
    fn shade(&self, sub: &[Pixel], cov: &[u8], c: Rgb) -> Option<Rgb> {
        if self.color == ColorMode::Gray {
            let t = tint(sub, cov, Rgb::WHITE, self.tint)?;
            let gray = Style {
                color: ColorMode::True,
                ..*self
            };
            return gray.ink(t.to_gray());
        }
        self.ink(tint(sub, cov, c, self.tint)?)
    }

    /// `shape`, covering `cov` of the cell's subpixels `sub` (2×4, or 4×4
    /// for a full-width cell at `col`, `col + 1`), in color `c`.
    fn mark(
        &self,
        col: usize,
        row: usize,
        shape: Shape,
        c: Rgb,
        sub: &[Pixel],
        cov: &[u8],
    ) -> Mark {
        Mark {
            col,
            row,
            wide: sub.len() == 16,
            shape: Some(shape),
            color: self.ink(c),
            tint: self.shade(sub, cov, c),
        }
    }

    /// A word space, or a lit cell text leaves empty: tinted as if an
    /// average letter were there, so the tint has no holes. None if no tint
    /// shows.
    fn space(&self, col: usize, row: usize, sub: &[Pixel]) -> Option<Mark> {
        let tint = self.shade(sub, &[0; 16][..sub.len()], render::mean_all(sub))?;
        Some(Mark {
            col,
            row,
            wide: sub.len() == 16,
            shape: None,
            color: None,
            tint: Some(tint),
        })
    }
}

/// A lit cell: its subpixels, and ascii mode's glyph for it.
struct Cell {
    sub: [Pixel; 8],
    glyph: (u8, u8),
    cov: [u8; 8],
    pick: render::Pick,
}

impl Cell {
    /// The total ink ascii mode puts here.
    fn ink(&self) -> u32 {
        render::ink_total(&self.cov)
    }
}

/// An image's cells, None where ascii mode leaves them blank.
struct Cells {
    cols: usize,
    cells: Vec<Option<Cell>>,
}

impl Cells {
    fn new(img: &Image, ramp: &render::Ramp<(u8, u8)>) -> Self {
        let cols = img.cols();
        let cells = (0..cols * img.rows())
            .map(|i| {
                let sub = img.cell(i % cols, i / cols);
                let (&(glyph, cov), pick) = render::ascii_glyph(&sub, ramp, i);
                (glyph.0 != b' ').then_some(Cell {
                    sub,
                    glyph,
                    cov,
                    pick,
                })
            })
            .collect();
        Cells { cols, cells }
    }

    fn get(&self, col: usize, row: usize) -> Option<&Cell> {
        self.cells[row * self.cols + col].as_ref()
    }

    /// Every lit cell, with its column and row.
    fn lit(&self) -> impl Iterator<Item = (usize, usize, &Cell)> {
        let cols = self.cols;
        self.cells
            .iter()
            .enumerate()
            .filter_map(move |(i, c)| Some((i % cols, i / cols, c.as_ref()?)))
    }
}

/// `render::flatten`, and on a light background a shadow lift first
/// (v' = 255 (v/255)^(1/1.5), done here on the inverted values): ink on
/// paper is lighter than its backdrop, so the shades of near-black ink all
/// read as black, and a dark area's detail is lost. Chosen by eye on prints
/// over stronger lifts (which wash out the brights) and over a curve that
/// lifts only the shadows (no better); the terminal's `--light` is
/// unchanged, as it looked slightly worse there.
fn flatten(img: &mut Image, backdrop: Backdrop) {
    render::flatten(img, backdrop);
    if !backdrop.light {
        return;
    }
    let lift: [u8; 256] = std::array::from_fn(|v| {
        255 - (255.0 * ((255 - v) as f32 / 255.0).powf(1.0 / 1.5)).round() as u8
    });
    for p in &mut img.pixels {
        (p.r, p.g, p.b) = (lift[p.r as usize], lift[p.g as usize], lift[p.b as usize]);
    }
}

/// Ascii mode's glyphs for edges and for fill, by total coverage: at every
/// weight, or with `strong` the heaviest alone, so shape matching scores the
/// strokes drawn. Fill takes the terminal's fill characters (`render::FILL`):
/// by ink alone, flat areas were drawn in '_' '"' '^' ',', whose ink is all
/// at one side of the cell.
fn ascii_glyphs(strong: bool) -> (Vec<Glyph>, Vec<Glyph>) {
    let drawn = |&((ch, w), _): &Glyph| ch == b' ' || !strong || w as usize == WEIGHTS.len() - 1;
    let glyphs = RAMP.iter().copied().filter(drawn).collect();
    let mut fill: Vec<Glyph> = RAMP
        .iter()
        .chain(&OTHER)
        .copied()
        .filter(drawn)
        .filter(|((ch, _), _)| render::FILL.iter().any(|f| f.0 == *ch))
        .collect();
    fill.sort_by_key(|(_, cov)| render::ink_total(cov));
    (glyphs, fill)
}

/// ASCII mode, or `--text` if given, as SVG, from the same layout as the
/// terminal's (`Text::place`); full-width characters are drawn from `font`.
pub fn ascii(
    img: &mut Image,
    style: Style,
    text: Option<&Text>,
    font: Option<&Font>,
    out: &mut Vec<u8>,
) {
    flatten(img, style.backdrop);
    let (cols, rows) = (img.cols(), img.rows());
    let mut marks = Vec::new();
    if let Some(text) = text {
        let cells = Cells::new(img, &FULL);
        text.place(
            cols,
            rows,
            |col, row| cells.get(col, row).is_some(),
            |p| marks.extend(text_mark(style, &cells, p, text.is_vertical(), font)),
        );
    } else {
        let (glyphs, fill) = ascii_glyphs(style.strong);
        let ramp = match (style.strong, style.color) {
            // Weight is part of the tone, so each tone takes its nearest
            // glyph: a spread would mix weights within an area.
            (false, _) => render::Ramp::new(&glyphs, &fill, false, 0, (0, 0)),
            (true, ColorMode::Gray) => {
                render::Ramp::new(&glyphs, &fill, false, render::SPREAD, (0, 0))
            }
            // One weight, its tone in its color: as in the terminal.
            (true, _) => render::Ramp::new(&glyphs, &fill, true, render::SPREAD, render::FLOOR),
        };
        let thin = fill.iter().find(|(g, _)| g.0 == b'c').unwrap();
        let comp = render::Compensation::new(&ramp, render::ink_total(&thin.1));
        marks.extend(Cells::new(img, &ramp).lit().map(|(col, row, c)| {
            // Only `--strong` is compensated: otherwise a light weight is
            // part of the tone.
            let ink = if style.strong {
                comp.color(&c.sub, &c.cov, &c.pick)
            } else {
                render::ink_mean(&c.sub, &c.cov)
            };
            style.mark(col, row, Shape::Glyph(c.glyph), ink, &c.sub, &c.cov)
        }));
    }
    write(out, cols, rows, &marks, style, font);
}

/// The mark for a placed character of `--text`, None for an untinted space.
fn text_mark(
    style: Style,
    cells: &Cells,
    p: Placed,
    vertical: bool,
    font: Option<&Font>,
) -> Option<Mark> {
    // Text is only placed in lit cells.
    let cell = cells.get(p.col, p.row).unwrap();
    if p.is_wide() {
        let next = cells.get(p.col + 1, p.row).unwrap();
        let sub = render::wide_cell(&cell.sub, &next.sub);
        let ink = style.text_ink(cell.ink() + next.ink());
        let glyph = font
            .filter(|_| !p.is_space())
            .and_then(|font| wide_glyph(font, p.ch, vertical, &sub, ink));
        return match glyph {
            Some((shape, c, cov)) => Some(style.mark(p.col, p.row, shape, c, &sub, cov)),
            None => style.space(p.col, p.row, &sub),
        };
    }
    if p.is_space() {
        return style.space(p.col, p.row, &cell.sub);
    }
    // Narrow characters are printable ASCII.
    let (shape, c, cov) = narrow_glyph(p.ch as u8, p.italic, cell, style.text_ink(cell.ink()));
    Some(style.mark(p.col, p.row, shape, c, &cell.sub, cov))
}

/// A printable ASCII character's glyph for `cell`: its shape, color and
/// coverage. The weight is the one whose average letter has the ink closest
/// to `ink` (what ascii mode puts here, unless `--strong`), so tone follows
/// ascii mode (not its glyph's weight: a heavy '.' is still faint), and the
/// color is compensated for the glyph's own ink.
fn narrow_glyph(ch: u8, italic: bool, cell: &Cell, ink: u32) -> (Shape, Rgb, &'static [u8; 8]) {
    let ((refs, thin), table) = if italic {
        (&ITALIC_INKS, &ITALIC)
    } else {
        (&INKS, &UPRIGHT)
    };
    let w = (0..WEIGHTS.len())
        .min_by_key(|&w| refs[w].abs_diff(ink))
        .unwrap();
    // Every visible glyph is measured at each weight and style (`by_char`
    // checks); all have some ink.
    let g = (ch, w as u8);
    let cov = &table[(ch - b'!') as usize][w];
    let gain = render::gain(cov, refs[w], thin[w]);
    let c = render::brighten(render::ink_mean(&cell.sub, cov), gain);
    let shape = if italic {
        Shape::Italic(g)
    } else {
        Shape::Glyph(g)
    };
    (shape, c, cov)
}

/// A full-width character's glyph (its vertical alternate in vertical
/// text) for a full-width cell `sub` where ascii mode puts `ink`: the
/// shape, its color, and its coverage. The weight is the one whose glyph of
/// this character has the closest ink, as ink differs more between
/// characters (kana carry about half a kanji's) than between weights;
/// brightness compensation does the rest. None for a character `font` has
/// no glyph for.
fn wide_glyph<'a>(
    font: &'a Font,
    ch: char,
    vertical: bool,
    sub: &[Pixel; 16],
    ink: u32,
) -> Option<(Shape, Rgb, &'a [u8])> {
    let index = font.index(ch, vertical)?;
    let weight = font.weight_for(index, ink);
    let cov = font.coverage(index, weight);
    // Compensation only bridges the steps between weights: it is aimed at
    // `ink` only as far as this character's lightest and heaviest weights
    // reach. Past them, a glyph is drawn at the cell's color: '、' isn't
    // brightened for being small, nor a dense kanji dimmed for being heavy,
    // as either then stood out from its neighbors (English text is treated
    // alike: letters are compensated to an average letter, not the cell).
    let heaviest = font.weight_count() - 1;
    let reach = ink.clamp(font.ink(index, 0), font.ink(index, heaviest));
    let c = render::brighten(render::ink_mean(sub, cov), render::gain(cov, reach, 0));
    let (code, vertical) = font.code(index);
    let shape = Shape::Wide(Wide {
        code,
        vertical,
        index,
        weight,
    });
    Some((shape, c, cov))
}

/// Braille mode as SVG: lit dots as circles.
pub fn braille(img: &mut Image, style: Style, threshold: u8, out: &mut Vec<u8>) {
    flatten(img, style.backdrop);
    let limit = threshold as u32 * 1000;
    let (cols, rows) = (img.cols(), img.rows());
    let mut marks = Vec::new();
    for row in 0..rows {
        for col in 0..cols {
            let sub = img.cell(col, row);
            let mask = render::lit_mask(&sub, limit);
            if mask != 0 {
                let m = render::mean(&sub, mask);
                let cov: [u8; 8] = std::array::from_fn(|i| DOT_COV * (mask >> i & 1));
                marks.push(style.mark(col, row, Shape::Dots(mask), m, &sub, &cov));
            }
        }
    }
    write(out, cols, rows, &marks, style, None);
}

/// The advance in path units (600 font units, at 2 path units per font unit).
const MASK_CELL: isize = 1200;

/// A `--mask` space's advance in path units: the median ink gap between
/// adjacent heavy monospace letters (50 font units, from their side
/// bearings), so with those bearings a word break is about twice a letter
/// gap: just enough to read, hiding as little of the art as possible. (The
/// monospace space is a full cell; even the proportional one, half a cell,
/// hid more than a break needs.) Even, so centering stays in integers.
const MASK_SPACE: isize = 100;

/// Space between one `--mask` line's ink and the next's, in path units (50
/// font units, about a fourteenth of a capital's height): lines almost touch.
const MASK_GAP: isize = 100;

/// `--mask`'s letters, in path units, and the block of them on the canvas.
struct Mask {
    /// From the block's path units to the canvas's cell units, in the order
    /// SVG and PDF both write a matrix: a rotation and even scale (a, b, -b,
    /// a), then the place of the block's corner.
    matrix: [f64; 6],
    /// Each letter's place in the block, and its outline.
    letters: Vec<(isize, isize, &'static str)>,
}

/// `--mask`: the text in Recursive's heaviest weight, at the font's own
/// proportions but with a narrow space (`MASK_SPACE`), each line centered in
/// a block that is turned `degrees` clockwise, then fit to and centered on
/// the `w`×`h` canvas. Lines are stacked by their own ink (`HEAVY_INK`), not
/// the line height, which would leave about a capital's height between
/// all-caps lines. Letters are placed in integers (advances are multiples of
/// 100, so half a difference is whole). Lines are as given (none blank); a
/// space has no outline.
fn place_mask((text, degrees): (&str, f64), w: usize, h: usize) -> Mask {
    let heaviest = WEIGHTS.len() as u8 - 1;
    let advance = |ch: u8| if ch == b' ' { MASK_SPACE } else { MASK_CELL };
    let lines: Vec<&[u8]> = text.split('\n').map(str::as_bytes).collect();
    let width = |line: &[u8]| line.iter().map(|&ch| advance(ch)).sum::<isize>();
    let longest = lines.iter().map(|l| width(l)).max().unwrap_or(0);
    // Each line's ink, (top, bottom), cell-local.
    let inks: Vec<(isize, isize)> = lines
        .iter()
        .map(|line| {
            let ink = HEAVY_INK.iter().filter(|g| line.contains(&g.0));
            let top = ink.clone().map(|g| g.1).min().unwrap_or(0);
            (top as isize, ink.map(|g| g.2).max().unwrap_or(0) as isize)
        })
        .collect();
    let height: isize = inks.iter().map(|(t, b)| b - t + MASK_GAP).sum::<isize>() - MASK_GAP;
    let (w, h) = (w as f64, h as f64);
    let (block_w, block_h) = (longest as f64, height as f64);
    // Rounded, so quarter turns are exact and output doesn't depend on the
    // platform's sine; adding 0 makes a -0 plain.
    let round = |v: f64| (v * 1e12).round() / 1e12 + 0.0;
    let (sin, cos) = degrees.to_radians().sin_cos();
    let (sin, cos) = (round(sin), round(cos));
    // The turned block's bounding box is what must fit.
    let box_w = block_w * cos.abs() + block_h * sin.abs();
    let box_h = block_w * sin.abs() + block_h * cos.abs();
    let scale = (w / box_w).min(h / box_h);
    let mut letters = Vec::new();
    let mut ink_top = 0;
    for (line, (top, bottom)) in lines.iter().zip(inks) {
        let mut x = (longest - width(line)) / 2;
        let y = ink_top - top;
        for &ch in line.iter() {
            if let Some((_, d)) = PATHS.iter().find(|p| p.0 == (ch, heaviest)) {
                letters.push((x, y, *d));
            }
            x += advance(ch);
        }
        ink_top += bottom - top + MASK_GAP;
    }
    Mask {
        // The corner goes where it puts the block's center on the canvas's.
        matrix: [
            cos * scale,
            sin * scale,
            (0.0 - sin) * scale,
            cos * scale,
            (w - (block_w * cos - block_h * sin) * scale) / 2.0,
            (h - (block_w * sin + block_h * cos) * scale) / 2.0,
        ],
        letters,
    }
}

/// The SVG document: the shapes used (full-width ones from `font`), then the
/// background and the marks, only inside the mask if there is one. Or the PDF.
fn write(
    out: &mut Vec<u8>,
    cols: usize,
    rows: usize,
    marks: &[Mark],
    style: Style,
    font: Option<&Font>,
) {
    if style.pdf {
        return pdf::write(out, cols, rows, marks, style, font);
    }
    let (paper, ink) = if style.backdrop.light {
        ("#fff", "#000")
    } else {
        ("#000", "#fff")
    };
    let (w, h) = (cols, rows * 2);
    // Sized like a terminal at about 10×20-pixel cells; viewers and print
    // dialogs scale it freely.
    let _ = write!(
        out,
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {w} {h}\" width=\"{}\" height=\"{}\">\n\
         <defs>\n",
        w * 10,
        h * 10,
    );
    let narrow = |out: &mut Vec<u8>, id, d| {
        let _ = writeln!(
            out,
            "<path id=\"{id}\" transform=\"{TRANSFORM}\" d=\"{d}\"/>"
        );
    };
    for shape in used_shapes(marks) {
        let id = Id(shape);
        match shape {
            Shape::Glyph(g) => narrow(out, id, outline(&PATHS, g)),
            Shape::Italic(g) => narrow(out, id, outline(&ITALIC_PATHS, g)),
            Shape::Wide(g) => {
                let font = font.expect("full-width shapes come from the font");
                let t = font.transform();
                let _ = write!(out, "<path id=\"{id}\" transform=\"{t}\" d=\"");
                font.write_path(g.index, g.weight, out);
                out.extend_from_slice(b"\"/>\n");
            }
            Shape::Dots(mask) => {
                let _ = write!(out, "<g id=\"{id}\">");
                for (cx, cy) in dots(mask) {
                    let _ = write!(out, "<circle cx=\"{cx}\" cy=\"{cy}\" r=\"{DOT_R}\"/>");
                }
                out.extend_from_slice(b"</g>\n");
            }
        }
    }
    out.extend_from_slice(b"</defs>\n");
    if let Some(mask) = style.mask {
        // Not a `<mask>`: that is defined per pixel, so viewers and
        // converters may rasterize the art inside it.
        let m = place_mask(mask, w, h);
        let [a, b, c, d, e, f] = m.matrix;
        let _ = writeln!(
            out,
            "<clipPath id=\"mask\" transform=\"matrix({a} {b} {c} {d} {e} {f})\">"
        );
        for (x, y, d) in m.letters {
            let _ = writeln!(out, "<path transform=\"translate({x} {y})\" d=\"{d}\"/>");
        }
        out.extend_from_slice(b"</clipPath>\n<g clip-path=\"url(#mask)\">\n");
    }
    let _ = writeln!(out, "<rect width=\"{w}\" height=\"{h}\" fill=\"{paper}\"/>");
    if marks.iter().any(|m| m.tint.is_some()) {
        // Crisp edges, or antialiasing leaves hairline seams between cells.
        // Each tint is its own path, not a `<use>`: Chrome instantiates every
        // `<use>`, and a mural's worth took 10× longer to open.
        out.extend_from_slice(b"<g shape-rendering=\"crispEdges\">\n");
        for m in marks {
            if let Some(Rgb { r, g, b }) = m.tint {
                let (col, y, w) = (m.col, m.row * 2, 1 + m.wide as usize);
                let _ = writeln!(
                    out,
                    "<path d=\"M{col} {y}h{w}v2h-{w}\" fill=\"#{r:02x}{g:02x}{b:02x}\"/>"
                );
            }
        }
        out.extend_from_slice(b"</g>\n");
    }
    let _ = writeln!(out, "<g fill=\"{ink}\">");
    for m in marks {
        let Some(shape) = m.shape else { continue };
        let (id, col, y) = (Id(shape), m.col, m.row * 2);
        let _ = write!(out, "<use href=\"#{id}\" x=\"{col}\" y=\"{y}\"");
        if let Some(Rgb { r, g, b }) = m.color {
            let _ = write!(out, " fill=\"#{r:02x}{g:02x}{b:02x}\"");
        }
        out.extend_from_slice(b"/>\n");
    }
    out.extend_from_slice(b"</g>\n");
    if style.mask.is_some() {
        out.extend_from_slice(b"</g>\n");
    }
    out.extend_from_slice(b"</svg>");
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A solid cell's color, as tests write it.
    pub(super) type Tone = (u8, u8, u8);

    const DARK: Backdrop = Backdrop {
        bg: None,
        light: false,
    };
    pub(super) const LIGHT: Backdrop = Backdrop {
        bg: None,
        light: true,
    };

    /// A `cols`×1-cell image of solid cells.
    pub(super) fn solid(colors: &[Tone]) -> Image {
        let width = colors.len() * 2;
        let pixels = (0..width * 4)
            .map(|i| {
                let (r, g, b) = colors[i % width / 2];
                Pixel { r, g, b, a: 255 }
            })
            .collect();
        Image {
            pixels,
            width,
            height: 4,
        }
    }

    pub(super) fn style(color: ColorMode, backdrop: Backdrop, tint: u32) -> Style<'static> {
        Style {
            color,
            backdrop,
            tint,
            mask: None,
            strong: false,
            pdf: false,
            page: (None, None),
        }
    }

    /// `img` drawn with `text`, full-width characters from the fixture.
    fn svg_text(img: &[Tone], color: ColorMode, bd: Backdrop, text: Option<&Text>) -> String {
        let mut out = Vec::new();
        let font = Font::fixture();
        let style = style(color, bd, 0);
        ascii(&mut solid(img), style, text, Some(&font), &mut out);
        String::from_utf8(out).unwrap()
    }

    /// `img` as ascii, or drawn with `text` (horizontal, taken as it is).
    fn svg_ascii(img: &[Tone], color: ColorMode, bd: Backdrop, text: Option<&str>) -> String {
        let text = text.map(|s| Text::raw(s, false));
        svg_text(img, color, bd, text.as_ref())
    }

    fn uses(s: &str) -> Vec<&str> {
        s.lines().filter(|l| l.starts_with("<use")).collect()
    }

    fn tints(s: &str) -> Vec<&str> {
        s.lines().filter(|l| l.starts_with("<path d=")).collect()
    }

    fn svg_tinted(img: &[Tone], color: ColorMode, text: Option<&str>, pct: u32) -> String {
        let mut out = Vec::new();
        let text = text.map(|s| Text::raw(s, false));
        let font = Font::fixture();
        let style = style(color, LIGHT, pct);
        ascii(&mut solid(img), style, text.as_ref(), Some(&font), &mut out);
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn mask_draws_only_inside_the_text() {
        let mut out = Vec::new();
        let style = Style {
            mask: Some(("A B\nC", 0.0)),
            ..style(ColorMode::True, DARK, 50)
        };
        ascii(
            &mut solid(&[(255, 255, 255); 4]),
            style,
            None,
            None,
            &mut out,
        );
        let s = String::from_utf8(out).unwrap();
        // Everything drawn is inside the mask, the paper too.
        let (mask, paper) = (s.find("<g clip-path=").unwrap(), s.find("<rect ").unwrap());
        assert!(mask < paper && paper < s.find("<use ").unwrap(), "{s}");
        assert!(s.ends_with("</g>\n</g>\n</svg>"), "{s}");
        let heavy = |c| PATHS.iter().find(|p| p.0 == (c, 4)).unwrap().1;
        let ink = |c| {
            HEAVY_INK
                .iter()
                .find(|g| g.0 == c)
                .map(|g| (g.1, g.2))
                .unwrap()
        };
        // Each line's ink, and the second's starts just below the first's.
        let (a, b, c) = (ink(b'A'), ink(b'B'), ink(b'C'));
        let (top1, bottom1) = (a.0.min(b.0), a.1.max(b.1));
        let next = bottom1 - top1 + MASK_GAP as i16;
        let height = next + c.1 - c.0;
        // Two cells and a narrow space wide by the two lines' ink, fit and
        // centered on the 4×2-unit canvas; the height is what limits it.
        let scale = 2.0 / height as f64;
        let left = (4.0 - 2500.0 * scale) / 2.0;
        let clip =
            format!("<clipPath id=\"mask\" transform=\"matrix({scale} 0 0 {scale} {left} 0)\">");
        assert!(s.contains(&clip), "{s}");
        let glyphs: Vec<&str> = s
            .lines()
            .filter(|l| l.starts_with("<path transform=\"translate("))
            .collect();
        let path = |x, y, ch| {
            format!(
                "<path transform=\"translate({x} {y})\" d=\"{}\"/>",
                heavy(ch)
            )
        };
        assert_eq!(
            glyphs,
            [
                path(0, -top1, b'A'),
                path(1300, -top1, b'B'),
                // A short line is centered.
                path(650, next - c.0, b'C'),
            ]
        );
    }

    #[test]
    fn mask_rotates_clockwise_to_fit() {
        // One line of two letters: 2400 path units wide, `height` tall.
        let ink = HEAVY_INK.iter().find(|g| g.0 == b'H').unwrap();
        let height = (ink.2 - ink.1) as f64;
        let (w, h) = (40.0, 30.0);
        let corners = |degrees| {
            let [a, b, c, d, e, f] = place_mask(("HH", degrees), 40, 30).matrix;
            [(0.0, 0.0), (2400.0, 0.0), (2400.0, height), (0.0, height)]
                .map(|(x, y)| (a * x + c * y + e, b * x + d * y + f))
        };
        let near = |a: f64, b: f64| (a - b).abs() < 1e-6;
        for degrees in [0.0, 30.0, 45.0, 90.0, 135.5, 180.0, 270.0, -90.0, 400.0] {
            let p = corners(degrees);
            // The text's direction, clockwise from rightward (y is down).
            let (dx, dy) = (p[1].0 - p[0].0, p[1].1 - p[0].1);
            let turned = dy.atan2(dx).to_degrees() - degrees;
            assert!(near(turned, (turned / 360.0).round() * 360.0), "{degrees}");
            // Centered, inside the canvas, and touching two of its sides.
            let min = |v: [f64; 4]| v.into_iter().fold(f64::MAX, f64::min);
            let max = |v: [f64; 4]| v.into_iter().fold(f64::MIN, f64::max);
            let (xs, ys) = (p.map(|p| p.0), p.map(|p| p.1));
            assert!(near(min(xs) + max(xs), w), "{degrees}");
            assert!(near(min(ys) + max(ys), h), "{degrees}");
            assert!(min(xs) > -1e-6 && min(ys) > -1e-6, "{degrees}");
            assert!(near(min(xs), 0.0) || near(min(ys), 0.0), "{degrees}");
        }
        // Quarter turns are exact.
        let m = place_mask(("HH", 90.0), 40, 30).matrix;
        assert_eq!((m[0], m[1], m[3]), (0.0, 30.0 / 2400.0, 0.0));
    }

    #[test]
    fn tint_is_off_at_zero() {
        let s = svg_tinted(&[(20, 40, 60)], ColorMode::True, None, 0);
        assert!(tints(&s).is_empty() && !s.contains("crispEdges"), "{s}");
    }

    #[test]
    fn tint_is_a_fraction_of_the_ink() {
        // A dark cell on paper: its glyph alone is too faint, so the cell is
        // tinted at the cap, half the ink's depth (inverted, as on paper).
        let s = svg_tinted(&[(20, 40, 60)], ColorMode::True, None, 50);
        let (u, t) = (uses(&s), tints(&s));
        assert_eq!((u.len(), t.len()), (1, 1), "{s}");
        // The ink is the shadow-lifted (47, 74, 97).
        assert!(u[0].ends_with("fill=\"#2f4a61\"/>"), "{s}");
        // 255 - (255 - c) / 2 per channel.
        assert_eq!(t[0], "<path d=\"M0 0h1v2h-1\" fill=\"#97a5b0\"/>");
        // Tints sit under the glyphs, with crisp edges so cells don't seam.
        assert!(s.find("crispEdges").unwrap() < s.find(&u[0][..20]).unwrap());
    }

    #[test]
    fn tint_fills_word_spaces() {
        let s = svg_tinted(&[(20, 40, 60); 3], ColorMode::True, Some("a "), 50);
        assert_eq!((uses(&s).len(), tints(&s).len()), (2, 3), "{s}");
    }

    #[test]
    fn gray_tint_is_gray() {
        let s = svg_tinted(&[(0, 0, 0)], ColorMode::Gray, None, 50);
        assert_eq!(tints(&s), ["<path d=\"M0 0h1v2h-1\" fill=\"#808080\"/>"]);
    }

    #[test]
    fn ascii_draws_lit_cells_in_their_color() {
        let s = svg_ascii(&[(255, 255, 255), (0, 0, 0)], ColorMode::True, DARK, None);
        assert!(s.starts_with("<svg ") && s.ends_with("</svg>"), "{s}");
        assert!(s.contains("viewBox=\"0 0 2 2\""), "{s}");
        assert!(s.contains("<rect width=\"2\" height=\"2\" fill=\"#000\"/>"));
        // The bright cell gets the densest glyph; the black cell is blank.
        let u = uses(&s);
        assert_eq!(u.len(), 1, "{s}");
        let dense = Id(Shape::Glyph(RAMP.last().unwrap().0));
        assert_eq!(
            u[0],
            format!("<use href=\"#{dense}\" x=\"0\" y=\"0\" fill=\"#ffffff\"/>")
        );
        // Exactly the glyphs used are defined.
        assert_eq!(s.matches("<path id=").count(), 1);
        assert!(s.contains(&format!("<path id=\"{dense}\"")));
    }

    /// The weight index of each drawn glyph, in order.
    fn weights(s: &str) -> Vec<u32> {
        uses(s)
            .iter()
            .map(|u| u["<use href=\"#g".len()..].chars().next().unwrap())
            .map(|c| c.to_digit(10).unwrap())
            .collect()
    }

    /// A fine gray ramp, black to white.
    fn gray_ramp() -> Vec<Tone> {
        (0..64u32)
            .map(|i| {
                let v = (i * 255 / 63) as u8;
                (v, v, v)
            })
            .collect()
    }

    #[test]
    fn text_weight_steps_smoothly_with_tone() {
        // Weight follows tone alone: across a gradient it never decreases
        // and never skips a weight, from regular to the heaviest.
        let s = svg_ascii(&gray_ramp(), ColorMode::True, DARK, Some("ab "));
        let w = weights(&s);
        assert!(
            w.windows(2).all(|p| p[1] == p[0] || p[1] == p[0] + 1),
            "{w:?}"
        );
        assert_eq!(
            (w[0], w[w.len() - 1]),
            (0, WEIGHTS.len() as u32 - 1),
            "{w:?}"
        );
    }

    #[test]
    fn strong_text_is_all_the_heaviest_weight() {
        // --strong: across the whole gradient, English and CJK alike.
        let mut out = Vec::new();
        let text = Text::raw("ab の鸞", false);
        let style = Style {
            strong: true,
            ..style(ColorMode::True, LIGHT, 0)
        };
        let font = Font::fixture();
        ascii(
            &mut solid(&gray_ramp()),
            style,
            Some(&text),
            Some(&font),
            &mut out,
        );
        let s = String::from_utf8(out).unwrap();
        let (narrow, wide) = (
            format!("<use href=\"#g{}-", WEIGHTS.len() - 1),
            format!("<use href=\"#j{}-", font.weight_count() - 1),
        );
        let u = uses(&s);
        assert!(u.iter().any(|u| u.starts_with(&narrow)), "{s}");
        assert!(u.iter().any(|u| u.starts_with(&wide)), "{s}");
        assert!(
            u.iter()
                .all(|u| u.starts_with(&narrow) || u.starts_with(&wide)),
            "{s}"
        );
    }

    #[test]
    fn strong_ascii_is_all_the_heaviest_weight() {
        // --strong: glyphs from the heaviest weight's ramp, still following
        // tone by shape, from blank to the densest.
        let style = Style {
            strong: true,
            ..style(ColorMode::True, DARK, 0)
        };
        let mut out = Vec::new();
        ascii(&mut solid(&gray_ramp()), style, None, None, &mut out);
        let s = String::from_utf8(out).unwrap();
        let w = weights(&s);
        assert!(w.iter().all(|&w| w == WEIGHTS.len() as u32 - 1), "{s}");
        // White takes any of the densest fill glyphs.
        let (_, fill) = ascii_glyphs(true);
        let dense = render::ink_total(&fill.last().unwrap().1);
        let last = *uses(&s).last().unwrap();
        let (_, cov) = fill
            .iter()
            .find(|(g, _)| last.contains(&format!("#{}\"", Id(Shape::Glyph(*g)))))
            .unwrap();
        assert!(render::ink_total(cov) * 10 >= dense * 9, "{s}");
        assert!(s.matches("<path id=").count() > 10, "{s}");
    }

    #[test]
    fn strong_ascii_compensates_for_ink() {
        // A flat area is one color, whichever glyphs are drawn, and darker
        // on paper than the (lifted) image, as light glyphs let paper through.
        let style = Style {
            strong: true,
            ..style(ColorMode::True, LIGHT, 0)
        };
        let mut out = Vec::new();
        ascii(
            &mut solid(&[(128, 128, 128); 20]),
            style,
            None,
            None,
            &mut out,
        );
        let s = String::from_utf8(out).unwrap();
        assert!(s.matches("<path id=").count() > 1, "{s}");
        let fill = |u: &str| u.split("fill=\"#").nth(1).unwrap()[..6].to_string();
        let colors: Vec<String> = uses(&s).iter().map(|u| fill(u)).collect();
        assert!(colors.iter().all(|c| *c == colors[0]), "{s}");
        // 128 is lifted to 161.
        assert!(
            u8::from_str_radix(&colors[0][..2], 16).unwrap() < 161,
            "{s}"
        );
    }

    #[test]
    fn flat_ascii_draws_only_fill_characters() {
        for strong in [false, true] {
            for color in [ColorMode::True, ColorMode::Gray] {
                let style = Style {
                    strong,
                    ..style(color, LIGHT, 0)
                };
                let mut out = Vec::new();
                ascii(&mut solid(&gray_ramp()), style, None, None, &mut out);
                let s = String::from_utf8(out).unwrap();
                for u in uses(&s) {
                    let code = u["<use href=\"#g0-".len()..].split('"').next().unwrap();
                    let ch: u8 = code.parse().unwrap();
                    assert!(render::FILL.iter().any(|f| f.0 == ch), "{u}");
                }
            }
        }
    }

    #[test]
    fn ascii_weight_rises_with_tone() {
        // Glyphs are picked by coverage at any weight (a heavy '.' is still
        // faint), so weight rises with tone on average, to the heaviest.
        let w = weights(&svg_ascii(&gray_ramp(), ColorMode::True, DARK, None));
        let (dim, bright) = w.split_at(w.len() / 2);
        let avg = |v: &[u32]| v.iter().sum::<u32>() as f64 / v.len() as f64;
        assert!(avg(dim) < avg(bright), "{w:?}");
        assert_eq!(w[w.len() - 1], WEIGHTS.len() as u32 - 1, "{w:?}");
    }

    #[test]
    fn ascii_light_inks_dark_cells() {
        let s = svg_ascii(
            &[(255, 255, 255), (20, 40, 60)],
            ColorMode::True,
            LIGHT,
            None,
        );
        assert!(s.contains("fill=\"#fff\"/>"), "paper: {s}");
        let u = uses(&s);
        assert_eq!(u.len(), 1, "{s}");
        // In its color, shadow-lifted: (20, 40, 60) is drawn (47, 74, 97).
        assert!(
            u[0].contains("x=\"1\"") && u[0].ends_with("fill=\"#2f4a61\"/>"),
            "{s}"
        );
    }

    #[test]
    fn gray_uses_one_ink_color() {
        let s = svg_ascii(&[(200, 100, 50)], ColorMode::Gray, LIGHT, None);
        assert!(s.contains("<g fill=\"#000\">"), "{s}");
        assert!(!uses(&s)[0].contains("fill"), "{s}");
    }

    #[test]
    fn ansi256_uses_palette_colors() {
        let s = svg_ascii(&[(250, 5, 5)], ColorMode::Ansi256, DARK, None);
        assert!(uses(&s)[0].ends_with("fill=\"#ff0000\"/>"), "{s}");
    }

    #[test]
    fn text_advances_only_in_lit_cells() {
        let w = (255, 255, 255);
        let k = (0, 0, 0);
        let s = svg_ascii(&[w, k, w, w], ColorMode::True, DARK, Some("ab "));
        let u = uses(&s);
        // a, b, then the joining space leaves the third lit cell blank. White
        // cells are the brightest tone, so the text takes the heaviest weight.
        let top = WEIGHTS.len() - 1;
        assert_eq!(u.len(), 2, "{s}");
        assert!(
            u[0].starts_with(&format!("<use href=\"#g{top}-97\" x=\"0\"")),
            "{s}"
        );
        assert!(
            u[1].starts_with(&format!("<use href=\"#g{top}-98\" x=\"2\"")),
            "{s}"
        );
        // A faint cell takes the regular weight.
        let s = svg_ascii(&[(40, 40, 40)], ColorMode::True, DARK, Some("a "));
        assert!(uses(&s)[0].starts_with("<use href=\"#g0-97\""), "{s}");
        // Coverage is compensated within the weight: a thin glyph on white
        // is brightened, capped at white.
        let s = svg_ascii(&[w], ColorMode::True, DARK, Some(". "));
        assert!(uses(&s)[0].ends_with("fill=\"#ffffff\"/>"), "{s}");
    }

    #[test]
    fn text_italics_use_italic_outlines() {
        // "a _b_" as prepared: the b is italic.
        let text = Text::prepare(b"a _b_", false, |_| false).unwrap();
        let w = (255, 255, 255);
        let s = svg_text(&[w, w, w], ColorMode::True, DARK, Some(&text));
        let u = uses(&s);
        let top = WEIGHTS.len() - 1;
        assert!(
            u[0].starts_with(&format!("<use href=\"#g{top}-97\"")),
            "{s}"
        );
        assert!(
            u[1].starts_with(&format!("<use href=\"#i{top}-98\"")),
            "{s}"
        );
        // Defined from the italic outlines.
        let d = ITALIC_PATHS
            .iter()
            .find(|p| p.0 == (b'b', top as u8))
            .unwrap()
            .1;
        assert!(
            s.contains(&format!(
                "<path id=\"i{top}-98\" transform=\"{TRANSFORM}\" d=\"{d}\"/>"
            )),
            "{s}"
        );
        // And weight still follows tone for italics: a faint cell is regular.
        let text = Text::prepare(b"_b_", false, |_| false).unwrap();
        let s = svg_text(&[(40, 40, 40)], ColorMode::True, DARK, Some(&text));
        assert!(uses(&s)[0].starts_with("<use href=\"#i0-98\""), "{s}");
    }

    #[test]
    fn wide_text_draws_noto_glyphs_over_two_cells() {
        let w = (255, 255, 255);
        let s = svg_ascii(&[w, w, w], ColorMode::True, DARK, Some("鸞 "));
        let u = uses(&s);
        // White is the most ink: the heaviest weight, over cells 0-1; the
        // joining space leaves cell 2.
        let font = Font::fixture();
        let top = font.weight_count() - 1;
        let id = format!("j{top}-{}", '鸞' as u32);
        assert_eq!(u.len(), 1, "{s}");
        assert!(
            u[0].starts_with(&format!("<use href=\"#{id}\" x=\"0\" y=\"0\"")),
            "{s}"
        );
        let mut d = Vec::new();
        font.write_path(font.index('鸞', false).unwrap(), top, &mut d);
        let d = String::from_utf8(d).unwrap();
        let t = font.transform();
        assert!(
            s.contains(&format!("<path id=\"{id}\" transform=\"{t}\" d=\"{d}\"/>")),
            "{s}"
        );
        // A full-width cell's tint is two cells wide.
        let s = svg_tinted(&[(20, 40, 60); 2], ColorMode::True, Some("鸞"), 50);
        assert!(tints(&s)[0].starts_with("<path d=\"M0 0h2v2h-2\""), "{s}");
    }

    #[test]
    fn wide_weight_follows_each_glyphs_own_ink() {
        // On one gray, a kana (little ink) takes a heavier weight than a
        // dense kanji, so both carry about the same ink.
        let g = (120, 120, 120);
        let weight = |ch: &str| {
            let s = svg_ascii(&[g, g], ColorMode::True, DARK, Some(ch));
            let u = uses(&s)[0];
            u["<use href=\"#j".len()..]
                .split('-')
                .next()
                .unwrap()
                .parse::<u32>()
                .unwrap()
        };
        assert!(
            weight("の") > weight("鸞"),
            "{} {}",
            weight("の"),
            weight("鸞")
        );
    }

    #[test]
    fn wide_compensation_stops_at_the_glyphs_weights() {
        // A tone heavier than even the boldest '、', or lighter than even the
        // lightest '鸞', is drawn in the cell's own color: neither brightened
        // for being small nor dimmed for being dense.
        let fill = |g: u8, ch: &str| {
            let s = svg_ascii(&[(g, g, g); 2], ColorMode::True, DARK, Some(ch));
            uses(&s)[0].rsplit("fill=\"").next().unwrap().to_string()
        };
        assert_eq!(fill(120, "、"), "#787878\"/>");
        assert_eq!(fill(40, "鸞"), "#282828\"/>");
    }

    #[test]
    fn vertical_text_uses_vertical_alternates_from_the_right() {
        // One row of four cells: two squares, filled from the right. 「 in
        // vertical text is its turned alternate; a kanji is unchanged.
        let w = (255, 255, 255);
        let text = Text::raw("「鸞", true);
        let s = svg_text(&[w; 4], ColorMode::True, DARK, Some(&text));
        let u = uses(&s);
        let top = Font::fixture().weight_count() - 1;
        let bracket = '「' as u32;
        assert!(
            u[0].starts_with(&format!("<use href=\"#v{top}-{bracket}\" x=\"2\"")),
            "{s}"
        );
        assert!(
            u[1].starts_with(&format!("<use href=\"#j{top}-{}\" x=\"0\"", '鸞' as u32)),
            "{s}"
        );
    }

    #[test]
    fn wide_text_without_glyphs_is_blank() {
        // No font (no --lang), or a character the font lacks: a space.
        let w = (255, 255, 255);
        let text = Text::raw("親", false);
        let mut out = Vec::new();
        let style = style(ColorMode::True, DARK, 0);
        ascii(&mut solid(&[w, w]), style, Some(&text), None, &mut out);
        assert!(uses(&String::from_utf8(out).unwrap()).is_empty());
        let s = svg_ascii(&[w, w], ColorMode::True, DARK, Some("说"));
        assert!(uses(&s).is_empty(), "{s}");
    }

    #[test]
    fn transform_maps_the_fill_box_onto_the_cell() {
        // The fill box's corners (font units, cell-local), (30, 190) and
        // (570, 1150), land on the 1×2 cell's corners. Path data is in half
        // font units.
        let m: Vec<f64> = TRANSFORM
            .strip_prefix("matrix(")
            .and_then(|s| s.strip_suffix(')'))
            .unwrap()
            .split(' ')
            .map(|v| v.parse().unwrap())
            .collect();
        let at = |x: f64, y: f64| (m[0] * 2.0 * x + m[4], m[3] * 2.0 * y + m[5]);
        let near = |(a, b): (f64, f64), (c, d): (f64, f64)| {
            (a - c).abs() < 1e-9 && (b - d).abs() < 1e-9 && m[1] == 0.0 && m[2] == 0.0
        };
        assert!(near(at(30.0, 190.0), (0.0, 0.0)), "{TRANSFORM}");
        assert!(near(at(570.0, 1150.0), (1.0, 2.0)), "{TRANSFORM}");
        // And the glyphs use it.
        let s = svg_ascii(&[(255, 255, 255)], ColorMode::True, DARK, None);
        assert!(s.contains(&format!("transform=\"{TRANSFORM}\"")), "{s}");
    }

    #[test]
    fn braille_draws_lit_dots_as_circles() {
        let mut out = Vec::new();
        let mut img = solid(&[(255, 255, 255), (0, 0, 0)]);
        braille(&mut img, style(ColorMode::True, DARK, 0), 40, &mut out);
        let s = String::from_utf8(out).unwrap();
        assert_eq!(s.matches("<circle ").count(), 8, "{s}");
        assert!(
            s.contains("<circle cx=\"0.75\" cy=\"1.75\" r=\"0.22\"/>"),
            "{s}"
        );
        assert_eq!(
            uses(&s),
            ["<use href=\"#b255\" x=\"0\" y=\"0\" fill=\"#ffffff\"/>"]
        );
    }
}

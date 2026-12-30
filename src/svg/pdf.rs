//! `--pdf`: the SVG's marks as one PDF page, written directly. Each shape
//! used is a form XObject, its outline written once, and each drawn cell
//! sets its color and draws the form at its place, so output grows by one
//! short line per cell, as the SVG does. (A converter such as rsvg-convert
//! instead writes every cell's full outline out, about ten times the SVG's
//! size, and takes seconds to.)
//!
//! Coordinates are the SVG's: the page's matrix flips y and scales the
//! 1×2-unit cells, so every placement and outline point is an integer.
//! PDF has no quadratic curves; a quadratic's cubic control points lie at
//! thirds, so outlines are written at three times their size, still in
//! integers, and each form's matrix scales them back. Streams are not
//! compressed: that would need a deflate implementation, for a smaller
//! file only.

use super::{DOT_R, Mark, Shape, Style, dots, outline, place_mask, used_shapes};
use crate::cjk::Font;
use crate::color::Rgb;
use crate::recursive::{ITALIC_PATHS, PATHS, TRANSFORM};
use std::io::Write;

/// Page points per cell unit when no page size is given: the SVG's 10
/// pixels per unit, at CSS's 96 pixels per inch, so the page is the size
/// rsvg-convert makes it.
const POINTS: f64 = 7.5;

/// The page's width and height in points, for art `w`×`h` units and the
/// page size asked for (`Style::page`): a side not given follows the art's
/// aspect ratio; both given, the art is stretched to them.
fn page_size(w: usize, h: usize, page: (Option<f64>, Option<f64>)) -> (f64, f64) {
    let (w, h) = (w as f64, h as f64);
    match page {
        (Some(pw), Some(ph)) => (pw, ph),
        (Some(pw), None) => (pw, pw * h / w),
        (None, Some(ph)) => (ph * w / h, ph),
        (None, None) => (w * POINTS, h * POINTS),
    }
}

/// A length in points, to a millionth (well under a micrometer at any
/// page size), without trailing zeros.
struct Num(f64);

impl std::fmt::Display for Num {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        let s = format!("{:.6}", self.0);
        f.write_str(s.trim_end_matches('0').trim_end_matches('.'))
    }
}

/// The PDF document: background, tints, then the marks, drawing the shapes
/// used (full-width ones from `font`) as forms.
pub(super) fn write(
    out: &mut Vec<u8>,
    cols: usize,
    rows: usize,
    marks: &[Mark],
    style: Style,
    font: Option<&Font>,
) {
    let paper = style.backdrop.paper();
    let ink = paper.inverted();
    let (w, h) = (cols, rows * 2);
    let used = used_shapes(marks);

    let mut page = Vec::new();
    let (width, height) = page_size(w, h, style.page);
    let (sx, sy) = (Num(width / w as f64), Num(height / h as f64));
    let (width, height) = (Num(width), Num(height));
    let _ = writeln!(page, "{sx} 0 0 -{sy} 0 {height} cm");
    if let Some(mask) = style.mask {
        // One path of every letter, clipping the rest of the page. Its matrix
        // is undone by the inverse: restoring the state would drop the clip.
        let m = place_mask(mask, w, h);
        let [a, b, c, d, e, f] = m.matrix;
        let [a, b, c, d] = [a, b, c, d].map(|v| v / 3.0);
        let _ = writeln!(page, "{a} {b} {c} {d} {e} {f} cm");
        for (x, y, d) in m.letters {
            write_path(&mut page, d.as_bytes(), (x as i64, y as i64));
        }
        let det = a * d - b * c;
        let [a, b, c, d] = [d, -b, -c, a].map(|v| v / det + 0.0);
        let (e, f) = (-(a * e + c * f), -(b * e + d * f));
        let _ = writeln!(page, "W n\n{a} {b} {c} {d} {e} {f} cm");
    }
    let mut color = Colors(None);
    color.set(&mut page, paper);
    let _ = writeln!(page, "0 0 {w} {h} re f");
    // Tints under the glyphs. PDF has no crisp-edges hint: printers don't
    // antialias, though a screen viewer may show hairlines between cells.
    for m in marks {
        if let Some(tint) = m.tint {
            color.set(&mut page, tint);
            let (col, y, w) = (m.col, m.row * 2, 1 + m.wide as usize);
            let _ = writeln!(page, "{col} {y} {w} 2 re f");
        }
    }
    for m in marks {
        let Some(shape) = m.shape else { continue };
        color.set(&mut page, m.color.unwrap_or(ink));
        let n = used.binary_search(&shape).unwrap();
        let (col, y) = (m.col, m.row * 2);
        let _ = writeln!(page, "q 1 0 0 1 {col} {y} cm /F{n} Do Q");
    }

    // Objects: catalog, page tree, page, its content, then a form per shape.
    let mut offsets = Vec::with_capacity(4 + used.len());
    out.extend_from_slice(b"%PDF-1.4\n");
    let mut object = |out: &mut Vec<u8>, dict: &str, stream: Option<&[u8]>| {
        offsets.push(out.len());
        let _ = write!(out, "{} 0 obj\n<<{dict}", offsets.len());
        match stream {
            Some(s) => {
                let _ = writeln!(out, "/Length {}>>stream", s.len());
                out.extend_from_slice(s);
                out.extend_from_slice(b"\nendstream");
            }
            None => out.extend_from_slice(b">>"),
        }
        out.extend_from_slice(b"\nendobj\n");
    };
    object(out, "/Type/Catalog/Pages 2 0 R", None);
    object(out, "/Type/Pages/Kids[3 0 R]/Count 1", None);
    let mut dict = format!(
        "/Type/Page/Parent 2 0 R/MediaBox[0 0 {width} {height}]/Contents 4 0 R/Resources<</XObject<<"
    );
    for n in 0..used.len() {
        dict.push_str(&format!("/F{n} {} 0 R", n + 5));
    }
    dict.push_str(">>>>");
    object(out, &dict, None);
    object(out, "", Some(&page));
    let (mut form, mut path) = (Vec::new(), Vec::new());
    let narrow = |form: &mut Vec<u8>, d: &str| {
        write_matrix(form, TRANSFORM);
        write_outline(form, d.as_bytes());
    };
    for &shape in &used {
        form.clear();
        match shape {
            Shape::Glyph(g) => narrow(&mut form, outline(&PATHS, g)),
            Shape::Italic(g) => narrow(&mut form, outline(&ITALIC_PATHS, g)),
            Shape::Wide(g) => {
                let font = font.expect("full-width shapes come from the font");
                path.clear();
                font.write_path(g.index, g.weight, &mut path);
                write_matrix(&mut form, font.transform());
                write_outline(&mut form, &path);
            }
            Shape::Dots(mask) => {
                for (cx, cy) in dots(mask) {
                    write_dot(&mut form, cx, cy);
                }
                form.extend_from_slice(b"f");
            }
        }
        // The box clips: generous, as outlines overshoot their cell a little.
        object(
            out,
            "/Type/XObject/Subtype/Form/BBox[-2 -2 4 4]",
            Some(&form),
        );
    }
    let xref = out.len();
    let _ = write!(out, "xref\n0 {}\n0000000000 65535 f \n", offsets.len() + 1);
    // Each entry is exactly 20 bytes, its trailing space included.
    for offset in &offsets {
        let _ = writeln!(out, "{offset:010} 00000 n ");
    }
    let _ = write!(
        out,
        "trailer\n<</Size {}/Root 1 0 R>>\nstartxref\n{xref}\n%%EOF",
        offsets.len() + 1
    );
}

/// The fill color last set, so it is only set when it changes.
struct Colors(Option<Rgb>);

impl Colors {
    fn set(&mut self, out: &mut Vec<u8>, c: Rgb) {
        if self.0 == Some(c) {
            return;
        }
        self.0 = Some(c);
        for v in [c.r, c.g, c.b] {
            write_channel(out, v);
            out.push(b' ');
        }
        out.extend_from_slice(b"rg\n");
    }
}

/// A color channel as a fraction of 1, to three decimals: enough to round
/// back to the same 8-bit value (the error is at most 0.13 of a step).
fn write_channel(out: &mut Vec<u8>, v: u8) {
    let n = (v as u32 * 1000 + 127) / 255;
    match n {
        0 => out.push(b'0'),
        1000 => out.push(b'1'),
        _ => {
            let digits = format!("{n:03}");
            let _ = write!(out, ".{}", digits.trim_end_matches('0'));
        }
    }
}

/// An SVG `matrix(a b c d e f)` transform as a PDF matrix, scaled by a
/// third, for outlines written at three times their size.
fn write_matrix(out: &mut Vec<u8>, svg: &str) {
    let m: Vec<f64> = svg
        .strip_prefix("matrix(")
        .and_then(|s| s.strip_suffix(')'))
        .expect("an SVG matrix")
        .split(' ')
        .map(|v| v.parse().expect("a number"))
        .collect();
    let _ = writeln!(
        out,
        "{} {} {} {} {} {} cm",
        m[0] / 3.0,
        m[1] / 3.0,
        m[2] / 3.0,
        m[3] / 3.0,
        m[4],
        m[5]
    );
}

/// A glyph's outline (`write_path`), then a fill (nonzero, as in SVG).
fn write_outline(out: &mut Vec<u8>, d: &[u8]) {
    write_path(out, d, (0, 0));
    out.extend_from_slice(b"f");
}

/// Compact SVG path data (build/glyphs.py's: relative commands m, l, h, v,
/// q, t, c, z, integer arguments, a letter only where the command changes),
/// moved by `origin`, as PDF path operators at three times the size.
/// Quadratics become their exact cubics, whose control points lie two thirds
/// of the way from each end to the quadratic's.
fn write_path(out: &mut Vec<u8>, d: &[u8], origin: (i64, i64)) {
    // The current point, the subpath's start, and the last quadratic's
    // control point (for t), in path units.
    let ((mut x, mut y), mut start) = (origin, origin);
    let mut ctrl: Option<(i64, i64)> = None;
    let mut cmd = 0;
    let mut first = false;
    let mut args = [0i64; 6];
    let mut at = 0;
    loop {
        while at < d.len() && d[at] == b' ' {
            at += 1;
        }
        let Some(&c) = d.get(at) else { break };
        if c.is_ascii_alphabetic() {
            (cmd, first) = (c, true);
            at += 1;
            if cmd == b'z' {
                out.extend_from_slice(b"h\n");
                (x, y) = start;
                ctrl = None;
            }
            continue;
        }
        let arity = match cmd {
            b'h' | b'v' => 1,
            b'm' | b'l' | b't' => 2,
            b'q' => 4,
            b'c' => 6,
            _ => panic!("path data {:?} has a number after {:?}", d, cmd as char),
        };
        for arg in &mut args[..arity] {
            while d[at] == b' ' {
                at += 1;
            }
            let neg = d[at] == b'-';
            at += neg as usize;
            let digits = d[at..].iter().take_while(|b| b.is_ascii_digit()).count();
            assert!(digits > 0, "path data {d:?} has a non-integer at {at}");
            let n = std::str::from_utf8(&d[at..at + digits]).unwrap();
            *arg = n.parse::<i64>().unwrap() * if neg { -1 } else { 1 };
            at += digits;
        }
        let a = args;
        let (x0, y0) = (x, y);
        // A curve's cubic control points and end, at three times the size.
        let cubic = match cmd {
            b'q' | b't' => {
                // t's control point mirrors the last quadratic's, or is the
                // current point after anything else.
                let (qx, qy) = match cmd {
                    b'q' => (x0 + a[0], y0 + a[1]),
                    _ => ctrl.map_or((x0, y0), |(qx, qy)| (2 * x0 - qx, 2 * y0 - qy)),
                };
                let (dx, dy) = if cmd == b'q' {
                    (a[2], a[3])
                } else {
                    (a[0], a[1])
                };
                (x, y) = (x0 + dx, y0 + dy);
                ctrl = Some((qx, qy));
                Some([
                    x0 + 2 * qx,
                    y0 + 2 * qy,
                    x + 2 * qx,
                    y + 2 * qy,
                    3 * x,
                    3 * y,
                ])
            }
            b'c' => {
                (x, y) = (x0 + a[4], y0 + a[5]);
                ctrl = None;
                let p = [x0 + a[0], y0 + a[1], x0 + a[2], y0 + a[3], x, y];
                Some(p.map(|v| 3 * v))
            }
            _ => None,
        };
        match cubic {
            Some(p) => {
                let _ = writeln!(
                    out,
                    "{} {} {} {} {} {} c",
                    p[0], p[1], p[2], p[3], p[4], p[5]
                );
            }
            None => {
                match cmd {
                    b'h' => x += a[0],
                    b'v' => y += a[0],
                    _ => (x, y) = (x0 + a[0], y0 + a[1]),
                }
                // m's further pairs are lines.
                let op = if cmd == b'm' && first { 'm' } else { 'l' };
                if op == 'm' {
                    start = (x, y);
                }
                let _ = writeln!(out, "{} {} {op}", 3 * x, 3 * y);
                ctrl = None;
            }
        }
        first = false;
    }
}

/// A braille dot, a circle of radius `DOT_R` at (`cx`, `cy`), in cells, as
/// four cubics (the usual approximation, within 0.03% of the radius).
fn write_dot(out: &mut Vec<u8>, cx: &str, cy: &str) {
    let (cx, cy, r): (f64, f64, f64) = (
        cx.parse().unwrap(),
        cy.parse().unwrap(),
        DOT_R.parse().unwrap(),
    );
    let k = r * 0.552_284_75;
    let _ = writeln!(out, "{:.4} {cy} m", cx + r);
    // A quarter at a time, from the right, then the bottom, left and top.
    for [ax, ay, bx, by, ex, ey] in [
        [r, k, k, r, 0.0, r],
        [-k, r, -r, k, -r, 0.0],
        [-r, -k, -k, -r, 0.0, -r],
        [k, -r, r, -k, r, 0.0],
    ] {
        let _ = writeln!(
            out,
            "{:.4} {:.4} {:.4} {:.4} {:.4} {:.4} c",
            cx + ax,
            cy + ay,
            cx + bx,
            cy + by,
            cx + ex,
            cy + ey
        );
    }
    out.extend_from_slice(b"h\n");
}

#[cfg(test)]
mod tests {
    use super::super::tests::{LIGHT, Tone, solid, style};
    use super::*;
    use crate::render::ColorMode;
    use crate::text::Text;

    fn converted(d: &str) -> String {
        let mut out = Vec::new();
        write_outline(&mut out, d.as_bytes());
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn lines_are_tripled_and_absolute() {
        // m's second pair is a line; h and v move along one axis; z returns
        // to the start, and a relative m then starts from there.
        assert_eq!(
            converted("m10 20 5 0h-2v3zm1 1l1-1z"),
            "30 60 m\n45 60 l\n39 60 l\n39 69 l\nh\n33 63 m\n36 60 l\nh\nf"
        );
    }

    #[test]
    fn quadratics_become_exact_cubics() {
        // From (0, 0) to (6, 0) through control (3, 3): cubic controls at
        // (2, 2) and (4, 2), tripled. t mirrors the control: through (9, -3)
        // to (12, 0), so controls (8, -2), (10, -2).
        assert_eq!(
            converted("m0 0q3 3 6 0t6 0"),
            "0 0 m\n6 6 12 6 18 0 c\n24 -6 30 -6 36 0 c\nf"
        );
        // A t after anything but a quadratic is controlled by the current
        // point: a straight line, as a cubic.
        assert_eq!(converted("m0 0t3 0"), "0 0 m\n0 0 3 0 9 0 c\nf");
    }

    #[test]
    fn cubics_are_relative_to_their_start() {
        assert_eq!(converted("m1 1c1 0 2 1 2 2"), "3 3 m\n6 3 9 6 9 9 c\nf");
    }

    #[test]
    fn every_glyph_outline_converts() {
        // Recursive's, and the CJK fixture's (as `Font::write_path` spells
        // them, a cjk.rs test checks): each starts with a move and closes
        // every subpath.
        let fixture = include_str!("../testdata/cjk-fixture.paths");
        let cjk = fixture.lines().map(|l| l.splitn(3, ' ').nth(2).unwrap());
        let recursive = PATHS.iter().chain(ITALIC_PATHS.iter()).map(|p| p.1);
        for d in recursive.chain(cjk) {
            let s = converted(d);
            assert!(
                s.starts_with(|c: char| c.is_ascii_digit() || c == '-'),
                "{d}"
            );
            assert!(s.lines().next().unwrap().ends_with(" m"), "{d}");
            assert!(s.ends_with("h\nf"), "{d}");
        }
    }

    /// `colors` as a row of solid cells, drawn as a PDF: braille, or ascii
    /// with tints and full-width text from the fixture.
    fn pdf(colors: &[Tone], braille: bool, text: Option<&str>) -> String {
        render(colors, braille, text, (None, None))
    }

    /// `colors` as ascii on a page of the given size.
    fn pdf_sized(colors: &[Tone], page: (Option<f64>, Option<f64>)) -> String {
        render(colors, false, None, page)
    }

    fn render(
        colors: &[Tone],
        braille: bool,
        text: Option<&str>,
        page: (Option<f64>, Option<f64>),
    ) -> String {
        let mut img = solid(colors);
        let style = Style {
            pdf: true,
            page,
            ..style(ColorMode::True, LIGHT, 50)
        };
        let mut out = Vec::new();
        if braille {
            super::super::braille(&mut img, style, 40, &mut out);
        } else {
            let text = text.map(|s| Text::raw(s, false));
            let font = Font::fixture();
            super::super::ascii(&mut img, style, text.as_ref(), Some(&font), &mut out);
        }
        String::from_utf8(out).unwrap()
    }

    /// Check `s` is a well-formed PDF: every object where the cross-reference
    /// table says, every stream as long as its dictionary says; and return
    /// its objects.
    fn objects(s: &str) -> Vec<&str> {
        assert!(s.starts_with("%PDF-1.4\n") && s.ends_with("%%EOF"), "{s}");
        let xref: usize = s
            .rsplit("startxref\n")
            .next()
            .unwrap()
            .lines()
            .next()
            .unwrap()
            .parse()
            .unwrap();
        assert!(s[xref..].starts_with("xref\n0 "), "{s}");
        let mut lines = s[xref..].lines().skip(1);
        let count: usize = lines.next().unwrap()[2..].parse().unwrap();
        assert_eq!(lines.next(), Some("0000000000 65535 f "));
        let objects: Vec<&str> = (1..count)
            .map(|n| {
                let at: usize = lines.next().unwrap()[..10].parse().unwrap();
                let obj = &s[at..at + s[at..].find("\nendobj\n").unwrap()];
                assert!(obj.starts_with(&format!("{n} 0 obj\n<<")), "{obj}");
                if let Some((dict, rest)) = obj.split_once(">>stream\n") {
                    let len: usize = dict.rsplit("/Length ").next().unwrap().parse().unwrap();
                    assert_eq!(&rest[len..], "\nendstream", "{obj}");
                }
                obj
            })
            .collect();
        assert!(s.contains(&format!("trailer\n<</Size {count}/Root 1 0 R>>")));
        objects
    }

    #[test]
    fn ascii_is_a_page_of_forms() {
        // A dark cell on paper: tinted, and its glyph drawn as a form.
        let s = pdf(&[(20, 40, 60), (255, 255, 255)], false, None);
        let objs = objects(&s);
        assert_eq!(objs.len(), 5, "{s}");
        // 7.5 points per unit: 2×2 units.
        assert!(objs[2].contains("/MediaBox[0 0 15 15]") && objs[2].contains("/F0 5 0 R"));
        let page = objs[3];
        assert!(
            page.contains("7.5 0 0 -7.5 0 15 cm\n1 1 1 rg\n0 0 2 2 re f\n"),
            "{page}"
        );
        // The tint as in the SVG (#97a5b0), then the glyph in its color.
        assert!(page.contains(".592 .647 .69 rg\n0 0 1 2 re f\n"), "{page}");
        assert!(
            page.contains(".184 .29 .38 rg\nq 1 0 0 1 0 0 cm /F0 Do Q\n"),
            "{page}"
        );
        assert!(objs[4].contains("/Subtype/Form/BBox[-2 -2 4 4]"), "{s}");
        assert!(objs[4].ends_with(" c\nh\nf\nendstream"), "{s}");
    }

    #[test]
    fn mask_clips_the_art_and_its_paper() {
        let style = Style {
            pdf: true,
            mask: Some(("AB", 30.0)),
            ..style(ColorMode::True, LIGHT, 0)
        };
        let mut out = Vec::new();
        super::super::ascii(&mut solid(&[(0, 0, 0); 2]), style, None, None, &mut out);
        let s = String::from_utf8(out).unwrap();
        // After the page's matrix, both letters as one clip with nothing
        // drawn before it, then the paper and the art.
        let (_, rest) = objects(&s)[3].split_once("7.5 0 0 -7.5 0 15 cm\n").unwrap();
        let (clip, art) = rest.split_once("W n\n").unwrap();
        assert!(!clip.contains("f\n") && clip.ends_with("h\n"), "{s}");
        let (inverse, art) = art.split_once('\n').unwrap();
        assert!(art.starts_with("1 1 1 rg\n0 0 2 2 re f\n"), "{s}");
        assert!(art.contains(" Do Q\n"), "{s}");
        // The two matrices cancel out.
        let matrix = |s: &str| -> Vec<f64> {
            let s = s.strip_suffix(" cm").unwrap();
            s.split(' ').map(|v| v.parse().unwrap()).collect()
        };
        let (m, i) = (matrix(clip.lines().next().unwrap()), matrix(inverse));
        for (x, y) in [(0.0, 0.0), (1.0, 0.0), (0.0, 1.0)] {
            let (u, v) = (i[0] * x + i[2] * y + i[4], i[1] * x + i[3] * y + i[5]);
            let (u, v) = (m[0] * u + m[2] * v + m[4], m[1] * u + m[3] * v + m[5]);
            assert!((u - x).abs() < 1e-9 && (v - y).abs() < 1e-9, "{s}");
        }
    }

    #[test]
    fn each_shape_is_one_form() {
        // The same glyph in three cells is one form, drawn three times; a
        // full-width glyph is another, at its cell.
        let k = (0, 0, 0);
        let s = pdf(&[k; 6], false, Some("aaa鸞 "));
        let objs = objects(&s);
        assert_eq!(objs.len(), 6, "{s}");
        assert_eq!(objs[3].matches("/F0 Do").count(), 3, "{s}");
        assert!(objs[3].contains("q 1 0 0 1 3 0 cm /F1 Do Q"), "{s}");
    }

    #[test]
    fn braille_dots_are_circles() {
        let s = pdf(&[(0, 0, 0)], true, None);
        let objs = objects(&s);
        assert_eq!(objs.len(), 5, "{s}");
        // Eight dots of four quarters each.
        assert_eq!(objs[4].matches(" c\n").count(), 32, "{s}");
        assert!(objs[4].contains("\n0.4700 0.25 m\n"), "{s}");
    }

    #[test]
    fn page_size_follows_the_art() {
        // 600×390 units: 7.5 points each by default; one side given, the
        // other keeps the art's proportions; both, exactly those.
        assert_eq!(page_size(600, 390, (None, None)), (4500.0, 2925.0));
        assert_eq!(
            page_size(600, 390, (None, Some(2232.0))),
            (3433.846153846154, 2232.0)
        );
        assert_eq!(page_size(600, 390, (Some(600.0), None)), (600.0, 390.0));
        assert_eq!(page_size(600, 390, (Some(10.0), Some(20.0))), (10.0, 20.0));
        assert_eq!(Num(3433.846153846154).to_string(), "3433.846154");
        assert_eq!(Num(2232.0).to_string(), "2232");
    }

    #[test]
    fn print_size_scales_the_page() {
        // One 1×2-unit cell on a page 1 inch tall: 36 points per unit.
        let s = pdf_sized(&[(0, 0, 0)], (None, Some(72.0)));
        let objs = objects(&s);
        assert!(objs[2].contains("/MediaBox[0 0 36 72]"), "{s}");
        assert!(objs[3].starts_with("4 0 obj\n<</Length "), "{s}");
        assert!(objs[3].contains("stream\n36 0 0 -36 0 72 cm\n"), "{s}");
    }

    #[test]
    fn channels_round_trip() {
        for v in 0..=255u8 {
            let mut out = Vec::new();
            write_channel(&mut out, v);
            let f: f64 = std::str::from_utf8(&out).unwrap().parse().unwrap();
            assert_eq!((f * 255.0).round() as u8, v);
        }
    }

    #[test]
    fn matrix_is_scaled_by_a_third() {
        let mut out = Vec::new();
        write_matrix(&mut out, "matrix(3 0 0 6 -1 2)");
        assert_eq!(out, b"1 0 0 2 -1 2 cm\n");
    }
}

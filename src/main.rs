#[cfg(not(any(
    feature = "png",
    feature = "jpeg",
    feature = "gif",
    feature = "webp",
    feature = "bmp"
)))]
compile_error!("enable at least one image format feature (png, jpeg, gif, webp, bmp)");

#[cfg(feature = "svg")]
mod cjk;
mod color;
mod decode;
mod image;
#[cfg(feature = "svg")]
mod recursive;
mod render;
mod resize;
#[cfg(feature = "svg")]
mod svg;
mod term;
mod text;

use color::Rgb;
use image::Image;
use render::{Backdrop, ColorMode};
use std::io::{IsTerminal, Write};
use std::process;

const VERSION: &str = env!("CARGO_PKG_VERSION");
const LOGO: &[u8] = include_bytes!("../assets/banana.png");

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let opts = match parse_args(&args, detect_color_support()) {
        Ok(Command::Render(opts)) => opts,
        Ok(Command::Help { color, light }) => return print_help(color, light),
        Ok(Command::Version) => return emit(format!("hype v{VERSION}\n").as_bytes()),
        Err(e) => fail(&e),
    };

    // Read before the image is decoded, so a bad text fails fast.
    let text = opts.text.as_deref().map(read_text);
    let mut out = if opts.svg {
        svg_out(&opts, text)
    } else {
        text_art(&opts, text)
    };
    out.push(b'\n');

    emit(&out);
}

/// Report `msg` as hype's one-line error and exit with status 1.
fn fail(msg: &str) -> ! {
    eprintln!("hype: {msg}");
    process::exit(1);
}

/// `--text`'s bytes, read from `path` (stdin for "-"), and its name for
/// messages.
fn read_text(path: &str) -> (Vec<u8>, String) {
    if path != "-" {
        let bytes =
            std::fs::read(path).unwrap_or_else(|e| fail(&format!("cannot read '{path}': {e}")));
        return (bytes, format!("'{path}'"));
    }
    // Waiting on keyboard input would look like a hang.
    if std::io::stdin().is_terminal() {
        fail("--text reads stdin, but stdin is a terminal (pipe text in, or give a file)");
    }
    let mut bytes = Vec::new();
    if let Err(e) = std::io::Read::read_to_end(&mut std::io::stdin(), &mut bytes) {
        fail(&format!("cannot read stdin: {e}"));
    }
    (bytes, "stdin".to_string())
}

/// `--text` (bytes and name) prepared for drawing; `has_wide` says which
/// full-width characters can be drawn.
fn prepare(
    opts: &Opts,
    (bytes, name): (Vec<u8>, String),
    has_wide: impl Fn(char) -> bool,
) -> text::Text {
    text::Text::prepare(&bytes, opts.vertical, has_wide)
        .unwrap_or_else(|| fail(&format!("{name} has no printable text")))
}

/// The first image at its output size, with any further ones (`--layer`)
/// each fit inside it, centered, and composited over it in order.
fn load_image(opts: &Opts) -> Image {
    let (base, layers) = opts
        .images
        .split_first()
        .expect("parse_args requires an image");
    let term_width = term::width().unwrap_or(80);
    let mut img = open(base, |img_w, img_h| {
        target_size(opts.width, opts.height, term_width, img_w, img_h)
    });
    let (w, h) = (img.width, img.height);
    for path in layers {
        img.overlay(&open(path, |img_w, img_h| fit_size(w, h, img_w, img_h)));
    }
    img
}

/// Terminal text art.
fn text_art(opts: &Opts, text: Option<(Vec<u8>, String)>) -> Vec<u8> {
    // A terminal draws any full-width character.
    let text = text.map(|t| prepare(opts, t, |_| true));
    let img = &mut load_image(opts);
    let bd = opts.backdrop;
    let mut out = Vec::with_capacity(img.width * img.height * 12);
    match opts.mode {
        Mode::Block => render::render_block(img, opts.color, bd, &mut out),
        Mode::Braille => render::render_braille(img, opts.color, opts.threshold, bd, &mut out),
        Mode::Ascii => match &text {
            Some(t) => render::render_text(img, opts.color, bd, t, &mut out),
            None => render::render_ascii(img, opts.color, bd, &mut out),
        },
    }
    out
}

/// `--svg`: full-width text is drawn from the `--lang` glyph data.
#[cfg(feature = "svg")]
fn svg_out(opts: &Opts, text: Option<(Vec<u8>, String)>) -> Vec<u8> {
    let font = opts
        .lang
        .map(|lang| cjk::Font::open(lang).unwrap_or_else(|e| fail(&e)));
    let text = text.map(|(bytes, name)| {
        // Without glyphs, CJK is dropped. Say so, as a CJK text would
        // otherwise quietly come out as whatever ASCII it has (its ellipses,
        // say); but don't refuse, as a stray CJK character in mostly ASCII
        // text (source code's test literals) is no reason to.
        let cjk = || {
            String::from_utf8_lossy(&bytes)
                .chars()
                .any(|c| text::is_wide(c) && !c.is_whitespace())
        };
        if font.is_none() && cjk() {
            eprintln!(
                "hype: warning: {name} has some CJK characters which will be skipped without --lang (ja, zh)"
            );
        }
        prepare(opts, (bytes, name), |c| {
            font.as_ref().is_some_and(|f| f.has(c))
        })
    });
    let mut img = load_image(opts);
    let style = svg::Style {
        color: opts.color,
        backdrop: opts.backdrop,
        tint: opts.tint,
        mask: opts
            .mask
            .as_deref()
            .map(|text| (text, opts.mask_rotate.unwrap_or(0.0))),
        strong: opts.strong,
        pdf: opts.pdf,
        page: opts.print,
    };
    let mut out = Vec::new();
    match opts.mode {
        Mode::Braille => svg::braille(&mut img, style, opts.threshold, &mut out),
        _ => svg::ascii(&mut img, style, text.as_ref(), font.as_ref(), &mut out),
    }
    out
}

#[cfg(not(feature = "svg"))]
fn svg_out(_: &Opts, _: Option<(Vec<u8>, String)>) -> Vec<u8> {
    unreachable!("parse_args rejects --svg without the svg feature");
}

fn open(path: &str, size: impl Fn(usize, usize) -> (usize, usize)) -> Image {
    decode::load(path, size).unwrap_or_else(|e| fail(&format!("cannot open '{path}': {e}")))
}

/// Resampled pixel dimensions: every mode samples each character cell as
/// 2×4 subpixels. A side not given follows the image's aspect ratio (cells
/// are about twice as tall as wide); with neither, the width is
/// `default_cols`. Both given: stretch.
fn target_size(
    width: Option<usize>,
    height: Option<usize>,
    default_cols: usize,
    img_w: usize,
    img_h: usize,
) -> (usize, usize) {
    let (cols, rows) = match (width, height) {
        (Some(cols), Some(rows)) => (cols, rows),
        (None, Some(rows)) => ((rows * 2 * img_w + img_h / 2) / img_h, rows),
        (cols, None) => {
            let cols = cols.unwrap_or(default_cols).max(1);
            let rows = ((cols as f64 * img_h as f64 / img_w as f64) as usize).div_ceil(2);
            (cols, rows)
        }
    };
    (cols.max(1) * 2, rows.max(1) * 4)
}

/// Largest size with the image's aspect ratio that fits a `canvas_w`×`canvas_h`
/// canvas. Subpixels are about square, so no cell-shape correction is needed.
fn fit_size(canvas_w: usize, canvas_h: usize, img_w: usize, img_h: usize) -> (usize, usize) {
    if img_w * canvas_h <= img_h * canvas_w {
        let w = (img_w * canvas_h + img_h / 2) / img_h;
        (w.clamp(1, canvas_w), canvas_h)
    } else {
        let h = (img_h * canvas_w + img_w / 2) / img_w;
        (canvas_w, h.clamp(1, canvas_h))
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Block,
    Braille,
    Ascii,
}

/// `--lang`: whose glyph data `--svg` draws full-width text from. Never
/// guessed from the text.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Lang {
    Ja,
    Zh,
}

struct Opts {
    images: Vec<String>,
    layer: bool,
    width: Option<usize>,
    height: Option<usize>,
    mode: Mode,
    color: ColorMode,
    threshold: u8,
    /// `--bg` and `--light`.
    backdrop: Backdrop,
    text: Option<String>,
    /// `--vertical`: text set in columns.
    vertical: bool,
    /// `--svg` or `--pdf`: vector output.
    svg: bool,
    /// `--pdf`: that output as a PDF.
    pdf: bool,
    /// `--print-width`, `--print-height`: the PDF's page size, in points.
    print: (Option<f64>, Option<f64>),
    lang: Option<Lang>,
    /// `--tint` strength, percent of the ink (0: off).
    tint: u32,
    /// `--mask`: text the SVG is drawn only inside, lines as given.
    mask: Option<String>,
    /// `--mask-rotate`: that text's rotation, degrees clockwise.
    mask_rotate: Option<f64>,
    /// `--strong`: SVG ascii and text all in the heaviest weight.
    strong: bool,
}

/// What the arguments ask for.
enum Command {
    /// The help, styled for the color mode and background asked for.
    Help {
        color: ColorMode,
        light: bool,
    },
    Version,
    /// Draw an image: there is at least one.
    Render(Opts),
}

/// Detect terminal color support from environment variables.
fn detect_color_support() -> ColorMode {
    // COLORTERM=truecolor or 24bit indicates 24-bit color support
    if let Ok(ct) = std::env::var("COLORTERM")
        && (ct == "truecolor" || ct == "24bit")
    {
        return ColorMode::True;
    }
    // Fall back to 256-color (safe for xterm-256color and most modern terminals)
    ColorMode::Ansi256
}

fn parse_args(args: &[String], default_color: ColorMode) -> Result<Command, String> {
    let mut opts = Opts {
        images: Vec::new(),
        layer: false,
        width: None,
        height: None,
        mode: Mode::Ascii,
        color: default_color,
        threshold: 40,
        backdrop: Backdrop {
            bg: None,
            light: false,
        },
        text: None,
        vertical: false,
        svg: false,
        pdf: false,
        print: (None, None),
        lang: None,
        tint: 0,
        mask: None,
        mask_rotate: None,
        strong: false,
    };
    let (mut help, mut version) = (false, false);
    let mut mode = None;
    let mut color = None;
    let mut threshold = None;
    let mut svg = false;
    // The word a bare --text took as its file, for the error if that left
    // no image (`--text img.png`, meant as stdin).
    let mut text_word = None;

    let mut args = Args {
        rest: args,
        inline: None,
    };
    while let Some(name) = args.next() {
        match name {
            "-h" | "--help" | "help" => help = true,
            "-v" | "--version" => version = true,
            "-l" | "--layer" => opts.layer = true,
            "-w" | "--width" => {
                let val = args.value("width")?;
                opts.width = Some(parse_num(val, "width")?);
            }
            "-H" | "--height" => {
                let val = args.value("height")?;
                opts.height = Some(parse_num(val, "height")?);
            }
            "-m" | "--mode" => {
                let val = args.value("mode")?;
                mode = Some(match val {
                    "block" => Mode::Block,
                    "braille" => Mode::Braille,
                    "ascii" => Mode::Ascii,
                    _ => return Err(format!("unknown mode '{val}' (block, braille, ascii)")),
                });
            }
            "--text" => {
                // Without a file: stdin.
                let given = args.inline.is_some();
                let file = args.optional("text")?;
                if !given {
                    text_word = file;
                }
                opts.text = Some(home(file.unwrap_or("-")));
            }
            "-c" | "--color" => {
                let val = args.value("color")?;
                color = Some(match val {
                    "true" => ColorMode::True,
                    "256" => ColorMode::Ansi256,
                    "gray" | "grey" => ColorMode::Gray,
                    _ => return Err(format!("unknown color mode '{val}' (true, 256, gray)")),
                });
            }
            "--vertical" => opts.vertical = true,
            "--svg" => svg = true,
            "--pdf" => opts.pdf = true,
            "--print-width" => {
                let val = args.value("print-width")?;
                opts.print.0 = Some(parse_length(val, "print-width")?);
            }
            "--print-height" => {
                let val = args.value("print-height")?;
                opts.print.1 = Some(parse_length(val, "print-height")?);
            }
            "--lang" => {
                let val = args.value("lang")?;
                opts.lang = Some(match val {
                    "ja" => Lang::Ja,
                    "zh" => Lang::Zh,
                    _ => return Err(format!("unknown language '{val}' (ja, zh)")),
                });
            }
            "--tint" => {
                opts.tint = match args.optional("tint")? {
                    Some(v) => match parse_num(v, "tint")? {
                        n @ 0..=100 => n,
                        _ => return Err("tint must be 0-100".into()),
                    },
                    // At 75, pale glyphs wash out.
                    None => 50,
                };
            }
            "--mask" => {
                let val = args.value("mask")?;
                // Recursive's outlines are printable ASCII; an empty line
                // would only shrink the rest.
                if let Some(c) = val
                    .chars()
                    .find(|&c| c != '\n' && !(' '..='~').contains(&c))
                {
                    return Err(format!(
                        "--mask takes printable ASCII and newlines, not {c:?}"
                    ));
                }
                if val.split('\n').any(|l| l.trim().is_empty()) {
                    return Err("--mask has an empty line".into());
                }
                opts.mask = Some(val.to_string());
            }
            "--mask-rotate" => {
                let val = args.value("mask-rotate")?;
                let degrees: f64 = parse_num(val, "mask-rotate")?;
                // "nan" and "inf" parse.
                if !degrees.is_finite() {
                    return Err(format!("invalid number for --mask-rotate: '{val}'"));
                }
                opts.mask_rotate = Some(degrees);
            }
            "-t" | "--threshold" => {
                let val = args.value("threshold")?;
                let n = parse_num::<u16>(val, "threshold")?;
                if n > 255 {
                    return Err("threshold must be 0-255".into());
                }
                threshold = Some(n as u8);
            }
            "-b" | "--bg" => {
                let val = args.value("bg")?;
                opts.backdrop.bg = Some(parse_bg(val)?);
            }
            "--light" => opts.backdrop.light = true,
            "--strong" => opts.strong = true,
            other => {
                if other.starts_with('-') {
                    return Err(format!("unknown option '{other}'"));
                }
                opts.images.push(other.to_string());
            }
        }
        if args.inline.is_some() {
            return Err(format!("{name} takes no value"));
        }
    }
    if svg && opts.pdf {
        return Err("--svg and --pdf are alternatives; give one".into());
    }
    // From here, `svg` is either: the same drawing, as SVG or PDF.
    opts.svg = svg || opts.pdf;
    opts.mode = match (mode, &opts.text) {
        (None | Some(Mode::Ascii), Some(_)) => Mode::Ascii,
        (Some(_), Some(_)) => return Err("--text works in ascii mode only".into()),
        (m, None) => m.unwrap_or(Mode::Ascii),
    };
    // Options that would have no effect are errors, not silently ignored.
    if let Some(t) = threshold {
        if opts.mode != Mode::Braille {
            return Err("--threshold works in braille mode only".into());
        }
        opts.threshold = t;
    }
    let flag = if opts.pdf { "--pdf" } else { "--svg" };
    if opts.svg {
        if !cfg!(feature = "svg") {
            return Err(format!("{flag} is not in this build (cargo feature svg)"));
        }
        if opts.mode == Mode::Block {
            return Err(format!("{flag} draws ascii or braille mode, not block"));
        }
        // A file has no terminal to detect: full color unless asked.
        opts.color = color.unwrap_or(ColorMode::True);
    } else if opts.tint > 0 {
        return Err("--tint works with --svg or --pdf only".into());
    } else if opts.mask.is_some() {
        return Err("--mask works with --svg or --pdf only".into());
    } else if let Some(c) = color {
        opts.color = c;
    }
    if opts.mask_rotate.is_some() && opts.mask.is_none() {
        return Err("--mask-rotate works with --mask only".into());
    }
    if opts.print != (None, None) && !opts.pdf {
        return Err("--print-width and --print-height work with --pdf only".into());
    }
    if opts.vertical && opts.text.is_none() {
        return Err("--vertical works with --text only".into());
    }
    // The terminal draws full-width text itself, so only SVG needs glyphs.
    if opts.lang.is_some() && !(opts.svg && opts.text.is_some()) {
        return Err("--lang works with --svg or --pdf, and --text, only".into());
    }
    if opts.strong && !(opts.svg && opts.mode == Mode::Ascii) {
        return Err("--strong works with --svg or --pdf in ascii mode (and --text) only".into());
    }
    // Several images are only layered when asked for, so a stray argument or
    // an unexpected glob match stays an error.
    if let [_, extra, ..] = &opts.images[..]
        && !opts.layer
    {
        return Err(format!(
            "unexpected argument '{extra}' (use --layer to overlay images)"
        ));
    }
    if help {
        let (color, light) = (opts.color, opts.backdrop.light);
        return Ok(Command::Help { color, light });
    }
    if version {
        return Ok(Command::Version);
    }
    if opts.images.is_empty() {
        return Err(match text_word {
            Some(word) => format!(
                "no image specified (--text took '{word}' as its file; \
                 for stdin, put --text last or use --text -)"
            ),
            None => "no image specified (use -h for help)".into(),
        });
    }
    Ok(Command::Render(opts))
}

/// `path` with a leading `~/` expanded to $HOME. Shells expand `~` only at
/// the start of a word, so `--text=~/book.txt` arrives unexpanded.
fn home(path: &str) -> String {
    match (path.strip_prefix("~/"), std::env::var("HOME")) {
        (Some(rest), Ok(home)) => format!("{home}/{rest}"),
        _ => path.to_string(),
    }
}

/// The arguments not yet read.
struct Args<'a> {
    rest: &'a [String],
    /// The value attached to the current option with '=', until it is taken.
    inline: Option<&'a str>,
}

impl<'a> Args<'a> {
    /// The next argument, without the value a long option may have attached.
    fn next(&mut self) -> Option<&'a str> {
        let arg = self.word()?;
        match arg.split_once('=') {
            Some((name, value)) if name.starts_with("--") => {
                self.inline = Some(value);
                Some(name)
            }
            _ => Some(arg),
        }
    }

    /// The next argument, whole.
    fn word(&mut self) -> Option<&'a str> {
        let (first, rest) = self.rest.split_first()?;
        self.rest = rest;
        Some(first)
    }

    /// A required value: attached with '=' (and then not empty), else the
    /// next argument.
    fn value(&mut self, name: &str) -> Result<&'a str, String> {
        let value = match self.inline.take() {
            Some(v) => Some(v).filter(|v| !v.is_empty()),
            None => self.word(),
        };
        value.ok_or_else(|| format!("missing value for --{name}"))
    }

    /// An optional value: as `value`, but none when there is no next
    /// argument or it is an option ('-' alone is a value: stdin).
    fn optional(&mut self, name: &str) -> Result<Option<&'a str>, String> {
        let option = |next: &String| next.starts_with('-') && next != "-";
        if self.inline.is_none() && self.rest.first().is_none_or(option) {
            return Ok(None);
        }
        self.value(name).map(Some)
    }
}

fn parse_num<T: std::str::FromStr>(val: &str, name: &str) -> Result<T, String> {
    val.parse::<T>()
        .map_err(|_| format!("invalid number for --{name}: '{val}'"))
}

/// A print length, a positive number and its unit (in, cm, mm or pt), in
/// points. The unit is required: a bare number could be inches or points.
fn parse_length(val: &str, name: &str) -> Result<f64, String> {
    let split = val
        .find(|c: char| c.is_ascii_alphabetic())
        .unwrap_or(val.len());
    let (num, unit) = val.split_at(split);
    let per = match unit {
        "in" => 72.0,
        "cm" => 72.0 / 2.54,
        "mm" => 72.0 / 25.4,
        "pt" => 1.0,
        _ => {
            return Err(format!(
                "--{name} needs a unit: in, cm, mm or pt (e.g. 31in), not '{val}'"
            ));
        }
    };
    match num.parse::<f64>() {
        Ok(n) if n > 0.0 && n.is_finite() => Ok(n * per),
        _ => Err(format!("invalid length for --{name}: '{val}'")),
    }
}

fn parse_bg(s: &str) -> Result<Rgb, String> {
    match s {
        "black" => Ok(Rgb::BLACK),
        "white" => Ok(Rgb::WHITE),
        _ => {
            let parts: Vec<&str> = s.split(',').collect();
            let &[r, g, b] = &parts[..] else {
                return Err(format!("invalid bg '{s}' (use black, white, or R,G,B)"));
            };
            let channel =
                |name, v: &str| v.parse().map_err(|_| format!("invalid bg {name}: '{v}'"));
            Ok(Rgb {
                r: channel("red", r)?,
                g: channel("green", g)?,
                b: channel("blue", b)?,
            })
        }
    }
}

/// Visible width of a string, skipping ANSI escape sequences.
fn visible_width(s: &str) -> usize {
    let mut w = 0;
    let mut in_esc = false;
    for c in s.chars() {
        if in_esc {
            if c.is_ascii_alphabetic() {
                in_esc = false;
            }
        } else if c == '\x1b' {
            in_esc = true;
        } else {
            w += 1;
        }
    }
    w
}

/// Help text, shown beside the logo on a wide enough terminal. Style tags:
/// `$h` heading, `$b` bold, `$a` argument, `$y` value, `$d` dim, `$0` reset.
/// A line starting with `$s` is shown only in builds with SVG.
const HELP_TOP: &str = "\
$bhype$0 v{VERSION} \u{2014} Render images as high-fidelity terminal text art

$hUsage:$0 $bhype$0 $a<IMAGE>$0 [OPTIONS]
       $bhype$0 $b--layer$0 $a<IMAGE>$0... [OPTIONS]

$hOptions:$0
  $b-w$0, $b--width$0 $a<N>$0       Width in columns $d(default: full width, or scale to -H)$0
  $b-H$0, $b--height$0 $a<N>$0      Height in rows $d(default: keep the image's aspect ratio)$0
  $b-m$0, $b--mode$0 $a<MODE>$0     $yblock$0, $ybraille$0, $yascii$0 $d(default: ascii)$0
  $b-c$0, $b--color$0 $a<MODE>$0    $ytrue$0, $y256$0, $ygray$0 $d(default: auto-detected, here {COLOR})$0
  $b-t$0, $b--threshold$0 $a<N>$0   Braille: dots fainter than N stay unlit $d(default: 40)$0
  $b-b$0, $b--bg$0 $a<COLOR>$0      Flatten transparency onto $yblack$0, $ywhite$0 or $yR,G,B$0
  $b--light$0               Draw for a light background or paper
  $b--text$0 [$a<FILE>$0]       Draw with this text $d(default: stdin; implies ascii)$0
  $b--vertical$0            Text: top to bottom, in columns from the right
$s  $b--svg$0                 Vector SVG output, ascii or braille $d(default: ascii)$0
$s  $b--pdf$0                 Vector PDF output, like --svg
$s  $b--print-width$0 $a<LEN>$0   PDF: page width, e.g. $y31in$0, $y80cm$0 $d(in, cm, mm, pt)$0
$s  $b--print-height$0 $a<LEN>$0  PDF: page height $d(width or height alone keeps aspect)$0
$s  $b--lang$0 $a<LANG>$0         SVG text: CJK glyph data, $yja$0 or $yzh$0
$s  $b--tint$0 [$a<N>$0]          SVG: tint behind glyphs $d(0-100, default: 50)$0
$s  $b--mask$0 $a<TEXT>$0         SVG: show the image only inside TEXT
$s  $b--mask-rotate$0 $a<DEG>$0   SVG: turn the mask clockwise $d(default: 0)$0
$s  $b--strong$0              SVG ascii/text: heaviest weight only
  $b-l$0, $b--layer$0           Overlay further images, in order, on the first
  $b-h$0, $b--help$0, $bhelp$0      Show this help
  $b-v$0, $b--version$0         Show version

$hModes:$0
  $yblock$0     Half blocks and quadrants, highest color fidelity.
  $ybraille$0   2x4 dots per cell in one color, highest edge fidelity.
  $yascii$0     Printable ASCII only, shape-matched at edges.
            With --text, the input text in reading order.
";

const HELP_REST: &str = "
$hOutput contract$0 $d(for scripts and agents)$0
  - Values: --opt V or --opt=V, -o V. An optional one, shown [...], is
    absent when no word follows or the next starts with '-' (but '-' alone
    is a value: stdin). --text=~/f expands the ~.
  - stdout is only the image: one line per row, exactly W columns (UTF-8,
    ANSI SGR colors), then a newline. No color state crosses lines.
    $b-c gray$0 in braille or ascii emits no escape codes at all.
  - Size: -w or -H alone sets that side, the other keeps the aspect ratio
    (cells are about 1:2); neither: terminal width (80 if unknown); both:
    stretch. With --layer, later images fit centered inside the first.
  - Deterministic for the same image when -w and -c are given.
  - Transparency shows the terminal background unless -b is given; it is
    assumed dark, or light with --light. Braille and ascii leave areas
    near it blank.
  - --text: whitespace collapsed, punctuation made ASCII, repeated as
    needed. Full-width CJK is kept, two columns each; other non-ASCII is
    dropped. Gutenberg _italics_ lose the underscores.
$s    With --svg or --pdf, _italics_ are drawn in an italic font, and CJK
$s    needs --lang (noto-<lang>.bin in $HYPE_DATA, else share/hype beside
$s    the executable's directory, else the source's build/data);
$s    characters the font lacks are dropped. Without --lang, all CJK is
$s    dropped, with a warning.
$s  - --svg: stdout is instead one SVG document, then a newline. 1x2-unit
$s    cells, full color unless -c is given. Glyphs: Recursive (c) The
$s    Recursive Project Authors; --lang: Noto Sans CJK (c) Adobe; SIL OFL.
$s  - --pdf: stdout is instead one PDF page (binary), then a newline; 7.5pt
$s    per cell unit, or the --print-width/--print-height page size. -w/-H
$s    set the number of cells, not the page size.
$s  - --mask TEXT: printable ASCII and newlines, no blank lines; scaled to
$s    fit and centered. The area around the text is transparent.
$s    --mask-rotate DEG: any number of degrees, negative for
$s    counterclockwise; the turned text is what is scaled to fit.
  - Errors: one line \"hype: <message>\" on stderr, exit status 1, also for
    options with no effect (e.g. -t outside braille). If the
    reader closes the pipe early, hype stops without an error.
  - Warnings: one line \"hype: warning: <message>\" on stderr; output is
    written as usual, exit status 0.

$hFormats:$0     {FORMATS} $d(this build)$0
$hEnvironment:$0 COLORTERM=truecolor or 24bit enables 24-bit color by default;
             NO_COLOR gives plain help text (image output is unaffected).
$s             HYPE_DATA sets the directory of --lang data files.

$hExamples:$0
  $bhype$0 logo.png                     $d# fit the terminal width$0
  $bhype$0 logo.png -w 80               $d# specify output width in columns$0
  $bhype$0 logo.png --text chapter.txt  $d# render with input text$0
$s  $bhype$0 logo.png --svg > logo.svg    $d# vector art$0
";

fn print_help(color: ColorMode, light: bool) {
    // Styling and the logo are for humans at a terminal; captured output
    // (an agent or script) gets the same text without escape codes.
    let fancy = std::io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none();
    let formats: Vec<&str> = [
        ("PNG", cfg!(feature = "png")),
        ("JPEG", cfg!(feature = "jpeg")),
        ("GIF", cfg!(feature = "gif")),
        ("WebP", cfg!(feature = "webp")),
        ("BMP", cfg!(feature = "bmp")),
    ]
    .into_iter()
    .filter_map(|(name, on)| on.then_some(name))
    .collect();
    let detected = match detect_color_support() {
        ColorMode::True => "true",
        _ => "256",
    };
    let style = |text: &str| {
        let mut s: String = text
            .split_inclusive('\n')
            .filter_map(|line| match line.strip_prefix("$s") {
                Some(line) => cfg!(feature = "svg").then_some(line),
                None => Some(line),
            })
            .collect();
        s = s
            .replace("{VERSION}", VERSION)
            .replace("{COLOR}", detected)
            .replace("{FORMATS}", &formats.join(", "));
        for (tag, esc) in [
            ("$h", "\x1b[1;32m"),
            ("$b", "\x1b[1m"),
            ("$a", "\x1b[32m"),
            ("$y", "\x1b[33m"),
            ("$d", "\x1b[2m"),
            ("$0", "\x1b[0m"),
        ] {
            s = s.replace(tag, if fancy { esc } else { "" });
        }
        s
    };
    let help = style(HELP_TOP) + &style(HELP_REST);
    let bd = Backdrop { bg: None, light };

    let lines: Vec<&str> = help.lines().collect();
    let help_width = lines.iter().map(|l| visible_width(l)).max().unwrap_or(0);
    let gap = 4;
    let room = term::width().unwrap_or(80).saturating_sub(help_width + gap);

    let mut out = String::new();
    match fancy.then(|| logo(room, lines.len(), color, bd)).flatten() {
        Some(logo) => {
            // The logo is never taller than the help; center it beside it.
            let art: Vec<&str> = logo.lines().collect();
            let offset = (lines.len() - art.len()) / 2;
            for (i, line) in lines.iter().enumerate() {
                let pad = help_width + gap - visible_width(line);
                let art = i.checked_sub(offset).and_then(|j| art.get(j));
                out.push_str(&format!("{line}{:pad$}{}\n", "", art.unwrap_or(&"")));
            }
        }
        None => out.push_str(&help),
    }
    emit(out.as_bytes());
}

/// The logo, rendered by hype itself as large as fits beside the help text:
/// `cols` wide, unless that would be more than `rows` tall. None if there is
/// too little room or this build lacks PNG.
fn logo(cols: usize, rows: usize, color: ColorMode, bd: Backdrop) -> Option<String> {
    if !cfg!(feature = "png") || cols < 16 {
        return None;
    }
    let mut img = decode::from_bytes(LOGO, |w, h| {
        let size = target_size(Some(cols), None, 0, w, h);
        if size.1 / 4 <= rows {
            size
        } else {
            target_size(None, Some(rows), 0, w, h)
        }
    })
    .ok()?;
    let mut out = Vec::new();
    render::render_block(&mut img, color, bd, &mut out);
    String::from_utf8(out).ok()
}

/// Write to stdout. A consumer closing the pipe early is not an error worth
/// reporting.
fn emit(bytes: &[u8]) {
    if let Err(e) = std::io::stdout().lock().write_all(bytes)
        && e.kind() != std::io::ErrorKind::BrokenPipe
    {
        eprintln!("hype: {e}");
        process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(strs: &[&str]) -> Vec<String> {
        strs.iter().map(|s| s.to_string()).collect()
    }

    /// `parse_args`, for arguments that draw an image.
    fn parse(a: &[String], color: ColorMode) -> Result<Opts, String> {
        parse_args(a, color).map(|c| match c {
            Command::Render(opts) => opts,
            _ => panic!("{a:?} doesn't draw an image"),
        })
    }

    #[test]
    fn parse_args_image_only() {
        let a = args(&["photo.png"]);
        let opts = parse(&a, ColorMode::True).unwrap();
        assert_eq!(opts.images, ["photo.png"]);
        assert!(opts.mode == Mode::Ascii);
        assert!(!opts.backdrop.light);
    }

    #[test]
    fn parse_args_needs_an_image() {
        expect_err(&[], "no image specified (use -h for help)");
        expect_err(&["-w", "40"], "no image specified (use -h for help)");
    }

    #[test]
    fn parse_args_all_flags() {
        let a = args(&[
            "img.jpg", "-w", "120", "-H", "40", "-m", "braille", "-c", "256", "-t", "100", "-b",
            "white", "--light",
        ]);
        let opts = parse(&a, ColorMode::True).unwrap();
        assert!(opts.backdrop.light);
        assert_eq!(opts.width, Some(120));
        assert_eq!(opts.height, Some(40));
        assert!(matches!(opts.mode, Mode::Braille));
        assert_eq!(opts.color, ColorMode::Ansi256);
        assert_eq!(opts.threshold, 100);
        assert_eq!(opts.backdrop.bg, Some(Rgb::WHITE));
    }

    #[test]
    fn parse_args_rejects_options_without_effect() {
        expect_err(&["img.png", "-t", "100"], "braille mode only");
        expect_err(
            &["img.png", "-m", "ascii", "-t", "100"],
            "braille mode only",
        );
    }

    #[test]
    fn parse_args_help_and_version() {
        // Neither needs an image; help is styled as asked.
        let a = args(&["-h", "--light", "-c", "gray"]);
        assert!(matches!(
            parse_args(&a, ColorMode::True),
            Ok(Command::Help {
                color: ColorMode::Gray,
                light: true
            })
        ));
        let a = args(&["--version"]);
        assert!(matches!(
            parse_args(&a, ColorMode::True),
            Ok(Command::Version)
        ));
    }

    fn expect_err(a: &[&str], needle: &str) {
        match parse_args(&args(a), ColorMode::True) {
            Err(e) => assert!(e.contains(needle), "expected '{needle}' in error: {e}"),
            Ok(_) => panic!("expected error containing '{needle}'"),
        }
    }

    #[test]
    fn parse_args_unknown_option() {
        expect_err(&["--bogus"], "unknown option");
    }

    #[test]
    fn parse_args_missing_value() {
        expect_err(&["-w"], "missing value");
    }

    #[test]
    fn parse_args_invalid_mode() {
        expect_err(&["-m", "pixel"], "unknown mode");
    }

    #[test]
    fn parse_args_duplicate_positional() {
        expect_err(&["a.png", "b.png"], "unexpected argument");
    }

    #[test]
    fn parse_args_layer() {
        // The flag may come before or after the images; order is kept.
        for a in [
            &["-l", "a.png", "b.png", "c.png"][..],
            &["a.png", "b.png", "c.png", "--layer"],
        ] {
            let opts = parse(&args(a), ColorMode::True).unwrap();
            assert_eq!(opts.images, ["a.png", "b.png", "c.png"]);
        }
    }

    #[test]
    fn parse_args_text_implies_ascii() {
        for a in [
            &["img.png", "--text=t.txt"][..],
            &["--text=t.txt", "-m", "ascii", "img.png"],
        ] {
            let opts = parse(&args(a), ColorMode::True).unwrap();
            assert!(matches!(opts.mode, Mode::Ascii));
            assert_eq!(opts.text.as_deref(), Some("t.txt"));
        }
        expect_err(
            &["img.png", "--text=t.txt", "-m", "block"],
            "ascii mode only",
        );
        // The file may follow after a space, wherever the image is.
        for a in [
            &["img.png", "--text", "t.txt"][..],
            &["--text", "t.txt", "img.png"],
        ] {
            let opts = parse(&args(a), ColorMode::True).unwrap();
            assert_eq!(opts.text.as_deref(), Some("t.txt"));
            assert_eq!(opts.images, ["img.png"]);
        }
        // No file (last, or an option next), or "-": stdin.
        for a in [
            &["img.png", "--text"][..],
            &["img.png", "--text", "-w", "40"],
            &["img.png", "--text", "-"],
            &["--text", "-", "img.png"],
            &["--text=-", "img.png"],
        ] {
            let opts = parse(&args(a), ColorMode::True).unwrap();
            assert_eq!(opts.text.as_deref(), Some("-"));
            assert_eq!(opts.images, ["img.png"]);
        }
        // The next word is the file even if stdin was meant: then no image
        // is left, and the error says why.
        expect_err(
            &["--text", "img.png"],
            "no image specified (--text took 'img.png' as its file; \
             for stdin, put --text last or use --text -)",
        );
        expect_err(&["img.png", "--text="], "missing value for --text");
        // A leading ~/ is expanded, as the shell leaves it after '='.
        let home = std::env::var("HOME").unwrap();
        let opts = parse(&args(&["--text=~/t.txt", "img.png"]), ColorMode::True).unwrap();
        assert_eq!(opts.text, Some(format!("{home}/t.txt")));
        let opts = parse(&args(&["--text=a~/t.txt", "img.png"]), ColorMode::True).unwrap();
        assert_eq!(opts.text.as_deref(), Some("a~/t.txt"));
    }

    #[test]
    fn parse_args_long_values_with_equals() {
        let a = args(&[
            "--width=120",
            "--height=40",
            "--mode=braille",
            "--color=256",
            "--threshold=100",
            "--bg=1,2,3",
            "img.png",
        ]);
        let opts = parse(&a, ColorMode::True).unwrap();
        assert_eq!((opts.width, opts.height), (Some(120), Some(40)));
        assert!(opts.mode == Mode::Braille);
        assert_eq!(opts.color, ColorMode::Ansi256);
        assert_eq!(opts.threshold, 100);
        assert_eq!(opts.backdrop.bg, Some(Rgb { r: 1, g: 2, b: 3 }));
        let a = args(&["--mode=ascii", "img.png"]);
        assert!(parse(&a, ColorMode::True).unwrap().mode == Mode::Ascii);
        // Only long options take '='; flags take no value at all.
        expect_err(&["img.png", "-w=40"], "unknown option '-w=40'");
        expect_err(&["img.png", "--light=yes"], "--light takes no value");
        expect_err(&["img.png", "--width="], "missing value for --width");
        expect_err(&["img.png", "--bogus=1"], "unknown option '--bogus'");
        // A file name may contain '='.
        let opts = parse(&args(&["a=b.png"]), ColorMode::True).unwrap();
        assert_eq!(opts.images, ["a=b.png"]);
    }

    #[cfg(feature = "svg")]
    #[test]
    fn parse_args_svg() {
        let opts = parse(&args(&["img.png", "--svg"]), ColorMode::Ansi256).unwrap();
        assert!(opts.svg);
        // Ascii by default, and full color rather than the terminal's.
        assert!(opts.mode == Mode::Ascii);
        assert_eq!(opts.color, ColorMode::True);
        // It takes no value: a following word is an image.
        expect_err(&["img.png", "--svg", "natural"], "unexpected argument");
        let a = args(&[
            "--svg", "img.png", "-m", "braille", "-c", "gray", "-t", "60",
        ]);
        let opts = parse(&a, ColorMode::True).unwrap();
        assert!(opts.mode == Mode::Braille);
        assert_eq!(opts.color, ColorMode::Gray);
        assert_eq!(opts.threshold, 60);
        expect_err(&["img.png", "--svg", "-m", "block"], "not block");
        expect_err(&["img.png", "--svg=fill"], "--svg takes no value");
        // --tint: off unless given, 50 without a number.
        assert_eq!(opts.tint, 0);
        for a in [
            &["img.png", "--svg", "--tint"][..],
            &["img.png", "--tint", "--svg"],
        ] {
            assert_eq!(parse(&args(a), ColorMode::True).unwrap().tint, 50);
        }
        for a in [
            &["--svg", "--tint=30", "x.png"][..],
            &["--svg", "--tint", "30", "x.png"],
        ] {
            assert_eq!(parse(&args(a), ColorMode::True).unwrap().tint, 30);
        }
        expect_err(&["img.png", "--svg", "--tint=101"], "0-100");
        expect_err(
            &["img.png", "--svg", "--tint=x"],
            "invalid number for --tint",
        );
        expect_err(&["--svg", "--tint", "img.png"], "invalid number for --tint");
        expect_err(&["img.png", "--tint"], "--svg or --pdf only");
    }

    #[cfg(feature = "svg")]
    #[test]
    fn parse_args_pdf() {
        // The SVG's drawing and its options, as a PDF.
        let a = args(&["img.png", "--pdf", "--text", "--lang", "ja", "--tint"]);
        let opts = parse(&a, ColorMode::Ansi256).unwrap();
        assert!(opts.pdf && opts.svg && opts.mode == Mode::Ascii);
        assert_eq!((opts.color, opts.tint), (ColorMode::True, 50));
        let opts = parse(
            &args(&["img.png", "--pdf", "-m", "braille"]),
            ColorMode::True,
        );
        assert!(opts.unwrap().mode == Mode::Braille);
        let opts = parse(&args(&["img.png", "--svg"]), ColorMode::True).unwrap();
        assert!(!opts.pdf);
        expect_err(
            &["img.png", "--pdf", "-m", "block"],
            "--pdf draws ascii or braille",
        );
        expect_err(&["img.png", "--pdf", "--svg"], "alternatives");
        expect_err(&["img.png", "--pdf=1"], "--pdf takes no value");
    }

    #[cfg(feature = "svg")]
    #[test]
    fn print_size_is_a_length_for_pdf() {
        let print = |a: &[&str]| parse(&args(a), ColorMode::True).unwrap().print;
        assert_eq!(print(&["i.png", "--pdf"]), (None, None));
        assert_eq!(
            print(&["i.png", "--pdf", "--print-height", "31in"]),
            (None, Some(2232.0))
        );
        let (w, h) = print(&[
            "i.png",
            "--pdf",
            "--print-width=25.4mm",
            "--print-height=2.54cm",
        ]);
        assert!((w.unwrap() - 72.0).abs() < 1e-9 && (h.unwrap() - 72.0).abs() < 1e-9);
        assert_eq!(
            print(&["i.png", "--pdf", "--print-width", "0.5pt"]).0,
            Some(0.5)
        );
        expect_err(&["i.png", "--pdf", "--print-height", "31"], "needs a unit");
        expect_err(
            &["i.png", "--pdf", "--print-height", "31ft"],
            "needs a unit",
        );
        expect_err(
            &["i.png", "--pdf", "--print-height", "0in"],
            "invalid length",
        );
        expect_err(
            &["i.png", "--pdf", "--print-height", "-3in"],
            "invalid length",
        );
        expect_err(
            &["i.png", "--pdf", "--print-height", "in"],
            "invalid length",
        );
        expect_err(&["i.png", "--pdf", "--print-height"], "missing value");
        expect_err(&["i.png", "--svg", "--print-height", "31in"], "--pdf only");
        expect_err(&["i.png", "--print-width", "31in"], "--pdf only");
    }

    #[cfg(feature = "svg")]
    #[test]
    fn strong_is_svg_ascii_only() {
        let a = args(&["img.png", "--svg", "--text", "t.txt", "--strong"]);
        assert!(parse(&a, ColorMode::True).unwrap().strong);
        let a = args(&["img.png", "--svg", "--strong"]);
        assert!(parse(&a, ColorMode::True).unwrap().strong);
        let only = "--svg or --pdf in ascii mode (and --text) only";
        expect_err(&["img.png", "--svg", "-m", "braille", "--strong"], only);
        expect_err(&["img.png", "--text", "t.txt", "--strong"], only);
        expect_err(&["img.png", "-m", "ascii", "--strong"], only);
        expect_err(
            &["img.png", "--svg", "--text=t.txt", "--strong=1"],
            "takes no value",
        );
    }

    #[cfg(feature = "svg")]
    #[test]
    fn mask_is_svg_text_of_nonempty_lines() {
        let a = args(&["img.png", "--svg", "--mask", "SOME\nPHRASE"]);
        let opts = parse(&a, ColorMode::True).unwrap();
        assert_eq!(opts.mask.as_deref(), Some("SOME\nPHRASE"));
        let opts = parse(&args(&["img.png", "--pdf", "--mask=Hi"]), ColorMode::True);
        assert_eq!(opts.unwrap().mask.as_deref(), Some("Hi"));
        expect_err(&["img.png", "--mask", "Hi"], "--svg or --pdf only");
        expect_err(&["img.png", "--svg", "--mask"], "missing value");
        expect_err(&["img.png", "--svg", "--mask", "A\n\nB"], "empty line");
        expect_err(&["img.png", "--svg", "--mask", "A\n "], "empty line");
        expect_err(&["img.png", "--svg", "--mask", "café"], "not 'é'");
        expect_err(&["img.png", "--svg", "--mask", "a\tb"], "not '\\t'");
    }

    #[cfg(feature = "svg")]
    #[test]
    fn mask_rotate_is_degrees_for_mask() {
        let rotate = |a: &[&str]| {
            let a = [&["i.png", "--svg", "--mask", "Hi"], a].concat();
            parse(&args(&a), ColorMode::True).unwrap().mask_rotate
        };
        assert_eq!(rotate(&[]), None);
        assert_eq!(rotate(&["--mask-rotate", "90"]), Some(90.0));
        assert_eq!(rotate(&["--mask-rotate", "-22.5"]), Some(-22.5));
        assert_eq!(rotate(&["--mask-rotate=-90"]), Some(-90.0));
        for bad in ["x", "nan", "inf", "90deg"] {
            expect_err(
                &["i.png", "--svg", "--mask", "Hi", "--mask-rotate", bad],
                "invalid number for --mask-rotate",
            );
        }
        expect_err(&["i.png", "--svg", "--mask-rotate", "90"], "--mask only");
    }

    #[test]
    fn parse_args_vertical() {
        let opts = parse(&args(&["img.png", "--text", "--vertical"]), ColorMode::True);
        assert!(opts.unwrap().vertical);
        let opts = parse(&args(&["img.png", "--text"]), ColorMode::True).unwrap();
        assert!(!opts.vertical);
        expect_err(&["img.png", "--vertical"], "--text only");
        expect_err(&["img.png", "--text", "--vertical=yes"], "takes no value");
    }

    #[cfg(feature = "svg")]
    #[test]
    fn parse_args_lang() {
        for (val, lang) in [("ja", Lang::Ja), ("zh", Lang::Zh)] {
            let a = args(&["img.png", "--svg", "--text", "--lang", val]);
            assert_eq!(parse(&a, ColorMode::True).unwrap().lang, Some(lang));
            let a = args(&["img.png", "--svg", "--text", &format!("--lang={val}")]);
            assert_eq!(parse(&a, ColorMode::True).unwrap().lang, Some(lang));
        }
        let opts = parse(&args(&["img.png", "--svg", "--text"]), ColorMode::True).unwrap();
        assert_eq!(opts.lang, None);
        expect_err(
            &["img.png", "--svg", "--text", "--lang", "ko"],
            "unknown language 'ko' (ja, zh)",
        );
        expect_err(
            &["img.png", "--svg", "--text", "--lang"],
            "missing value for --lang",
        );
        // Without effect: the terminal needs no glyph data, nor does an image.
        let only = "--svg or --pdf, and --text, only";
        expect_err(&["img.png", "--text", "--lang", "ja"], only);
        expect_err(&["img.png", "--svg", "--lang", "ja"], only);
    }

    #[cfg(not(feature = "svg"))]
    #[test]
    fn parse_args_svg_needs_feature() {
        expect_err(&["img.png", "--svg"], "not in this build");
    }

    #[test]
    fn target_size_sides() {
        // 2:1 image: 40 columns need 10 rows (cells are twice as tall).
        assert_eq!(target_size(None, None, 40, 200, 100), (80, 40));
        assert_eq!(target_size(Some(40), None, 80, 200, 100), (80, 40));
        // Height alone keeps the aspect ratio rather than taking the default width.
        assert_eq!(target_size(None, Some(10), 80, 200, 100), (80, 40));
        // Both: stretch.
        assert_eq!(target_size(Some(7), Some(3), 80, 200, 100), (14, 12));
    }

    #[test]
    fn fit_size_keeps_aspect() {
        // Wide image in a square canvas: full width, centered vertically.
        assert_eq!(fit_size(100, 100, 400, 200), (100, 50));
        // Tall image: full height.
        assert_eq!(fit_size(100, 100, 100, 400), (25, 100));
        // Same aspect ratio: fills the canvas.
        assert_eq!(fit_size(80, 40, 1000, 500), (80, 40));
        // Never collapses to zero.
        assert_eq!(fit_size(10, 10, 10000, 1), (10, 1));
    }

    #[test]
    fn parse_args_threshold_out_of_range() {
        expect_err(&["-t", "300"], "threshold");
    }

    #[test]
    fn parse_args_default_color_mode_preserved() {
        let a = args(&["img.png"]);
        let opts = parse(&a, ColorMode::Ansi256).unwrap();
        assert_eq!(opts.color, ColorMode::Ansi256);
    }

    #[test]
    fn parse_bg_named() {
        assert_eq!(parse_bg("black"), Ok(Rgb::BLACK));
        assert_eq!(parse_bg("white"), Ok(Rgb::WHITE));
    }

    #[test]
    fn parse_bg_rgb() {
        let (r, g, b) = (10, 20, 30);
        assert_eq!(parse_bg("10,20,30"), Ok(Rgb { r, g, b }));
        assert_eq!(parse_bg("0,0,0"), Ok(Rgb::BLACK));
        assert_eq!(parse_bg("255,255,255"), Ok(Rgb::WHITE));
    }

    #[test]
    fn parse_bg_invalid() {
        assert!(parse_bg("red").is_err());
        assert!(parse_bg("10,20").is_err());
        assert!(parse_bg("10,20,300").is_err());
        assert!(parse_bg("").is_err());
    }
}

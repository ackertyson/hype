# hype

Render images as text art in your terminal, or as detailed SVG mosaics that stay sharp at any scale (opt-in build feature).

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="hype-dark.png">
  <img alt="hype logo" src="hype-light.png">
</picture>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="modes-dark.png">
  <img alt="The banana image, then hype's block, braille and ASCII renderings of it at 48 columns" src="modes-light.png">
</picture>

*Logo text: 歎異抄, 意訳聖典 (1923), via Japanese Wikisource.*

## Install

### Homebrew

```bash
brew install ackertyson/hype/hype
```

This installs a prebuilt binary (macOS and Linux, arm64 and x86_64) with no dependencies.

Prebuilt binaries are also attached to each [GitHub release](https://github.com/ackertyson/hype/releases).

### From source

Install [Rust](https://rust-lang.org/tools/install), then:

```bash
cargo install --locked --path .
```

PNG and JPEG are built in. GIF, WebP and BMP are opt-in to keep the binary small:

```bash
cargo install --locked --path . --features gif,webp,bmp
```

SVG output (`--svg`) is opt-in too, as it carries the Recursive font's glyph outlines (about 450 KB):

```bash
cargo install --locked --path . --features svg
```

## Usage

Run `hype help`. The help includes an exact output contract for scripts and agents.

## Features

### Rendering modes

- **Block** — The default and highest color-fidelity mode. Each character cell is sampled as 2×4 subpixels and drawn with whichever half-block or quadrant glyph (`▀▄▌▐▘▝▖▗▚▞`…) and pair of colors best fits it.
- **Braille** — Maps each cell to a Unicode braille pattern (U+2800–U+28FF), in a single color per cell, but with higher edge resolution than `block` (due to smaller available characters).
- **ASCII** — Printable ASCII only. Flat areas use a density ramp. Edge characters are chosen by shape (measured from real monospace fonts) so outlines and lettering stay readable.

### Color modes

- **Truecolor (24-bit)** — Full RGB color via ANSI escape sequences. Auto-detected from the `COLORTERM` environment variable.
- **256-color** — Maps colors to the ANSI 256-color palette (6x6x6 color cube + grayscale ramp). Block mode fits cell shapes against the palette colors actually displayed. Used as the fallback when truecolor is not detected.
- **Grayscale** — Renders using only grayscale values.

### Other capabilities

- **SVG output** — With `--svg`, ASCII (including `--text`) and braille are drawn as vector art, sharp at any size for screens or print. Glyphs are from the [Recursive](https://github.com/arrowtype/recursive) font, and glyph choice uses coverage at five weights, from regular strokes for light tones to the heaviest for bright or saturated cells. With `--text`, `_underscored_` words (Project Gutenberg's italics markup) are drawn in Recursive's true cursive italics; in the terminal the underscores are simply dropped. Glyphs are enlarged to fill their cells, for a wider tonal range than the font's own proportions allow. Add `--light` for ink on white paper. `--mask TEXT` shows the art only inside TEXT, set large in heavy Recursive and centered, with a newline in TEXT starting a new line (`--mask $'HYPE\nIT UP'` in bash or zsh, `--mask HYPE\nIT\ UP` in fish). For a fullscreen background PNG that exactly fills a screen (scaled to cover it, then center-cropped), use `build/wallpaper.sh art.svg 3840x2160` with your monitor's resolution. (requires librsvg and ImageMagick).
- **Japanese and Chinese text** — `--text` keeps full-width CJK characters, two cells each; `--vertical` sets any text top to bottom in columns from the right, as books in both languages often are. The terminal draws CJK itself. In SVG, `--lang ja` or `--lang zh` draws it from Noto Sans JP or SC glyph data (with true vertical alternates, and each character's weight chosen for its own ink), which you generate yourself for the languages you use, as it is large (Japanese 32 MB, Chinese 66 MB). From a clone of this repository, with Python 3.9 or later:

  ```bash
  cargo install --locked --path . --features svg
  build/data.sh ja        # or zh; about 10 minutes (zh 20), fetching the font once
  ```

  hype finds the file in the clone it was built from (`build/data`). If you delete the clone, keep the file in `share/hype` beside the directory holding the `hype` binary (e.g. `~/.cargo/share/hype`), or in a directory named by `HYPE_DATA`.
- **Light backgrounds** — Braille and ASCII assume a dark terminal. With `--light` they draw for a light one instead (a light theme, or paper): areas close to the background are left blank, the rest is drawn in the image's own colors, and thin ASCII glyphs get darker ink to match heavy ones.
- **Alpha compositing** — Transparent regions can be composited against a configurable background color (black, white, or any RGB value). Without a background, transparency is preserved as the terminal's own background.
- **Auto-sizing** — Output dimensions default to the terminal width with aspect ratio preserved. Width and height can also be set explicitly.
- **Input image format support** — PNG and JPEG by default; GIF, WebP, and BMP via cargo features.

## License

MIT (`LICENSE`). The Recursive glyph data in `src/recursive.rs`, compiled in only with the `svg` feature, is © The Recursive Project Authors under the SIL Open Font License 1.1 (`LICENSE-Recursive.txt`). The CJK glyph data files (`noto-<lang>.bin`) are © Adobe, from Noto Sans CJK, under the SIL Open Font License 1.1 (`LICENSE-Noto.txt`, also in each file's header).

## Acknowledgements

The code was written by Claude, the product design is mine.

# hype

Render images as high-fidelity terminal text art, or as SVG (opt-in build feature).

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/hype-dark.png">
  <img alt="hype logo" src="assets/hype-light.png">
</picture>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/modes-dark.png">
  <img alt="The banana image, then hype's block, braille and ASCII renderings of it at 48 columns" src="assets/modes-light.png">
</picture>

*Logo text: 歎異抄, 意訳聖典 (1923), via Japanese Wikisource.*

## Install

### Homebrew

```bash
brew install ackertyson/hype/hype
```

Prebuilt binaries (macOS and Linux, arm64 and x86_64) are also on each [GitHub release](https://github.com/ackertyson/hype/releases).

### From source

Install [Rust](https://rust-lang.org/tools/install), then:

```bash
cargo install --locked --path .
```

PNG and JPEG are built in. GIF, WebP and BMP are opt-in to keep the binary small:

```bash
cargo install --locked --path . --features gif,webp,bmp
```

SVG and PDF output is opt-in too (it adds about 450 KB of glyph outlines):

```bash
cargo install --locked --path . --features svg
```

## Usage

Run `hype help` for complete list of options.

## Features

### Rendering modes

- **Block** — Highest color fidelity: each cell gets the half-block or quadrant glyph (`▀▄▌▐▘▝▖▗▚▞`…) and color pair that best fits it
- **Braille** — One color per cell, finer edges than block
- **ASCII** (default) — Printable ASCII only: glyphs matched by shape at edges, varied evenly inked glyphs in flat areas

### Color modes

- **Truecolor (24-bit)** — Detected from `COLORTERM`
- **256-color** — The fallback when truecolor isn't detected
- **Grayscale** — With `-c gray`, braille and ASCII emit no escape codes

### Other capabilities

- **SVG and PDF** — `--svg` and `--pdf` draw ASCII (including `--text`) and braille as vector art in the [Recursive](https://github.com/arrowtype/recursive) font, for screens or print
  - `--light` for ink on paper
  - `--mask TEXT` shows the art only inside TEXT, on a transparent background (`--mask $'HYPE\nIT UP'` in bash or zsh, `--mask HYPE\nIT\ UP` in fish)
  - `--mask-rotate 90` turns that text clockwise, by any number of degrees
  - `build/wallpaper.sh art.svg 3840x2160` renders an SVG to a PNG of that exact size (needs librsvg and ImageMagick)
- **Japanese and Chinese text** — In the terminal, or in SVG and PDF
  - `--text` keeps full-width CJK, two cells each
  - `--vertical` sets text in columns from the right
  - `--lang ja` or `--lang zh` draws it in SVG and PDF from Noto Sans glyph data, which you generate with Python 3.9 or later:

    ```bash
    cargo install --locked --path . --features svg
    build/data.sh ja        # or zh; about 10 minutes (zh 20)
    ```

    hype finds the data in the clone it was built from; if you delete the clone, move the file to `share/hype` beside the binary's directory (e.g. `~/.cargo/share/hype`) or to `$HYPE_DATA`.
- **Light backgrounds** — Braille and ASCII assume a dark terminal; `--light` draws for a light one
- **Transparency** — Shows the terminal's background, or is flattened onto `--bg` (black, white or R,G,B)
- **Sizing** — Fits the terminal width, keeping the aspect ratio, unless `-w` or `-H` is given

## License

MIT (`LICENSE`). The Recursive glyph data in `src/recursive.rs`, compiled in only with the `svg` feature, is © The Recursive Project Authors under the SIL Open Font License 1.1 (`LICENSE-Recursive.txt`). The CJK glyph data files (`noto-<lang>.bin`) are © Adobe, from Noto Sans CJK, under the SIL Open Font License 1.1 (`LICENSE-Noto.txt`, also in each file's header).

## Acknowledgements

The code was written by Claude, the product design is mine.

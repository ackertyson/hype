# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

Hype is a terminal text art generator written in Rust (edition 2024). It renders images as colored text using block, braille or ASCII characters, in truecolor, 256-color or grayscale, or (cargo feature `svg`) as SVG or PDF.

Keep this file to what the code can't say: workflows, invariants that span files, and priorities. The reasoning behind a constant or algorithm belongs in a comment beside it; what was tried and replaced belongs in git history.

## Priorities

- Minimal resource cost per invocation (startup, RSS, binary size, run time): other terminal apps shell out to hype on demand. Prefer brutally simple code; add complexity only for a measured win.
- `--svg`/`--pdf` are not used on demand, so their speed and size matter much less, but they stay out of the default build and the released binary.
- Many visual constants (fill glyphs, weights, spreads, compensation, the paper shadow lift) were chosen by eye, some on large prints. Their comments say why: don't change one for tidiness or theory.

## Build & Run

```bash
cargo fmt                # after changes
cargo clippy             # after changes, fix any warnings; CI uses -D warnings, per feature
cargo test               # add --all-features to cover svg and every format
cargo build --release
cargo deny check         # dependency policy (deny.toml)
cargo run -- <image> [options]
```

Performance, after any behavior or feature change that touches a render path:

- Compare release builds with hyperfine (`-N`), before and after. Its back-to-back runs keep the CPU warm: good for detecting small differences, but not what a user sees.
- So also time them as typed commands run, with a pause (~0.2 s) before each, in shuffled order, alongside `/usr/bin/true` as the floor for launching any process. That is several times slower and noisier (`banana.png -w 100`: ~2 ms warm, ~10 ms paused, ~6 of it the floor). Report both, in milliseconds, at ordinary sizes (~100 columns) as well as large ones, and say plainly when a gain won't be noticed.
- Then look for improvements, not just regressions: profile the whole run with samply on a symbol build (`CARGO_PROFILE_RELEASE_STRIP=false CARGO_PROFILE_RELEASE_DEBUG=true`) and question the largest costs in hype's own code, long-standing ones included. Ask first whether the work is needed at all (terms that cancel, values computed per cell that could be computed once, a fix made in one mode but not another), and only then how to do it faster.
- Keep a speedup only if it is measurable and output stays byte-identical, across modes, color modes and `--light`; revert what is within noise. A speedup that changes output is the user's call.
- Stop when the profile is flat or the decoders dominate, and say so.

Releasing: `build/tag.sh X.Y.Z` (on an up-to-date master) bumps `Cargo.toml`, commits, tags and pushes; the tag runs `.github/workflows/release.yml`, which attaches static binaries (default features) to a GitHub release. Then run `release.sh X.Y.Z` in the `homebrew-hype` tap.

## Generated data

The generators are offline, not part of the cargo build, and run in `build/.venv`, which `build/data.sh` creates. Usage is in each script's docstring. After changing one, regenerate, `cargo fmt`, and diff.

- `build/glyphs.py` writes `src/recursive.rs`: Recursive's outlines, coverage and transform. It reads the glyph set from `GLYPHS` in `src/render.rs`.
- `build/fill.py` (macOS only) rewrites the entries of `FILL` in `src/render.rs`. Its fonts are the system's, so an OS update may shift numbers harmlessly.
- `build/noto.py`, via `build/data.sh ja|zh`, writes the CJK glyph data `build/data/noto-<lang>.bin` (gitignored, ten-plus minutes), which `cjk.rs` maps at run time. The layout is in its docstring. On any layout change, bump `FORMAT` in both `noto.py` and `cjk.rs`, and keep no compatibility with old files: the error says to regenerate. Don't add hash or version gates on the data: they turn harmless differences into refusals.
- `build/data.sh ja --fixture` writes `src/testdata/cjk-fixture.{bin,paths}`, which all CJK tests use, so CI needs no data files.

Recursive's and Noto's outline data are under the SIL OFL, not MIT (`LICENSE-Recursive.txt`, `LICENSE-Noto.txt`); the license must travel with the data.

## Architecture

`src/`, in pipeline order:

- **main.rs** — argument parsing (by hand), output sizing, dispatch, and `--help`. Output is built in one buffer and written once.
- **decode.rs** — format sniffing, and decoders that stream rows into the resampler. PNG and JPEG are default features; GIF, WebP and BMP are opt-in.
- **resize.rs** — streaming resampler: integer box pre-reduction, then separable Lanczos3, on premultiplied alpha.
- **image.rs** — `Image`: the pixels at output size. Every mode samples a character cell as 2×4 subpixels (`cell`), so sizing is mode-independent.
- **color.rs** — color types, luminance, distance, blending, and the 256-color match, all in exact integers.
- **render.rs** — the terminal renderers (block, braille, ascii, text), and the per-cell decisions SVG shares.
- **text.rs** — `--text`: `Text::prepare` cleans the text up, `Text::place` lays it out. Terminal and SVG both draw from this one layout.
- **svg.rs**, **svg/pdf.rs** — vector output: render.rs's decisions drawn as `Mark`s, which each file writes in its own format.
- **recursive.rs** — generated glyph data. **cjk.rs** — reads the `--lang` data files.
- **term.rs** — terminal width by `ioctl` (Unix only).

## Invariants

- `--light` runs the dark-background logic on the inverted image (`flatten`) and inverts colors back on output. This is exact only while `color_dist` depends on channel differences alone, `lum1000` is linear, and `alpha_blend` rounds to nearest; keep all three true. The exception is SVG/PDF's shadow lift, which is deliberately not applied in the terminal.
- `Sum::dist` and `closer_than_black` (render.rs) are `color_dist` with its squares expanded; change them together. A test compares them.
- Output is deterministic: glyph variety comes from a hash of the cell's index.
- Each output line ends with no color state set, so lines stand alone when consumers slice output.
- `--help` documents the output contract for scripts and agents; keep it accurate.
- Options that would have no effect in the chosen mode are errors, so a script learns of the mistake. Decide this, and whether an optional value is present, from the arguments alone, never from the environment or what a word looks like.
- Language and direction are explicit (`--lang`, `--vertical`), never detected from the text.
- In SVG, a glyph's weight is chosen to represent the image, never for text legibility.

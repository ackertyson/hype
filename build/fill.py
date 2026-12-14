#!/usr/bin/env python3
"""Generate the terminal ASCII mode's fill glyphs: `FILL` in src/render.rs,
the glyphs flat areas are drawn with (edges are shape-matched against all of
`GLYPHS`).

Each printable ASCII glyph is rasterized from the macOS terminal fonts
(Menlo, SF Mono, Monaco; averaged) over its terminal cell, its advance width
by the line height, Monaco's line gap split above and below. That geometry
reproduces the committed `GLYPHS` table (correlation ~0.98, printed on every
run as a check). A glyph qualifies for fill if its ink spreads evenly over
the cell, scored on a 4x8 grid, which unlike `GLYPHS`'s 2x4 sees a narrow
glyph leave the cell's sides empty:

  - coefficient of variation of ink over the 4x8 blocks at most MAX_CV, and
  - of ink across the four columns at most MAX_ACROSS (narrow glyphs such as
    | ! i l tile into vertical stripes).

Nothing is even below MIN_INK, so the darkest tones keep STIPPLE (dots).
Coverage is written over 2x4 subpixels like `GLYPHS`, but unclipped (scaled
so the largest subpixel is 255), so totals stay in proportion to real ink;
entries are sorted by total, as `Ramp`'s spread requires.

Offline and rarely run; hype's build does not need it. It runs in the venv
build/data.sh sets up (hash-pinned fontTools), e.g. by
`build/data.sh ja --fixture` once, then:

    build/.venv/bin/python -I build/fill.py           # rewrite FILL
    build/.venv/bin/python -I build/fill.py --report  # every glyph's scores

Needs macOS (the fonts are the system's, so not pinned: a macOS update may
shift the numbers slightly, which is harmless). Rewrites only the table's
entries, rustfmt-stable; check with a regenerate + `cargo fmt` + diff.
"""

import argparse
import pathlib
import re
import statistics as st
import sys

from fontTools.pens.recordingPen import DecomposingRecordingPen
from fontTools.ttLib import TTCollection, TTFont

ROOT = pathlib.Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "build"))
from glyphs import FlattenPen  # noqa: E402

TERMINAL_FONTS = "/System/Applications/Utilities/Terminal.app/Contents/Resources/Fonts"
FONTS = [
    lambda: TTCollection("/System/Library/Fonts/Menlo.ttc").fonts[0],
    lambda: TTFont(f"{TERMINAL_FONTS}/SF-Mono-Regular.otf"),
    lambda: TTFont("/System/Library/Fonts/Monaco.ttf"),
]
GX, GY = 24, 48  # samples across and down a cell
MIN_INK = 0.085  # fraction of the cell; below it, only STIPPLE
MAX_CV = 1.35
MAX_ACROSS = 0.5
STIPPLE = " .:"


def raster(edges, top, w, h):
    """GY rows of GX 0/1 samples (nonzero rule), y down from `top`."""
    grid = []
    for r in range(GY):
        y = top - (r + 0.5) * h / GY
        xs = sorted(
            (ax + (y - ay) * (bx - ax) / (by - ay), 1 if by > ay else -1)
            for (ax, ay), (bx, by) in edges
            if (ay <= y < by) or (by <= y < ay)
        )
        row, wind, k = [], 0, 0
        for c in range(GX):
            x = (c + 0.5) * w / GX
            while k < len(xs) and xs[k][0] < x:
                wind += xs[k][1]
                k += 1
            row.append(1 if wind else 0)
        grid.append(row)
    return grid


def blocks(grid, bx, by):
    """Mean ink in a bx-by-by grid of blocks, row by row."""
    sx, sy = GX // bx, GY // by
    return [
        sum(grid[y][x] for y in range(j * sy, (j + 1) * sy) for x in range(i * sx, (i + 1) * sx))
        / (sx * sy)
        for j in range(by)
        for i in range(bx)
    ]


def measure():
    """{char: (2x4 coverage, 4x8 coverage)}, averaged over FONTS."""
    grids = {chr(c): [] for c in range(33, 127)}
    for load in FONTS:
        f = load()
        hhea = f["hhea"]
        top = hhea.ascent + hhea.lineGap / 2
        height = hhea.ascent - hhea.descent + hhea.lineGap
        cmap, gs = f.getBestCmap(), f.getGlyphSet()
        for ch, out in grids.items():
            rec = DecomposingRecordingPen(gs)
            gs[cmap[ord(ch)]].draw(rec)
            pen = FlattenPen()
            rec.replay(pen)
            out.append(raster(pen.edges, top, f["hmtx"][cmap[ord(ch)]][0], height))

    def avg(gs, bx, by):
        return [st.mean(v) for v in zip(*(blocks(g, bx, by) for g in gs))]

    return {ch: (avg(gs, 2, 4), avg(gs, 4, 8)) for ch, gs in grids.items()}


def scores(fine):
    """(ink, variation, variation across columns) of 4x8 coverage."""
    ink = st.mean(fine)
    cols = [st.mean(fine[i::4]) for i in range(4)]
    return ink, st.pstdev(fine) / ink, st.pstdev(cols) / ink


def check(cov):
    """Correlation of the 2x4 measurements with the committed GLYPHS."""
    src = (ROOT / "src" / "render.rs").read_text()
    body = re.search(r"const GLYPHS: \[\(u8, \[u8; 8\]\); \d+\] = \[(.*?)\n\];", src, re.S)
    table = {
        c[-1]: [int(v) for v in vals.split(",")]
        for c, vals in re.findall(r"\(b'(\\?.)', \[([\d, ]+)\]\)", body.group(1))
    }
    # GLYPHS is clipped at 255, so compare only below it.
    pairs = [(a, b) for ch, t in table.items() if ch != " " for a, b in zip(cov[ch][0], t) if b < 255]
    xs, ys = zip(*pairs)
    return st.correlation(xs, ys)


def entry(ch, cov):
    lit = "\\'" if ch == "'" else "\\\\" if ch == "\\" else ch
    return f"    (b'{lit}', [{', '.join(map(str, cov))}]),"


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("--report", action="store_true", help="print every glyph's scores; write nothing")
    args = ap.parse_args()

    cov = measure()
    r = check(cov)
    print(f"correlation with GLYPHS: {r:.4f}", file=sys.stderr)
    if r < 0.95:
        sys.exit("measurements no longer match GLYPHS: check the fonts and cell geometry")

    def qualifies(ch):
        if ch in STIPPLE:
            return True
        ink, cv, across = scores(cov[ch][1])
        return ink >= MIN_INK and cv <= MAX_CV and across <= MAX_ACROSS

    if args.report:
        print("char   ink    cv  across  fill")
        for ch in sorted(cov, key=lambda c: scores(cov[c][1])[0]):
            ink, cv, across = scores(cov[ch][1])
            print(f"{ch:>4}  {ink:.3f}  {cv:.2f}  {across:.2f}    {'yes' if qualifies(ch) else ''}")
        return

    chosen = [c for c in sorted(cov, key=lambda c: scores(cov[c][1])[0]) if qualifies(c)]
    top = max(v for c in chosen for v in cov[c][0])
    table = [(" ", [0] * 8)] + [(c, [round(v * 255 / top) for v in cov[c][0]]) for c in chosen]
    table.sort(key=lambda e: sum(e[1]))  # stable: ties stay in ink order

    path = ROOT / "src" / "render.rs"
    src = path.read_text()
    pattern = r"const FILL: \[Glyph; \d+\] = \[\n.*?\n\];"
    if not re.search(pattern, src, re.S):
        sys.exit("FILL not found in src/render.rs")
    body = "\n".join(entry(c, v) for c, v in table)
    new = f"const FILL: [Glyph; {len(table)}] = [\n{body}\n];"
    path.write_text(re.sub(pattern, lambda _: new, src, count=1, flags=re.S))
    print(f"FILL: {len(table)} glyphs: {''.join(c for c, _ in table)!r}", file=sys.stderr)


main()

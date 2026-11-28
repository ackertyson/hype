#!/usr/bin/env python3
"""Generate hype's CJK glyph data (`--svg --text --lang`) from a Noto Sans
CJK font: every full-width character the font has, and the vertical
alternates its 'vert' feature substitutes, at several weights, as outlines
and as ink coverage over a full-width cell's 4x4 subpixels (two 1x2 cells
side by side), measured from those exact outlines.

    build/data.sh ja            # or: build/.venv/bin/python -I build/noto.py ja
    build/data.sh zh
    build/data.sh ja --fixture  # the small test fixture in src/testdata/

Writes build/data/noto-<lang>.bin (gitignored), which hype maps at run time
(src/cjk.rs reads it; the layout is below), and prints a report of ink by
weight. Takes ten minutes or more (zh about twice ja). Uses build/glyphs.py's
pens, path encoding and sampler, and build/data.sh's venv. The font is
downloaded once into build/fonts/ (gitignored) and must match its pinned
SHA-256. The file holds everything hype needs to draw from it; only the
layout below is shared with hype. Bump FORMAT here and in src/cjk.rs
together on any change to it: hype then refuses older files and says to
regenerate them (no compatibility with old layouts is kept).

File layout: a text header, UTF-8, ended by a NUL byte, then the body.
The header is `key value` lines (hype-cjk <format>, font, count, weights,
transform), a blank line, and the font's copyright notice
and license (the SIL OFL requires it travel with the data). The body,
little-endian, glyph `i` being character `i / weights` at weight
`i % weights`:
- `count` u32 keys, ascending: code points, then code points with bit 31
  set for vertical alternates;
- 16 bytes per glyph: ink coverage (0-255) of its 4x4 subpixels, row by row;
- `count * weights + 1` u32 offsets of each glyph's outline into the
  outlines (the last: their end);
- the outlines, relative path commands as in build/glyphs.py's encoder,
  each a command letter byte then its numbers as zigzag LEB128 varints:
  binary rather than SVG text, about 40% smaller. hype re-spells them as
  build/glyphs.py's compact path text; --fixture writes the encoder's own
  text beside the fixture, for hype's test of that re-spelling.
"""

import argparse
import hashlib
import importlib.util
import pathlib
import struct
import sys
import urllib.request
from dataclasses import dataclass

from fontTools.pens.recordingPen import DecomposingRecordingPen
from fontTools.pens.roundingPen import RoundingPen
from fontTools.pens.teePen import TeePen
from fontTools.pens.transformPen import TransformPen
from fontTools.ttLib import TTFont
from fontTools.varLib.instancer import instantiateVariableFont

ROOT = pathlib.Path(__file__).resolve().parent.parent
_spec = importlib.util.spec_from_file_location("glyphs", ROOT / "build" / "glyphs.py")
G = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(G)

# The data file's layout version (`hype-cjk` in the header): bump it with
# any change to the layout, together with src/cjk.rs's FORMAT.
FORMAT = 1

# google/fonts ships the Noto Sans CJK 2.004 subsets (notofonts/noto-cjk tag
# Sans2.004, Sans/Variable/TTF/Subset/) at this commit.
COMMIT = "66a36c8c94b1a5d992ee4e7f392fccfe4945767c"
VERSION = "2.004"

REPORT_WEIGHTS = [100, 200, 300, 400, 500, 600, 700, 800, 900]


@dataclass
class Lang:
    family: str
    sha256: str  # of the font file, pinned from the first download
    # Each glyph's weight is chosen for its own ink (kana carry about half a
    # kanji's at the same weight), so the weights span the whole axis. The
    # axis is non-linear (ink jumps from 300 to 400); these are about even
    # steps in ink ratio, ~1.3-1.6x. See the report.
    weights: list

    @property
    def stem(self):
        return self.family.replace(" ", "")

    @property
    def url(self):
        return f"https://raw.githubusercontent.com/google/fonts/{COMMIT}/ofl/{self.stem.lower()}/{self.stem}%5Bwght%5D.ttf"

    @property
    def path(self):
        return ROOT / "build" / "fonts" / f"{self.stem}[wght]-{COMMIT[:8]}.ttf"


LANGS = {
    # Pinned 2026-11-25.
    "ja": Lang("Noto Sans JP", "c2f3b4d463500a2ddcd3849cded1fceeb9fd6d1c32e6cbecd568453ba50fc68f", [100, 300, 400, 600, 900]),
    "zh": Lang("Noto Sans SC", "a3041811a78c361b1de50f953c805e0244951c21c5bd412f7232ef0d899af0da", [100, 300, 400, 600, 900]),
}

SAMPLES = 32  # per subpixel side, as build/glyphs.py

# The test fixture: a stroke, kana, a dense kanji, punctuation and brackets
# with vertical alternates, the vertical forms `--vertical` maps ellipses
# and dashes to, and the characters hype's tests draw.
FIXTURE_CHARS = "一あの鸞親「」、。ー︙︱"

# Full-width (East Asian Width W or F) ranges, as text::is_wide in hype;
# only these are emitted. The font's own Latin and half-width forms are not
# (text keeps those narrow, drawn from Recursive or dropped).
WIDE = [
    (0x2E80, 0x303E),
    (0x3041, 0x33FF),
    (0x3400, 0x4DBF),
    (0x4E00, 0x9FFF),
    (0xAC00, 0xD7A3),
    (0xF900, 0xFAFF),
    (0xFE10, 0xFE19),
    (0xFE30, 0xFE4F),
    (0xFF01, 0xFF60),
    (0xFFE0, 0xFFE6),
    (0x20000, 0x2FFFD),
    (0x30000, 0x3FFFD),
]


def wide(code):
    return any(lo <= code <= hi for lo, hi in WIDE)


# Keys of vertical alternates: the code point with bit 31 set, so they sort
# after every code point (cjk::VERTICAL in hype).
VERTICAL = 1 << 31


@dataclass
class Geometry:
    """Where glyphs sit. Cell-local: y down from the em box's top, the typo
    ascender (`top`). Glyphs are enlarged to fill the full-width cell, as
    Recursive fills its own: `box` (x, y, w, h) is the ideographic character
    face, from the BASE table (icfb, icft), centered across the advance."""

    top: int
    box: tuple


def geometry(font):
    axis = font["BASE"].table.HorizAxis
    tags = axis.BaseTagList.BaselineTag
    records = {r.BaseScriptTag: r.BaseScript for r in axis.BaseScriptList.BaseScriptRecord}
    coords = dict(zip(tags, (c.Coordinate for c in records["hani"].BaseValues.BaseCoord)))
    bottom, top_face = coords["icfb"], coords["icft"]
    advance = font["hmtx"][font.getBestCmap()[ord("一")]][0]
    size = top_face - bottom
    if (advance - size) % 2:
        sys.exit("the character face is not centered on whole font units")
    top = font["OS/2"].sTypoAscender
    return Geometry(top, ((advance - size) // 2, top - top_face, size, size))


def vertical_alternates(font):
    """{glyph name: its vertical alternate}, from the font's 'vert' feature
    (single substitutions): punctuation and brackets turned or moved for
    vertical setting, small kana shifted, ー turned, kana redrawn."""
    gsub = font["GSUB"].table
    out = {}
    for record in gsub.FeatureList.FeatureRecord:
        if record.FeatureTag != "vert":
            continue
        for index in record.Feature.LookupListIndex:
            lookup = gsub.LookupList.Lookup[index]
            for sub in lookup.SubTable:
                if lookup.LookupType == 7:  # extension
                    sub = sub.ExtSubTable
                if not hasattr(sub, "mapping"):
                    sys.exit(f"vert lookup {index} is not a single substitution")
                out.update(sub.mapping)
    return {g: v for g, v in out.items() if g != v}


def load_font(lang):
    path = lang.path
    if not path.exists():
        path.parent.mkdir(parents=True, exist_ok=True)
        print(f"downloading {lang.url}", file=sys.stderr)
        tmp = path.with_suffix(".part")
        urllib.request.urlretrieve(lang.url, tmp)
        tmp.rename(path)
    digest = hashlib.sha256(path.read_bytes()).hexdigest()
    if digest != lang.sha256:
        sys.exit(f"{path}: SHA-256 {digest} does not match pinned {lang.sha256}")
    return TTFont(path)


def coverage16(edges, box):
    """Fraction of each of the box's 4x4 subpixels inside the outline
    (nonzero rule): build/glyphs.py's sampler, four columns wide."""
    x0, y0, w, h = box
    rows = cols = 4 * SAMPLES
    dy, dx = h / rows, w / cols
    by_row = [[] for _ in range(rows)]
    for (ax, ay), (bx, by) in edges:
        if ay == by:
            continue
        lo, hi = min(ay, by), max(ay, by)
        r0 = max(0, int((lo - y0) / dy - 0.5) - 1)
        r1 = min(rows - 1, int((hi - y0) / dy - 0.5) + 1)
        for r in range(r0, r1 + 1):
            by_row[r].append((ax, ay, bx, by))
    inside = [0] * 16
    for r in range(rows):
        y = y0 + (r + 0.5) * dy
        xs = sorted(
            (ax + (y - ay) * (bx - ax) / (by - ay), 1 if by > ay else -1)
            for ax, ay, bx, by in by_row[r]
            if (ay <= y < by) or (by <= y < ay)
        )
        wind, k = 0, 0
        for c in range(cols):
            x = x0 + (c + 0.5) * dx
            while k < len(xs) and xs[k][0] < x:
                wind += xs[k][1]
                k += 1
            if wind:
                inside[(r // SAMPLES) * 4 + c // SAMPLES] += 1
    return [n / (SAMPLES * SAMPLES) for n in inside]


def selftest():
    def rect(x0, y0, x1, y1):
        pts = [(x0, y0), (x1, y0), (x1, y1), (x0, y1)]
        return [(pts[i], pts[(i + 1) % 4]) for i in range(4)]

    box = (53, 53, 894, 894)
    x, y, w, h = box
    assert coverage16(rect(x, y, x + w, y + h), box) == [1.0] * 16, "full box"
    assert coverage16(rect(x, y, x + w / 4, y + h), box) == [1.0, 0, 0, 0] * 4, "left column"


def varint(v):
    """Zigzag LEB128 of a whole number."""
    z = (v << 1) ^ (v >> 63)
    out = bytearray()
    while True:
        b, z = z & 0x7F, z >> 7
        out.append(b | (0x80 if z else 0))
        if not z:
            return bytes(out)


def encode(points_cmds):
    """Binary path from RelPathPen's commands: (letter, deltas in font units)."""
    out = bytearray()
    for cmd, deltas in points_cmds:
        out += cmd.encode()
        for v in deltas:
            v *= G.PATH_UNITS
            if v != int(v):
                sys.exit(f"path value {v} is not whole in path units")
            out += varint(int(v))
    return bytes(out)


class RecordingRelPathPen(G.RelPathPen):
    """RelPathPen that also keeps each command's letter and deltas."""

    def __init__(self):
        super().__init__()
        self.cmds = []

    def _emit(self, cmd, deltas, points):
        self.cmds.append((cmd, deltas))
        super()._emit(cmd, deltas, points)


def measure(vf, weight, glyph_names, geom):
    """{key: (binary path, 16 coverages, SVG path text)} at `weight`, for
    {key: glyph name}; glyphs with no ink (spaces) are left out."""
    font = instantiateVariableFont(vf, {"wght": weight})
    glyphs = font.getGlyphSet()
    out = {}
    for key, name in glyph_names.items():
        label = f"U+{key & ~VERTICAL:04X}{' (vertical)' if key & VERTICAL else ''} at {weight}"
        svg, flat = RecordingRelPathPen(), G.FlattenPen()
        pen = TransformPen(RoundingPen(TeePen(svg, flat)), (1, 0, 0, -1, 0, geom.top))
        rec = DecomposingRecordingPen(glyphs)
        glyphs[name].draw(rec)
        rec.replay(pen)
        if not svg.d:
            continue
        if G.decode_path(svg.d) != svg.points:
            sys.exit(f"path encoding does not round-trip for {label}")
        cov = coverage16(flat.edges, geom.box)
        if sum(cov) == 0:
            continue
        out[key] = (encode(svg.cmds), [round(v * 255) for v in cov], svg.d)
    return out


def report(tables, emitted):
    """Ink by weight: ideographs and kana, as a fraction of the cell."""
    print("Ink, fraction of a full-width cell (fill box):")
    print(f"  {'wght':>4}  {'han p10':>9} {'median':>7} {'p90':>6}  {'kana mean':>9}")
    for w, t in sorted(tables.items()):
        ink = {c: sum(cov) / (16 * 255) for c, (_, cov, _) in t.items()}
        han = sorted(v for c, v in ink.items() if 0x4E00 <= c <= 0x9FFF)
        kana = [v for c, v in ink.items() if 0x3041 <= c <= 0x30FF]
        n = len(han)
        mark = " *" if w in emitted else ""
        print(
            f"  {w:>4}  {han[n // 10]:9.3f} {han[n // 2]:7.3f} {han[9 * n // 10]:6.3f}"
            f"  {sum(kana) / len(kana):9.3f}{mark}"
        )
    print("  (* emitted)")


def transform(geom):
    """SVG transform from path data onto the 2x2-unit full-width cell."""
    bx, by, bw, bh = geom.box
    s = 2 / bw
    tx, ty = -bx * s, -by * s
    s /= G.PATH_UNITS
    return f"matrix({s!r} 0 0 {s!r} {tx!r} {ty!r})"


def body(tables, weights):
    """The data file's body (layout in the module docstring), and its keys."""
    codes = sorted(set.intersection(*(set(tables[w]) for w in weights)))
    paths = [tables[w][c][0] for c in codes for w in weights]
    covs = b"".join(bytes(tables[w][c][1]) for c in codes for w in weights)
    offsets, at = [], 0
    for p in paths:
        offsets.append(at)
        at += len(p)
    offsets.append(at)
    data = (
        b"".join(struct.pack("<I", c) for c in codes)
        + covs
        + b"".join(struct.pack("<I", o) for o in offsets)
        + b"".join(paths)
    )
    return data, codes


def header(lang, geom, count):
    lines = [
        f"hype-cjk {FORMAT}",
        f"font {lang.family} {VERSION} (google/fonts {COMMIT[:8]})",
        f"count {count}",
        f"weights {' '.join(map(str, lang.weights))}",
        f"transform {transform(geom)}",
        "",
        (ROOT / "LICENSE-Noto.txt").read_text().rstrip("\n"),
    ]
    return ("\n".join(lines) + "\n").encode() + b"\0"


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("lang", choices=LANGS)
    parser.add_argument(
        "--fixture",
        action="store_true",
        help=f"write src/testdata/cjk-fixture.bin, of {FIXTURE_CHARS}, for hype's tests",
    )
    args = parser.parse_args()
    selftest()
    lang = LANGS[args.lang]
    vf = load_font(lang)
    geom = geometry(vf)
    cmap = {c: g for c, g in vf.getBestCmap().items() if wide(c)}
    if args.fixture:
        cmap = {ord(c): cmap[ord(c)] for c in FIXTURE_CHARS}
    vert = vertical_alternates(vf)
    names = dict(cmap)
    names.update({c | VERTICAL: vert[g] for c, g in cmap.items() if g in vert})
    print(f"{len(cmap)} characters, {len(names) - len(cmap)} vertical alternates", file=sys.stderr)
    measured = lang.weights if args.fixture else sorted(set(REPORT_WEIGHTS) | set(lang.weights))
    tables = {}
    for w in measured:
        print(f"measuring weight {w}", file=sys.stderr)
        tables[w] = measure(vf, w, names, geom)
    if not args.fixture:
        report(tables, lang.weights)
    data, codes = body(tables, lang.weights)
    blob = header(lang, geom, len(codes)) + data
    if args.fixture:
        out = ROOT / "src" / "testdata" / "cjk-fixture.bin"
        out.parent.mkdir(exist_ok=True)
        out.write_bytes(blob)
        # Every fixture glyph's path text from build/glyphs.py's encoder, for
        # hype's test of its re-spelling: key (hex), weight index, path data.
        with open(out.with_suffix(".paths"), "w") as f:
            for c in codes:
                for wi, w in enumerate(lang.weights):
                    f.write(f"{c:x} {wi} {tables[w][c][2]}\n")
    else:
        out = ROOT / "build" / "data" / f"noto-{args.lang}.bin"
        out.parent.mkdir(exist_ok=True)
        tmp = out.with_suffix(".part")
        tmp.write_bytes(blob)
        tmp.rename(out)
    print(
        f"{out.relative_to(ROOT)}: {len(blob)} bytes ({len(codes)} characters x {len(lang.weights)} weights)",
        file=sys.stderr,
    )


if __name__ == "__main__":
    main()

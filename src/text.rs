//! `--text`: a text prepared for drawing (`Text::prepare`) and laid out over
//! an image's lit cells (`Text::place`): in lines from the top, left to
//! right, or with `--vertical` top to bottom in columns from the right, as
//! Japanese and Chinese are also set. Renderers only draw what is placed.
//!
//! A full-width character (`is_wide`: CJK, kana, full-width punctuation)
//! takes two cells side by side, a square, as a terminal draws it.

/// A character of a `Text` and whether it is italic, in four bytes (a book
/// can be piped in): the code point, with bit 31 (`ITALIC`, above every
/// code point) set for italics.
#[derive(Clone, Copy)]
struct Entry(u32);

const ITALIC: u32 = 1 << 31;

impl Entry {
    fn new(c: char, italic: bool) -> Entry {
        Entry(c as u32 | if italic { ITALIC } else { 0 })
    }

    fn ch(self) -> char {
        char::from_u32(self.0 & !ITALIC).unwrap_or(' ')
    }

    fn italic(self) -> bool {
        self.0 & ITALIC != 0
    }
}

/// The full-width space, a word space two columns wide.
const WIDE_SPACE: char = '\u{3000}';

/// Full-width characters (East Asian Width W or F), which a terminal draws
/// two columns wide: CJK punctuation, kana, ideographs, Hangul syllables,
/// vertical and full-width forms. build/noto.py emits glyphs for these same
/// ranges.
pub fn is_wide(c: char) -> bool {
    matches!(
        c as u32,
        0x2E80..=0x303E
            | 0x3041..=0x33FF
            | 0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xAC00..=0xD7A3
            | 0xF900..=0xFAFF
            | 0xFE10..=0xFE19
            | 0xFE30..=0xFE4F
            | 0xFF01..=0xFF60
            | 0xFFE0..=0xFFE6
            | 0x20000..=0x2FFFD
            | 0x30000..=0x3FFFD
    )
}

/// Full-width punctuation drawn in half its square, toward the text before
/// it (closing) or after it (opening), so its blank half separates.
fn closes(c: char) -> bool {
    matches!(
        c,
        '、' | '。' | '，' | '．' | '」' | '』' | '）' | '〕' | '】' | '〉' | '》'
    )
}

fn opens(c: char) -> bool {
    matches!(c, '「' | '『' | '（' | '〔' | '【' | '〈' | '《')
}

/// What a whitespace run between characters `a` and `b` becomes: one space,
/// or between full-width characters a full-width space, or nothing if it is
/// a single line break (`lines` breaks, `other`: any other whitespace), as
/// CJK text wrapped onto lines has no spaces between its words. Nor is there
/// one beside punctuation drawn in half its square (after 。 or 」, before
/// 「): its blank half already marks the break, and a space would leave
/// almost two empty squares.
fn separator(lines: u32, other: bool, a: char, b: char) -> Option<char> {
    if !is_wide(a) || !is_wide(b) {
        Some(' ')
    } else if lines == 1 && !other || closes(a) || opens(b) {
        None
    } else {
        Some(WIDE_SPACE)
    }
}

/// The Unicode vertical presentation form of `c`, for terminals, which have
/// no vertical alternates: punctuation moved to the square's top right,
/// brackets and dashes turned. Others are drawn as they are (small kana
/// stay where a horizontal font puts them).
pub fn vertical_form(c: char) -> char {
    match c {
        '，' => '︐',
        '、' => '︑',
        '。' => '︒',
        '：' => '︓',
        '；' => '︔',
        '！' => '︕',
        '？' => '︖',
        '〖' => '︗',
        '〗' => '︘',
        '‥' => '︰',
        // The long vowel mark is a vertical stroke in vertical text.
        'ー' | '―' | '—' => '︱',
        '（' => '︵',
        '）' => '︶',
        '｛' => '︷',
        '｝' => '︸',
        '〔' => '︹',
        '〕' => '︺',
        '【' => '︻',
        '】' => '︼',
        '《' => '︽',
        '》' => '︾',
        '〈' => '︿',
        '〉' => '﹀',
        '「' => '﹁',
        '」' => '﹂',
        '『' => '﹃',
        '』' => '﹄',
        '［' => '﹇',
        '］' => '﹈',
        c => c,
    }
}

/// A character placed on the grid, at its cell or, full-width, at the left
/// of its two. Lit cells the text leaves empty are placed spaces.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placed {
    pub col: usize,
    pub row: usize,
    pub ch: char,
    pub italic: bool,
}

impl Placed {
    /// Whether it covers two cells, `col` and `col + 1`.
    pub fn is_wide(&self) -> bool {
        is_wide(self.ch)
    }

    /// Whether it draws nothing: a word space, or a lit cell left empty.
    pub fn is_space(&self) -> bool {
        matches!(self.ch, ' ' | WIDE_SPACE)
    }
}

/// A text ready to draw, and its direction.
pub struct Text {
    chars: Vec<Entry>,
    vertical: bool,
}

impl Text {
    /// Prepare `bytes` (UTF-8, lossily) to be set horizontally or
    /// `vertical`ly: whitespace runs collapse to one space (also joining the
    /// end back to the start, as the text repeats; see `separator` for CJK),
    /// typographic quotes, dashes and ellipses become their ASCII forms, or
    /// vertical ones in vertical text, full-width characters are kept if
    /// `has_wide` says they can be drawn, and anything else outside
    /// printable ASCII is dropped. Underscores marking italics, as in
    /// Project Gutenberg's `_word_`, are dropped and the characters between
    /// them marked italic. None if no printable character is left.
    pub fn prepare(bytes: &[u8], vertical: bool, has_wide: impl Fn(char) -> bool) -> Option<Self> {
        let chars: Vec<char> = String::from_utf8_lossy(bytes).chars().collect();
        let marks = |c: char| vertical && has_wide(c);
        let mut out: Vec<Entry> = Vec::with_capacity(chars.len());
        let (mut italic, mut newlines) = (false, 0);
        // The whitespace run since the last character: its line breaks, and
        // whether it has other whitespace.
        let mut gap: Option<(u32, bool)> = None;
        let word = |c: Option<&char>| c.is_some_and(|c| c.is_alphanumeric());
        let blank = |c: Option<&char>| c.is_none_or(|c| c.is_whitespace());
        for (i, &c) in chars.iter().enumerate() {
            // A paragraph break ends italics, so a stray underscore cannot
            // run on through the rest of the text.
            if c == '\n' {
                newlines += 1;
                italic &= newlines < 2;
            } else if !c.is_whitespace() {
                newlines = 0;
            }
            if c == '_' {
                // Markup opens at the start of a word and closes after any
                // character, even mid-word (_Un_important); any other
                // underscore (snake_case, a lone _) is literal.
                let (prev, next) = (
                    i.checked_sub(1).and_then(|j| chars.get(j)),
                    chars.get(i + 1),
                );
                if !italic && !word(prev) && !blank(next) || italic && !blank(prev) {
                    italic = !italic;
                    continue;
                }
            }
            let one = [c];
            let mapped: &[char] = match c {
                '\u{2018}' | '\u{2019}' => &['\''],
                '\u{201c}' | '\u{201d}' => &['"'],
                '\u{2026}' if marks('︙') => &['︙'],
                '\u{2014}' | '\u{2015}' if marks('︱') => &['︱'],
                '\u{2013}'..='\u{2015}' => &['-'],
                '\u{2025}' => &['.', '.'],
                '\u{2026}' => &['.', '.', '.'],
                c if c.is_whitespace() => {
                    let (lines, other) = gap.unwrap_or_default();
                    gap = Some((
                        lines + (c == '\n') as u32,
                        other || !matches!(c, '\n' | '\r'),
                    ));
                    continue;
                }
                '!'..='~' => &one,
                c if is_wide(c) && has_wide(c) => &one,
                _ => continue,
            };
            if let (Some((lines, other)), Some(&last)) = (gap.take(), out.last())
                && let Some(sep) = separator(lines, other, last.ch(), mapped[0])
            {
                // Italic only between italic words.
                out.push(Entry::new(sep, italic && last.italic()));
            }
            out.extend(mapped.iter().map(|&c| Entry::new(c, italic)));
        }
        let (&first, &last) = (out.first()?, out.last()?);
        // Joined back to the start as across a paragraph break.
        if let Some(sep) = separator(2, true, last.ch(), first.ch()) {
            out.push(Entry::new(sep, false));
        }
        Some(Text {
            chars: out,
            vertical,
        })
    }

    /// A text taken as it is, for tests.
    #[cfg(test)]
    pub fn raw(s: &str, vertical: bool) -> Self {
        let chars = s.chars().map(|c| Entry::new(c, false)).collect();
        Text { chars, vertical }
    }

    /// Whether it is set vertically (`--vertical`).
    pub fn is_vertical(&self) -> bool {
        self.vertical
    }

    /// Lay the text out over a `cols`×`rows` grid, calling `put` for every
    /// cell where `lit` says text goes, in reading order: the next
    /// character, repeating the text, or a space where it cannot go. A
    /// full-width character needs two lit cells side by side, and the text
    /// waits for them.
    ///
    /// Horizontal text fills lines from the top, left to right. Vertical
    /// text fills columns of full-width squares from the right, top to
    /// bottom, with narrow characters two to a square (as Japanese sets
    /// short numbers); an odd leftover cell at the left takes none.
    pub fn place(
        &self,
        cols: usize,
        rows: usize,
        lit: impl Fn(usize, usize) -> bool,
        mut put: impl FnMut(Placed),
    ) {
        if self.chars.is_empty() {
            return;
        }
        let mut text = Cursor {
            chars: &self.chars,
            at: 0,
        };
        let at = |col, row, e: Entry| Placed {
            col,
            row,
            ch: e.ch(),
            italic: e.italic(),
        };
        let space = |col, row| at(col, row, Entry::new(' ', false));
        if !self.vertical {
            for row in 0..rows {
                let mut col = 0;
                while col < cols {
                    if lit(col, row) {
                        let wide = is_wide(text.peek().ch());
                        if !wide || col + 1 < cols && lit(col + 1, row) {
                            put(at(col, row, text.take()));
                            col += 1 + wide as usize;
                            continue;
                        }
                        put(space(col, row));
                    }
                    col += 1;
                }
            }
            return;
        }
        for col in (cols % 2..cols).step_by(2).rev() {
            for row in 0..rows {
                match (lit(col, row), lit(col + 1, row)) {
                    (true, true) => {
                        let first = text.take();
                        put(at(col, row, first));
                        if !is_wide(first.ch()) {
                            let second = if is_wide(text.peek().ch()) {
                                space(col + 1, row)
                            } else {
                                at(col + 1, row, text.take())
                            };
                            put(second);
                        }
                    }
                    (left, right) => {
                        if left {
                            put(space(col, row));
                        }
                        if right {
                            put(space(col + 1, row));
                        }
                    }
                }
            }
        }
        if cols % 2 == 1 {
            (0..rows)
                .filter(|&row| lit(0, row))
                .for_each(|row| put(space(0, row)));
        }
    }
}

/// A position in a (non-empty) text, which repeats.
struct Cursor<'a> {
    chars: &'a [Entry],
    at: usize,
}

impl Cursor<'_> {
    fn peek(&self) -> Entry {
        self.chars[self.at]
    }

    fn take(&mut self) -> Entry {
        let c = self.peek();
        self.at = (self.at + 1) % self.chars.len();
        c
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `Text::prepare`'s characters as a string, keeping every full-width
    /// character.
    fn prepared(s: &str) -> Option<String> {
        prepared_as(s, false, |_| true)
    }

    fn prepared_as(s: &str, vertical: bool, has_wide: impl Fn(char) -> bool) -> Option<String> {
        let t = Text::prepare(s.as_bytes(), vertical, has_wide)?;
        Some(t.chars.iter().map(|e| e.ch()).collect())
    }

    #[test]
    fn prepare_collapses_and_maps() {
        let t = prepared("  It\u{2019}s\n\n\tan \u{201c}end\u{201d}\u{2014}caf\u{e9}\u{2026} ");
        assert_eq!(t.unwrap(), "It's an \"end\"-caf... ");
        assert_eq!(prepared(" \n\x01\t"), None);
    }

    #[test]
    fn prepare_keeps_cjk_without_spaces() {
        // A line break inside CJK text joins its lines; a paragraph break or
        // a space is a full-width space, also when the text repeats.
        assert_eq!(prepared("親鸞\n聖人").unwrap(), "親鸞聖人\u{3000}");
        assert_eq!(
            prepared("一\n\n不思議\r\n。").unwrap(),
            "一\u{3000}不思議。"
        );
        assert_eq!(prepared("一 二").unwrap(), "一\u{3000}二\u{3000}");
        // Punctuation in half its square is break enough: no space after a
        // closing mark or before an opening one, only after the heading.
        let t = prepared("あります。\n\n七\n\n南無。\n\n「念仏」\n\n終").unwrap();
        assert_eq!(t, "あります。七\u{3000}南無。「念仏」終\u{3000}");
        // ！ and ？ are centered, so a space still follows them.
        assert_eq!(
            prepared("何故？\n\n終").unwrap(),
            "何故？\u{3000}終\u{3000}"
        );
        // Beside narrow text, whitespace is a plain space.
        assert_eq!(prepared("abc\n親").unwrap(), "abc 親 ");
        // Invisible characters (a zero-width space) are dropped.
        assert_eq!(prepared("親\u{200b}鸞").unwrap(), "親鸞\u{3000}");
        // Full-width characters without glyphs are dropped, and the text
        // around them joins as usual.
        assert_eq!(prepared_as("a 親 b", false, |_| false).unwrap(), "a b ");
    }

    #[test]
    fn direction_is_as_asked() {
        // Never guessed from the text: Japanese with kana stays horizontal
        // unless asked, and anything may be set vertically.
        for s in ["親鸞聖人の御物語", "南無阿弥陀仏", "abc"] {
            for vertical in [false, true] {
                let t = Text::prepare(s.as_bytes(), vertical, |_| true).unwrap();
                assert_eq!(t.is_vertical(), vertical, "{s}");
            }
        }
        // Vertical text's ellipses and dashes take their vertical forms, if
        // drawable; horizontal text's are ASCII.
        assert_eq!(
            prepared_as("それは…―と", true, |_| true).unwrap(),
            "それは︙︱と\u{3000}"
        );
        assert_eq!(prepared("それは…―と").unwrap(), "それは...-と\u{3000}");
        assert_eq!(
            prepared_as("それは…", true, |c| c != '︙').unwrap(),
            "それは... "
        );
    }

    /// `prepare`'s output with italic characters shown in brackets.
    fn marked(s: &str) -> String {
        let mut out = String::new();
        let mut on = false;
        for e in Text::prepare(s.as_bytes(), false, |_| true).unwrap().chars {
            if e.italic() != on {
                on = !on;
                out.push(if on { '[' } else { ']' });
            }
            out.push(e.ch());
        }
        out
    }

    #[test]
    fn prepare_italics() {
        // Gutenberg markup: words and runs, beside punctuation, across lines.
        assert_eq!(marked("so _very_ remarkable"), "so [very] remarkable ");
        assert_eq!(marked("\"_Alice!_\" she"), "\"[Alice!]\" she ");
        assert_eq!(marked("_two\nlines_ end"), "[two lines] end ");
        // Part of a word.
        assert_eq!(marked("\"_Un_important, of"), "\"[Un]important, of ");
        // Literal underscores stay.
        assert_eq!(marked("snake_case a _ b x_"), "snake_case a _ b x_ ");
        // A stray opener ends at the paragraph.
        assert_eq!(marked("_stray\n\nnext"), "[stray] next ");
    }

    /// The grid `text` fills, as rows of characters: '.' for unlit cells,
    /// '_' for lit cells left empty, '>' for a full-width character's
    /// second cell.
    fn layout(text: &Text, lit: &[&str]) -> Vec<String> {
        let (cols, rows) = (lit[0].len(), lit.len());
        let is_lit = |c: usize, r: usize| lit[r].as_bytes()[c] == b'#';
        let mut grid = vec![vec!['.'; cols]; rows];
        text.place(cols, rows, is_lit, |p| {
            grid[p.row][p.col] = if p.ch == ' ' { '_' } else { p.ch };
            if p.is_wide() {
                grid[p.row][p.col + 1] = '>';
            }
        });
        grid.into_iter().map(|r| r.into_iter().collect()).collect()
    }

    #[test]
    fn horizontal_text_fills_lines() {
        let t = Text::raw("親ab", false);
        // A full-width character needs two lit cells side by side; the text
        // waits for them, and a lit cell it can't use is a space. At a
        // line's end it waits for the next line.
        assert_eq!(layout(&t, &["#####", "#.###"]), ["親>ab_", "_.親>a"]);
    }

    #[test]
    fn vertical_text_fills_columns_from_the_right() {
        let t = Text::raw("一二三四五", true);
        assert_eq!(
            layout(&t, &["####", "####", "####"]),
            ["四>一>", "五>二>", "一>三>"]
        );
        // Squares pair cells from the right edge; a half-lit square takes no
        // text, nor does the odd column left at the left edge. Narrow
        // characters go two to a square.
        let t = Text::raw("一ab", true);
        assert_eq!(
            layout(&t, &["#.###", "#####", "##.##"]),
            ["_._一>", "_abab", "__.一>"]
        );
    }
}

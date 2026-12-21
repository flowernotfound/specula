//! An editable document (`TextFile`) and its line-ending and indentation detection.

use std::borrow::Cow;
use std::fmt;
use std::ops::Range;

use ropey::Rope;

const DETECT_LINES: usize = 5_000;
const DEFAULT_INDENT: Indent = Indent::Spaces(4);
const INDENT_WIDTHS: [usize; 3] = [2, 4, 8];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineEnding {
    Lf,
    CrLf,
}

impl LineEnding {
    pub fn as_str(self) -> &'static str {
        match self {
            LineEnding::Lf => "\n",
            LineEnding::CrLf => "\r\n",
        }
    }

    /// Normalizes the line endings of `text` (`\n`, `\r\n`, `\r`) to this line ending. Returns the
    /// borrowed text when they already match.
    pub fn normalize(self, text: &str) -> Cow<'_, str> {
        let already = match self {
            LineEnding::Lf => !text.contains('\r'),
            LineEnding::CrLf => {
                text.match_indices('\n')
                    .all(|(index, _)| index > 0 && text.as_bytes()[index - 1] == b'\r')
                    && text
                        .match_indices('\r')
                        .all(|(index, _)| text.as_bytes().get(index + 1) == Some(&b'\n'))
            }
        };
        if already {
            return Cow::Borrowed(text);
        }
        let ending = self.as_str();
        let mut normalized = String::with_capacity(text.len());
        let mut chars = text.chars().peekable();
        while let Some(c) = chars.next() {
            match c {
                '\r' => {
                    chars.next_if_eq(&'\n');
                    normalized.push_str(ending);
                }
                '\n' => normalized.push_str(ending),
                c => normalized.push(c),
            }
        }
        Cow::Owned(normalized)
    }
}

pub fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// The byte offset for `utf16` (a UTF-16 offset). Past the end it returns `text.len()`, and in the
/// middle of a surrogate pair it returns the offset before it.
pub fn utf16_to_byte(text: &str, utf16: usize) -> usize {
    let mut units = 0;
    for (index, c) in text.char_indices() {
        if units + c.len_utf16() > utf16 {
            return index;
        }
        units += c.len_utf16();
    }
    text.len()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Indent {
    Tab,
    Spaces(usize),
}

/// Detects indentation from a sequence of lines. Picks whichever of tab and space lines is more
/// numerous, and `None` when the counts are equal. The space width is the most common indentation
/// difference from the following line among 2, 4, and 8, and `None` when there is no such
/// difference.
pub fn detect_indent<S: AsRef<str>>(lines: impl IntoIterator<Item = S>) -> Option<Indent> {
    let (mut tabs, mut spaces) = (0usize, 0usize);
    let mut differences = [0usize; INDENT_WIDTHS.len()];
    let mut previous = 0;
    for line in lines {
        let line = line.as_ref();
        if line.trim().is_empty() {
            continue;
        }
        let width = line.bytes().take_while(|&byte| byte == b' ').count();
        if line.starts_with('\t') {
            tabs += 1;
        } else if width > 0 {
            spaces += 1;
        }
        if !line.starts_with('\t') {
            let difference = width.abs_diff(previous);
            if let Some(slot) = INDENT_WIDTHS.iter().position(|&w| w == difference) {
                differences[slot] += 1;
            }
            previous = width;
        }
    }
    if tabs > spaces {
        return Some(Indent::Tab);
    }
    if spaces > tabs {
        let (slot, count) = differences
            .iter()
            .enumerate()
            .rev()
            .max_by_key(|&(_, &count)| count)?;
        return (*count > 0).then(|| Indent::Spaces(INDENT_WIDTHS[slot]));
    }
    None
}

/// The changed range of a document. `start..old_end` is the byte range before replacement, and
/// `start..new_end` is the byte range after replacement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Edit {
    pub start: usize,
    pub old_end: usize,
    pub new_end: usize,
}

/// The content of a document. Lines are split only by `\n`, and the string of a line excludes the
/// trailing `\n` and `\r`. All positions are bytes from the start of the document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextFile {
    rope: Rope,
    line_ending: LineEnding,
    indent: Option<Indent>,
    utf8: bool,
}

impl TextFile {
    pub fn new(text: String) -> TextFile {
        let rope = Rope::from_str(&text);
        let mut crlf = 0usize;
        let mut lf = 0usize;
        let mut lines = Vec::new();
        for index in 0..rope.len_lines().min(DETECT_LINES) {
            let line = rope.line(index);
            let len = line.len_bytes();
            if len > 0 && line.byte(len - 1) == b'\n' {
                if len > 1 && line.byte(len - 2) == b'\r' {
                    crlf += 1;
                } else {
                    lf += 1;
                }
            }
            lines.push(Cow::<str>::from(line));
        }
        TextFile {
            line_ending: if crlf > lf {
                LineEnding::CrLf
            } else {
                LineEnding::Lf
            },
            indent: detect_indent(&lines),
            rope,
            utf8: true,
        }
    }

    pub fn with_utf8(mut self, utf8: bool) -> TextFile {
        self.utf8 = utf8;
        self
    }

    /// Whether the bytes read were valid UTF-8. When false, invalid bytes in the content have
    /// become U+FFFD.
    pub fn is_utf8(&self) -> bool {
        self.utf8
    }

    pub fn chunks(&self) -> impl Iterator<Item = &str> {
        self.rope.chunks()
    }

    /// The range where the document content differs from `other`: a pair of the range in `self` and
    /// the range in `other`, excluding the common leading and trailing parts (fitted to character
    /// boundaries). `None` when the content is the same.
    pub fn changed_range(&self, other: &TextFile) -> Option<(Range<usize>, Range<usize>)> {
        let mut prefix = common_prefix(&self.rope, &other.rope);
        while !self.is_char_boundary(prefix) || !other.is_char_boundary(prefix) {
            prefix -= 1;
        }
        let max_suffix = self.len().min(other.len()) - prefix;
        let mut suffix = common_suffix(&self.rope, &other.rope, max_suffix);
        while suffix > 0
            && (!self.is_char_boundary(self.len() - suffix)
                || !other.is_char_boundary(other.len() - suffix))
        {
            suffix -= 1;
        }
        let ours = prefix..self.len() - suffix;
        let theirs = prefix..other.len() - suffix;
        (!ours.is_empty() || !theirs.is_empty()).then_some((ours, theirs))
    }

    pub fn line_count(&self) -> usize {
        self.rope.len_lines()
    }

    /// The line at `index`, without the trailing `\n` and the `\r` before it. Empty when out of
    /// range. A line that does not fit in a single chunk is returned as a copy.
    pub fn line(&self, index: usize) -> Cow<'_, str> {
        let Some(slice) = self.rope.get_line(index) else {
            return Cow::Borrowed("");
        };
        fn strip(text: &str) -> &str {
            let text = text.strip_suffix('\n').unwrap_or(text);
            text.strip_suffix('\r').unwrap_or(text)
        }
        match Cow::<str>::from(slice) {
            Cow::Borrowed(text) => Cow::Borrowed(strip(text)),
            Cow::Owned(mut text) => {
                text.truncate(strip(&text).len());
                Cow::Owned(text)
            }
        }
    }

    /// The byte offset of the start of the line at `index`. The length of the document when out of
    /// range.
    pub fn line_start(&self, index: usize) -> usize {
        self.rope
            .try_line_to_byte(index)
            .unwrap_or_else(|_| self.rope.len_bytes())
    }

    /// The index of the line that contains `byte`. The last line when `byte` is at or past the
    /// length of the document.
    pub fn line_of(&self, byte: usize) -> usize {
        self.rope.byte_to_line(byte.min(self.rope.len_bytes()))
    }

    pub fn len(&self) -> usize {
        self.rope.len_bytes()
    }

    pub fn is_empty(&self) -> bool {
        self.rope.len_bytes() == 0
    }

    pub fn ends_with_newline(&self) -> bool {
        !self.is_empty() && self.rope.byte(self.len() - 1) == b'\n'
    }

    pub fn is_char_boundary(&self, byte: usize) -> bool {
        byte == self.len()
            || self
                .rope
                .get_byte(byte)
                .is_some_and(|value| (value as i8) >= -0x40)
    }

    /// The string for `range`. `None` when the range is outside the document or not on character
    /// boundaries.
    pub fn slice(&self, range: Range<usize>) -> Option<Cow<'_, str>> {
        if range.start > range.end
            || !self.is_char_boundary(range.start)
            || !self.is_char_boundary(range.end)
        {
            return None;
        }
        self.rope.get_byte_slice(range).map(Cow::from)
    }

    /// The UTF-16 offset of `byte` (on a character boundary).
    pub fn utf16_of(&self, byte: usize) -> usize {
        let char_index = self.rope.byte_to_char(byte.min(self.len()));
        self.rope.char_to_utf16_cu(char_index)
    }

    /// Fits `byte` to a character boundary in the document: the length of the document when outside
    /// it, and the preceding boundary in the middle of a character or between CR and LF.
    pub fn snap(&self, byte: usize) -> usize {
        let mut byte = byte.min(self.len());
        while !self.is_char_boundary(byte) {
            byte -= 1;
        }
        let between_cr_lf = byte > 0
            && byte < self.len()
            && self.rope.byte(byte - 1) == b'\r'
            && self.rope.byte(byte) == b'\n';
        if between_cr_lf {
            byte -= 1;
        }
        byte
    }

    /// The byte offset of the UTF-16 offset `utf16`. The length of the document when outside it,
    /// and the preceding boundary in the middle of a surrogate pair or between CR and LF.
    pub fn byte_of_utf16(&self, utf16: usize) -> usize {
        if utf16 >= self.rope.len_utf16_cu() {
            return self.len();
        }
        self.snap(self.rope.char_to_byte(self.rope.utf16_cu_to_char(utf16)))
    }

    pub fn line_ending(&self) -> LineEnding {
        self.line_ending
    }

    /// The indentation detected from the file as opened; four spaces when it cannot be detected.
    pub fn indent(&self) -> Indent {
        self.indent.unwrap_or(DEFAULT_INDENT)
    }

    /// Replaces `range` (bytes on character boundaries) with `text`. Line endings are inserted as
    /// they are.
    pub fn edit(&mut self, range: Range<usize>, text: &str) -> Edit {
        assert!(
            range.start <= range.end && range.end <= self.len(),
            "range is outside the document: {range:?}"
        );
        assert!(
            self.is_char_boundary(range.start) && self.is_char_boundary(range.end),
            "range is not on a character boundary: {range:?}"
        );
        let start = self.rope.byte_to_char(range.start);
        let end = self.rope.byte_to_char(range.end);
        if end > start {
            self.rope.remove(start..end);
        }
        if !text.is_empty() {
            self.rope.insert(start, text);
        }
        Edit {
            start: range.start,
            old_end: range.end,
            new_end: range.start + text.len(),
        }
    }
}

fn common_prefix(a: &Rope, b: &Rope) -> usize {
    let limit = a.len_bytes().min(b.len_bytes());
    let mut pos = 0;
    while pos < limit {
        let (chunk_a, start_a, ..) = a.chunk_at_byte(pos);
        let (chunk_b, start_b, ..) = b.chunk_at_byte(pos);
        let (rest_a, rest_b) = (
            &chunk_a.as_bytes()[pos - start_a..],
            &chunk_b.as_bytes()[pos - start_b..],
        );
        let len = rest_a.len().min(rest_b.len());
        if rest_a[..len] == rest_b[..len] {
            pos += len;
        } else {
            let same = rest_a.iter().zip(rest_b).take_while(|(x, y)| x == y);
            return pos + same.count();
        }
    }
    pos
}

fn common_suffix(a: &Rope, b: &Rope, max: usize) -> usize {
    let mut total = 0;
    while total < max {
        let (end_a, end_b) = (a.len_bytes() - total, b.len_bytes() - total);
        let (chunk_a, start_a, ..) = a.chunk_at_byte(end_a - 1);
        let (chunk_b, start_b, ..) = b.chunk_at_byte(end_b - 1);
        let (head_a, head_b) = (
            &chunk_a.as_bytes()[..end_a - start_a],
            &chunk_b.as_bytes()[..end_b - start_b],
        );
        let len = head_a.len().min(head_b.len()).min(max - total);
        let (tail_a, tail_b) = (&head_a[head_a.len() - len..], &head_b[head_b.len() - len..]);
        if tail_a == tail_b {
            total += len;
        } else {
            let same = tail_a.iter().rev().zip(tail_b.iter().rev());
            return total + same.take_while(|(x, y)| x == y).count();
        }
    }
    total
}

impl fmt::Display for TextFile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.rope.chunks().try_for_each(|chunk| f.write_str(chunk))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Summary: Indentation is decided by the more numerous of tabs and spaces and by the space
    // width (the most common indentation difference between lines among 2, 4, and 8), and is `None`
    // when it cannot be decided.
    #[test]
    fn indent_is_detected_from_lines() {
        // Arrange: Texts with tabs, two, four, and eight spaces, a mix (equal counts), no
        // indentation, and only a difference of three.
        let tabs = "fn a() {\n\tb();\n\tc();\n}\n";
        let two = "a:\n  b:\n    c: 1\n  d: 2\n";
        let four = "fn a() {\n    if x {\n        y();\n    }\n}\n";
        let eight = "a\n        b\n        c\n";
        let mixed = "a\n\tb\n    c\n";
        let flat = "a\nb\nc\n";
        let odd = "a\n   b\n";

        // Act & Assert: Tabs give Tab, spaces give 2, 4, and 8, and the mix, no indentation, and
        // only a difference of three give `None`.
        assert_eq!(detect_indent(tabs.lines()), Some(Indent::Tab));
        assert_eq!(detect_indent(two.lines()), Some(Indent::Spaces(2)));
        assert_eq!(detect_indent(four.lines()), Some(Indent::Spaces(4)));
        assert_eq!(detect_indent(eight.lines()), Some(Indent::Spaces(8)));
        assert_eq!(detect_indent(mixed.lines()), None);
        assert_eq!(detect_indent(flat.lines()), None);
        assert_eq!(detect_indent(odd.lines()), None);
    }

    // Summary: A file whose indentation cannot be detected gets four spaces, and a file whose
    // indentation can be detected gets that indentation.
    #[test]
    fn text_file_falls_back_to_four_spaces() {
        // Act & Assert: A file without indentation gets four spaces, a tab file gets tabs, and a
        // file with two spaces gets two.
        assert_eq!(
            TextFile::new("a\nb\n".to_owned()).indent(),
            Indent::Spaces(4)
        );
        assert_eq!(TextFile::new("a\n\tb\n".to_owned()).indent(), Indent::Tab);
        assert_eq!(
            TextFile::new("a\n  b\n    c\n".to_owned()).indent(),
            Indent::Spaces(2)
        );
    }

    // Summary: The line ending is CRLF when CRLF lines are the majority and LF otherwise, and the
    // majority wins when they are mixed.
    #[test]
    fn line_ending_is_the_majority_of_the_file() {
        // Act & Assert: No line endings give LF, and a mix gives the majority (CRLF if CRLF is more
        // common, LF if LF is more common).
        let ending = |text: &str| TextFile::new(text.to_owned()).line_ending();
        assert_eq!(ending("a\nb\n"), LineEnding::Lf);
        assert_eq!(ending("a\r\nb\r\n"), LineEnding::CrLf);
        assert_eq!(ending("abc"), LineEnding::Lf);
        assert_eq!(ending("a\r\nb\r\nc\n"), LineEnding::CrLf);
        assert_eq!(ending("a\r\nb\nc\n"), LineEnding::Lf);
    }

    // Summary: Normalizing line endings turns each of `\n`, `\r\n`, and `\r` into the specified
    // one, and returns the borrowed text when they already match.
    #[test]
    fn normalize_converts_every_newline_to_the_target() {
        // Act & Assert: The conversion to LF and to CRLF give the strings in the assertions below.
        assert_eq!(LineEnding::Lf.normalize("a\r\nb\rc\n"), "a\nb\nc\n");
        assert_eq!(
            LineEnding::CrLf.normalize("a\nb\rc\r\nd"),
            "a\r\nb\r\nc\r\nd"
        );
        assert!(matches!(LineEnding::Lf.normalize("a\nb"), Cow::Borrowed(_)));
        assert!(matches!(
            LineEnding::CrLf.normalize("a\r\nb"),
            Cow::Borrowed(_)
        ));
    }

    // Summary: An edit replaces a byte range, returns the replaced range, and does not corrupt
    // multibyte characters or the line index.
    #[test]
    fn edit_replaces_a_byte_range_and_keeps_lines_consistent() {
        // Arrange: A document of two lines containing Japanese text.
        let mut file = TextFile::new("あい\nうえ\n".to_owned());

        // Act: Replace the second hiragana character (3..6) with "ab\nc".
        let edit = file.edit(3..6, "ab\nc");

        // Assert: The document and lines change, and the range and the new end are returned.
        assert_eq!(file.to_string(), "あab\nc\nうえ\n");
        assert_eq!(
            (0..4)
                .map(|line| file.line(line).into_owned())
                .collect::<Vec<_>>(),
            ["あab", "c", "うえ", ""]
        );
        assert_eq!(
            edit,
            Edit {
                start: 3,
                old_end: 6,
                new_end: 7
            }
        );

        // Act: Delete a range that contains a newline (4..8).
        let edit = file.edit(4..8, "");

        // Assert: The lines close up.
        assert_eq!(file.to_string(), "あaうえ\n");
        assert_eq!((file.line_count(), edit.new_end), (2, 4));
    }

    // Summary: Conversion between UTF-16 and byte offsets counts multibyte characters and surrogate
    // pairs in UTF-16 units.
    #[test]
    fn utf16_positions_count_surrogate_pairs_as_two() {
        // Arrange: A hiragana character (3 bytes in UTF-8, 1 in UTF-16), an emoji (4 bytes, 2), and
        // "a".
        let text = "あ😀a";
        let file = TextFile::new(text.to_owned());

        // Act & Assert: For both a string and a document, boundary bytes and UTF-16 offsets
        // correspond.
        assert_eq!(utf16_len(text), 4);
        assert_eq!([0, 3, 7, 8].map(|byte| file.utf16_of(byte)), [0, 1, 3, 4]);
        assert_eq!(
            [0, 1, 3, 4].map(|units| file.byte_of_utf16(units)),
            [0, 3, 7, 8]
        );
        assert_eq!(
            [0, 1, 3, 4].map(|units| utf16_to_byte(text, units)),
            [0, 3, 7, 8]
        );

        // Assert: The middle of a surrogate pair resolves to before that pair, and a position
        // outside resolves to the end.
        assert_eq!(file.byte_of_utf16(2), 3);
        assert_eq!(utf16_to_byte(text, 2), 3);
        assert_eq!(file.byte_of_utf16(99), 8);
        assert_eq!(utf16_to_byte(text, 99), 8);

        // Assert: Between the CR and LF of a CRLF resolves to before the CR, and a byte outside the
        // document or in the middle of a character is fitted to a character boundary.
        let crlf = TextFile::new("a\r\nあ".to_owned());
        assert_eq!(crlf.byte_of_utf16(2), 1);
        assert_eq!([2, 99, 5, 4].map(|byte| crlf.snap(byte)), [1, 6, 3, 3]);
    }

    // Summary: The changed range excludes the common leading and trailing parts, fits character
    // boundaries, and is `None` for the same content.
    #[test]
    fn changed_range_drops_the_common_prefix_and_suffix() {
        // Arrange: Documents that differ only in the middle, identical documents, one with text
        // appended to the end of the other, and documents that differ only in the middle of
        // Japanese text.
        let file = |text: &str| TextFile::new(text.to_owned());
        let base = file("abc\ndef\nghi\n");

        // Act & Assert: The ranges for the middle, an append at the end, the same content, and
        // Japanese (different characters sharing the leading bytes and different characters sharing
        // the trailing bytes) are as in the assertions below.
        assert_eq!(
            base.changed_range(&file("abc\nDEFG\nghi\n")),
            Some((4..7, 4..8))
        );
        assert_eq!(
            base.changed_range(&file("abc\ndef\nghi\nx")),
            Some((12..12, 12..13))
        );
        assert_eq!(base.changed_range(&base.clone()), None);
        assert_eq!(
            file("あい").changed_range(&file("あう")),
            Some((3..6, 3..6))
        );
        assert_eq!(file("あ").changed_range(&file("も")), Some((0..3, 0..3)));
    }

    // Summary: Even for a long document that does not fit in a single chunk, the changed range
    // points to the single difference.
    #[test]
    fn changed_range_works_across_chunks() {
        // Arrange: A document of 100,000 lines, and one with the middle line made longer.
        let lines: Vec<String> = (0..100_000).map(|n| format!("line {n}\n")).collect();
        let old = lines.concat();
        let mut changed = lines.clone();
        changed[50_000] = "line 50000 and more\n".to_owned();
        let new = changed.concat();
        let start = lines[..50_000].concat().len();

        // Act: Compute the range.
        let range = TextFile::new(old).changed_range(&TextFile::new(new));

        // Assert: The only difference is an insertion right after the original text of the middle
        // line.
        assert_eq!(
            range,
            Some((start + 10..start + 10, start + 10..start + 19))
        );
    }
}

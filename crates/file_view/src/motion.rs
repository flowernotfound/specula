//! Pure functions that compute the cursor position and where keys move it.

use gpui::Pixels;
use project::TextFile;
use unicode_segmentation::GraphemeCursor;

use super::{CharClass, Pos, char_class};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Motion {
    Left,
    Right,
    Up,
    Down,
    WordLeft,
    WordRight,
    LineStart,
    LineEnd,
    PageUp,
    PageDown,
    DocStart,
    DocEnd,
}

/// `head` is the end that moves. `goal_x` is the x kept while moving up and down.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Cursor {
    pub anchor: Pos,
    pub head: Pos,
    pub goal_x: Option<Pixels>,
}

impl Cursor {
    pub fn range(anchor: Pos, head: Pos) -> Cursor {
        Cursor {
            anchor,
            head,
            goal_x: None,
        }
    }

    pub fn ordered(&self) -> (Pos, Pos) {
        (self.anchor.min(self.head), self.anchor.max(self.head))
    }

    pub fn is_empty(&self) -> bool {
        self.anchor == self.head
    }

    pub fn selection(&self) -> Option<(Pos, Pos)> {
        (!self.is_empty()).then(|| self.ordered())
    }
}

pub fn next_grapheme(line: &str, byte: usize) -> Option<usize> {
    GraphemeCursor::new(byte, line.len(), true)
        .next_boundary(line, 0)
        .ok()
        .flatten()
}

pub fn prev_grapheme(line: &str, byte: usize) -> Option<usize> {
    GraphemeCursor::new(byte, line.len(), true)
        .prev_boundary(line, 0)
        .ok()
        .flatten()
}

pub fn is_grapheme_boundary(line: &str, byte: usize) -> bool {
    line.is_char_boundary(byte)
        && GraphemeCursor::new(byte, line.len(), true)
            .is_boundary(line, 0)
            .unwrap_or(true)
}

/// Returns the closest grapheme boundaries around `byte` as a pair: one at or below `byte` and one
/// at or above it.
pub fn surrounding_boundaries(line: &str, byte: usize) -> (usize, usize) {
    if is_grapheme_boundary(line, byte) {
        return (byte, byte);
    }
    let mut char_byte = byte.min(line.len());
    while !line.is_char_boundary(char_byte) {
        char_byte -= 1;
    }
    let before = if is_grapheme_boundary(line, char_byte) {
        char_byte
    } else {
        prev_grapheme(line, char_byte).unwrap_or(0)
    };
    (before, next_grapheme(line, before).unwrap_or(line.len()))
}

fn floor_boundary(line: &str, byte: usize) -> usize {
    surrounding_boundaries(line, byte).0
}

fn ceil_boundary(line: &str, byte: usize) -> usize {
    surrounding_boundaries(line, byte).1
}

fn is_space(c: char) -> bool {
    char_class(c) == CharClass::Space
}

pub fn word_start_before(line: &str, byte: usize) -> usize {
    let head = &line[..byte];
    let trimmed = head.trim_end_matches(is_space);
    let Some(last) = trimmed.chars().next_back() else {
        return 0;
    };
    let class = char_class(last);
    let start = trimmed.trim_end_matches(|c| char_class(c) == class).len();
    floor_boundary(line, start)
}

pub fn word_end_after(line: &str, byte: usize) -> usize {
    let tail = &line[byte..];
    let after_space = tail.trim_start_matches(is_space);
    let Some(first) = after_space.chars().next() else {
        return line.len();
    };
    let class = char_class(first);
    let rest = after_space.trim_start_matches(|c| char_class(c) == class);
    ceil_boundary(line, line.len() - rest.len())
}

/// Alternates between the first non-blank character and the line start.
pub fn line_home(line: &str, byte: usize) -> usize {
    let indent = line.find(|c: char| !is_space(c)).unwrap_or(0);
    if byte == indent { 0 } else { indent }
}

fn end_of(file: &TextFile, line: usize) -> Pos {
    Pos {
        line,
        byte: file.line(line).len(),
    }
}

pub fn horizontal(file: &TextFile, from: Pos, motion: Motion) -> Pos {
    let line = file.line(from.line);
    let line = &*line;
    let byte = from.byte.min(line.len());
    let last = file.line_count() - 1;
    let in_line = |byte| Pos {
        line: from.line,
        byte,
    };
    match motion {
        Motion::Left => match prev_grapheme(line, byte) {
            Some(prev) => in_line(prev),
            None if from.line > 0 => end_of(file, from.line - 1),
            None => in_line(0),
        },
        Motion::Right => match next_grapheme(line, byte) {
            Some(next) => in_line(next),
            None if from.line < last => Pos {
                line: from.line + 1,
                byte: 0,
            },
            None => in_line(line.len()),
        },
        Motion::WordLeft if byte == 0 && from.line > 0 => end_of(file, from.line - 1),
        Motion::WordLeft => in_line(word_start_before(line, byte)),
        Motion::WordRight if byte == line.len() && from.line < last => Pos {
            line: from.line + 1,
            byte: 0,
        },
        Motion::WordRight => in_line(word_end_after(line, byte)),
        Motion::LineStart => in_line(line_home(line, byte)),
        Motion::LineEnd => in_line(line.len()),
        Motion::DocStart => Pos::default(),
        Motion::DocEnd => end_of(file, last),
        Motion::Up | Motion::Down | Motion::PageUp | Motion::PageDown => from,
    }
}

pub enum VerticalTarget {
    Line(usize),
    Edge(Pos),
}

/// The line reached by moving `lines` lines up or down. Above the start gives the document start;
/// below the end gives the document end.
pub fn vertical_target(file: &TextFile, from: usize, lines: isize) -> VerticalTarget {
    let target = from as isize + lines;
    if target < 0 {
        VerticalTarget::Edge(Pos::default())
    } else if target as usize >= file.line_count() {
        VerticalTarget::Edge(end_of(file, file.line_count() - 1))
    } else {
        VerticalTarget::Line(target as usize)
    }
}

pub fn scroll_to_show(top: Pixels, bottom: Pixels, scroll: Pixels, visible: Pixels) -> Pixels {
    if top < scroll {
        top
    } else if bottom > scroll + visible {
        bottom - visible
    } else {
        scroll
    }
}

#[cfg(test)]
mod tests {
    use gpui::px;

    use super::*;

    fn file(text: &str) -> TextFile {
        TextFile::new(text.to_owned())
    }

    fn pos(line: usize, byte: usize) -> Pos {
        Pos { line, byte }
    }

    // Summary: Combining characters, emoji sequences, and flags have no boundary inside a grapheme.
    #[test]
    fn grapheme_boundaries_skip_the_inside_of_clusters() {
        // Arrange: Line up a kana plus a combining dakuten, a family emoji joined with ZWJ, a flag
        // (two regional indicators), and ordinary characters.
        let line =
            "a\u{304b}\u{3099}\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}\u{1f1ef}\u{1f1f5}b";
        let kana_end = 1 + 6;
        let family_end = kana_end + 4 + 3 + 4 + 3 + 4;
        let flag_end = family_end + 8;

        // Act & Assert: There is one boundary going right per character sequence.
        let mut forward = vec![0];
        while let Some(next) = next_grapheme(line, *forward.last().unwrap()) {
            forward.push(next);
        }
        assert_eq!(
            forward,
            [0, 1, kana_end, family_end, flag_end, flag_end + 1]
        );

        // Act & Assert: The boundaries going left are the same.
        let mut backward = vec![line.len()];
        while let Some(prev) = prev_grapheme(line, *backward.last().unwrap()) {
            backward.push(prev);
        }
        backward.reverse();
        assert_eq!(backward, forward);
    }

    // Summary: A position inside a grapheme is rounded to the boundaries before and after it.
    #[test]
    fn positions_inside_a_cluster_snap_to_the_surrounding_boundaries() {
        // Arrange: Put characters before and after a kana plus a combining dakuten.
        let line = "a\u{304b}\u{3099}b";

        // Act & Assert: Inside the combining character (before the dakuten) resolves to both ends
        // of it, and a boundary is returned unchanged.
        assert_eq!(surrounding_boundaries(line, 4), (1, 7));
        assert_eq!(surrounding_boundaries(line, 1), (1, 1));
        assert_eq!(surrounding_boundaries(line, 7), (7, 7));
        assert!(!is_grapheme_boundary(line, 4));
    }

    // Summary: Word movement stops at changes between alphanumerics and underscores, Japanese
    // character kinds, and symbols.
    #[test]
    fn word_motion_stops_at_class_changes() {
        // Arrange: A table of positions in a line with the destinations of rightward and leftward
        // word movement.
        let line = "foo_bar  += 漢字ひらがなカタカナabc";
        let kanji = line.find('漢').unwrap();
        let hira = line.find('ひ').unwrap();
        let kata = line.find('カ').unwrap();
        let latin = line.find("abc").unwrap();
        let cases_right = [
            ("識別子の頭から", 0, 7),
            ("空白の前から", 7, 11),
            ("記号の前から", 9, 11),
            ("記号の後から", 11, kanji + 6),
            ("漢字から", kanji, kanji + 6),
            ("ひらがなから", hira, kata),
            ("カタカナから", kata, latin),
            ("行末から", line.len(), line.len()),
        ];

        // Act & Assert: The rightward destinations match the table.
        for (name, from, to) in cases_right {
            assert_eq!(word_end_after(line, from), to, "right: {name}");
        }

        // Act & Assert: The leftward destinations match the table.
        let cases_left = [
            ("識別子の中から", 5, 0),
            ("空白の後から", 9, 0),
            ("記号の後から", 11, 9),
            ("英字の後から", line.len(), latin),
            ("カタカナの後から", latin, kata),
            ("ひらがなの後から", kata, hira),
            ("漢字の後から", hira, kanji),
            ("行頭から", 0, 0),
        ];
        for (name, from, to) in cases_left {
            assert_eq!(word_start_before(line, from), to, "left: {name}");
        }
    }

    // Summary: Where hiragana and alphanumerics are adjacent is a word boundary.
    #[test]
    fn word_motion_splits_hiragana_from_latin() {
        // Arrange: A line with Latin letters, hiragana, then Latin letters (four hiragana
        // characters take 12 bytes).
        let line = "abc\u{3072}\u{3089}\u{304c}\u{306a}def";

        // Act & Assert: Moving right stops at 3, 15, and 18 in that order, and moving left stops at
        // 15, 3, and 0.
        assert_eq!(word_end_after(line, 0), 3);
        assert_eq!(word_end_after(line, 3), 15);
        assert_eq!(word_end_after(line, 15), 18);
        assert_eq!(word_start_before(line, 18), 15);
        assert_eq!(word_start_before(line, 15), 3);
        assert_eq!(word_start_before(line, 3), 0);
    }

    // Summary: Home alternates between the first non-blank character and the line start.
    #[test]
    fn line_home_toggles_between_indent_and_line_start() {
        // Act & Assert: Destinations are decided from after the indent, from inside the indent,
        // from the indent position, and on lines with no indent or only blanks.
        assert_eq!(line_home("    foo", 7), 4);
        assert_eq!(line_home("    foo", 4), 0);
        assert_eq!(line_home("    foo", 0), 4);
        assert_eq!(line_home("    foo", 2), 4);
        assert_eq!(line_home("foo", 2), 0);
        assert_eq!(line_home("foo", 0), 0);
        assert_eq!(line_home("    ", 4), 0);
        assert_eq!(line_home("", 0), 0);
    }

    // Summary: Left and right movement crosses lines and stops at the document ends.
    #[test]
    fn horizontal_motion_crosses_lines_and_stops_at_the_document_edges() {
        // Arrange: A three-line file whose line 2 (1-based) is empty and which includes a CRLF
        // line.
        let file = file("ab\r\n\ncd");

        // Act & Assert: The table's moves reach the table's destinations both where they cross
        // lines and where they stop at the document ends.
        let cases = [
            (Motion::Right, pos(0, 0), pos(0, 1)),
            (Motion::Right, pos(0, 2), pos(1, 0)),
            (Motion::Right, pos(1, 0), pos(2, 0)),
            (Motion::Right, pos(2, 2), pos(2, 2)),
            (Motion::Left, pos(2, 0), pos(1, 0)),
            (Motion::Left, pos(1, 0), pos(0, 2)),
            (Motion::Left, pos(0, 0), pos(0, 0)),
            (Motion::WordRight, pos(0, 2), pos(1, 0)),
            (Motion::WordLeft, pos(2, 0), pos(1, 0)),
            (Motion::LineEnd, pos(0, 0), pos(0, 2)),
            (Motion::DocStart, pos(2, 1), pos(0, 0)),
            (Motion::DocEnd, pos(0, 0), pos(2, 2)),
        ];
        for (motion, from, to) in cases {
            assert_eq!(horizontal(&file, from, motion), to, "{motion:?} {from:?}");
        }
    }

    // Summary: The scroll position changes by the minimum amount, and only when the target is
    // outside the visible range.
    #[test]
    fn scroll_to_show_moves_only_as_far_as_needed() {
        // Act & Assert: The scroll position when the target is off the top, off the bottom, and
        // within the view.
        let show = |top, bottom, scroll| {
            f32::from(scroll_to_show(px(top), px(bottom), px(scroll), px(100.0)))
        };
        assert_eq!(show(40.0, 57.0, 50.0), 40.0);
        assert_eq!(show(140.0, 157.0, 50.0), 57.0);
        assert_eq!(show(60.0, 77.0, 50.0), 50.0);
    }
}

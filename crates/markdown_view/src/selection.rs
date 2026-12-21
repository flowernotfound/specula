//! Positions and selections in a document, and how to build copy and search strings from a sequence
//! of pieces.

use std::ops::Range;

use markdown::{Piece, Separator};
use unicode_segmentation::UnicodeSegmentation;

pub(super) type Pieces = Vec<Vec<Piece>>;

/// `offset` is a byte inside the piece's text (0-based).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct DocPoint {
    pub block: usize,
    pub piece: usize,
    pub offset: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Selection {
    pub anchor: DocPoint,
    pub head: DocPoint,
}

impl Selection {
    pub(super) fn range(&self) -> (DocPoint, DocPoint) {
        (self.anchor.min(self.head), self.anchor.max(self.head))
    }

    pub(super) fn is_empty(&self) -> bool {
        self.anchor == self.head
    }

    pub(super) fn blocks(&self) -> Range<usize> {
        let (start, end) = self.range();
        start.block..end.block + 1
    }

    /// From the number of blocks unchanged before and after a change (`prefix`, `suffix`), finds
    /// the selection after the change. `None` when it touches a changed block.
    pub(super) fn after_edit(
        &self,
        prefix: usize,
        suffix: usize,
        old_len: usize,
        new_len: usize,
    ) -> Option<Selection> {
        let shift = |point: DocPoint| -> Option<(DocPoint, bool)> {
            if point.block < prefix {
                Some((point, true))
            } else if point.block >= old_len - suffix {
                let block = point.block + new_len - old_len;
                Some((DocPoint { block, ..point }, false))
            } else {
                None
            }
        };
        let (anchor, anchor_in_prefix) = shift(self.anchor)?;
        let (head, head_in_prefix) = shift(self.head)?;
        (anchor_in_prefix == head_in_prefix).then_some(Selection { anchor, head })
    }
}

fn floor_boundary(text: &str, offset: usize) -> usize {
    let mut offset = offset.min(text.len());
    while !text.is_char_boundary(offset) {
        offset -= 1;
    }
    offset
}

pub(super) fn first_point(pieces: &Pieces) -> Option<DocPoint> {
    pieces
        .iter()
        .enumerate()
        .find(|(_, block)| !block.is_empty())
        .map(|(block, _)| DocPoint {
            block,
            piece: 0,
            offset: 0,
        })
}

pub(super) fn last_point(pieces: &Pieces) -> Option<DocPoint> {
    let (block, in_block) = pieces
        .iter()
        .enumerate()
        .rev()
        .find(|(_, block)| !block.is_empty())?;
    let piece = in_block.len() - 1;
    Some(DocPoint {
        block,
        piece,
        offset: in_block[piece].text.len(),
    })
}

fn pieces_between(
    pieces: &Pieces,
    start: DocPoint,
    end: DocPoint,
) -> impl Iterator<Item = (usize, usize, &Piece)> {
    pieces
        .iter()
        .enumerate()
        .take(end.block + 1)
        .skip(start.block)
        .flat_map(|(block, in_block)| {
            in_block
                .iter()
                .enumerate()
                .map(move |(piece, found)| (block, piece, found))
        })
        .skip_while(move |&(block, piece, _)| (block, piece) < (start.block, start.piece))
        .take_while(move |&(block, piece, _)| (block, piece) <= (end.block, end.piece))
}

pub(super) fn selected_text(pieces: &Pieces, start: DocPoint, end: DocPoint) -> String {
    let mut text = String::new();
    let mut between: Option<Separator> = None;
    for (block, piece, found) in pieces_between(pieces, start, end) {
        if let Some(separator) = between {
            text.push_str(separator.as_str());
        }
        let from = if (block, piece) == (start.block, start.piece) {
            floor_boundary(&found.text, start.offset)
        } else {
            0
        };
        let to = if (block, piece) == (end.block, end.piece) {
            floor_boundary(&found.text, end.offset)
        } else {
            found.text.len()
        };
        text.push_str(&found.text[from..to.max(from)]);
        between = Some(found.separator);
    }
    text
}

pub(super) fn range_in_piece(
    (start, end): (DocPoint, DocPoint),
    block: usize,
    piece: usize,
    len: usize,
) -> Option<Range<usize>> {
    if (block, piece) < (start.block, start.piece) || (block, piece) > (end.block, end.piece) {
        return None;
    }
    let from = if (block, piece) == (start.block, start.piece) {
        start.offset
    } else {
        0
    };
    let to = if (block, piece) == (end.block, end.piece) {
        end.offset
    } else {
        len
    };
    let range = from.min(len)..to.min(len);
    (!range.is_empty()).then_some(range)
}

/// The byte range of one unit delimited at word boundaries (UAX 29) that contains `offset`.
pub(super) fn word_range(text: &str, offset: usize) -> Range<usize> {
    let offset = floor_boundary(text, offset);
    let mut last = 0..0;
    for (start, word) in text.split_word_bound_indices() {
        last = start..start + word.len();
        if offset < last.end {
            return last;
        }
    }
    last
}

pub(super) struct PieceIndex {
    starts: Vec<Vec<usize>>,
    flat: Vec<FlatPiece>,
    total: usize,
}

struct FlatPiece {
    start: usize,
    len: usize,
    block: usize,
    piece: usize,
}

impl PieceIndex {
    pub(super) fn new(pieces: &Pieces) -> PieceIndex {
        let last = last_point(pieces);
        let mut starts = Vec::with_capacity(pieces.len());
        let mut flat = Vec::new();
        let mut at = 0;
        for (block, in_block) in pieces.iter().enumerate() {
            let mut block_starts = Vec::with_capacity(in_block.len());
            for (piece, found) in in_block.iter().enumerate() {
                block_starts.push(at);
                flat.push(FlatPiece {
                    start: at,
                    len: found.text.len(),
                    block,
                    piece,
                });
                at += found.text.len();
                if last.is_none_or(|last| (last.block, last.piece) != (block, piece)) {
                    at += found.separator.as_str().len();
                }
            }
            starts.push(block_starts);
        }
        PieceIndex {
            starts,
            flat,
            total: at,
        }
    }

    pub(super) fn join(pieces: &Pieces) -> String {
        let last = last_point(pieces);
        let mut text = String::new();
        for (block, in_block) in pieces.iter().enumerate() {
            for (piece, found) in in_block.iter().enumerate() {
                text.push_str(&found.text);
                if last.is_none_or(|last| (last.block, last.piece) != (block, piece)) {
                    text.push_str(found.separator.as_str());
                }
            }
        }
        text
    }

    pub(super) fn start_of(&self, block: usize, piece: usize) -> usize {
        self.starts[block][piece]
    }

    /// The position, in the concatenated string, of the first piece at or after `block`; the end of
    /// the string if none.
    pub(super) fn block_start(&self, block: usize) -> usize {
        self.starts
            .iter()
            .skip(block)
            .find_map(|starts| starts.first().copied())
            .unwrap_or(self.total)
    }

    /// The position inside a piece for a position in the concatenated string; on a separator, the
    /// end of the piece.
    pub(super) fn locate(&self, at: usize) -> Option<DocPoint> {
        let index = self.flat.partition_point(|found| found.start <= at);
        let found = self.flat.get(index.checked_sub(1)?)?;
        Some(DocPoint {
            block: found.block,
            piece: found.piece,
            offset: (at - found.start).min(found.len),
        })
    }

    pub(super) fn within_piece(
        &self,
        range: &Range<usize>,
        block: usize,
        piece: usize,
        len: usize,
    ) -> Option<Range<usize>> {
        let start = self.start_of(block, piece);
        let from = range.start.max(start);
        let to = range.end.min(start + len);
        (from < to).then(|| from - start..to - start)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse_for_test as parse;

    fn pieces_of(text: &str) -> Pieces {
        parse(text)
            .iter()
            .map(|block| block.kind.pieces())
            .collect()
    }

    fn at(block: usize, piece: usize, offset: usize) -> DocPoint {
        DocPoint {
            block,
            piece,
            offset,
        }
    }

    // Summary: Text over a range that spans several blocks is joined by the pieces' `separator`,
    // and nothing outside the range is included.
    #[test]
    fn selected_text_joins_pieces_with_their_separators() {
        // Arrange: A document of a paragraph, a table, and a paragraph.
        let pieces = pieces_of("first\n\n| a | b |\n|---|---|\n| c | d |\n\nlast\n");

        // Act: Take from the middle of the first paragraph to the middle of the last paragraph.
        let text = selected_text(&pieces, at(0, 0, 2), at(2, 0, 2));

        // Assert: A newline between paragraphs, a tab between table cells, and a newline between
        // rows.
        assert_eq!(text, "rst\na\tb\nc\td\nla");
    }

    // Summary: A range inside one piece gives only that part, and a horizontal rule block is
    // skipped.
    #[test]
    fn selected_text_within_one_piece_and_across_a_rule() {
        // Arrange: A document of a paragraph, a horizontal rule, and a paragraph.
        let pieces = pieces_of("hello world\n\n---\n\nbye\n");

        // Act & Assert: Inside one piece, only that part.
        assert_eq!(selected_text(&pieces, at(0, 0, 6), at(0, 0, 11)), "world");

        // Act & Assert: Across the horizontal rule, just one newline between the pieces is
        // inserted.
        assert_eq!(
            selected_text(&pieces, at(0, 0, 6), at(2, 0, 3)),
            "world\nbye"
        );
    }

    // Summary: The first point is the start of the first piece, and the last point is the end of
    // the last piece.
    #[test]
    fn first_and_last_points_cover_everything() {
        // Arrange: A document that starts with a horizontal rule and ends with a paragraph.
        let pieces = pieces_of("---\n\nab\n\ncd\n");

        // Act & Assert: The start skipping the horizontal rule block, and the end of the last
        // paragraph.
        assert_eq!(first_point(&pieces), Some(at(1, 0, 0)));
        assert_eq!(last_point(&pieces), Some(at(2, 0, 2)));
    }

    // Summary: A word range is the one unit that contains the position, and Japanese and symbols
    // become one-character units.
    #[test]
    fn word_range_covers_the_word_under_the_offset() {
        // Act & Assert: In the middle of an English word, on a space, at the end, on Japanese, and
        // on a symbol, the range of that unit is returned.
        assert_eq!(word_range("foo bar", 1), 0..3);
        assert_eq!(word_range("foo bar", 3), 3..4);
        assert_eq!(word_range("foo bar", 7), 4..7);
        assert_eq!(word_range("", 0), 0..0);
        assert_eq!(word_range("日本語 abc", 3), 3..6);
        assert_eq!(word_range("日本語 abc", 1), 0..3);
        assert_eq!(word_range("ab!!cd", 2), 2..3);
    }

    // Summary: A position in the concatenated string can be turned back into a position inside a
    // piece.
    #[test]
    fn index_maps_joined_offsets_back_to_pieces() {
        // Arrange: A document of two paragraphs and its index.
        let pieces = pieces_of("ab\n\ncd\n");
        let index = PieceIndex::new(&pieces);

        // Act & Assert: The concatenated string is one string with separators put in, and each
        // position goes back to the original piece.
        assert_eq!(PieceIndex::join(&pieces), "ab\ncd");
        assert_eq!(index.locate(0), Some(at(0, 0, 0)));
        assert_eq!(index.locate(2), Some(at(0, 0, 2)));
        assert_eq!(index.locate(3), Some(at(1, 0, 0)));
        assert_eq!(index.locate(5), Some(at(1, 0, 2)));
        assert_eq!(index.within_piece(&(1..4), 1, 0, 2), Some(0..1));
    }

    // Summary: A selection is kept when it is inside an unchanged block before or after (the index
    // shifts for the later ones), and dropped when it touches the changed part.
    #[test]
    fn selection_survives_only_inside_the_unchanged_edges() {
        let selection = |a: usize, b: usize| Selection {
            anchor: at(a, 0, 1),
            head: at(b, 0, 2),
        };

        // Act & Assert: A selection inside the two blocks before stays as it is.
        assert_eq!(
            selection(0, 1).after_edit(2, 3, 10, 12),
            Some(selection(0, 1))
        );

        // Act & Assert: A selection inside the three blocks after shifts its index by only the two
        // blocks that were added.
        assert_eq!(
            selection(8, 9).after_edit(2, 3, 10, 12),
            Some(selection(10, 11))
        );

        // Act & Assert: A selection that touches the changed middle, and a selection that spans
        // before and after, are dropped.
        assert_eq!(selection(1, 4).after_edit(2, 3, 10, 12), None);
        assert_eq!(selection(4, 5).after_edit(2, 3, 10, 12), None);
        assert_eq!(selection(1, 8).after_edit(2, 3, 10, 12), None);
    }
}

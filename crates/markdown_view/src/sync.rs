//! Maps source lines to preview block positions by ratio.

use std::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct SyncPoint {
    pub block: usize,
    pub fraction: f32,
}

/// Builds the range of source lines each block occupies (0-based, end excluded). Blank lines
/// between blocks go to the previous block, and lines before the first block go to the first block.
pub(super) fn block_lines(
    text: &str,
    sources: impl Iterator<Item = Range<usize>>,
) -> Vec<Range<usize>> {
    let mut line = 0;
    let mut position = 0;
    let starts: Vec<usize> = sources
        .map(|source| {
            let from = position.min(source.start);
            line += text.as_bytes()[from..source.start]
                .iter()
                .filter(|&&byte| b'\n' == byte)
                .count();
            position = source.start;
            line
        })
        .collect();
    let total = text.split('\n').count();
    (0..starts.len())
        .map(|index| {
            let start = if index == 0 { 0 } else { starts[index] };
            let end = starts.get(index + 1).copied().unwrap_or(total);
            start..end.max(start)
        })
        .collect()
}

/// From the top line of the source (fractional, 0-based), finds the block and the ratio.
pub(super) fn point_of_line(lines: &[Range<usize>], top_line: f32) -> SyncPoint {
    let Some(last) = lines.len().checked_sub(1) else {
        return SyncPoint {
            block: 0,
            fraction: 0.0,
        };
    };
    let top = top_line.max(0.0);
    let block = lines.partition_point(|range| (range.end as f32) <= top);
    let Some(range) = lines.get(block) else {
        return SyncPoint {
            block: last,
            fraction: 1.0,
        };
    };
    let fraction = (top - range.start as f32) / (range.end - range.start) as f32;
    SyncPoint {
        block,
        fraction: fraction.clamp(0.0, 1.0),
    }
}

/// From a block and a ratio, finds the line to put at the top of the source (fractional, 0-based).
pub(super) fn line_of_point(lines: &[Range<usize>], point: SyncPoint) -> f32 {
    let Some(range) = lines.get(point.block).or(lines.last()) else {
        return 0.0;
    };
    range.start as f32 + point.fraction.clamp(0.0, 1.0) * (range.end - range.start) as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines_of(text: &str) -> Vec<Range<usize>> {
        let blocks = crate::parse_for_test(text);
        block_lines(text, blocks.iter().map(|block| block.source.clone()))
    }

    const TEXT: &str = "# title\n\npara one\nstill one\n\n\n- a\n- b\n\nlast\n";

    // Summary: The line ranges of blocks include blank lines in the previous block, and every line
    // falls in exactly one block.
    #[test]
    fn block_lines_give_blank_lines_to_the_previous_block() {
        // Act: Build the line ranges from a document of a heading, a paragraph, a list, and a
        // paragraph.
        let lines = lines_of(TEXT);

        // Assert: Four blocks occupy the ranges 0..2, 2..6, 6..9, and 9..11 (the empty line at the
        // end goes to the last block).
        assert_eq!(lines, vec![0..2, 2..6, 6..9, 9..11]);
    }

    // Summary: When there are blank lines at the start, they go into the first block's range.
    #[test]
    fn lines_before_the_first_block_belong_to_it() {
        // Act: Build the line ranges from a document that starts with two blank lines.
        let lines = lines_of("\n\nbody\n");

        // Assert: The first block starts at line 0 (0-based).
        assert_eq!(lines, vec![0..4]);
    }

    // Summary: The block and ratio found from a line are correct inside a block, on a blank line,
    // before the first, and after the last.
    #[test]
    fn point_of_line_maps_lines_to_block_and_fraction() {
        // Arrange: Build the line ranges of four blocks.
        let lines = lines_of(TEXT);
        let at = |line: f32| point_of_line(&lines, line);

        // Act & Assert: The start has ratio 0, inside gives the ratio, a blank line is on the end
        // side of the previous block, and before the first and after the last are the two ends.
        assert_eq!(
            at(0.0),
            SyncPoint {
                block: 0,
                fraction: 0.0
            }
        );
        assert_eq!(
            at(1.0),
            SyncPoint {
                block: 0,
                fraction: 0.5
            }
        );
        assert_eq!(
            at(2.0),
            SyncPoint {
                block: 1,
                fraction: 0.0
            }
        );
        assert_eq!(
            at(4.0),
            SyncPoint {
                block: 1,
                fraction: 0.5
            }
        );
        assert_eq!(
            at(5.0),
            SyncPoint {
                block: 1,
                fraction: 0.75
            }
        );
        assert_eq!(
            at(6.0),
            SyncPoint {
                block: 2,
                fraction: 0.0
            }
        );
        assert_eq!(
            at(10.0),
            SyncPoint {
                block: 3,
                fraction: 0.5
            }
        );
        assert_eq!(
            at(-3.0),
            SyncPoint {
                block: 0,
                fraction: 0.0
            }
        );
        assert_eq!(
            at(99.0),
            SyncPoint {
                block: 3,
                fraction: 1.0
            }
        );
    }

    // Summary: The line found from a block and a ratio is a position inside the block's range.
    #[test]
    fn line_of_point_maps_block_and_fraction_to_lines() {
        // Arrange: Build the line ranges of four blocks.
        let lines = lines_of(TEXT);

        // Act & Assert: Ratio 0 is the start, 0.5 is the middle, and 1 is the end of the range.
        assert_eq!(
            line_of_point(
                &lines,
                SyncPoint {
                    block: 1,
                    fraction: 0.0
                }
            ),
            2.0
        );
        assert_eq!(
            line_of_point(
                &lines,
                SyncPoint {
                    block: 1,
                    fraction: 0.5
                }
            ),
            4.0
        );
        assert_eq!(
            line_of_point(
                &lines,
                SyncPoint {
                    block: 2,
                    fraction: 1.0
                }
            ),
            9.0
        );
    }

    // Summary: Converting a line to a block and ratio and back to a line returns the original line.
    #[test]
    fn line_and_point_round_trip() {
        // Arrange: Build the line ranges of four blocks.
        let lines = lines_of(TEXT);

        // Act & Assert: Every line in steps of 0.25 lines returns to the original in the round
        // trip.
        for quarter in 0..44 {
            let line = quarter as f32 / 4.0;
            let back = line_of_point(&lines, point_of_line(&lines, line));
            assert!((back - line).abs() < 1e-4, "{line} -> {back}");
        }
    }

    // Summary: In a document without blocks, the position is the start.
    #[test]
    fn empty_document_maps_to_the_start() {
        // Act & Assert: Even for an empty sequence of ranges, the ratio is 0 and the line is 0.
        assert_eq!(
            point_of_line(&[], 3.0),
            SyncPoint {
                block: 0,
                fraction: 0.0
            }
        );
        assert_eq!(
            line_of_point(
                &[],
                SyncPoint {
                    block: 0,
                    fraction: 0.5
                }
            ),
            0.0
        );
    }
}

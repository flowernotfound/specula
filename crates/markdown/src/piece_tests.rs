use super::*;
use crate::mermaid::TEST_COLORS;

fn parse(text: &str) -> Vec<Block> {
    crate::parse(text, TEST_COLORS, "Image")
}

fn pieces_of(text: &str) -> Vec<(String, Separator)> {
    parse(text)
        .iter()
        .flat_map(|block| block.kind.pieces())
        .map(|piece| (piece.text, piece.separator))
        .collect()
}

fn anchors(text: &str) -> Vec<String> {
    parse(text)
        .into_iter()
        .filter_map(|block| match block.kind {
            BlockKind::Heading { anchor, .. } => Some(anchor),
            _ => None,
        })
        .collect()
}

// Summary: Paragraphs, headings, lists, quotes, code, and HTML each become one piece per drawn
// text, and list markers and checkboxes are excluded.
#[test]
fn text_blocks_become_one_piece_per_drawn_text() {
    // Arrange: A heading, a paragraph, lists with a checkbox and with numbering, a paragraph in a
    // quote, a code block with a tab, and HTML.
    let text =
        "# 見出し\n\n本文\n\n- [x] a\n- b\n  1. c\n\n> 引用\n\n```\n\tx\n```\n\n<div>h</div>\n";

    // Act: Collect the pieces of all blocks.
    let pieces = pieces_of(text);

    // Assert: Markers are excluded, the tab in the code becomes spaces, and every piece ends with
    // `Line`.
    let expected: Vec<(String, Separator)> = [
        "見出し",
        "本文",
        "a",
        "b",
        "c",
        "引用",
        "    x",
        "<div>h</div>",
    ]
    .into_iter()
    .map(|text| (text.to_owned(), Separator::Line))
    .collect();
    assert_eq!(pieces, expected);
}

// Summary: A table lists cell pieces row by row from the left, and only the last cell of a row is
// `Line` while the others are `Cell`.
#[test]
fn table_cells_are_pieces_in_row_order() {
    // Arrange: A table with a header row and two data rows (one of them has an empty cell).
    let text = "| a | b |\n|---|---|\n| 1 | 2 |\n| 3 |  |\n";

    // Act: Collect the pieces.
    let pieces = pieces_of(text);

    // Assert: The pieces follow row order, and an empty cell also becomes a piece.
    let (cell, line) = (Separator::Cell, Separator::Line);
    let expected = [
        ("a", cell),
        ("b", line),
        ("1", cell),
        ("2", line),
        ("3", cell),
        ("", line),
    ]
    .map(|(text, separator)| (text.to_owned(), separator));
    assert_eq!(pieces, expected);
}

// Summary: Front matter that can be a table becomes pieces in key-then-value order, and otherwise
// the whole YAML text (tabs as spaces) becomes one piece.
#[test]
fn front_matter_pieces_follow_how_it_is_drawn() {
    // Act: Collect the pieces of front matter that can be a table and of front matter that cannot.
    let table = pieces_of("---\ntitle: t\ntags: x\n---\n");
    let raw = pieces_of("---\nlist:\n  - a\n---\n");
    let tabbed = pieces_of("---\nlist:\n\t- a\n---\n");

    // Assert: In the table, keys are `Cell` and values are `Line`; the YAML is a single piece of
    // the whole text.
    let (cell, line) = (Separator::Cell, Separator::Line);
    let expected_table = [("title", cell), ("t", line), ("tags", cell), ("x", line)]
        .map(|(text, separator)| (text.to_owned(), separator));
    assert_eq!(table, expected_table);
    assert_eq!(raw, [("list:\n  - a".to_owned(), line)]);
    assert_eq!(tabbed, [("list:\n    - a".to_owned(), line)]);
}

// Summary: A horizontal rule does not become a piece.
#[test]
fn rule_has_no_pieces() {
    // Act & Assert: A document of only a horizontal rule has no pieces.
    assert!(pieces_of("---\n").is_empty());
}

// Summary: A link range is the byte range inside the piece text plus the URL.
#[test]
fn links_are_ranges_into_the_piece_text() {
    // Arrange: A paragraph with a link after Japanese text.
    let blocks = parse("あい [ほげ](https://x.test/a) う\n");

    // Act: Take the pieces.
    let pieces = blocks[0].kind.pieces();

    // Assert: The URL is attached to the byte range of the link text.
    let start = "あい ".len();
    assert_eq!(
        pieces[0].links,
        [Link {
            range: start..start + "ほげ".len(),
            url: "https://x.test/a".to_owned()
        }]
    );
}

// Summary: A heading name is made by lowercasing, removing symbols, and turning spaces into `-`,
// and Japanese characters are kept.
#[test]
fn anchors_follow_the_github_rules() {
    // Act: Parse headings that contain symbols, uppercase letters, Japanese text, and inline
    // decoration.
    let found = anchors("# Hello, World!\n\n## 日本語の「見出し」\n\n### a_b-c **強調** `code`\n");

    // Assert: Symbols are gone, letters are lowercase, spaces are `-`, and Japanese text is kept.
    assert_eq!(found, ["hello-world", "日本語の見出し", "a_b-c-強調-code"]);
}

// Summary: Headings with the same name get `-1`, `-2`, and so on from the second one.
#[test]
fn repeated_headings_get_numbered_anchors() {
    // Act: Parse a document in which the same heading appears three times.
    let found = anchors("# 節\n\n# 節\n\n# 節\n\n# other\n");

    // Assert: The second gets `-1` and the third gets `-2`.
    assert_eq!(found, ["節", "節-1", "節-2", "other"]);
}

// Summary: Headings inside quotes and lists also get names, and a name resolves to the top-level
// block that contains it.
#[test]
fn anchors_are_found_through_nested_blocks() {
    // Arrange: A document with a paragraph, a heading in a quote, a heading, and a heading in a
    // list item, in that order.
    let blocks = parse("text\n\n> # Inner\n\n# Outer\n\n- # Listed\n");

    // Act & Assert: The heading in the quote resolves to the quote block (number 1), the other
    // heading to number 2, the heading in the list to the list block (number 3), and an unknown
    // name to `None`.
    assert_eq!(top_level_block_of(&blocks, "inner"), Some(1));
    assert_eq!(top_level_block_of(&blocks, "outer"), Some(2));
    assert_eq!(top_level_block_of(&blocks, "listed"), Some(3));
    assert_eq!(top_level_block_of(&blocks, "none"), None);
}

// Summary: When looking up a heading name, the case of the link name is ignored.
#[test]
fn anchor_lookup_ignores_case() {
    // Arrange: A document with one heading.
    let blocks = parse("# Target Section\n");

    // Act & Assert: A name with uppercase letters still resolves to the block of that heading
    // (number 0).
    assert_eq!(top_level_block_of(&blocks, "Target-Section"), Some(0));
}

// Summary: An image block returns no pieces, a footnote returns the pieces of its inner blocks
// without the number, and an alert returns only the inner pieces without its name.
#[test]
fn images_footnotes_and_alerts_have_no_decoration_pieces() {
    // Arrange: A document with an image-only paragraph, a footnote reference and definition, an
    // alert, and an HTML image block.
    let text = "![a](x.png)\n\n<p align=\"center\"><img src=\"y.png\"></p>\n\n本文[^1]\n\n[^1]: 脚注の本文\n\n> [!WARNING]\n> 注意の本文\n";

    // Act: Collect the pieces of all blocks.
    let pieces = pieces_of(text);

    // Assert: There are no image pieces, and only the body with the `[1]` reference, the footnote
    // body, and the alert body are listed as `Line`.
    let expected: Vec<(String, Separator)> = ["本文[1]", "脚注の本文", "注意の本文"]
        .into_iter()
        .map(|text| (text.to_owned(), Separator::Line))
        .collect();
    assert_eq!(pieces, expected);
}

// Summary: A footnote link name resolves to the top-level block of its definition, and the label is
// matched case-insensitively.
#[test]
fn footnote_anchor_finds_its_definition_block() {
    // Arrange: A document with a heading, a paragraph with a reference, and a footnote definition
    // whose label has uppercase letters, in that order.
    let blocks = parse("# 見出し\n\n本文[^Note]\n\n[^Note]: 脚注\n");

    // Act & Assert: A footnote name with different case also resolves to the definition block
    // (number 2), and an unknown name to `None`.
    assert_eq!(top_level_block_of(&blocks, "USER-CONTENT-FN-NOTE"), Some(2));
    assert_eq!(top_level_block_of(&blocks, "user-content-fn-none"), None);
}

// Summary: A diagram that was drawn emits no pieces, and a diagram that failed to draw emits its
// code as the same pieces as a code block.
#[test]
fn a_mermaid_block_has_pieces_only_when_it_failed_to_draw() {
    // Arrange: A diagram that can be drawn and a diagram with a syntax error (its code contains a
    // tab).
    let ok = parse("```mermaid\nflowchart TD\n  A --> B\n```\n");
    let broken = parse("```mermaid\nflowchart TD\n\tA -->\n```\n");

    // Act: Collect the pieces.
    let ok_pieces = ok[0].kind.pieces();
    let broken_pieces = broken[0].kind.pieces();

    // Assert: The drawn diagram gives nothing, and the failed one gives its code as one piece with
    // the tab turned into spaces.
    assert_eq!(ok_pieces, []);
    assert_eq!(
        broken_pieces
            .iter()
            .map(|piece| (piece.text.as_str(), piece.separator))
            .collect::<Vec<_>>(),
        [("flowchart TD\n    A -->", Separator::Line)]
    );
}

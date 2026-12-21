use super::*;
use crate::mermaid::TEST_COLORS;

const IMAGE_LABEL: &str = "Image";

fn parse(text: &str) -> Vec<Block> {
    crate::parse(text, TEST_COLORS, IMAGE_LABEL)
}

fn plain(text: &str) -> Inlines {
    Inlines {
        text: text.to_owned(),
        runs: vec![Run {
            range: 0..text.len(),
            style: Style::default(),
        }],
    }
}

fn runs(inlines: &Inlines) -> Vec<(&str, Style)> {
    inlines
        .runs
        .iter()
        .map(|run| (&inlines.text[run.range.clone()], run.style.clone()))
        .collect()
}

fn paragraph(text: &str) -> Inlines {
    let blocks = parse(text);
    let [
        Block {
            kind: BlockKind::Paragraph(inlines),
            ..
        },
    ] = blocks.as_slice()
    else {
        panic!("expected exactly one paragraph: {blocks:?}");
    };
    inlines.clone()
}

fn link(url: &str) -> Style {
    Style {
        link: Some(url.to_owned()),
        ..Style::default()
    }
}

// Summary: Headings, paragraphs, and horizontal rules become blocks in order, together with their
// source ranges.
#[test]
fn headings_paragraphs_and_rules_keep_order_and_source_ranges() {
    // Arrange: A document with two headings, a paragraph, and a horizontal rule.
    let text = "# 見出し\n\n段落です。\n\n---\n\n## 小見出し\n";

    // Act: Parse it.
    let blocks = parse(text);

    // Assert: Four blocks line up with their kinds, levels, and source ranges.
    assert_eq!(
        blocks,
        [
            Block {
                source: 0..text.find("\n\n段落").unwrap() + 1,
                kind: BlockKind::Heading {
                    level: 1,
                    content: plain("見出し"),
                    anchor: "見出し".to_owned(),
                },
            },
            Block {
                source: text.find("段落").unwrap()
                    ..text.find("段落です。").unwrap() + "段落です。\n".len(),
                kind: BlockKind::Paragraph(plain("段落です。")),
            },
            Block {
                source: text.find("---").unwrap()..text.find("---").unwrap() + 4,
                kind: BlockKind::Rule,
            },
            Block {
                source: text.find("## ").unwrap()..text.len(),
                kind: BlockKind::Heading {
                    level: 2,
                    content: plain("小見出し"),
                    anchor: "小見出し".to_owned(),
                },
            },
        ]
    );
}

// Summary: Emphasis, bold, strikethrough, inline code, and links become the `Style` of a `Run`.
#[test]
fn inline_styles_become_runs() {
    // Act: Parse a paragraph that contains each decoration.
    let inlines = paragraph("a *b* **c** ~~d~~ `e` [f](https://x.test/)");

    // Assert: The text is the characters without the markup, and a `Run` is split for each
    // decoration.
    assert_eq!(inlines.text, "a b c d e f");
    assert_eq!(
        runs(&inlines),
        [
            ("a ", Style::default()),
            (
                "b",
                Style {
                    emphasis: true,
                    ..Style::default()
                }
            ),
            (" ", Style::default()),
            (
                "c",
                Style {
                    strong: true,
                    ..Style::default()
                }
            ),
            (" ", Style::default()),
            (
                "d",
                Style {
                    strike: true,
                    ..Style::default()
                }
            ),
            (" ", Style::default()),
            (
                "e",
                Style {
                    code: true,
                    ..Style::default()
                }
            ),
            (" ", Style::default()),
            ("f", link("https://x.test/")),
        ]
    );
}

// Summary: In nested emphasis, the inner `Run` gets both `Style`s.
#[test]
fn nested_emphasis_combines_styles() {
    // Act: Parse a paragraph with emphasis inside bold.
    let inlines = paragraph("**a *b* c**");

    // Assert: Only the middle `Run` has both bold and emphasis.
    assert_eq!(
        runs(&inlines),
        [
            (
                "a ",
                Style {
                    strong: true,
                    ..Style::default()
                }
            ),
            (
                "b",
                Style {
                    strong: true,
                    emphasis: true,
                    ..Style::default()
                }
            ),
            (
                " c",
                Style {
                    strong: true,
                    ..Style::default()
                }
            ),
        ]
    );
}

// Summary: Emphasis and bold between Japanese characters take effect.
#[test]
fn emphasis_works_between_japanese_characters() {
    // Act: Parse a paragraph with bold and emphasis before and after Japanese text.
    let inlines = paragraph("これは**太字**です。*強調*も使えます。");

    // Assert: The markup `*` does not remain, and the bold and emphasized words are marked.
    assert_eq!(inlines.text, "これは太字です。強調も使えます。");
    assert_eq!(
        runs(&inlines)
            .into_iter()
            .filter(|(_, style)| style.strong || style.emphasis)
            .map(|(text, _)| text)
            .collect::<Vec<_>>(),
        ["太字", "強調"]
    );
}

// Summary: A bare URL becomes a link and does not include the Japanese text after it.
#[test]
fn bare_urls_become_links() {
    // Act: Parse a paragraph that contains bare URLs.
    let inlines =
        paragraph("詳しくは https://example.com/a?b=1 を見て。または https://x.test/日本語です");

    // Assert: Only the URL part is marked as a link.
    assert_eq!(
        runs(&inlines),
        [
            ("詳しくは ", Style::default()),
            (
                "https://example.com/a?b=1",
                link("https://example.com/a?b=1")
            ),
            (" を見て。または ", Style::default()),
            ("https://x.test/", link("https://x.test/")),
            ("日本語です", Style::default()),
        ]
    );
}

// Summary: A URL inside code and a URL in the text of an explicit link do not become separate
// links.
#[test]
fn bare_url_detection_skips_code_and_explicit_links() {
    // Act: Parse a paragraph with a URL inside code and a link whose text is a URL.
    let inlines = paragraph("`https://code.test/` [https://a.test/](https://b.test/)");

    // Assert: The code gets no link mark, and the destination of the explicit link is unchanged.
    assert_eq!(
        runs(&inlines),
        [
            (
                "https://code.test/",
                Style {
                    code: true,
                    ..Style::default()
                }
            ),
            (" ", Style::default()),
            ("https://a.test/", link("https://b.test/")),
        ]
    );
}

// Summary: A soft break becomes one space and a hard break becomes a newline.
#[test]
fn soft_breaks_are_spaces_and_hard_breaks_are_newlines() {
    // Act: Parse a paragraph with a soft break, two trailing spaces, and a trailing `\`.
    let inlines = paragraph("a\nb  \nc\\\nd");

    // Assert: Between a and b is a space, and between b and c and between c and d are newlines.
    assert_eq!(inlines.text, "a b\nc\nd");
}

// Summary: An image becomes text of the form `[IMAGE_LABEL: alt text]`, and `[IMAGE_LABEL]` when
// there is no alt text.
#[test]
fn images_become_labelled_text() {
    // Act: Parse paragraphs with an image that has alt text and one that has none, each next to
    // text.
    let with_alt = paragraph("a ![ロゴ *図*](a.png)");
    let without_alt = paragraph("a ![](a.png)");

    // Assert: The alt text goes in without its markup, and without alt text only the label remains.
    assert_eq!(with_alt.text, "a [Image: ロゴ 図]");
    assert_eq!(without_alt.text, "a [Image]");
}

// Summary: The word that stands for an image is the one the caller passes, both in a paragraph
// and in a tight list item.
#[test]
fn the_image_word_is_the_one_the_caller_passes() {
    // Act: Parse a paragraph and a tight list item with an image, passing a Japanese word.
    let blocks = crate::parse("![a](a.png) x\n\n- ![b](b.png) y\n", TEST_COLORS, "画像");

    // Assert: Both texts use the word that was passed.
    let BlockKind::Paragraph(paragraph) = &blocks[0].kind else {
        panic!("expected a paragraph: {:?}", blocks[0].kind);
    };
    assert_eq!(paragraph.text, "[画像: a] x");
    let BlockKind::List { items, .. } = &blocks[1].kind else {
        panic!("expected a list: {:?}", blocks[1].kind);
    };
    let BlockKind::Paragraph(item) = &items[0].blocks[0] else {
        panic!("expected a paragraph: {:?}", items[0].blocks[0]);
    };
    assert_eq!(item.text, "[画像: b] y");
}

// Summary: Inline HTML is emitted as the source text with an HTML mark.
#[test]
fn inline_html_keeps_source_text_with_html_style() {
    // Act: Parse a paragraph that contains inline HTML.
    let inlines = paragraph("a<b>b</b>");

    // Assert: The tag text gets the HTML mark and the text inside does not.
    assert_eq!(
        runs(&inlines),
        [
            ("a", Style::default()),
            (
                "<b>",
                Style {
                    html: true,
                    ..Style::default()
                }
            ),
            ("b", Style::default()),
            (
                "</b>",
                Style {
                    html: true,
                    ..Style::default()
                }
            ),
        ]
    );
}

// Summary: An HTML block becomes `Html` with the source text unchanged.
#[test]
fn html_blocks_keep_source_text() {
    // Act: Parse an HTML block.
    let blocks = parse("<div>\n<p>x</p>\n</div>\n");

    // Assert: The source text goes in as it is.
    assert_eq!(
        blocks[0].kind,
        BlockKind::Html("<div>\n<p>x</p>\n</div>\n".to_owned())
    );
}

// Summary: A code block takes the first word of the info string as its language and holds its
// content without the trailing newline.
#[test]
fn code_blocks_carry_language_and_code() {
    // Act: Parse code blocks with a language, without a language, and indented.
    let fenced = parse("```rust title=\"a\"\nfn main() {}\n```\n");
    let bare = parse("```\nplain\n```\n");
    let indented = parse("    indented\n");

    // Assert: The language is the first word, or `None` when absent.
    assert_eq!(
        fenced[0].kind,
        BlockKind::Code {
            language: Some("rust".to_owned()),
            code: "fn main() {}".to_owned()
        }
    );
    assert_eq!(
        bare[0].kind,
        BlockKind::Code {
            language: None,
            code: "plain".to_owned()
        }
    );
    assert_eq!(
        indented[0].kind,
        BlockKind::Code {
            language: None,
            code: "indented".to_owned()
        }
    );
}

// Summary: The `{` `}` around the first word of the info string and a leading `.` are dropped from
// the language.
#[test]
fn language_drops_braces_and_leading_dot_of_the_info_string() {
    // Act: Parse code blocks whose info strings are `{.rust}`, `{rust}`, and `.rust`.
    let languages: Vec<Option<String>> = ["{.rust}", "{rust}", ".rust"]
        .iter()
        .map(
            |info| match &parse(&format!("```{info}\nx\n```\n"))[0].kind {
                BlockKind::Code { language, .. } => language.clone(),
                other => panic!("expected a code block: {other:?}"),
            },
        )
        .collect();

    // Assert: The language is `rust` in every case.
    assert_eq!(languages, vec![Some("rust".to_owned()); 3]);
}

// Summary: A list has numbering or not, a start number, task marks, and nesting.
#[test]
fn lists_carry_numbering_tasks_and_nesting() {
    // Act: Parse a numbered list that starts at 3 and a bulleted list with tasks and nesting.
    let numbered = parse("3. a\n4. b\n");
    let nested = parse("- [ ] todo\n- [x] done\n- plain\n  - inner\n");

    // Assert: The numbered list has start number 3 and two items.
    let BlockKind::List { start, items, .. } = &numbered[0].kind else {
        panic!("expected a list");
    };
    assert_eq!(*start, Some(3));
    assert_eq!(
        items,
        &[
            ListItem {
                task: None,
                blocks: vec![BlockKind::Paragraph(plain("a"))]
            },
            ListItem {
                task: None,
                blocks: vec![BlockKind::Paragraph(plain("b"))]
            },
        ]
    );

    // Assert: The bulleted list has task marks, and its third item holds a nested list.
    let BlockKind::List { start, items, .. } = &nested[0].kind else {
        panic!("expected a list");
    };
    assert_eq!(*start, None);
    assert_eq!(
        items.iter().map(|item| item.task).collect::<Vec<_>>(),
        [Some(false), Some(true), None]
    );
    assert_eq!(
        items[2].blocks,
        [
            BlockKind::Paragraph(plain("plain")),
            BlockKind::List {
                start: None,
                tight: true,
                items: vec![ListItem {
                    task: None,
                    blocks: vec![BlockKind::Paragraph(plain("inner"))]
                }]
            }
        ]
    );
}

// Summary: Even in a list with blank lines between items, the content of an item is a paragraph.
#[test]
fn loose_list_items_hold_paragraphs() {
    // Act: Parse a list with blank lines between items.
    let blocks = parse("- a\n\n- b\n");

    // Assert: Every item holds one paragraph.
    let BlockKind::List { items, .. } = &blocks[0].kind else {
        panic!("expected a list");
    };
    assert_eq!(
        items
            .iter()
            .map(|item| item.blocks.clone())
            .collect::<Vec<_>>(),
        [
            vec![BlockKind::Paragraph(plain("a"))],
            vec![BlockKind::Paragraph(plain("b"))]
        ]
    );
}

// Summary: A list is tight when there are no blank lines between items and loose when there are.
#[test]
fn lists_know_whether_they_are_tight() {
    // Act: Parse a tight list, a loose list, and a list where only the nested list is loose.
    let tight = parse("- a\n- b\n  - c\n");
    let loose = parse("- a\n\n- b\n");
    let loose_inner = parse("- a\n  - b\n\n  - c\n");

    // Assert: Only the tight list is treated as tight, and a loose nested list does not affect the
    // outer one.
    let tight_of = |blocks: &[Block]| match &blocks[0].kind {
        BlockKind::List { tight, .. } => *tight,
        _ => panic!("expected a list"),
    };
    assert!(tight_of(&tight));
    assert!(!tight_of(&loose));
    assert!(tight_of(&loose_inner));
}

// Summary: A quote holds blocks inside it and can be nested.
#[test]
fn quotes_hold_blocks_and_nest() {
    // Act: Parse a quote that holds a paragraph and a nested quote.
    let blocks = parse("> a\n>\n> > b\n");

    // Assert: The outer quote holds the paragraph and the inner quote.
    assert_eq!(
        blocks[0].kind,
        BlockKind::Quote {
            alert: None,
            blocks: vec![
                BlockKind::Paragraph(plain("a")),
                BlockKind::Quote {
                    alert: None,
                    blocks: vec![BlockKind::Paragraph(plain("b"))],
                },
            ],
        }
    );
}

// Summary: A table has column alignments, a header row, and body rows, and decoration inside cells
// is parsed.
#[test]
fn tables_keep_alignments_header_and_rows() {
    // Arrange: A table with four columns, each with a different alignment.
    let text = "| 左 | 中 | 右 | 既定 |\n|:---|:---:|---:|---|\n| **a** | b | c | d |\n| e | f | g | h |\n";

    // Act: Parse it.
    let blocks = parse(text);

    // Assert: The alignments are left, center, right, and left, and it has four headers and two
    // body rows.
    let BlockKind::Table {
        alignments,
        header,
        rows,
    } = &blocks[0].kind
    else {
        panic!("expected a table");
    };
    assert_eq!(
        alignments,
        &[
            Alignment::Left,
            Alignment::Center,
            Alignment::Right,
            Alignment::Left
        ]
    );
    assert_eq!(
        header
            .iter()
            .map(|cell| cell.text.as_str())
            .collect::<Vec<_>>(),
        ["左", "中", "右", "既定"]
    );
    assert_eq!(rows.len(), 2);
    assert_eq!(
        runs(&rows[0][0]),
        [(
            "a",
            Style {
                strong: true,
                ..Style::default()
            }
        )]
    );
    assert_eq!(rows[1][3].text, "h");
}

// Summary: Front matter made only of `key: value` lines becomes a table, and quotes around values
// are removed.
#[test]
fn simple_front_matter_becomes_a_table() {
    // Act: Parse a document whose front matter has three keys.
    let blocks = parse("---\ntitle: \"日本語の題\"\ndate: 2026-12-16\ndraft: true\n---\n\n本文\n");

    // Assert: The first block is the table, followed by the body paragraph.
    assert_eq!(
        blocks[0].kind,
        BlockKind::FrontMatter(FrontMatter::Table(vec![
            ("title".to_owned(), "日本語の題".to_owned()),
            ("date".to_owned(), "2026-12-16".to_owned()),
            ("draft".to_owned(), "true".to_owned()),
        ]))
    );
    assert_eq!(blocks[1].kind, BlockKind::Paragraph(plain("本文")));
}

// Summary: Front matter that contains lists or nesting becomes `Raw` with the whole YAML text.
#[test]
fn nested_front_matter_stays_raw() {
    // Act: Parse front matter that contains a list.
    let blocks = parse("---\ntags:\n  - a\n  - b\ntitle: t\n---\n本文\n");

    // Assert: The whole content goes into `Raw` as it is.
    assert_eq!(
        blocks[0].kind,
        BlockKind::FrontMatter(FrontMatter::Raw("tags:\n  - a\n  - b\ntitle: t".to_owned()))
    );
}

// Summary: A part enclosed by `---` that is not at the start does not become front matter.
#[test]
fn front_matter_only_at_document_start() {
    // Act: Parse a document that has a part enclosed by `---` after the body.
    let blocks = parse("本文\n\n---\na: b\n---\n");

    // Assert: There is no front matter block, the part is parsed as a horizontal rule and a
    // heading, and the ranges are byte positions in the original document.
    assert_eq!(
        blocks
            .iter()
            .map(|block| block.source.clone())
            .collect::<Vec<_>>(),
        [0..7, 8..12, 12..20]
    );
    assert!(
        blocks
            .iter()
            .all(|block| !matches!(block.kind, BlockKind::FrontMatter(_)))
    );
}

// Summary: Math notation and a footnote reference with no definition stay in the paragraph as the
// source text.
#[test]
fn unsupported_extensions_stay_as_source_text() {
    // Act: Parse a footnote reference with no definition, and math notation.
    let footnote = paragraph("本文[^1]");
    let math = paragraph("$x^2$");

    // Assert: In both cases the notation characters go into the text as they are.
    assert_eq!(footnote.text, "本文[^1]");
    assert_eq!(math.text, "$x^2$");
}

fn images_of(text: &str) -> (Vec<Image>, bool) {
    let blocks = parse(text);
    let [
        Block {
            kind: BlockKind::Images { images, centered },
            ..
        },
    ] = blocks.as_slice()
    else {
        panic!("expected exactly one image block: {blocks:?}");
    };
    (images.clone(), *centered)
}

fn image(src: &str, alt: &str) -> Image {
    Image {
        src: src.to_owned(),
        alt: alt.to_owned(),
        width: None,
        height: None,
        link: None,
    }
}

// Summary: A paragraph of images only becomes an image block that holds `src` and `alt` as written.
#[test]
fn paragraph_of_only_images_becomes_images_block() {
    // Act: Parse a paragraph of three images only, separated by spaces and newlines.
    let (images, centered) = images_of("![a](x.png) ![b](../img/y.svg)\n![](z.png)\n");

    // Assert: The three images line up in order, and none is centered.
    assert_eq!(
        images,
        [
            image("x.png", "a"),
            image("../img/y.svg", "b"),
            image("z.png", "")
        ]
    );
    assert!(!centered);
}

// Summary: An image wrapped in a link holds that link's destination, and text of only whitespace
// does not count as text.
#[test]
fn linked_images_keep_their_links() {
    // Act: Parse two images wrapped in links, separated by whitespace.
    let (images, _) = images_of("[![a](x.svg)](https://a.test) [![b](y.svg)](https://b.test)\n");

    // Assert: Each of the two images holds its own link's destination.
    assert_eq!(
        images,
        [
            Image {
                link: Some("https://a.test".to_owned()),
                ..image("x.svg", "a")
            },
            Image {
                link: Some("https://b.test".to_owned()),
                ..image("y.svg", "b")
            },
        ]
    );
}

// Summary: A paragraph that mixes in text or code does not become an image block, and an image
// becomes text of the form `[IMAGE_LABEL: alt]`.
#[test]
fn paragraph_mixing_text_and_images_stays_paragraph() {
    // Act: Parse an image between text, an image in a link that has text, and an image next to
    // code.
    let mixed = paragraph("文 ![a](x.png) 字");
    let linked_text = parse("[文 ![a](x.png)](https://a.test)\n");
    let code = parse("![a](x.png) `c`\n");

    // Assert: All stay paragraphs, and the first text contains the image in that labeled form.
    assert_eq!(mixed.text, "文 [Image: a] 字");
    assert!(matches!(linked_text[0].kind, BlockKind::Paragraph(_)));
    assert!(matches!(code[0].kind, BlockKind::Paragraph(_)));
}

// Summary: The `width` and `height` of `<img>` become px values regardless of quote style and the
// `px` suffix, and `%` is treated as absent.
#[test]
fn html_img_reads_size_attributes() {
    // Act: Parse an HTML block with `<img>` tags whose attributes are written differently.
    let (images, _) = images_of(
        "<img src=\"a.png\" width=\"100\" height='50'> <img src=b.png WIDTH=100px height=\"50%\" alt=\"B\">\n",
    );

    // Assert: The first has px values for width and height, and the second has a value for width
    // only.
    assert_eq!(
        images,
        [
            Image {
                width: Some(100.0),
                height: Some(50.0),
                ..image("a.png", "")
            },
            Image {
                width: Some(100.0),
                ..image("b.png", "B")
            },
        ]
    );
}

// Summary: An `<img>` inside a centering wrapper becomes a centered image block.
#[test]
fn centered_html_wrapper_makes_centered_images() {
    // Act: Parse an `<img>` wrapped in a `<p>` with `align="center"`.
    let (images, centered) =
        images_of("<p align=\"center\"><img src=\"a.png\" width=\"200\"></p>\n");

    // Assert: It is one image of width 200, and it is centered.
    assert_eq!(
        images,
        [Image {
            width: Some(200.0),
            ..image("a.png", "")
        }]
    );
    assert!(centered);
}

// Summary: `width` and `height` accept only finite px values, and values that overflow in digits or
// exceed the limit are treated as absent.
#[test]
fn html_img_ignores_sizes_that_overflow() {
    // Act: Parse `<img>` tags with a 50-digit width, a width exactly at the limit, and a height
    // above the limit.
    let huge = "9".repeat(50);
    let (images, _) = images_of(&format!(
        "<img src=\"a.png\" width=\"{huge}\"> <img src=\"b.png\" width=\"100000\" height=\"100001\">\n"
    ));

    // Assert: The 50-digit width and the height above the limit are `None`, and the width exactly
    // at the limit is a value.
    assert_eq!(
        images,
        [
            image("a.png", ""),
            Image {
                width: Some(100_000.0),
                ..image("b.png", "")
            },
        ]
    );
}

// Summary: Basic HTML entities in attribute values are decoded exactly once.
#[test]
fn html_attribute_entities_are_decoded_once() {
    // Act: Parse an `<img>` with quoted `src` and `alt` that contain named and numeric entities,
    // and an `<img>` with an unquoted `src`.
    let (images, _) = images_of(
        "<img src=\"a.png?x=1&amp;y=2\" alt=\"&quot;a&quot; &lt;b&gt; &#39;c&#39; &#65;&#x42; &amp;lt; &unknown;\">\n",
    );
    let (unquoted, _) = images_of("<img src=b&amp;c.png>\n");

    // Assert: The decoded characters go in, `&amp;lt;` is decoded only as far as `&lt;`, unknown
    // names stay as they are, and unquoted values are decoded too.
    assert_eq!(
        images,
        [image("a.png?x=1&y=2", "\"a\" <b> 'c' AB &lt; &unknown;")]
    );
    assert_eq!(unquoted, [image("b&c.png", "")]);
}

// Summary: An unquoted value ends at whitespace or `>`, and a trailing `/` belongs to the value.
#[test]
fn unquoted_attribute_value_keeps_trailing_slash() {
    // Act: Parse a link whose value comes right before `/>` and an image whose `/>` follows the
    // value after whitespace.
    let (linked, _) = images_of("<a href=https://x.test/><img src=a.png /></a>\n");

    // Assert: The link destination is `https://x.test/`, and the image `src` is `a.png`.
    assert_eq!(
        linked,
        [Image {
            link: Some("https://x.test/".to_owned()),
            ..image("a.png", "")
        }]
    );
}

// Summary: A tag name is accepted only when it ends at whitespace, `>`, or `/`, so `<img-x>` is not
// read as `img`.
#[test]
fn tag_name_must_end_at_a_delimiter() {
    // Act: Parse a paragraph with `<br-x>` and a paragraph with `<br/>`.
    let custom = paragraph("a<br-x>b");
    let slash = paragraph("a<br/>b");

    // Assert: `<br-x>` stays as the source text, and `<br/>` becomes a newline.
    assert_eq!(custom.text, "a<br-x>b");
    assert_eq!(slash.text, "a\nb");
}

// Summary: When one link wraps several images, no image gets the link.
#[test]
fn link_around_several_images_is_dropped() {
    // Act: Parse a paragraph in which one link wraps two images.
    let (images, _) = images_of("[![a](x.svg) ![b](y.svg)](https://a.test)\n");

    // Assert: There are two images, and both have `link` as `None`.
    assert_eq!(images, [image("x.svg", "a"), image("y.svg", "b")]);
}

// Summary: A wrapper whose `align` is not `center` is not centered, and `center` centers even in
// uppercase.
#[test]
fn only_center_align_centers_the_images() {
    // Act: Parse a `<p>` with `align="left"` and a `<div>` with `align="CENTER"`.
    let (_, left) = images_of("<p align=\"left\"><img src=\"a.png\"></p>\n");
    let (_, upper) = images_of("<div align=\"CENTER\"><img src=\"a.png\"></div>\n");

    // Assert: `left` is not centered, and `CENTER` is centered.
    assert!(!left);
    assert!(upper);
}

// Summary: A wrapper without `align`, an `<a href>` wrapper, and `<center>` are read as image
// blocks and pass on the link and centering.
#[test]
fn html_wrappers_apply_link_and_centering() {
    // Act: Parse a `<div>` without `align`, an `<img>` wrapped in a link, and `<center>`.
    let (plain_images, plain_centered) = images_of("<div>\n<img src=\"a.png\">\n</div>\n");
    let (linked, _) = images_of("<a href=\"https://a.test\"><img src=\"a.png\"></a>\n");
    let (_, center_tag) = images_of("<center><img src=\"a.png\"></center>\n");

    // Assert: A wrapper alone does not center, the link attaches to the image, and `<center>`
    // centers.
    assert_eq!(plain_images, [image("a.png", "")]);
    assert!(!plain_centered);
    assert_eq!(linked[0].link.as_deref(), Some("https://a.test"));
    assert!(center_tag);
}

// Summary: An HTML block that cannot be read as a run of images becomes `Html` with the source text
// unchanged.
#[test]
fn html_blocks_with_other_content_stay_html() {
    // Act: Parse a `<div>` with text, a table, a `<p>` without images, a `<div>` without images, an
    // `<img>` without `src`, an unclosed `<a>`, and an `<img-x>` whose tag name does not end at
    // `img`.
    let texts = [
        "<div><img src=\"a.png\"> と文字</div>\n",
        "<table><tr><td><img src=\"a.png\"></td></tr></table>\n",
        "<p align=\"center\">x</p>\n",
        "<div></div>\n",
        "<img alt=\"a\">\n",
        "<a href=\"x\">\n<img src=\"a.png\">\n",
        "<img-x src=\"a.png\">\n",
    ];

    // Assert: All are `Html`, and the text is as in the source.
    for text in texts {
        let blocks = parse(text);
        assert_eq!(blocks[0].kind, BlockKind::Html(text.to_owned()), "{text:?}");
    }
}

// Summary: An inline `<br>` becomes a newline regardless of uppercase, spaces, and a slash.
#[test]
fn inline_br_becomes_newline() {
    // Act: Parse a paragraph with three forms of `<br>` and a paragraph with other inline HTML.
    let texts = ["a<br>b", "a<br/>b", "a<BR />b"].map(|text| paragraph(text).text);
    let other = paragraph("a<span>b");

    // Assert: `<br>` becomes a newline, and other tags stay as the source text.
    assert_eq!(texts, ["a\nb", "a\nb", "a\nb"]);
    assert_eq!(other.text, "a<span>b");
}

// Summary: A footnote reference uses a number in order of first reference as its link text, and
// each definition is placed where it was written with the same number.
#[test]
fn footnotes_are_numbered_by_first_reference() {
    // Arrange: A document whose definitions are written in the reverse order of the references,
    // with a definition that has no reference and a reference that has no definition.
    let text = "本文[^b]と[^a]、また[^b]。[^x]\n\n[^a]: A の本文\n\n[^b]: B の本文\n\n[^c]: 参照されない\n";

    // Act: Parse it.
    let blocks = parse(text);

    // Assert: The references are links `[1]`, `[2]`, and `[1]`, and the reference without a
    // definition stays as text.
    let BlockKind::Paragraph(body) = &blocks[0].kind else {
        panic!("expected a paragraph: {blocks:?}");
    };
    assert_eq!(body.text, "本文[1]と[2]、また[1]。[^x]");
    let linked: Vec<_> = body
        .runs
        .iter()
        .filter_map(|run| {
            run.style
                .link
                .as_deref()
                .map(|url| (&body.text[run.range.clone()], url))
        })
        .collect();
    assert_eq!(
        linked,
        [
            ("[1]", "#user-content-fn-b"),
            ("[2]", "#user-content-fn-a"),
            ("[1]", "#user-content-fn-b"),
        ]
    );

    // Assert: Definitions are listed in written order with numbers in reference order (unreferenced
    // ones last), and the range is the definition's range.
    let footnotes: Vec<_> = blocks[1..]
        .iter()
        .map(|block| match &block.kind {
            BlockKind::Footnote {
                label,
                number,
                anchor,
                blocks,
            } => (
                label.as_str(),
                *number,
                anchor.as_str(),
                blocks.len(),
                &text[block.source.clone()],
            ),
            other => panic!("expected a footnote: {other:?}"),
        })
        .collect();
    assert_eq!(
        footnotes,
        [
            ("a", 2, "user-content-fn-a", 1, "[^a]: A の本文\n\n"),
            ("b", 1, "user-content-fn-b", 1, "[^b]: B の本文\n\n"),
            ("c", 3, "user-content-fn-c", 1, "[^c]: 参照されない\n"),
        ]
    );
}

// Summary: A footnote definition holds its inner paragraphs as blocks.
#[test]
fn footnote_definition_holds_blocks() {
    // Act: Parse a footnote that holds two paragraphs.
    let blocks = parse("x[^n]\n\n[^n]: 一つ目\n\n    二つ目\n");

    // Assert: The footnote block holds two paragraphs.
    let BlockKind::Footnote { blocks: inner, .. } = &blocks[1].kind else {
        panic!("expected a footnote: {blocks:?}");
    };
    assert_eq!(
        inner,
        &[
            BlockKind::Paragraph(plain("一つ目")),
            BlockKind::Paragraph(plain("二つ目")),
        ]
    );
}

// Summary: A document without footnote notation parses into a heading and a paragraph with link
// text and bracket characters.
#[test]
fn document_without_footnote_syntax_parses_as_before() {
    // Act: Parse a document with a heading and a paragraph that contains a link and `[c]`.
    let blocks = parse("# 見出し\n\n[a](b) と [c]\n");

    // Assert: There are two blocks, a heading and a paragraph, and the paragraph has two runs: the
    // link text and the characters left in brackets.
    assert_eq!(blocks.len(), 2);
    assert!(matches!(blocks[0].kind, BlockKind::Heading { .. }));
    let BlockKind::Paragraph(inlines) = &blocks[1].kind else {
        panic!("expected a paragraph: {blocks:?}");
    };
    let link = Style {
        link: Some("b".to_owned()),
        ..Style::default()
    };
    assert_eq!(runs(inlines), [("a", link), (" と [c]", Style::default())]);
}

// Summary: Five alert kinds carry a kind, the kind notation does not remain in the inner paragraph,
// and a plain quote carries no kind.
#[test]
fn alerts_are_recognized_in_quotes() {
    // Arrange: Five alerts and a plain quote.
    let kinds = [
        ("NOTE", Alert::Note),
        ("TIP", Alert::Tip),
        ("IMPORTANT", Alert::Important),
        ("WARNING", Alert::Warning),
        ("CAUTION", Alert::Caution),
    ];

    for (name, alert) in kinds {
        // Act: Parse the alert.
        let blocks = parse(&format!("> [!{name}]\n> 注意\n"));

        // Assert: The kind is set, and the inside is only the single paragraph of the alert body.
        assert_eq!(
            blocks[0].kind,
            BlockKind::Quote {
                alert: Some(alert),
                blocks: vec![BlockKind::Paragraph(plain("注意"))],
            },
            "{name}"
        );
    }

    // Assert: The plain quote has no `alert`.
    assert_eq!(
        parse("> 普通の引用\n")[0].kind,
        BlockKind::Quote {
            alert: None,
            blocks: vec![BlockKind::Paragraph(plain("普通の引用"))],
        }
    );
}

// Summary: An empty document has no blocks.
#[test]
fn empty_text_has_no_blocks() {
    // Act & Assert: Neither an empty string nor a whitespace-only string produces blocks.
    assert_eq!(parse(""), []);
    assert_eq!(parse(" \n\n"), []);
}

// Summary: A footnote reference between `---` in the middle of a document gets no number, so it
// stays as `[^x]`.
#[test]
fn footnote_reference_without_a_number_stays_source_text() {
    // Act: Parse a document that has a range enclosed by `---` in the middle, containing a
    // reference and a definition.
    let blocks = parse("a\n\n---\nfoo[^x]\n\n[^x]: def\n---\n\nz\n");

    // Assert: The text of the paragraph with the reference is `foo[^x]`, and it has no link run.
    let BlockKind::Paragraph(inlines) = &blocks[2].kind else {
        panic!("expected a paragraph: {blocks:?}");
    };
    assert_eq!(runs(inlines), [("foo[^x]", Style::default())]);
}

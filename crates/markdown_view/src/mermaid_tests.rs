use std::fs;
use std::sync::Arc;

use gpui::{AppContext as _, TestAppContext, VisualTestContext, px, size};
use markdown::{BlockKind, Svg};

use super::images::ImageState;
use super::images_tests::{Holder, assert_size, open_doc, shown, svg};
use super::tests::{Opened, bind_all_keys, open, rewrite, sources};
use super::*;
use ui::test_support::{assert_eventually, draw};

const FLOWCHART: &str = "```mermaid\nflowchart TD\n  A[開始] --> B[終わり]\n```\n";
const DIAGRAM_FAILED: &str = "Can't draw the diagram";

type Diagram = Result<Svg, markdown::DiagramError>;

fn error_selector(message: &str) -> &'static str {
    Box::leak(format!("mermaid-error:{message}").into_boxed_str())
}

fn view_box_size(svg: &str) -> (f32, f32) {
    let start = svg.find("viewBox=\"").unwrap() + "viewBox=\"".len();
    let numbers: Vec<f32> = svg[start..svg[start..].find('"').unwrap() + start]
        .split_whitespace()
        .map(|number| number.parse().unwrap())
        .collect();
    (numbers[2], numbers[3])
}

fn svg_text(width: u32, height: u32) -> Svg {
    Svg::new(&String::from_utf8(svg(width, height)).unwrap())
}

fn svgs(opened: &Opened, cx: &VisualTestContext) -> Vec<Svg> {
    fn collect(kind: &BlockKind, found: &mut Vec<Svg>) {
        match kind {
            BlockKind::Mermaid {
                diagram: Ok(svg), ..
            } => found.push(svg.clone()),
            BlockKind::Quote { blocks, .. } | BlockKind::Footnote { blocks, .. } => {
                blocks.iter().for_each(|kind| collect(kind, found));
            }
            BlockKind::List { items, .. } => items
                .iter()
                .flat_map(|item| &item.blocks)
                .for_each(|kind| collect(kind, found)),
            _ => {}
        }
    }
    opened.markdown.read_with(cx, |view, _| {
        let mut found = Vec::new();
        for block in &view.rendered.as_ref().unwrap().blocks {
            collect(&block.kind, &mut found);
        }
        found
    })
}

fn svg_state(opened: &Opened, cx: &VisualTestContext, svg: &Svg) -> ImageState {
    opened
        .markdown
        .read_with(cx, |view, _| view.images.svg_state_of(svg))
}

fn wait_for_diagrams(opened: &Opened, cx: &mut VisualTestContext) {
    assert_eventually(cx, "the diagram did not become an image", |cx| {
        let found = svgs(opened, cx);
        !found.is_empty()
            && found
                .iter()
                .all(|svg| !matches!(svg_state(opened, cx, svg), ImageState::Loading))
    });
    draw(cx);
}

fn open_with_window(cx: &mut TestAppContext) -> (Opened, &mut VisualTestContext) {
    let (opened, cx) = open(cx, "start\n");
    cx.simulate_resize(size(px(1000.0), px(1600.0)));
    (opened, cx)
}

fn show_with_diagrams(
    opened: &Opened,
    cx: &mut VisualTestContext,
    text: &str,
    diagrams: Vec<Diagram>,
) {
    let mut blocks = crate::parse_for_test(text);
    let mut diagrams = diagrams.into_iter();
    for block in &mut blocks {
        if let BlockKind::Mermaid { diagram, .. } = &mut block.kind {
            *diagram = diagrams.next().expect("there are not enough diagrams");
        }
    }
    let parsed = Parsed::of(text, blocks, Theme::DUSK.diagram(), texts::EN.image);
    let text = Arc::new(text.to_owned());
    opened.markdown.update(cx, |view, cx| {
        view.show(text, parsed);
        cx.notify();
    });
    draw(cx);
}

fn start_loading(opened: &Opened, cx: &mut VisualTestContext) {
    opened.markdown.update(cx, |view, cx| view.sync_images(cx));
}

// Summary: Writing a flowchart turns the diagram into an image, and an image element is drawn in
// the preview.
#[gpui::test]
fn a_flowchart_is_drawn_as_a_picture(cx: &mut TestAppContext) {
    // Arrange: Open a document with a flowchart that contains Japanese labels.
    let (opened, cx) = open_doc(cx, &[], FLOWCHART);

    // Act: Wait until the diagram becomes an image, and draw.
    wait_for_diagrams(&opened, cx);

    // Assert: The diagram state is `Loaded`, the image element is drawn at the size of the SVG
    // `viewBox`, and the `DIAGRAM_FAILED` message is not shown.
    let found = svgs(&opened, cx);
    assert_eq!(found.len(), 1);
    assert!(matches!(
        svg_state(&opened, cx, &found[0]),
        ImageState::Loaded { .. }
    ));
    let (width, height) = shown(cx, "mermaid:0");
    assert_size((width, height), view_box_size(&found[0]));
    assert!(cx.debug_bounds("mermaid-error:図を描けない").is_none());
}

// Summary: A diagram in the preview is drawn with the theme's diagram colors (box background,
// border, text).
#[gpui::test]
fn a_diagram_is_drawn_in_the_theme_colors(cx: &mut TestAppContext) {
    // Arrange: Open a document with a flowchart.
    let (opened, cx) = open_doc(cx, &[], FLOWCHART);

    // Act: Wait until the diagram becomes an image.
    wait_for_diagrams(&opened, cx);

    // Assert: The SVG has the box background, border, and text colors of `Theme::DUSK`, and has no
    // merman dark default box color.
    let found = svgs(&opened, cx);
    assert_eq!(found.len(), 1);
    let svg = found[0].to_lowercase();
    for color in ["#24202f", "#3a3548", "#ddd8e8"] {
        assert!(svg.contains(color), "{color}");
    }
    assert!(!svg.contains("#1f2020"));
}

// Summary: When the theme's global changes, the diagram is reparsed with the new theme's colors,
// and the image becomes a new SVG too.
#[gpui::test]
fn a_diagram_is_reparsed_when_the_theme_changes(cx: &mut TestAppContext) {
    // Arrange: Open a flowchart document with dusk and wait until the diagram becomes an image.
    let (opened, cx) = open_doc(cx, &[], FLOWCHART);
    wait_for_diagrams(&opened, cx);
    let before = svgs(&opened, cx)[0].to_lowercase();
    assert!(before.contains("#3a3548"));

    // Act: Put the dawn theme in global, and wait until the new SVG becomes an image.
    cx.update(|_, cx| cx.set_global(Theme::DAWN));
    assert_eventually(cx, "the diagram did not take the dawn colors", |cx| {
        svgs(&opened, cx)
            .first()
            .is_some_and(|svg| svg.to_lowercase().contains("#cfc5b7"))
    });
    wait_for_diagrams(&opened, cx);

    // Assert: The SVG has dawn's border and text colors, has none of dusk's border and text colors,
    // and the image is loaded.
    let found = svgs(&opened, cx);
    assert_eq!(found.len(), 1);
    let svg = found[0].to_lowercase();
    for color in ["#cfc5b7", "#2d2733"] {
        assert!(svg.contains(color), "{color}");
    }
    for color in ["#3a3548", "#ddd8e8"] {
        assert!(!svg.contains(color), "{color}");
    }
    assert!(matches!(
        svg_state(&opened, cx, &found[0]),
        ImageState::Loaded { .. }
    ));
}

// Summary: Even if the theme changes in the middle of parsing, it is reparsed with the new colors
// after parsing finishes, and the diagram ends up in the new colors.
#[gpui::test]
fn a_theme_change_during_a_parse_is_caught_up_after_it(cx: &mut TestAppContext) {
    // Arrange: Open a flowchart document with dusk and wait until the diagram becomes an image.
    let (opened, cx) = open_doc(cx, &[], FLOWCHART);
    wait_for_diagrams(&opened, cx);
    assert!(svgs(&opened, cx)[0].to_lowercase().contains("#3a3548"));

    // Act: Start parsing with dusk's colors, put the dawn theme before it finishes, and let parsing
    // finish as if the wait time had passed.
    opened.markdown.update(cx, |view, cx| view.start_parse(cx));
    cx.update(|_, cx| cx.set_global(Theme::DAWN));
    cx.run_until_parked();
    cx.executor().advance_clock(PARSE_DELAY);
    cx.run_until_parked();

    // Assert: The SVG has dawn's border color and none of dusk's border color.
    assert_eventually(cx, "the diagram did not take the dawn colors", |cx| {
        svgs(&opened, cx)
            .first()
            .is_some_and(|svg| svg.to_lowercase().contains("#cfc5b7"))
    });
    assert!(!svgs(&opened, cx)[0].to_lowercase().contains("#3a3548"));
}

// Summary: A diagram with a syntax error draws the code and the first line of the error message,
// and draws no image.
#[gpui::test]
fn a_broken_diagram_shows_its_code_and_the_first_line_of_the_error(cx: &mut TestAppContext) {
    // Arrange: Open a document with a diagram that has a syntax error.
    let (opened, cx) = open_doc(cx, &[], "```mermaid\nflowchart TD\n  A -->\n```\n");

    // Act: Draw.
    draw(cx);

    // Assert: The code piece is drawn, the first line of the error is drawn, and there is no image.
    let message = opened.markdown.read_with(cx, |view, _| {
        match &view.rendered.as_ref().unwrap().blocks[0].kind {
            BlockKind::Mermaid {
                diagram: Err(error),
                ..
            } => texts::EN.diagram_error(error),
            other => panic!("expected a diagram that cannot be drawn: {other:?}"),
        }
    });
    let first_line = message.lines().next().unwrap();
    assert!(cx.debug_bounds(error_selector(first_line)).is_some());
    assert!(cx.debug_bounds("mermaid:0").is_none());
    let texts = opened
        .markdown
        .read_with(cx, |view, _| view.layouts.texts());
    assert_eq!(texts, [(0, 0, "flowchart TD\n  A -->".to_owned())]);
}

// Summary: A diagram that could not be turned from SVG into an image draws the code and
// `DIAGRAM_FAILED`, and the code is not subject to selection.
#[gpui::test]
fn a_diagram_that_cannot_become_an_image_says_so(cx: &mut TestAppContext) {
    // Arrange: Show a diagram block whose broken SVG was put into `Ok`.
    let (opened, cx) = open_with_window(cx);
    let broken = Svg::new("<svg broken");
    show_with_diagrams(&opened, cx, FLOWCHART, vec![Ok(broken)]);

    // Act: Try to turn it into an image, wait until it finishes, and draw.
    start_loading(&opened, cx);
    wait_for_diagrams(&opened, cx);

    // Assert: The state is `Failed`, the `DIAGRAM_FAILED` message is drawn, no image is drawn, and
    // no pieces appear.
    let found = svgs(&opened, cx);
    assert!(matches!(
        svg_state(&opened, cx, &found[0]),
        ImageState::Failed
    ));
    assert!(cx.debug_bounds(error_selector(DIAGRAM_FAILED)).is_some());
    assert!(cx.debug_bounds("mermaid:0").is_none());
    let texts = opened
        .markdown
        .read_with(cx, |view, _| view.layouts.texts());
    assert_eq!(texts, []);
}

// Summary: A diagram is drawn at its original size, a diagram wider than the column shrinks to the
// column width keeping its ratio, and both are centered in the column.
#[gpui::test]
fn diagrams_are_fitted_to_the_column_and_centered(cx: &mut TestAppContext) {
    // Arrange: Show a diagram (1200x300) wider than the column (900px) and a narrow diagram
    // (100x50), and turn them into images.
    let (opened, cx) = open_with_window(cx);
    let text = format!("{FLOWCHART}\n{FLOWCHART}");
    show_with_diagrams(
        &opened,
        cx,
        &text,
        vec![Ok(svg_text(1200, 300)), Ok(svg_text(100, 50))],
    );
    start_loading(&opened, cx);

    // Act: Wait until they become images, and draw.
    wait_for_diagrams(&opened, cx);

    // Assert: The wide diagram is width 900 with the same ratio, the narrow diagram is at its
    // original size, and the left and right margins are equal.
    assert_size(shown(cx, "mermaid:0"), (900.0, 225.0));
    assert_size(shown(cx, "mermaid:1"), (100.0, 50.0));
    let wide = cx.debug_bounds("mermaid:0").unwrap();
    let narrow = cx.debug_bounds("mermaid:1").unwrap();
    let left = narrow.left() - wide.left();
    let right = wide.right() - narrow.right();
    assert!(left > px(100.0));
    assert!((left - right).abs() < px(1.0));
}

// Summary: When a diagram below the screen finishes becoming an image, its block grows taller by
// the image, and the next block moves down by the same amount.
#[gpui::test]
fn a_diagram_below_the_screen_makes_room_when_it_loads(cx: &mut TestAppContext) {
    // Arrange: Place a diagram and a paragraph after a run of long paragraphs, show them, and
    // measure the block positions before it becomes an image.
    let (opened, cx) = open_with_window(cx);
    let filler: String = (0..45)
        .map(|index| format!("paragraph {index}\n\n"))
        .collect();
    show_with_diagrams(
        &opened,
        cx,
        &format!("{filler}{FLOWCHART}\nnext\n"),
        vec![Ok(svg_text(300, 200))],
    );
    let list = opened.markdown.read_with(cx, |view, _| view.list_state());
    let (diagram_block, next_block) = (45, 46);
    let before_diagram = list.bounds_for_item(diagram_block).unwrap();
    let before_next = list.bounds_for_item(next_block).unwrap();
    assert!(before_diagram.top() > list.viewport_bounds().bottom());

    // Act: Turn it into an image, wait until it finishes, and draw.
    start_loading(&opened, cx);
    wait_for_diagrams(&opened, cx);

    // Assert: The diagram block grows taller by the image height (200px), and the next block moves
    // down by the same amount.
    let after_diagram = list.bounds_for_item(diagram_block).unwrap();
    let after_next = list.bounds_for_item(next_block).unwrap();
    assert!((after_diagram.size.height - before_diagram.size.height - px(200.0)).abs() < px(0.6));
    assert!((after_next.top() - before_next.top() - px(200.0)).abs() < px(0.6));

    // Assert: Both blocks stay off the screen.
    assert!(after_diagram.top() > list.viewport_bounds().bottom());
    assert!(after_next.top() > list.viewport_bounds().bottom());
}

// Summary: A diagram with the same code is turned into an image once per view, and is not turned
// into an image again when the text outside the diagram is rewritten and reparsed.
#[gpui::test]
fn the_same_diagram_is_made_into_an_image_once(cx: &mut TestAppContext) {
    // Arrange: Open a document that writes the same flowchart twice and a paragraph, and wait until
    // it becomes an image.
    let markdown = format!("{FLOWCHART}\n{FLOWCHART}\nbefore\n");
    let (opened, cx) = open_doc(cx, &[], &markdown);
    wait_for_diagrams(&opened, cx);

    // Assert: The render count is 1, and the table has one entry.
    let images = |cx: &VisualTestContext| {
        opened
            .markdown
            .read_with(cx, |view, _| (view.images.loads, view.images.len()))
    };
    assert_eq!(images(cx), (1, 1));

    // Act: Rewrite the paragraph outside the diagram and wait until it is reparsed.
    rewrite(&opened, cx, &markdown.replace("before", "after"));
    cx.executor().advance_clock(PARSE_DELAY * 2);
    assert_eventually(cx, "the preview was not refreshed", |cx| {
        sources(&opened, cx)
            .last()
            .is_some_and(|last| last == "after\n")
    });
    draw(cx);

    // Assert: The render count stays 1.
    assert_eq!(images(cx), (1, 1));
}

// Summary: When a diagram is deleted and the document is reparsed, the diagram's image leaves the
// table and is released.
#[gpui::test]
fn a_removed_diagram_image_is_released(cx: &mut TestAppContext) {
    // Arrange: Open a document with a diagram, turn it into an image, and confirm that the release
    // count is 0.
    let (opened, cx) = open_doc(cx, &[], FLOWCHART);
    wait_for_diagrams(&opened, cx);
    let drops = opened
        .markdown
        .read_with(cx, |view, _| view.images.atlas_drops.clone());
    assert_eq!(drops.get(), 0);

    // Act: Delete the diagram and rewrite.
    rewrite(&opened, cx, "after\n");
    cx.executor().advance_clock(PARSE_DELAY * 2);
    assert_eventually(cx, "the preview was not refreshed", |cx| {
        sources(&opened, cx) == ["after\n"]
    });

    // Assert: The diagram's image leaves the table, and the release count increases by one.
    assert_eq!(
        opened.markdown.read_with(cx, |view, _| view.images.len()),
        0
    );
    assert_eq!(drops.get(), 1);
}

// Summary: When the preview is closed, the diagram's image is removed from the draw cache.
#[gpui::test]
fn closing_the_preview_releases_the_diagram_image(cx: &mut TestAppContext) {
    // Arrange: Build a Markdown preview that contains a diagram, turn it into an image, and draw.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("note.md");
    fs::write(&path, FLOWCHART).unwrap();
    cx.executor().allow_parking();
    cx.update(ui::test_support::install_defaults);
    cx.update(bind_all_keys);
    let (holder, cx) = cx.add_window_view(|window, cx| Holder {
        file: cx.new(|cx| file_view::FileView::new(path, window, cx)),
        markdown: None,
    });
    let file = holder.read_with(cx, |holder, _| holder.file.clone());
    let markdown = cx.new(|cx| MarkdownView::new(&file, cx));
    holder.update(cx, |holder, _| holder.markdown = Some(markdown.clone()));
    cx.simulate_resize(size(px(800.0), px(600.0)));
    assert_eventually(cx, "the diagram did not become an image", |cx| {
        markdown.read_with(cx, |view, _| !view.images.loaded_images().is_empty())
    });
    draw(cx);
    let drops = markdown.read_with(cx, |view, _| view.images.atlas_drops.clone());
    assert_eq!(drops.get(), 0);

    // Act: Remove it from the display and release the preview.
    holder.update(cx, |holder, cx| {
        holder.markdown = None;
        cx.notify();
    });
    drop(markdown);
    draw(cx);

    // Assert: The one diagram image has been removed from the draw cache.
    assert_eq!(drops.get(), 1);
}

// Summary: Diagrams inside a quote, a list, and a footnote also become images and are drawn in the
// preview.
#[gpui::test]
fn diagrams_nested_in_other_blocks_are_drawn(cx: &mut TestAppContext) {
    // Arrange: Three documents, each with one diagram inside a quote, a list, and a footnote.
    let cases = [
        (
            "quote",
            "> ```mermaid\n> flowchart TD\n>   A --> B\n> ```\n",
            "mermaid:0",
        ),
        (
            "list",
            "- ```mermaid\n  flowchart TD\n    A --> B\n  ```\n",
            "mermaid:0",
        ),
        (
            "footnote",
            "脚注[^1]\n\n[^1]:\n    ```mermaid\n    flowchart TD\n      A --> B\n    ```\n",
            "mermaid:1",
        ),
    ];

    for (name, text, selector) in cases {
        // Act: Open the document, wait until the diagram becomes an image, and draw.
        let (opened, cx) = open_doc(cx, &[], text);
        wait_for_diagrams(&opened, cx);

        // Assert: The diagram state is `Loaded`, and the image element is drawn.
        let found = svgs(&opened, cx);
        assert_eq!(found.len(), 1, "{name}");
        assert!(
            matches!(svg_state(&opened, cx, &found[0]), ImageState::Loaded { .. }),
            "{name}"
        );
        assert!(cx.debug_bounds(selector).is_some(), "{name}");
    }
}

// Summary: For an error message of several lines, only the first line is drawn.
#[gpui::test]
fn only_the_first_line_of_a_multiline_error_is_drawn(cx: &mut TestAppContext) {
    // Arrange: Show a diagram block that has an error message of two lines.
    let (opened, cx) = open_with_window(cx);
    let blocks = vec![markdown::Block {
        source: 0..FLOWCHART.len(),
        kind: BlockKind::Mermaid {
            code: "flowchart TD".to_owned(),
            diagram: Err(markdown::DiagramError::Other(
                "first line\nsecond line".to_owned(),
            )),
        },
    }];
    let parsed = Parsed::of(FLOWCHART, blocks, Theme::DUSK.diagram(), texts::EN.image);
    let text = Arc::new(FLOWCHART.to_owned());

    // Act: Show and draw.
    opened.markdown.update(cx, |view, cx| {
        view.show(text, parsed);
        cx.notify();
    });
    draw(cx);

    // Assert: The message of the first line is drawn, and the whole text including the next line is
    // not.
    assert!(cx.debug_bounds(error_selector("first line")).is_some());
    assert!(
        cx.debug_bounds(error_selector("first line\nsecond line"))
            .is_none()
    );
}

// Summary: Even when the text outside the diagram is rewritten and reparsed, the diagram's SVG
// keeps being reused as the same `Arc` as before.
#[gpui::test]
fn the_svg_is_reused_when_only_the_text_around_it_changes(cx: &mut TestAppContext) {
    // Arrange: Open a document with a diagram and a paragraph, and keep the diagram's SVG.
    let markdown = format!("{FLOWCHART}\nbefore\n");
    let (opened, cx) = open_doc(cx, &[], &markdown);
    wait_for_diagrams(&opened, cx);
    let first = svgs(&opened, cx).remove(0);

    // Act: Rewrite the paragraph outside the diagram and wait until it is reparsed.
    rewrite(&opened, cx, &markdown.replace("before", "after"));
    cx.executor().advance_clock(PARSE_DELAY * 2);
    assert_eventually(cx, "the preview was not refreshed", |cx| {
        sources(&opened, cx)
            .last()
            .is_some_and(|last| last == "after\n")
    });

    // Assert: The diagram's SVG shares the same `Arc` as before.
    assert!(svgs(&opened, cx)[0].is_same(&first));
}

// Summary: Every kind of diagram failure is drawn as its sentence in the language of the screens,
// the engine's own message is drawn as it is, and the sentences follow a switch.
#[gpui::test]
fn diagram_failures_are_drawn_in_the_chosen_language(cx: &mut TestAppContext) {
    // Arrange: Show one diagram block per kind of failure.
    let kinds = [
        markdown::DiagramError::TooLarge,
        markdown::DiagramError::NotADiagram,
        markdown::DiagramError::TooSlow,
        markdown::DiagramError::Panicked,
        markdown::DiagramError::TypeUnknown,
        markdown::DiagramError::UnsupportedType("journey".to_owned()),
        markdown::DiagramError::Other("engine says no".to_owned()),
    ];
    let source = FLOWCHART.repeat(kinds.len());
    let expected = |language: ui::settings::Language| {
        kinds
            .each_ref()
            .map(|kind| texts::texts_for(language).diagram_error(kind))
    };
    let (opened, cx) = open_with_window(cx);
    show_with_diagrams(
        &opened,
        cx,
        &source,
        kinds.iter().cloned().map(Err).collect(),
    );
    draw(cx);

    // Assert: The sentences are the English ones, in full.
    let english = expected(ui::settings::Language::En);
    assert_eq!(
        english,
        [
            "The diagram is too large to draw",
            "Can't read this as a Mermaid diagram",
            "Drawing the diagram takes too long",
            "Can't draw the diagram",
            "Can't tell the type of the Mermaid diagram",
            "This type of diagram isn't supported (journey)",
            "engine says no",
        ]
    );
    for sentence in &english {
        assert!(
            cx.debug_bounds(error_selector(sentence)).is_some(),
            "{sentence}"
        );
    }

    // Act: Switch the screens to Japanese, wait for the document to be parsed again, and show the
    // same failures again.
    let parses = opened.markdown.read_with(cx, |view, _| view.parse_runs());
    cx.update(|_, cx| ui::test_support::use_language(cx, ui::settings::Language::Ja));
    assert_eventually(cx, "the document was not parsed again", |cx| {
        opened
            .markdown
            .read_with(cx, |view, _| view.parse_runs() > parses && !view.parsing)
    });
    show_with_diagrams(
        &opened,
        cx,
        &source,
        kinds.iter().cloned().map(Err).collect(),
    );
    draw(cx);

    // Assert: The sentences are the Japanese ones, in full, and the engine's message is unchanged.
    let japanese = expected(ui::settings::Language::Ja);
    assert_eq!(
        japanese,
        [
            "図が大きすぎて描けない",
            "Mermaid の図として読めない",
            "図を描くのに時間がかかりすぎる",
            "図を描けない",
            "Mermaid の図の種類が分からない",
            "この種類の図には対応していない（journey）",
            "engine says no",
        ]
    );
    for sentence in &japanese {
        assert!(
            cx.debug_bounds(error_selector(sentence)).is_some(),
            "{sentence}"
        );
    }
}

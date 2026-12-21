use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{Entity, TestAppContext, VisualTestContext, div, point, px, size};
use markdown::{Block, BlockKind, Inlines};

use super::tests::{open, sources};
use super::*;
use ui::test_support::draw;

const BIG_BYTES: usize = 900_000;
const FRAMES: usize = 40;
const SCROLL_STEP_PX: f32 = 500.0;
const EDIT_RUNS: usize = 9;

const SECTION: &str = "## 節 {n}

本文の段落です。**太字**や *強調*、`インラインのコード`、[リンク](https://example.com/{n}) を含みます。長い文章を折り返して、日本語の行の高さと幅を測れるようにします。https://example.com/bare/{n} は裸の URL です。

- 項目 1
- 項目 2
  - 入れ子の項目
- [ ] タスク

> 引用の段落 {n}

```rust
fn section_{n}(value: u32) -> u32 {
    let doubled = value * 2;
    doubled + {n}
}
```

| 名前 | 値 | 説明 |
|:-----|---:|------|
| a | 1 | 最初 |
| b | 2 | 次 |

---

";

fn big_markdown() -> String {
    let mut text = String::new();
    let mut n = 0;
    while text.len() < BIG_BYTES {
        text.push_str(&SECTION.replace("{n}", &n.to_string()));
        n += 1;
    }
    text
}

fn inlines_bytes(inlines: &Inlines) -> usize {
    inlines.text.capacity()
        + inlines.runs.capacity() * std::mem::size_of::<markdown::Run>()
        + inlines
            .runs
            .iter()
            .filter_map(|run| run.style.link.as_ref())
            .map(String::capacity)
            .sum::<usize>()
}

fn kind_bytes(kind: &BlockKind) -> usize {
    match kind {
        BlockKind::Heading { content, .. } | BlockKind::Paragraph(content) => {
            inlines_bytes(content)
        }
        BlockKind::Code { language, code } => {
            code.capacity() + language.as_ref().map_or(0, String::capacity)
        }
        BlockKind::List { items, .. } => {
            items.capacity() * std::mem::size_of::<markdown::ListItem>()
                + items
                    .iter()
                    .map(|item| kinds_bytes(&item.blocks))
                    .sum::<usize>()
        }
        BlockKind::Quote { blocks, .. } | BlockKind::Footnote { blocks, .. } => kinds_bytes(blocks),
        BlockKind::Images { images, .. } => {
            images.capacity() * std::mem::size_of::<markdown::Image>()
                + images
                    .iter()
                    .map(|image| {
                        image.src.capacity()
                            + image.alt.capacity()
                            + image.link.as_ref().map_or(0, String::capacity)
                    })
                    .sum::<usize>()
        }
        BlockKind::Table {
            alignments,
            header,
            rows,
        } => {
            let cells = |row: &Vec<Inlines>| {
                row.capacity() * std::mem::size_of::<Inlines>()
                    + row.iter().map(inlines_bytes).sum::<usize>()
            };
            alignments.capacity()
                + cells(header)
                + rows.capacity() * std::mem::size_of::<Vec<Inlines>>()
                + rows.iter().map(cells).sum::<usize>()
        }
        BlockKind::Rule => 0,
        BlockKind::FrontMatter(front_matter) => match front_matter {
            markdown::FrontMatter::Table(pairs) => pairs
                .iter()
                .map(|(key, value)| key.capacity() + value.capacity())
                .sum(),
            markdown::FrontMatter::Raw(yaml) => yaml.capacity(),
        },
        BlockKind::Html(html) => html.capacity(),
        BlockKind::Mermaid { code, diagram } => {
            code.capacity()
                + match diagram {
                    Ok(svg) => svg.len(),
                    Err(markdown::DiagramError::Other(message))
                    | Err(markdown::DiagramError::UnsupportedType(message)) => message.capacity(),
                    Err(_) => 0,
                }
        }
    }
}

fn kinds_bytes(kinds: &Vec<BlockKind>) -> usize {
    kinds.capacity() * std::mem::size_of::<BlockKind>()
        + kinds.iter().map(kind_bytes).sum::<usize>()
}

fn blocks_bytes(blocks: &Vec<Block>) -> usize {
    blocks.capacity() * std::mem::size_of::<Block>()
        + blocks
            .iter()
            .map(|block| kind_bytes(&block.kind))
            .sum::<usize>()
}

fn median(mut values: Vec<Duration>) -> Duration {
    values.sort();
    values[values.len() / 2]
}

fn ms(duration: Duration) -> String {
    format!("{:.3}ms", duration.as_secs_f64() * 1000.0)
}

fn time<T>(work: impl FnOnce() -> T) -> (T, Duration) {
    let started = Instant::now();
    let value = work();
    (value, started.elapsed())
}

fn frame(cx: &mut VisualTestContext, markdown: &Entity<MarkdownView>) -> Duration {
    let started = Instant::now();
    cx.draw(
        point(px(0.0), px(0.0)),
        size(px(1000.0), px(600.0)),
        |_, _| div().size_full().child(markdown.clone()),
    );
    started.elapsed()
}

// Summary: With `BIG_BYTES` of Markdown, measures and prints the background parsing and coloring,
// the time to get the text on the UI thread and to apply the result, and the time of one frame
// while scrolling.
#[gpui::test]
#[ignore = "for measurement: cargo test --release -p markdown_view measure_tests -- --ignored --nocapture"]
fn measure_900kb_markdown(cx: &mut TestAppContext) {
    // Arrange: Build `BIG_BYTES` of Markdown.
    let text = big_markdown();

    // Act: Measure parsing and coloring `EDIT_RUNS` times.
    let (mut parses, mut highlights) = (Vec::new(), Vec::new());
    let mut block_count = 0;
    for _ in 0..EDIT_RUNS {
        let (blocks, parse_time) = time(|| crate::parse_for_test(&text));
        let (spans, highlight_time) = time(|| CodeSpans::of(&blocks));
        block_count = blocks.len();
        std::hint::black_box(&spans);
        parses.push(parse_time);
        highlights.push(highlight_time);
    }
    let blocks = crate::parse_for_test(&text);
    let spans = CodeSpans::of(&blocks);
    println!(
        "memory (approximate; the sum of capacities, excluding allocator bookkeeping and render elements): block list {} KB ({} blocks), color ranges {} KB ({} entries), copy of the body {} KB",
        blocks_bytes(&blocks) / 1024,
        blocks.len(),
        spans.heap_bytes() / 1024,
        spans.len(),
        text.len() / 1024
    );
    drop((blocks, spans));
    println!(
        "background tasks: parse {}, highlight {} ({} bytes, {} blocks)",
        ms(median(parses)),
        ms(median(highlights)),
        text.len(),
        block_count
    );

    // Act: Open in a window, and measure until the preview appears.
    let started = Instant::now();
    let (opened, cx) = open(cx, &text);
    println!(
        "from opening until the preview appears: {}",
        ms(started.elapsed())
    );

    // Assert: As many blocks appear as parsing produced.
    assert_eq!(sources(&opened, cx).len(), block_count);

    // Act: Measure the time to get the text on the UI thread.
    let texts: Vec<Duration> = (0..EDIT_RUNS)
        .map(|_| {
            opened
                .file
                .read_with(cx, |file, _| time(|| file.text().unwrap()).1)
        })
        .collect();
    println!(
        "UI thread: taking the text (FileView::text) {}",
        ms(median(texts))
    );

    // Act: Measure the time to alternately apply the result of rewriting the block that contains
    // `section_200` and the original result.
    let changed = text.replacen("section_200(", "section_200_changed(", 1);
    let mut applies = Vec::new();
    for index in 0..EDIT_RUNS {
        let next = if index % 2 == 0 { &changed } else { &text };
        let parsed = Parsed::parse(next);
        let next = Arc::new(next.clone());
        let (_, apply) = opened
            .markdown
            .update(cx, |view, _| time(|| view.show(next.clone(), parsed)));
        applies.push(apply);
    }
    println!(
        "UI thread: applying the result (swap) median {}, max {}",
        ms(median(applies.clone())),
        ms(*applies.iter().max().unwrap())
    );

    // Assert: After applying, the number of blocks is the same as parsing.
    assert_eq!(sources(&opened, cx).len(), block_count);

    // Act: Draw one frame at a time while scrolling by `SCROLL_STEP_PX` each time.
    draw(cx);
    let list = opened.markdown.read_with(cx, |view, _| view.list_state());
    let first = frame(cx, &opened.markdown);
    let mut frames = Vec::new();
    for _ in 0..FRAMES {
        list.scroll_by(px(SCROLL_STEP_PX));
        frames.push(frame(cx, &opened.markdown));
    }
    println!(
        "frames: first {}, while scrolling median {}, max {} ({} times)",
        ms(first),
        ms(median(frames.clone())),
        ms(*frames.iter().max().unwrap()),
        FRAMES
    );

    // Assert: The scroll moves past the start, and the visible blocks are actually laid out.
    let top = list.logical_scroll_top().item_ix;
    assert!(top > 0);
    assert!(list.bounds_for_item(top).is_some());

    // Act: Measure the time when parsing and coloring are done on the UI thread.
    let (_, on_ui_thread) = time(|| {
        let blocks = crate::parse_for_test(&text);
        CodeSpans::of(&blocks)
    });
    println!(
        "for reference: parsing and highlighting on the UI thread takes {}",
        ms(on_ui_thread)
    );

    // Assert: The times are measured.
    assert!(on_ui_thread > Duration::ZERO);
}

fn timed_frame(
    cx: &mut VisualTestContext,
    markdown: &Entity<MarkdownView>,
    change: impl FnOnce(&mut MarkdownView, &mut Context<MarkdownView>),
) -> Duration {
    markdown.update(cx, |view, cx| change(view, cx));
    frame(cx, markdown)
}

// Summary: With `BIG_BYTES` of Markdown, measures and prints the time of one frame after select
// all, copy, clearing the selection, and searching and moving to the next match, and the number of
// drawn pieces.
#[gpui::test]
#[ignore = "for measurement: cargo test --release -p markdown_view measure_tests -- --ignored --nocapture"]
fn measure_900kb_interactions(cx: &mut TestAppContext) {
    // Arrange: Open `BIG_BYTES` of Markdown in a window, and scroll so that it is shown from the
    // middle.
    let text = big_markdown();
    let (opened, cx) = open(cx, &text);
    draw(cx);
    let markdown = opened.markdown.clone();
    let list = markdown.read_with(cx, |view, _| view.list_state());
    list.scroll_by(px(SCROLL_STEP_PX * 100.0));
    let plain = frame(cx, &markdown);

    // Act: Select all.
    let select_all = timed_frame(cx, &markdown, |view, cx| view.select_all(cx));
    let drawn = markdown.read_with(cx, |view, _| view.layouts.texts().len());

    // Act: Copy (build the text of the whole document).
    let (_, copy) = time(|| markdown.update(cx, |view, cx| view.copy(cx)));

    // Act: Clear the selection.
    let deselect = timed_frame(cx, &markdown, |view, cx| {
        view.selection = None;
        cx.notify();
    });

    // Act: Open the search field, enter a word, and wait until a match appears.
    cx.simulate_keystrokes("cmd-f");
    markdown.update(cx, |view, cx| view.set_find_text("太字", cx));
    ui::test_support::assert_eventually(cx, "the find count did not appear", |cx| {
        markdown
            .read_with(cx, |view, cx| view.find_count_label(cx))
            .is_some_and(|label| label.contains('/'))
    });
    let found = frame(cx, &markdown);

    // Act: Move to the next match ten times, drawing each time.
    let steps: Vec<Duration> = (0..10)
        .map(|_| timed_frame(cx, &markdown, |view, cx| view.step_find(true, cx)))
        .collect();
    println!(
        "frames: draw only {}, select all {}, copy {}, clear selection {}, find results {}, next median {} max {}, drawn fragments {}",
        ms(plain),
        ms(select_all),
        ms(copy),
        ms(deselect),
        ms(found),
        ms(median(steps.clone())),
        ms(*steps.iter().max().unwrap()),
        drawn
    );

    // Assert: The drawn pieces cover only the visible part, not the whole document.
    assert!(drawn > 0 && drawn < 200, "{drawn}");
}

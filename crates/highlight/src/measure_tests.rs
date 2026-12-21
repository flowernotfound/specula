//! Timing measurements on large files; run with
//! `cargo test --release -p highlight -- --ignored --nocapture`.

use std::time::{Duration, Instant};

use super::*;
use crate::reference::highlighter_spans;

const BIG_BYTES: usize = 900_000;
const WINDOW_LINES: usize = 100;
const MARKDOWN_WINDOW_LINES: usize = 60;
const EDIT_STEPS: usize = 31;
const EDIT_COLUMN: usize = 3;

fn big(base: &str) -> String {
    let mut text = String::new();
    while text.len() < BIG_BYTES {
        text.push_str(base);
    }
    text
}

fn median(mut values: Vec<Duration>) -> Duration {
    values.sort();
    values[values.len() / 2]
}

fn window(text: &str, line: usize, lines: usize) -> std::ops::Range<usize> {
    let starts: Vec<usize> = std::iter::once(0)
        .chain(text.match_indices('\n').map(|(index, _)| index + 1))
        .collect();
    let line = line.min(starts.len() - lines - 1);
    starts[line]..starts[line + lines]
}

fn measure_edits(
    language: Language,
    base: &str,
    window_line: usize,
    window_lines: usize,
) -> (Vec<Duration>, Vec<Duration>) {
    let mut text = big(base);
    let mut document = Document::new(language);
    document.update(text.clone());
    let range = window(&text, window_line, window_lines);
    let mut at = range.start + EDIT_COLUMN;
    while !text.is_char_boundary(at) {
        at += 1;
    }
    let (mut updates, mut spans) = (Vec::new(), Vec::new());
    for step in 0..EDIT_STEPS {
        if step % 2 == 0 {
            text.insert(at, 'x');
        } else {
            text.remove(at);
        }
        let started = Instant::now();
        document.update(text.clone());
        let updated = Instant::now();
        let found = document.spans(range.clone());
        let finished = Instant::now();
        assert!(!found.is_empty());
        if step > 0 {
            updates.push(updated - started);
            spans.push(finished - updated);
        }
    }
    (updates, spans)
}

// Summary: After a one-character edit to 900KB of Rust, the total of `update` and `spans` for 100
// lines has a median under 10ms.
#[test]
#[ignore = "for measurement"]
fn rust_edit_then_spans_is_under_10ms() {
    // Arrange: Repeat the sample to make 900KB of Rust.
    let base = include_str!("../tests/fixtures/sample.rs");

    // Act: In the middle of the file, repeat one-character insertions and deletions 30 times.
    let (updates, spans) = measure_edits(Language::Rust, base, 13_000, WINDOW_LINES);
    let total: Vec<Duration> = updates.iter().zip(&spans).map(|(a, b)| *a + *b).collect();
    println!(
        "rust 900KB: update median {:?}, spans median {:?}, total median {:?}, max {:?}",
        median(updates),
        median(spans),
        median(total.clone()),
        total.iter().max().unwrap()
    );

    // Assert: The median of the total is under 10ms.
    assert!(median(total) < Duration::from_millis(10));
}

// Summary: For 900KB of JavaScript and TypeScript, the total of `update` and `spans` after a
// one-character edit is under 16ms regardless of the window position (start, middle, end).
#[test]
#[ignore = "for measurement"]
fn locals_languages_update_and_spans_time_by_window_position() {
    let mut slow = Vec::new();

    // Act: With windows at the start, middle, and end, measure `update` and `spans` after a
    // one-character edit, and set them beside the time of running `Highlighter` over the whole
    // text.
    for (language, name, base) in [
        (
            Language::JavaScript,
            "javascript",
            include_str!("../tests/fixtures/sample.js"),
        ),
        (
            Language::TypeScript,
            "typescript",
            include_str!("../tests/fixtures/sample.ts"),
        ),
    ] {
        let text = big(base);
        let lines = text.matches('\n').count();
        let started = Instant::now();
        let reference = highlighter_spans(language, &text);
        let whole = started.elapsed();
        println!(
            "{name} 900KB ({lines} lines): Highlighter total {whole:?} ({} items)",
            reference.len()
        );
        for (position, line) in [("start", 0), ("middle", lines / 2), ("end", lines)] {
            let (updates, spans) = measure_edits(language, base, line, WINDOW_LINES);
            let (updates, spans) = (median(updates), median(spans));
            println!(
                "  window at the {position}: update median {updates:?}, spans median {spans:?}"
            );
            if updates + spans >= Duration::from_millis(16) {
                slow.push(format!("{name} {position} {:?}", updates + spans));
            }
        }
    }

    // Assert: The total of `update` and `spans` is under 16ms regardless of the window position.
    assert!(slow.is_empty(), "{slow:?}");
}

// Summary: For 900KB of Markdown, the total of `update` and `spans` for 60 lines after a
// one-character edit is under 16ms regardless of the window position (start, middle, end).
#[test]
#[ignore = "for measurement"]
fn markdown_update_and_spans_time_by_window_position() {
    // Arrange: Repeat the sample to make 900KB of Markdown.
    let base = include_str!("../tests/fixtures/sample.md");
    let text = big(base);
    let lines = text.matches('\n').count();

    // Act: Measure the first `update`, which has no previous tree, and set it beside the time of
    // running `Highlighter` over the whole text.
    let started = Instant::now();
    let mut document = Document::new(Language::Markdown);
    document.update(text.clone());
    let first = started.elapsed();
    let started = Instant::now();
    let reference = highlighter_spans(Language::Markdown, &text);
    let whole = started.elapsed();
    println!(
        "markdown 900KB ({lines} lines): first update {first:?}, Highlighter total {whole:?} ({} items)",
        reference.len()
    );

    // Act: With windows at the start, middle, and end, measure `update` and `spans` after a
    // one-character edit.
    let mut slow = Vec::new();
    for (position, line) in [("start", 0), ("middle", lines / 2), ("end", lines)] {
        let (updates, spans) = measure_edits(Language::Markdown, base, line, MARKDOWN_WINDOW_LINES);
        let (updates, spans) = (median(updates), median(spans));
        println!("  window at the {position}: update median {updates:?}, spans median {spans:?}");
        if updates + spans >= Duration::from_millis(16) {
            slow.push(format!("{position} {:?}", updates + spans));
        }
    }

    // Assert: The total of `update` and `spans` is under 16ms regardless of the window position.
    assert!(slow.is_empty(), "{slow:?}");
}

// Summary: In the middle of 900KB of JavaScript, after edits that change the structure of the whole
// rest (adding or removing a backtick, adding a `{`), the total of `update` and `spans` of the
// window at the same position is under 150ms.
#[test]
#[ignore = "for measurement"]
fn javascript_time_of_structure_changing_edits() {
    // Arrange: Repeat the sample to make 900KB of JavaScript, and decide the middle window and the
    // edit position.
    let base = include_str!("../tests/fixtures/sample.js");
    let text = big(base);
    let lines = text.matches('\n').count();
    let range = window(&text, lines / 2, WINDOW_LINES);
    let at = range.start + EDIT_COLUMN;
    let mut slow = Vec::new();

    for edit in ["`", "{", "x"] {
        // Act: Measure `update` and `spans` three times each, after adding a string and after
        // removing it.
        let mut document = Document::new(Language::JavaScript);
        document.update(text.clone());
        let mut edited = text.clone();
        let mut times = [Vec::new(), Vec::new(), Vec::new(), Vec::new()];
        for _ in 0..3 {
            for (step, slot) in [(true, 0), (false, 2)] {
                if step {
                    edited.insert_str(at, edit);
                } else {
                    edited.replace_range(at..at + edit.len(), "");
                }
                let started = Instant::now();
                document.update(edited.clone());
                let updated = Instant::now();
                document.spans(range.start..range.end + edit.len());
                times[slot].push(updated - started);
                times[slot + 1].push(updated.elapsed());
            }
        }
        let [add_update, add_spans, remove_update, remove_spans] = times.map(median);
        println!(
            "javascript 900KB, {edit} in the middle: adding update {add_update:?} spans {add_spans:?}, removing update {remove_update:?} spans {remove_spans:?}"
        );
        for (label, total) in [
            ("adding", add_update + add_spans),
            ("removing", remove_update + remove_spans),
        ] {
            if total >= Duration::from_millis(150) {
                slow.push(format!("{edit} {label} {total:?}"));
            }
        }
    }

    // Assert: For every edit, the total is under 150ms.
    assert!(slow.is_empty(), "{slow:?}");
}

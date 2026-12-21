//! Tests that the index of locals and `injection.combined` matches an index rebuilt from the whole
//! new tree.

use std::ops::Range;

use tree_sitter::{QueryCursor, StreamingIterator};

use super::*;
use crate::compare_tests::{Random, SNIPPETS, mismatch};
use crate::config;
use crate::engine::injection_for_match;
use crate::index::Indexes;
use crate::reference::highlighter_spans;

pub(crate) const SAMPLE: &str = include_str!("../tests/fixtures/sample.js");
const TAGS: [&str; 7] = ["html", "json", "raw", "css", "other", "yaml", "toml"];
const TEMPLATES: [&str; 4] = [
    "html`<b>${1}</b>`",
    "json`{\"a\": 1}`",
    "css`a { color: red }`",
    "html`a ${json`x`} b`",
];

fn document_of(text: &str) -> Document {
    let mut document = Document::new(Language::JavaScript);
    document.update(text.to_owned());
    document
}

pub(crate) fn char_boundary_down(text: &str, mut at: usize) -> usize {
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    at
}

pub(crate) fn char_boundary_up(text: &str, mut at: usize) -> usize {
    while !text.is_char_boundary(at) {
        at += 1;
    }
    at
}

fn identifier_positions(text: &str) -> Vec<usize> {
    text.bytes()
        .enumerate()
        .filter(|(_, byte)| byte.is_ascii_alphabetic())
        .map(|(index, _)| index)
        .collect()
}

pub(crate) fn random_edit(text: &mut String, random: &mut Random) -> &'static str {
    match random.below(6) {
        0 => {
            let at = char_boundary_down(text, random.below(text.len() + 1));
            text.insert_str(at, SNIPPETS[random.below(SNIPPETS.len())]);
            "snippet"
        }
        1 => {
            let at = char_boundary_down(text, random.below(text.len() + 1));
            let end = char_boundary_up(text, (at + 1 + random.below(6)).min(text.len()));
            text.replace_range(at..end, "");
            "delete"
        }
        2 => {
            let positions = identifier_positions(text);
            let at = positions[random.below(positions.len())];
            let letter = char::from(b'a' + random.below(26) as u8);
            text.replace_range(at..at + 1, &letter.to_string());
            "letter"
        }
        3 => {
            let at = char_boundary_down(text, random.below(text.len() + 1));
            let line = text[..at].rfind('\n').map_or(0, |index| index + 1);
            text.insert_str(
                line,
                &format!("{};\n", TEMPLATES[random.below(TEMPLATES.len())]),
            );
            "add template"
        }
        4 => {
            let tag = TAGS[random.below(TAGS.len())];
            let occurrences: Vec<usize> = text.match_indices(tag).map(|(index, _)| index).collect();
            if let Some(&at) = occurrences.get(random.below(occurrences.len().max(1))) {
                text.replace_range(at..at + tag.len(), TAGS[random.below(TAGS.len())]);
            }
            "rename tag"
        }
        _ => {
            let backticks: Vec<usize> = text.match_indices('`').map(|(index, _)| index).collect();
            if let Some(&at) = backticks.get(random.below(backticks.len().max(1))) {
                text.replace_range(at..at + 1, "");
            }
            "remove backtick"
        }
    }
}

// Summary: After a series of random edits to the sample and to the sample wrapped in a function,
// the index still matches an index rebuilt from the whole new tree.
#[test]
fn index_after_edits_equals_a_rebuilt_index() {
    let mut problems = Vec::new();
    let mut kinds = std::collections::BTreeSet::new();
    let wrapped = wrapped_in_a_function(3);
    let bases = [SAMPLE, wrapped.as_str()];
    for (seed, base) in [
        (0x2545_f491_4f6c_dd1d, bases[0]),
        (0x9e37_79b9_7f4a_7c15, bases[0]),
        (0x1234_5678_9abc_def1, bases[0]),
        (0x2545_f491_4f6c_dd1d, bases[1]),
        (0x9e37_79b9_7f4a_7c15, bases[1]),
    ] {
        // Arrange: Parse the sample or the sample wrapped in a function.
        let mut random = Random(seed);
        let mut text = base.to_owned();
        let mut document = document_of(&text);
        for step in 0..300 {
            // Act: Make a random edit and update; every fixed number of steps, go back to the
            // original.
            if step % 25 == 0 {
                text = base.to_owned();
                document.update(text.clone());
            }
            let before = text.clone();
            let kind = random_edit(&mut text, &mut random);
            if text == before {
                continue;
            }
            kinds.insert(kind);
            document.update(text.clone());

            // Assert: It matches the rebuilt index.
            let rebuilt = document.rebuilt_indexes().unwrap();
            if !document.indexes().unwrap().same_as(&rebuilt) {
                problems.push(format!("seed {seed:#x} step {step} ({kind})"));
            }
        }
    }
    assert!(
        problems.is_empty(),
        "{}\n{}",
        problems.len(),
        problems[..problems.len().min(12)].join("\n")
    );

    // Assert: All six kinds of edits were made.
    assert_eq!(kinds.len(), 6);
}

// Summary: The JavaScript sample has two or more tagged templates of different languages, and the
// embedded language is decided by the last tag.
#[test]
fn sample_has_tagged_templates_of_different_languages() {
    // Arrange: Parse the sample.
    let document = document_of(SAMPLE);

    // Act: Read the index language and the embeddings.
    let languages = document.indexes().unwrap().combined_languages();
    let config = config::layer_config(Language::JavaScript.grammar()).unwrap();
    let injections = document
        .indexes()
        .unwrap()
        .injections(config, document.tree().unwrap());

    // Assert: There are two or more kinds of tags, the language is json from the last tag, and
    // there are two or more embedding ranges.
    let distinct: std::collections::BTreeSet<_> = languages.iter().flatten().collect();
    assert!(distinct.len() >= 2, "{languages:?}");
    assert_eq!(injections[0].language.as_deref(), Some("json"));
    assert!(injections[0].contents.len() >= 2);
}

// Summary: The sequence in the locals index is the same as the sequence of captures obtained by
// running the query.
#[test]
fn locals_index_has_the_order_of_the_query_captures() {
    // Arrange: Build the sample and a string after a series of edits.
    let config = config::layer_config(Language::JavaScript.grammar()).unwrap();
    let locals = config.locals_index.as_ref().unwrap();
    let mut random = Random(0x2545_f491_4f6c_dd1d);
    let mut text = SAMPLE.to_owned();
    let mut texts = vec![text.clone()];
    for _ in 0..40 {
        random_edit(&mut text, &mut random);
        texts.push(text.clone());
    }

    for text in texts {
        // Act: Line up the index and the captures from running the query over the whole text.
        let document = document_of(&text);
        let indexed: Vec<(Range<usize>, u32)> = document
            .indexes()
            .unwrap()
            .locals_before(usize::MAX)
            .iter()
            .map(|entry| (entry.range.clone(), entry.capture_index))
            .collect();
        let mut cursor = QueryCursor::new();
        let mut stream = cursor.captures(
            &locals.query,
            document.tree().unwrap().root_node(),
            text.as_bytes(),
        );
        let mut expected = Vec::new();
        while let Some((found, index)) = stream.next() {
            let capture = found.captures()[*index];
            expected.push((capture.node.byte_range(), capture.index));
        }

        // Assert: The sequences are the same.
        assert_eq!(indexed, expected);
    }
}

fn wrapped_in_a_function(repeat: usize) -> String {
    let body: String = SAMPLE
        .lines()
        .filter(|line| !line.starts_with("import") && !line.starts_with("export"))
        .filter(|line| !line.starts_with("const view"))
        .map(|line| format!("{line}\n"))
        .collect();
    format!("(function () {{\n{}}})();\n", body.repeat(repeat))
}

// Summary: In JavaScript with a function wrapping everything, a one-character edit inside the
// function does not widen the range where queries are rerun to the whole document, and the window
// colors match `Highlighter`.
#[test]
fn edit_inside_a_wrapping_function_does_not_rerun_the_whole_document() {
    // Arrange: Repeat the sample, wrap it in a function, and parse it.
    let mut text = wrapped_in_a_function(60);
    let mut document = document_of(&text);
    let anchors: Vec<usize> = text
        .match_indices("function double")
        .map(|(i, _)| i)
        .collect();
    assert!(text.len() > 100_000);

    let mut rerun_max = 0;
    for &at in [
        &anchors[0],
        &anchors[anchors.len() / 2],
        &anchors[anchors.len() - 1],
    ] {
        // Act: Add one character to an identifier inside the function, and update.
        let position = at + "function double".len();
        text.insert(position, 'x');
        rerun_max = rerun_max.max(document.update_counting_rerun(text.clone()));

        // Assert: The index matches a rebuild, and the window colors match `Highlighter`.
        assert!(
            document
                .indexes()
                .unwrap()
                .same_as(&document.rebuilt_indexes().unwrap())
        );
        let window = position.saturating_sub(300)..position + 600;
        let expected = highlighter_spans(Language::JavaScript, &text);
        assert_eq!(
            mismatch(&document.spans(window.clone()), &expected, &text, &window),
            None
        );
    }

    // Assert: The total of the ranges where queries were rerun is under ten percent of the
    // document.
    assert!(rerun_max * 10 < text.len(), "{rerun_max} / {}", text.len());
}

const NESTED_TEMPLATES: [&str; 5] = [
    "const a = html`a${json`b`}c`;\n",
    "const a = json`x${raw`y`}z`;\nconst b = html`<b>${css`c`}</b>${1}`;\n",
    "const a = other`a${json`b`}c${html`d`}e`;\nconst b = 1;\n",
    "const a = json`a${html`b${raw`c`}d`}e`;\nconst b = html`f`;\n",
    "const a = html`a${raw`b`}c${json`d`}e`;\n",
];

// Summary: In JavaScript with nested tagged templates, the sequence in the combined index is the
// same as the sequence of query matches.
#[test]
fn combined_index_has_the_order_of_the_query_matches() {
    let config = config::layer_config(Language::JavaScript.grammar()).unwrap();
    let query = config.combined_injections_query.as_ref().unwrap();
    for text in NESTED_TEMPLATES {
        // Arrange: Parse the nested tagged templates.
        let document = document_of(text);

        // Act: Take the sequences of language and content for the index and for the matches from
        // running the query over the whole text.
        let indexed = document.indexes().unwrap().combined_languages();
        let mut cursor = QueryCursor::new();
        let mut stream =
            cursor.matches(query, document.tree().unwrap().root_node(), text.as_bytes());
        let mut expected = Vec::new();
        while let Some(found) = stream.next() {
            let injection = injection_for_match(config, config.name, query, found, text);
            expected.push(injection.language);
        }

        // Assert: The sequences are the same.
        assert_eq!(indexed, expected, "{text:?}");
    }
}

// Summary: In JavaScript with nested tagged templates, the whole text and the window colors of
// `Document` match `Highlighter`.
#[test]
fn nested_tagged_templates_match_the_highlighter() {
    let mut problems = Vec::new();
    for text in NESTED_TEMPLATES {
        // Arrange: Parse the nested tagged templates.
        let document = document_of(text);
        let expected = highlighter_spans(Language::JavaScript, text);

        // Act: Compare the whole text and the windows of every interval.
        for start in 0..text.len() {
            for end in start + 1..=text.len() {
                let window = start..end;
                if let Some(found) =
                    mismatch(&document.spans(window.clone()), &expected, text, &window)
                {
                    problems.push(format!("{text:?} {window:?}: {found}"));
                }
            }
        }
    }

    // Assert: Every window matches.
    assert!(
        problems.is_empty(),
        "{}\n{}",
        problems.len(),
        problems[..problems.len().min(5)].join("\n")
    );
}

// Summary: Even after an edit that changes only the parent's kind, the index matches a rebuilt
// index and the colors match `Highlighter`.
#[test]
fn index_after_edits_that_change_only_the_parent_equals_a_rebuilt_index() {
    let mut problems = Vec::new();
    for (before, from, to) in [
        ("x = 1;\nlet y = x;\n", "x = 1", "x + 1"),
        ("let a = b;\nb = 2;\n", "let a = b", "a(b)"),
        ("var a = 1;\nuse(a);\n", "var a = 1", "a = 1"),
        (
            "function f(a) { return a; }\nf(1);\n",
            "function f(a)",
            "f(a)",
        ),
        ("const f = (a) => a;\nf(1);\n", "(a) => a", "(a, a)"),
        ("let { a, b } = c;\nuse(a, b);\n", "let { a, b }", "[a, b]"),
        ("for (let i of xs) { use(i); }\n", "let i of xs", "i in xs"),
        (
            "try { a(); } catch (e) { use(e); }\n",
            "catch (e)",
            "finally",
        ),
        ("class A { m(x) { return x; } }\n", "m(x) {", "m = (x) => {"),
        ("a: { let b = 1; use(b); }\n", "a: {", "if (a) {"),
    ] {
        // Arrange: Parse the string before the edit.
        let mut document = document_of(before);
        let after = before.replacen(from, to, 1);
        assert_ne!(after, before);

        // Act: Update after the edit.
        document.update(after.clone());

        // Assert: It matches the rebuilt index, and the colors of the whole text match
        // `Highlighter`.
        if !document
            .indexes()
            .unwrap()
            .same_as(&document.rebuilt_indexes().unwrap())
        {
            problems.push(format!("index {before:?} -> {after:?}"));
        }
        let whole = 0..after.len();
        let expected = highlighter_spans(Language::JavaScript, &after);
        if let Some(found) = mismatch(&document.spans(whole.clone()), &expected, &after, &whole) {
            problems.push(format!("colors {before:?} -> {after:?}: {found}"));
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

// Summary: Even when an edit lands in the middle of a long single match and nothing is returned for
// the changed range, the index matches a rebuilt index if that match is not in the new tree.
#[test]
fn long_match_that_no_longer_exists_is_dropped_even_without_changed_ranges() {
    // Arrange: Build the index of a document with a long block, and the tree of a document of the
    // same length in which the `{` of the block became `(`.
    let config = config::layer_config(Language::JavaScript.grammar()).unwrap();
    let before = format!("{{\n{}}}\n", "x = 1;\n".repeat(200));
    let after = before.replacen('{', "(", 1);
    assert!(before.len() > 1024);
    let before_document = document_of(&before);
    let mut indexes = Indexes::build(
        config,
        before_document.tree().unwrap(),
        &before,
        config.name,
    );
    let after_document = document_of(&after);
    let after_tree = after_document.tree().unwrap();

    // Act: Update by passing an edit at a middle position in a form where the changed range is
    // empty (the trees before and after are the same).
    let middle = before.len() / 2;
    let point = tree_sitter::Point::new(0, 0);
    let edit = tree_sitter::InputEdit {
        start_byte: middle,
        old_end_byte: middle,
        new_end_byte: middle,
        start_position: point,
        old_end_position: point,
        new_end_position: point,
    };
    indexes.update(config, &edit, after_tree, after_tree, &after);

    // Assert: It matches the rebuilt index.
    assert!(indexes.same_as(&Indexes::build(config, after_tree, &after, config.name)));
}

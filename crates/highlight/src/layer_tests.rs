//! Tests that the `injection.combined` layers held by `Document` match layers rebuilt without the
//! previous layers, and how many times `spans` parses layers.

use super::*;
use crate::compare_tests::Random;
use crate::engine::{CombinedLayer, LAYER_PARSES};
use crate::index_tests::{SAMPLE, random_edit};

const STEPS: usize = 300;
const RESET_EVERY: usize = 25;
const MIN_COMPARED: usize = 50;
const VALID_STEPS: usize = 100;

fn document_of(language: Language, text: &str) -> Document {
    let mut document = Document::new(language);
    document.update(text.to_owned());
    document
}

/// A string made from the S-expression plus the range of each node.
fn outline(tree: &tree_sitter::Tree) -> String {
    fn walk(node: tree_sitter::Node<'_>, out: &mut String) {
        out.push_str(&format!(
            "({} {}..{}",
            node.kind(),
            node.start_byte(),
            node.end_byte()
        ));
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            walk(child, out);
        }
        out.push(')');
    }
    let mut out = tree.root_node().to_sexp();
    walk(tree.root_node(), &mut out);
    out
}

fn layer_mismatch(actual: &[CombinedLayer], expected: &[CombinedLayer]) -> Option<String> {
    if actual.len() != expected.len() {
        return Some(format!(
            "layer count {} / expected {}",
            actual.len(),
            expected.len()
        ));
    }
    for (actual, expected) in actual.iter().zip(expected) {
        if (actual.pattern, actual.config.name) != (expected.pattern, expected.config.name) {
            return Some(format!(
                "pattern and language {:?} / expected {:?}",
                (actual.pattern, actual.config.name),
                (expected.pattern, expected.config.name)
            ));
        }
        if actual.ranges != expected.ranges {
            return Some("the ranges differ".to_owned());
        }
        let has_error =
            actual.tree.root_node().has_error() || expected.tree.root_node().has_error();
        if !has_error && outline(&actual.tree) != outline(&expected.tree) {
            return Some("the trees differ".to_owned());
        }
    }
    None
}

// Summary: After a series of random edits, the ranges and trees of the combined layers held by
// `Document` match layers rebuilt without the previous tree.
#[test]
fn combined_layers_after_edits_equal_rebuilt_layers() {
    let mut problems = Vec::new();
    let mut kinds = std::collections::BTreeSet::new();
    let mut compared = 0;
    for seed in [
        0x2545_f491_4f6c_dd1d,
        0x9e37_79b9_7f4a_7c15,
        0x1234_5678_9abc_def1,
    ] {
        // Arrange: Parse the JavaScript sample.
        let mut random = Random(seed);
        let mut text = SAMPLE.to_owned();
        let mut document = document_of(Language::JavaScript, &text);
        for step in 0..STEPS {
            // Act: Every fixed number of steps go back to the sample, make a random edit, and
            // update.
            if step % RESET_EVERY == 0 {
                text = SAMPLE.to_owned();
                document.update(text.clone());
            }
            let before = text.clone();
            let kind = random_edit(&mut text, &mut random);
            if text == before {
                continue;
            }
            kinds.insert(kind);
            document.update(text.clone());

            // Assert: The layer count, patterns, languages, and ranges are equal, and the trees
            // have equal S-expressions and node ranges when there are no syntax errors.
            let rebuilt = document.rebuilt_combined_layers().unwrap();
            compared += usize::from(!rebuilt.is_empty());
            if let Some(found) = layer_mismatch(document.combined_layers().unwrap(), &rebuilt) {
                problems.push(format!("seed {seed:#x} step {step} ({kind}): {found}"));
            }
        }
    }
    assert!(
        problems.is_empty(),
        "{}\n{}",
        problems.len(),
        problems[..problems.len().min(12)].join("\n")
    );

    // Assert: All six kinds of edits appear, and the number of layer comparisons exceeds the lower
    // bound.
    assert_eq!(kinds.len(), 6);
    assert!(compared > MIN_COMPARED, "compared only {compared} times");
}

// Summary: Deleting all templates removes the layer, and changing the tag name to another language
// changes the layer's language.
#[test]
fn combined_layer_follows_the_tag_of_the_template() {
    // Arrange: Parse a document with one JSON tagged template, and confirm that the layer's
    // language is JSON.
    let with_json = "const a = json`{\"k\": 1}`;\n";
    let mut document = document_of(Language::JavaScript, with_json);
    let names = |document: &Document| -> Vec<&'static str> {
        document
            .combined_layers()
            .unwrap()
            .iter()
            .map(|layer| layer.config.name)
            .collect()
    };
    assert_eq!(names(&document), ["json"]);

    // Act: Change the tag name to YAML.
    document.update("const a = yaml`{\"k\": 1}`;\n".to_owned());

    // Assert: The layer's language becomes YAML, and the layer matches a layer rebuilt without the
    // previous tree.
    assert_eq!(names(&document), ["yaml"]);
    let rebuilt = document.rebuilt_combined_layers().unwrap();
    assert!(!rebuilt[0].tree.root_node().has_error());
    assert_eq!(
        layer_mismatch(document.combined_layers().unwrap(), &rebuilt),
        None
    );

    // Act: Delete all templates.
    document.update("const a = 1;\n".to_owned());

    // Assert: The layer is gone.
    assert_eq!(names(&document), Vec::<&str>::new());
}

// Summary: `spans` does not parse the combined layers of the root layer.
#[test]
fn spans_does_not_parse_the_combined_layers_of_the_root() {
    // Arrange: Parse a document with two JSON tagged templates, and confirm that there is one
    // layer.
    let text = "const a = json`{\"k\": 1}`;\nconst b = json`[2]`;\n";
    let document = document_of(Language::JavaScript, text);
    assert_eq!(document.combined_layers().unwrap().len(), 1);

    // Act: Take `spans` of the whole text, and count the increase in layer parses.
    let before = LAYER_PARSES.with(std::cell::Cell::get);
    let spans = document.spans(0..text.len());
    let parsed = LAYER_PARSES.with(std::cell::Cell::get) - before;

    // Assert: No layer was parsed, and `spans` is not empty.
    assert_eq!(parsed, 0);
    assert!(!spans.is_empty());
}

// Summary: `spans` parses embedding layers that are not `injection.combined`.
#[test]
fn spans_parses_the_layers_that_are_not_combined_layers_of_the_root() {
    // Arrange: Parse Markdown that contains a Rust code block.
    let text = "# t\n\n```rust\nfn a() {}\n```\n";
    let document = document_of(Language::Markdown, text);

    // Act: Take `spans` of the whole text, and count the increase in layer parses.
    let before = LAYER_PARSES.with(std::cell::Cell::get);
    document.spans(0..text.len());
    let parsed = LAYER_PARSES.with(std::cell::Cell::get) - before;

    // Assert: The embedding layer was parsed.
    assert!(parsed > 0);
}

// Summary: After a series of edits that cause no syntax errors, the layer trees held by `Document`
// match trees rebuilt without the previous tree, down to S-expressions and node ranges.
#[test]
fn combined_layer_trees_after_valid_edits_equal_rebuilt_trees() {
    let base = "const a = 1;\nconst b = json`{\"k\": [1, 22], \"s\": \"abc\"}`;\nconst c = 2;\n";
    let mut problems = Vec::new();
    let mut compared = 0;
    for seed in [0x2545_f491_4f6c_dd1d, 0x9e37_79b9_7f4a_7c15] {
        // Arrange: Parse a document with one JSON tagged template.
        let mut random = Random(seed);
        let mut text = base.to_owned();
        let mut document = document_of(Language::JavaScript, &text);
        for step in 0..VALID_STEPS {
            // Act: Make an edit that does not break the template's content, and update.
            if step % RESET_EVERY == 0 {
                text = base.to_owned();
                document.update(text.clone());
            }
            match random.below(4) {
                0 => insert_after(&mut text, "22", "7"),
                1 => insert_after(&mut text, "\"k\":", " "),
                2 => insert_after(&mut text, "\"ab", "z"),
                _ => insert_after(&mut text, "const a", "x"),
            }
            document.update(text.clone());

            // Assert: The layer trees have no syntax errors, and their S-expressions and node
            // ranges equal those of the rebuilt trees.
            let rebuilt = document.rebuilt_combined_layers().unwrap();
            if let Some(found) = layer_mismatch(document.combined_layers().unwrap(), &rebuilt) {
                problems.push(format!("seed {seed:#x} step {step}: {found}"));
            }
            compared += document
                .combined_layers()
                .unwrap()
                .iter()
                .chain(&rebuilt)
                .filter(|layer| !layer.tree.root_node().has_error())
                .count();
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
    assert_eq!(compared, 2 * 2 * VALID_STEPS);
}

fn insert_after(text: &mut String, anchor: &str, inserted: &str) {
    let at = text.find(anchor).unwrap() + anchor.len();
    text.insert_str(at, inserted);
}

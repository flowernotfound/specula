use std::collections::HashMap;

use pulldown_cmark::{Event, Options, Parser, Tag};

#[derive(Default)]
pub(crate) struct Footnotes {
    numbers: HashMap<String, usize>,
}

impl Footnotes {
    pub(crate) fn scan(text: &str, options: Options) -> Footnotes {
        if may_contain_footnotes(text) {
            Self::collect(text, options)
        } else {
            Footnotes::default()
        }
    }

    fn collect(text: &str, options: Options) -> Footnotes {
        let mut footnotes = Footnotes::default();
        let mut unreferenced = Vec::new();
        for event in Parser::new_ext(text, options) {
            match event {
                Event::FootnoteReference(label) => footnotes.assign(&label),
                Event::Start(Tag::FootnoteDefinition(label)) => unreferenced.push(label),
                _ => {}
            }
        }
        for label in unreferenced {
            footnotes.assign(&label);
        }
        footnotes
    }

    fn assign(&mut self, label: &str) {
        let next = self.numbers.len() + 1;
        self.numbers.entry(label.to_owned()).or_insert(next);
    }

    pub(crate) fn number(&self, label: &str) -> Option<usize> {
        self.numbers.get(label).copied()
    }
}

/// A reference has `[^` and a definition has `[^label]:`, so a document missing either has no
/// footnotes.
fn may_contain_footnotes(text: &str) -> bool {
    text.contains("[^") && text.contains("]:")
}

pub(crate) fn anchor(label: &str) -> String {
    format!("user-content-fn-{label}")
}

#[cfg(test)]
mod tests {
    use super::*;

    const OPTIONS: Options = Options::ENABLE_FOOTNOTES;

    // Summary: A document without `[^` or `]:` gets no footnote numbers even when examined without
    // the shortcut.
    #[test]
    fn documents_skipped_by_the_guard_have_no_footnotes() {
        // Arrange: A document with only `[^`, one with only `]:`, and one with neither.
        let texts = ["a[^x] b\n", "[a]: https://x.test\n\nb\n", "plain\n"];

        for text in texts {
            // Act: Examine each without going through the guard, and also read the guard's verdict.
            let footnotes = Footnotes::collect(text, OPTIONS);

            // Assert: There are no numbers, and the guard decides to skip.
            assert!(footnotes.numbers.is_empty(), "{text:?}");
            assert!(!may_contain_footnotes(text), "{text:?}");
        }
    }

    // Summary: A document with both a reference and a definition passes the guard and gets numbers.
    #[test]
    fn documents_with_a_definition_are_scanned() {
        // Act: Examine a document that has a reference and a definition.
        let footnotes = Footnotes::scan("a[^x]\n\n[^x]: note\n", OPTIONS);

        // Assert: `x` becomes number 1.
        assert_eq!(footnotes.number("x"), Some(1));
    }
}

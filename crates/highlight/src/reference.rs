//! A reference implementation that parses a whole document with
//! `tree_sitter_highlight::Highlighter`; it is the counterpart for comparing `Document` results.

use std::sync::OnceLock;

use tree_sitter::{Language as TsLanguage, QueryError};
use tree_sitter_highlight::{Highlight, HighlightConfiguration, HighlightEvent, Highlighter};

use crate::config::{ALL_GRAMMARS, GRAMMAR_COUNT, Grammar, sources};
use crate::style::{self, Style};
use crate::{Language, MAX_HIGHLIGHT_BYTES, Span};

static CONFIGS: [OnceLock<Option<HighlightConfiguration>>; GRAMMAR_COUNT] =
    [const { OnceLock::new() }; GRAMMAR_COUNT];

fn config(grammar: Grammar) -> Option<&'static HighlightConfiguration> {
    CONFIGS[grammar as usize]
        .get_or_init(|| {
            build(grammar)
                .inspect_err(|error| {
                    log::error!(
                        "failed to build the highlight configuration for {grammar:?}: {error}"
                    )
                })
                .ok()
        })
        .as_ref()
}

fn names() -> Vec<&'static str> {
    style::NAMES.iter().map(|(name, _)| *name).collect()
}

fn style_of(highlight: Highlight) -> Style {
    style::NAMES[highlight.0].1
}

fn make(
    language: impl Into<TsLanguage>,
    name: &str,
    highlights: &str,
    injections: &str,
    locals: &str,
) -> Result<HighlightConfiguration, QueryError> {
    let mut config =
        HighlightConfiguration::new(language.into(), name, highlights, injections, locals)?;
    config.configure(&names());
    Ok(config)
}

fn build(grammar: Grammar) -> Result<HighlightConfiguration, QueryError> {
    let sources = sources(grammar);
    make(
        sources.language,
        sources.name,
        &sources.highlights,
        &sources.injections,
        sources.locals,
    )
}

pub(crate) fn highlighter_spans(language: Language, text: &str) -> Vec<Span> {
    if text.len() > MAX_HIGHLIGHT_BYTES {
        return Vec::new();
    }
    let mut highlighter = Highlighter::new();
    let Some(config) = config(language.grammar()) else {
        return Vec::new();
    };
    let Ok(events) = highlighter.highlight(config, text.as_bytes(), None, None, |name| {
        Grammar::from_injection_name(name).and_then(self::config)
    }) else {
        return Vec::new();
    };
    let mut spans = Vec::new();
    let mut stack: Vec<Style> = Vec::new();
    for event in events {
        let Ok(event) = event else {
            return Vec::new();
        };
        match event {
            HighlightEvent::HighlightStart(highlight) => {
                stack.push(style_of(highlight));
            }
            HighlightEvent::HighlightEnd => {
                stack.pop();
            }
            HighlightEvent::Source { start, end } => {
                if let (Some(style), true) = (stack.last(), start < end) {
                    spans.push(Span {
                        range: start..end,
                        style: *style,
                    });
                }
            }
        }
    }
    spans
}

#[cfg(test)]
mod tests {
    use super::*;

    // Summary: A language whose configuration cannot be built returns an error and does not panic.
    #[test]
    fn invalid_query_is_an_error_not_a_panic() {
        // Act: Build the configuration with a highlights query that does not fit the grammar.
        let result = make(
            tree_sitter_json::LANGUAGE,
            "json",
            "(no_such_node) @x",
            "",
            "",
        );

        // Assert: An error is returned.
        assert!(result.is_err());
    }

    // Summary: The reference implementation's configuration store has an index for every language
    // and can build a configuration for each language.
    #[test]
    fn every_grammar_has_a_reference_config() {
        // Act & Assert: The configurations can be built, and the number of entries in the store
        // equals the number of languages.
        for &grammar in ALL_GRAMMARS {
            assert!(config(grammar).is_some(), "{grammar:?}");
        }
        assert_eq!(CONFIGS.len(), ALL_GRAMMARS.len());
    }
}

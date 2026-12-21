use std::borrow::Cow;
use std::sync::OnceLock;

use tree_sitter::{Language, Query, QueryError};

use crate::style::{self, Style};

macro_rules! grammars {
    ($($name:ident),* $(,)?) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub(crate) enum Grammar {
            $($name),*
        }

        pub(crate) const ALL_GRAMMARS: &[Grammar] = &[$(Grammar::$name),*];
    };
}

grammars!(
    Rust,
    TypeScript,
    Tsx,
    JavaScript,
    Python,
    Go,
    Markdown,
    MarkdownInline,
    Json,
    Yaml,
    Toml,
);

pub(crate) const GRAMMAR_COUNT: usize = ALL_GRAMMARS.len();

impl Grammar {
    pub(crate) fn from_injection_name(name: &str) -> Option<Grammar> {
        Some(match name {
            "rust" | "rs" => Grammar::Rust,
            "typescript" | "ts" => Grammar::TypeScript,
            "tsx" => Grammar::Tsx,
            "javascript" | "js" | "jsx" => Grammar::JavaScript,
            "python" | "py" => Grammar::Python,
            "go" => Grammar::Go,
            "markdown" | "md" => Grammar::Markdown,
            "markdown_inline" => Grammar::MarkdownInline,
            "json" => Grammar::Json,
            "yaml" | "yml" => Grammar::Yaml,
            "toml" => Grammar::Toml,
            _ => return None,
        })
    }
}

static LAYER_CONFIGS: [OnceLock<Option<LayerConfig>>; GRAMMAR_COUNT] =
    [const { OnceLock::new() }; GRAMMAR_COUNT];

/// A language whose configuration could not be built returns `None`, and the error is logged.
pub(crate) fn layer_config(grammar: Grammar) -> Option<&'static LayerConfig> {
    LAYER_CONFIGS[grammar as usize]
        .get_or_init(|| {
            LayerConfig::new(sources(grammar))
                .inspect_err(|error| {
                    log::error!(
                        "failed to build the highlight configuration for {grammar:?}: {error}"
                    )
                })
                .ok()
        })
        .as_ref()
}

/// Per-language configuration used by range-limited parsing (`engine`). It has query concatenation,
/// separation of `injection.combined` patterns, and capture-to-color mapping already done, and
/// exposes what `engine` reads.
pub(crate) struct LayerConfig {
    pub language: Language,
    pub name: &'static str,
    /// One query made by concatenating the injection, locals, and highlights queries in that order.
    pub query: Query,
    /// A query of only the `injection.combined` patterns; those patterns are disabled in `query`.
    pub combined_injections_query: Option<Query>,
    pub locals_pattern_index: usize,
    pub highlights_pattern_index: usize,
    /// The color for each capture index; a capture that does not map to a Style is `None`.
    pub styles: Vec<Option<Style>>,
    pub non_local_variable_patterns: Vec<bool>,
    pub injection_content: Option<u32>,
    pub injection_language: Option<u32>,
    pub local_scope: Option<u32>,
    pub local_def: Option<u32>,
    pub local_def_value: Option<u32>,
    pub local_ref: Option<u32>,
    /// The locals query run over the whole document to build the index; its reference captures are
    /// disabled. `None` for a language whose locals do not use references (a definition before the
    /// range does not affect colors inside the range).
    pub locals_index: Option<LocalsIndexQuery>,
}

pub(crate) struct LocalsIndexQuery {
    pub query: Query,
    pub scope: Option<u32>,
    pub definition: Option<u32>,
    pub definition_value: Option<u32>,
}

impl LayerConfig {
    fn new(sources: Sources) -> Result<LayerConfig, QueryError> {
        let Sources {
            language,
            name,
            highlights,
            injections,
            locals,
        } = sources;
        let locals_query_offset = injections.len();
        let highlights_query_offset = injections.len() + locals.len();
        let source = format!("{injections}{locals}{highlights}");
        let mut query = Query::new(&language, &source)?;
        let mut locals_pattern_index = 0;
        let mut highlights_pattern_index = 0;
        for index in 0..query.pattern_count() {
            let offset = query.start_byte_for_pattern(index);
            if offset < highlights_query_offset {
                highlights_pattern_index += 1;
            }
            if offset < locals_query_offset {
                locals_pattern_index += 1;
            }
        }

        let mut combined = Query::new(&language, &injections)?;
        let mut has_combined = false;
        for index in 0..locals_pattern_index {
            let is_combined = query
                .property_settings(index)
                .iter()
                .any(|setting| &*setting.key == "injection.combined");
            if is_combined {
                has_combined = true;
                query.disable_pattern(index);
            } else {
                combined.disable_pattern(index);
            }
        }

        let non_local_variable_patterns = (0..query.pattern_count())
            .map(|index| {
                query
                    .property_predicates(index)
                    .iter()
                    .any(|(property, positive)| !*positive && property.key.as_ref() == "local")
            })
            .collect();

        let locals_index = if locals.is_empty() {
            None
        } else {
            let mut index_query = Query::new(&language, locals)?;
            index_query.disable_capture("local.reference");
            let index = |wanted: &str| {
                index_query
                    .capture_names()
                    .iter()
                    .position(|name| *name == wanted)
                    .map(|index| index as u32)
            };
            Some(LocalsIndexQuery {
                scope: index("local.scope"),
                definition: index("local.definition"),
                definition_value: index("local.definition-value"),
                query: index_query,
            })
        };
        let capture_index = |wanted: &str| {
            query
                .capture_names()
                .iter()
                .position(|name| *name == wanted)
                .map(|index| index as u32)
        };
        let styles = query
            .capture_names()
            .iter()
            .map(|capture| style_of_capture(capture))
            .collect();
        Ok(LayerConfig {
            injection_content: capture_index("injection.content"),
            injection_language: capture_index("injection.language"),
            local_scope: capture_index("local.scope"),
            local_def: capture_index("local.definition"),
            local_def_value: capture_index("local.definition-value"),
            local_ref: capture_index("local.reference"),
            locals_index: locals_index.filter(|_| capture_index("local.reference").is_some()),
            language,
            name,
            combined_injections_query: has_combined.then_some(combined),
            locals_pattern_index,
            highlights_pattern_index,
            styles,
            non_local_variable_patterns,
            query,
        })
    }
}

/// As `HighlightConfiguration::configure` does, picks the Style with the longest name that contains
/// all the parts of the capture name.
fn style_of_capture(capture: &str) -> Option<Style> {
    let parts: Vec<&str> = capture.split('.').collect();
    let mut best = None;
    let mut best_len = 0;
    for &(name, style) in style::NAMES {
        let len = name.split('.').count();
        if len > best_len && name.split('.').all(|part| parts.contains(&part)) {
            best = Some(style);
            best_len = len;
        }
    }
    best
}

const MARKDOWN_INLINE_INJECTION: &str =
    "((inline) @injection.content\n  (#set! injection.language \"markdown_inline\"))";
const MARKDOWN_INLINE_INJECTION_WITH_CHILDREN: &str = "((inline) @injection.content\n  (#set! injection.language \"markdown_inline\")\n  (#set! injection.include-children))";

const MARKDOWN_FENCED_BLOCK_LITERAL: &str = "  (fenced_code_block)\n";

/// When `text.literal` applies to a whole fenced code block, the places where the inner language
/// adds no color (spaces, newlines, the info string) become Code.
pub(crate) fn markdown_highlights() -> String {
    tree_sitter_md::HIGHLIGHT_QUERY_BLOCK.replace(MARKDOWN_FENCED_BLOCK_LITERAL, "")
}

const MARKDOWN_FENCED_INJECTION: &str = "(code_fence_content) @injection.content)";
const MARKDOWN_FENCED_INJECTION_WITH_CHILDREN: &str =
    "(code_fence_content) @injection.content\n  (#set! injection.include-children))";

/// The bundled injection query has no `injection.include-children`, so ranges that have child nodes
/// fall out of the injection. As a result, most of the Markdown inline content and fenced code
/// blocks get no color.
pub(crate) fn markdown_injections() -> String {
    tree_sitter_md::INJECTION_QUERY_BLOCK
        .replace(
            MARKDOWN_INLINE_INJECTION,
            MARKDOWN_INLINE_INJECTION_WITH_CHILDREN,
        )
        .replace(
            MARKDOWN_FENCED_INJECTION,
            MARKDOWN_FENCED_INJECTION_WITH_CHILDREN,
        )
}

/// The tree-sitter grammar and query strings for each language.
pub(crate) struct Sources {
    pub(crate) language: Language,
    pub(crate) name: &'static str,
    pub(crate) highlights: Cow<'static, str>,
    pub(crate) injections: Cow<'static, str>,
    pub(crate) locals: &'static str,
}

pub(crate) fn sources(grammar: Grammar) -> Sources {
    fn source_of(
        language: impl Into<Language>,
        name: &'static str,
        highlights: &'static str,
        injections: &'static str,
        locals: &'static str,
    ) -> Sources {
        Sources {
            language: language.into(),
            name,
            highlights: Cow::Borrowed(highlights),
            injections: Cow::Borrowed(injections),
            locals,
        }
    }
    match grammar {
        Grammar::Rust => source_of(
            tree_sitter_rust::LANGUAGE,
            "rust",
            tree_sitter_rust::HIGHLIGHTS_QUERY,
            tree_sitter_rust::INJECTIONS_QUERY,
            "",
        ),
        Grammar::TypeScript => Sources {
            highlights: Cow::Owned(typescript_highlights(false)),
            ..source_of(
                tree_sitter_typescript::LANGUAGE_TYPESCRIPT,
                "typescript",
                "",
                "",
                tree_sitter_typescript::LOCALS_QUERY,
            )
        },
        Grammar::Tsx => Sources {
            highlights: Cow::Owned(typescript_highlights(true)),
            ..source_of(
                tree_sitter_typescript::LANGUAGE_TSX,
                "tsx",
                "",
                "",
                tree_sitter_typescript::LOCALS_QUERY,
            )
        },
        Grammar::JavaScript => Sources {
            highlights: Cow::Owned(javascript_highlights(true)),
            ..source_of(
                tree_sitter_javascript::LANGUAGE,
                "javascript",
                "",
                tree_sitter_javascript::INJECTIONS_QUERY,
                tree_sitter_javascript::LOCALS_QUERY,
            )
        },
        Grammar::Python => source_of(
            tree_sitter_python::LANGUAGE,
            "python",
            tree_sitter_python::HIGHLIGHTS_QUERY,
            "",
            "",
        ),
        Grammar::Go => source_of(
            tree_sitter_go::LANGUAGE,
            "go",
            tree_sitter_go::HIGHLIGHTS_QUERY,
            "",
            "",
        ),
        Grammar::Markdown => Sources {
            highlights: Cow::Owned(markdown_highlights()),
            injections: Cow::Owned(markdown_injections()),
            ..source_of(tree_sitter_md::LANGUAGE, "markdown", "", "", "")
        },
        Grammar::MarkdownInline => source_of(
            tree_sitter_md::INLINE_LANGUAGE,
            "markdown_inline",
            tree_sitter_md::HIGHLIGHT_QUERY_INLINE,
            tree_sitter_md::INJECTION_QUERY_INLINE,
            "",
        ),
        Grammar::Json => source_of(
            tree_sitter_json::LANGUAGE,
            "json",
            tree_sitter_json::HIGHLIGHTS_QUERY,
            "",
            "",
        ),
        Grammar::Yaml => source_of(
            tree_sitter_yaml::LANGUAGE,
            "yaml",
            tree_sitter_yaml::HIGHLIGHTS_QUERY,
            "",
            "",
        ),
        Grammar::Toml => source_of(
            tree_sitter_toml_ng::LANGUAGE,
            "toml",
            tree_sitter_toml_ng::HIGHLIGHTS_QUERY,
            "",
            "",
        ),
    }
}

/// The bundled TypeScript query is a diff against JavaScript, so the JavaScript query is
/// concatenated first.
fn typescript_highlights(jsx: bool) -> String {
    format!(
        "{}\n{}",
        javascript_highlights(jsx),
        tree_sitter_typescript::HIGHLIGHTS_QUERY
    )
}

fn javascript_highlights(jsx: bool) -> String {
    let mut query = tree_sitter_javascript::HIGHLIGHT_QUERY.to_owned();
    if jsx {
        query.push('\n');
        query.push_str(tree_sitter_javascript::JSX_HIGHLIGHT_QUERY);
    }
    query
}

#[cfg(test)]
mod tests {
    use super::*;

    fn is_recognized(capture: &str) -> bool {
        let parts: Vec<&str> = capture.split('.').collect();
        style::NAMES
            .iter()
            .any(|(name, _)| name.split('.').all(|part| parts.contains(&part)))
    }

    // Summary: Every capture name in the bundled queries maps to a Style.
    #[test]
    fn every_capture_in_bundled_queries_has_a_style() {
        for &grammar in ALL_GRAMMARS {
            // Act: Build the configuration the implementation uses and collect the capture names of
            // the queries. The `glimmer` in the JavaScript injection query is for injection and
            // does not map to a Style.
            let config = layer_config(grammar).unwrap();
            let unmapped: Vec<&str> = config
                .query
                .capture_names()
                .iter()
                .copied()
                .filter(|capture| {
                    *capture != "none"
                        && !capture.starts_with("injection.")
                        && !capture.starts_with("local.")
                        && !capture.starts_with('_')
                        && *capture != "glimmer"
                        && !is_recognized(capture)
                })
                .collect();

            // Assert: There are no unmapped names.
            assert!(unmapped.is_empty(), "{grammar:?}: {unmapped:?}");
        }
    }

    // Summary: The Markdown injection query gets `injection.include-children` for inline content
    // and fenced content.
    #[test]
    fn markdown_injections_include_children() {
        // Act: Build the fixed query.
        let query = markdown_injections();

        // Assert: It is added in two places, inline and fence, and the original query has none.
        assert_eq!(query.matches("injection.include-children").count(), 2);
        assert_eq!(
            tree_sitter_md::INJECTION_QUERY_BLOCK
                .matches("injection.include-children")
                .count(),
            0
        );
    }

    // Summary: The Markdown highlights query does not have `text.literal` on the whole fenced code
    // block.
    #[test]
    fn markdown_highlights_do_not_color_whole_fenced_block() {
        // Act: Build the fixed query.
        let fixed = markdown_highlights();

        // Assert: The original query has `(fenced_code_block)` and the fixed query does not.
        assert!(tree_sitter_md::HIGHLIGHT_QUERY_BLOCK.contains("(fenced_code_block)\n"));
        assert!(!fixed.contains("(fenced_code_block)\n"));
    }

    // Summary: The configuration store has an index for every language and can build a
    // configuration for each language.
    #[test]
    fn every_grammar_has_a_slot_and_a_config() {
        // Act & Assert: The indexes do not overlap and fit in the store, and the configurations can
        // be built.
        for (position, &grammar) in ALL_GRAMMARS.iter().enumerate() {
            assert_eq!(grammar as usize, position);
            assert!(layer_config(grammar).is_some(), "{grammar:?}");
        }
        assert_eq!(LAYER_CONFIGS.len(), ALL_GRAMMARS.len());
    }
}

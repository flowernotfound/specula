//! A crate that builds color ranges (`Span`) from text with tree-sitter.

#[cfg(test)]
mod compare_tests;
mod config;
mod document;
mod engine;
mod index;
#[cfg(test)]
mod index_tests;
#[cfg(test)]
mod layer_tests;
#[cfg(test)]
mod measure_tests;
#[cfg(test)]
mod reference;
mod style;

use std::ops::Range;
use std::path::Path;

pub use document::Document;
pub use style::Style;

use config::Grammar;

pub const MAX_HIGHLIGHT_BYTES: usize = 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Language {
    Rust,
    TypeScript,
    Tsx,
    JavaScript,
    Python,
    Go,
    Markdown,
    Json,
    Yaml,
    Toml,
}

impl Language {
    pub fn from_path(path: &Path) -> Option<Language> {
        let extension = path.extension()?.to_str()?.to_ascii_lowercase();
        Language::from_extension(&extension)
    }

    /// Looked up from the language name in a code block's info string; case-insensitive.
    pub fn from_name(name: &str) -> Option<Language> {
        let name = name.to_ascii_lowercase();
        Some(match name.as_str() {
            "rust" => Language::Rust,
            "typescript" => Language::TypeScript,
            "javascript" => Language::JavaScript,
            "python" => Language::Python,
            "golang" => Language::Go,
            "jsonc" => Language::Json,
            _ => return Language::from_extension(&name),
        })
    }

    fn from_extension(extension: &str) -> Option<Language> {
        Some(match extension {
            "rs" => Language::Rust,
            "ts" => Language::TypeScript,
            "tsx" => Language::Tsx,
            "js" | "mjs" | "cjs" | "jsx" => Language::JavaScript,
            "py" => Language::Python,
            "go" => Language::Go,
            "md" | "markdown" => Language::Markdown,
            "json" => Language::Json,
            "yaml" | "yml" => Language::Yaml,
            "toml" => Language::Toml,
            _ => return None,
        })
    }

    fn grammar(self) -> Grammar {
        match self {
            Language::Rust => Grammar::Rust,
            Language::TypeScript => Grammar::TypeScript,
            Language::Tsx => Grammar::Tsx,
            Language::JavaScript => Grammar::JavaScript,
            Language::Python => Grammar::Python,
            Language::Go => Grammar::Go,
            Language::Markdown => Grammar::Markdown,
            Language::Json => Grammar::Json,
            Language::Yaml => Grammar::Yaml,
            Language::Toml => Grammar::Toml,
        }
    }
}

/// `range` is a byte position in the text given to `Document`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Span {
    pub range: Range<usize>,
    pub style: Style,
}

pub trait Ranged {
    fn range(&self) -> &Range<usize>;
    fn range_mut(&mut self) -> &mut Range<usize>;
}

impl Ranged for Span {
    fn range(&self) -> &Range<usize> {
        &self.range
    }

    fn range_mut(&mut self) -> &mut Range<usize> {
        &mut self.range
    }
}

impl Ranged for Range<usize> {
    fn range(&self) -> &Range<usize> {
        self
    }

    fn range_mut(&mut self) -> &mut Range<usize> {
        self
    }
}

/// Fits the ranges in `items` to `edits` (the range to replace and the new length). `edits` are in
/// ascending order without overlaps, and their ranges are written in bytes before replacement. A
/// range inside a replacement is cut, a range that wraps a replacement is stretched, and a range
/// that becomes empty is removed.
pub fn shift_spans<T: Ranged>(items: &mut Vec<T>, edits: &[(Range<usize>, usize)]) {
    let Some((first_edit, _)) = edits.first() else {
        return;
    };
    let first = items.partition_point(|item| item.range().end <= first_edit.start);
    let mut deltas = vec![0isize];
    for (range, new_len) in edits {
        let last = deltas[deltas.len() - 1];
        deltas.push(last + *new_len as isize - range.len() as isize);
    }
    let map_start = |position: usize| {
        let before = edits.partition_point(|(range, _)| range.end <= position);
        match edits.get(before) {
            Some((range, new_len)) if range.start <= position => {
                range.start.wrapping_add_signed(deltas[before]) + new_len
            }
            _ => position.wrapping_add_signed(deltas[before]),
        }
    };
    let map_end = |position: usize| {
        let before =
            edits.partition_point(|(range, _)| range.end <= position && range.start < position);
        match edits.get(before) {
            Some((range, _)) if range.start < position => {
                range.start.wrapping_add_signed(deltas[before])
            }
            _ => position.wrapping_add_signed(deltas[before]),
        }
    };
    let mut emptied = false;
    for item in &mut items[first..] {
        let range = item.range_mut();
        *range = map_start(range.start)..map_end(range.end);
        emptied |= range.start >= range.end;
    }
    if emptied {
        let mut index = 0;
        items.retain(|item| {
            let keep = index < first || item.range().start < item.range().end;
            index += 1;
            keep
        });
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn highlight(language: Language, text: &str) -> Vec<Span> {
        let mut document = Document::new(language);
        document.update(text.to_owned());
        document.spans(0..text.len())
    }

    fn tokens(language: Language, text: &str) -> Vec<(&str, Style)> {
        highlight(language, text)
            .into_iter()
            .map(|span| (&text[span.range], span.style))
            .collect()
    }

    fn assert_has(language: Language, text: &str, expected: &[(&str, Style)]) {
        let actual = tokens(language, text);
        for pair in expected {
            assert!(actual.contains(pair), "{pair:?} is missing: {actual:?}");
        }
    }

    // Summary: The Rust sample returns all the expected pairs of range and Style.
    #[test]
    fn rust_example_is_highlighted() {
        // Act & Assert: Comments, keywords, functions, types, strings, and numbers are returned in
        // that order.
        assert_eq!(
            tokens(
                Language::Rust,
                "// hi\nfn main() { let x: u32 = 1; println!(\"{}\", x); }\n"
            ),
            [
                ("// hi", Style::Comment),
                ("fn", Style::Keyword),
                ("main", Style::Function),
                ("(", Style::Punctuation),
                (")", Style::Punctuation),
                ("{", Style::Punctuation),
                ("let", Style::Keyword),
                (":", Style::Punctuation),
                ("u32", Style::Type),
                ("1", Style::Constant),
                (";", Style::Punctuation),
                ("println", Style::Function),
                ("!", Style::Function),
                ("(", Style::Punctuation),
                ("\"{}\"", Style::String),
                (",", Style::Punctuation),
                (")", Style::Punctuation),
                (";", Style::Punctuation),
                ("}", Style::Punctuation),
            ]
        );
    }

    // Summary: TypeScript gets colors on functions, strings, and operators that come from
    // JavaScript, in addition to its own types.
    #[test]
    fn typescript_uses_javascript_queries() {
        // Act & Assert: TypeScript's own types and the keywords, functions, operators, and strings
        // from JavaScript are returned.
        assert_has(
            Language::TypeScript,
            "interface A { x: number }\nconst f = (a: A): string => `v${a.x}`;\n",
            &[
                ("interface", Style::Keyword),
                ("A", Style::Type),
                ("number", Style::Type),
                ("const", Style::Keyword),
                ("f", Style::Function),
                ("=>", Style::Operator),
                ("`v", Style::String),
                ("x", Style::Property),
            ],
        );
    }

    // Summary: TSX and JavaScript get colors on JSX tags and attributes too.
    #[test]
    fn jsx_tags_and_attributes_are_highlighted() {
        // Act & Assert: In both TSX and JavaScript, tags, attributes, and strings are returned.
        let expected = [
            ("div", Style::Keyword),
            ("className", Style::Property),
            ("\"a\"", Style::String),
        ];
        assert_has(
            Language::Tsx,
            "const C = (p: string) => <div className=\"a\">{p}</div>;\n",
            &[expected.as_slice(), &[("string", Style::Type)]].concat(),
        );
        assert_has(
            Language::JavaScript,
            "const C = (p) => <div className=\"a\">{p}</div>;\n",
            &expected,
        );
    }

    // Summary: The JavaScript sample returns keywords, functions, variables, operators, numbers,
    // and comments.
    #[test]
    fn javascript_example_is_highlighted() {
        // Act & Assert: The pairs of Style are returned.
        assert_has(
            Language::JavaScript,
            "function f(a){ return a + 1 } // c\n",
            &[
                ("function", Style::Keyword),
                ("f", Style::Function),
                ("return", Style::Keyword),
                ("a", Style::Variable),
                ("+", Style::Operator),
                ("1", Style::Number),
                ("// c", Style::Comment),
            ],
        );
    }

    // Summary: The Python sample returns keywords, functions, strings, numbers, and comments.
    #[test]
    fn python_example_is_highlighted() {
        // Act & Assert: The pairs of Style are returned.
        assert_has(
            Language::Python,
            "def f(x):\n    \"\"\"doc\"\"\"\n    return x + 1  # c\n",
            &[
                ("def", Style::Keyword),
                ("f", Style::Function),
                ("\"\"\"doc\"\"\"", Style::String),
                ("return", Style::Keyword),
                ("1", Style::Number),
                ("# c", Style::Comment),
            ],
        );
    }

    // Summary: The Go sample returns keywords, operators, numbers, strings, and comments.
    #[test]
    fn go_example_is_highlighted() {
        // Act & Assert: The pairs of Style are returned.
        assert_has(
            Language::Go,
            "package main\n// c\nfunc main() { x := 1; s := \"a\" }\n",
            &[
                ("package", Style::Keyword),
                ("func", Style::Keyword),
                ("// c", Style::Comment),
                (":=", Style::Operator),
                ("1", Style::Number),
                ("\"a\"", Style::String),
            ],
        );
    }

    // Summary: The JSON sample returns strings, numbers, booleans, and null.
    #[test]
    fn json_example_is_highlighted() {
        // Act & Assert: The pairs of Style are returned.
        assert_has(
            Language::Json,
            "{\"a\": [1, true, null, \"s\"]}\n",
            &[
                ("1", Style::Number),
                ("true", Style::Constant),
                ("null", Style::Constant),
                ("\"s\"", Style::String),
            ],
        );
    }

    // Summary: The YAML sample returns keys, numbers, strings, and comments.
    #[test]
    fn yaml_example_is_highlighted() {
        // Act & Assert: The pairs of Style are returned.
        assert_has(
            Language::Yaml,
            "a: 1\nb:\n  - \"y\"\n# c\n",
            &[
                ("a", Style::Property),
                ("1", Style::Number),
                ("\"y\"", Style::String),
                ("# c", Style::Comment),
            ],
        );
    }

    // Summary: The TOML sample returns table names, strings, numbers, and comments.
    #[test]
    fn toml_example_is_highlighted() {
        // Act & Assert: The pairs of Style are returned.
        assert_has(
            Language::Toml,
            "# c\n[pkg]\nname = \"x\"\nn = 1\n",
            &[
                ("# c", Style::Comment),
                ("pkg", Style::Type),
                ("\"x\"", Style::String),
                ("1", Style::Number),
            ],
        );
    }

    // Summary: Markdown headings, inline emphasis and code, and links get colors.
    #[test]
    fn markdown_inline_elements_are_highlighted() {
        // Act & Assert: The Styles of headings, emphasis, bold, code, and links are returned.
        assert_has(
            Language::Markdown,
            "# Title\n\nSome *em* and **st** and `code` and [l](http://a).\n",
            &[
                ("Title", Style::Heading),
                ("em", Style::Emphasis),
                ("st", Style::Strong),
                ("code", Style::Code),
                ("l", Style::Link),
                ("http://a", Style::Link),
            ],
        );
    }

    // Summary: Inside a Markdown fence the info string's language colors apply, and the ``` of the
    // fence becomes Punctuation.
    #[test]
    fn markdown_fenced_code_uses_the_language_of_the_info_string() {
        // Act & Assert: Only the fence and the Rust content are returned, and the whitespace inside
        // and the info string have no Span.
        assert_eq!(
            tokens(Language::Markdown, "```rust\nfn main() {}\n```\n"),
            [
                ("```", Style::Punctuation),
                ("fn", Style::Keyword),
                ("main", Style::Function),
                ("(", Style::Punctuation),
                (")", Style::Punctuation),
                ("{", Style::Punctuation),
                ("}", Style::Punctuation),
                ("```", Style::Punctuation),
            ]
        );
    }

    // Summary: A fence of an unknown language gets color on the fence only.
    #[test]
    fn markdown_fenced_code_of_unknown_language_is_plain() {
        // Act & Assert: There is no Span for the content, and only the fence is returned.
        assert_eq!(
            tokens(Language::Markdown, "```nope\nfn main() {}\n```\n"),
            [("```", Style::Punctuation), ("```", Style::Punctuation),]
        );
    }

    // Summary: Aliases of fence language names each get the color of their language.
    #[test]
    fn markdown_fence_language_aliases_are_recognized() {
        // Arrange: Build pairs of an alias and content that gets colors in that language only.
        let cases = [
            ("rs", "fn a() {}", ("fn", Style::Keyword)),
            (
                "typescript",
                "const a: number = 1;",
                ("number", Style::Type),
            ),
            ("ts", "const a: number = 1;", ("number", Style::Type)),
            ("tsx", "const a = <b/>;", ("b", Style::Keyword)),
            (
                "javascript",
                "function a() {}",
                ("function", Style::Keyword),
            ),
            ("js", "function a() {}", ("function", Style::Keyword)),
            ("jsx", "function a() {}", ("function", Style::Keyword)),
            ("python", "def a(): pass", ("def", Style::Keyword)),
            ("py", "def a(): pass", ("def", Style::Keyword)),
            ("go", "func a() {}", ("func", Style::Keyword)),
            ("json", "[1]", ("1", Style::Number)),
            ("yaml", "a: 1", ("1", Style::Number)),
            ("yml", "a: 1", ("1", Style::Number)),
            ("toml", "a = 1", ("1", Style::Number)),
            ("markdown", "# T", ("T", Style::Heading)),
            ("md", "# T", ("T", Style::Heading)),
        ];
        for (name, body, expected) in cases {
            // Act: Parse Markdown that contains a fence with that name.
            let text = format!("```{name}\n{body}\n```\n");
            let actual = tokens(Language::Markdown, &text);

            // Assert: The pairs of Style for the content are returned.
            assert!(actual.contains(&expected), "{name}: {actual:?}");
        }
    }

    // Summary: The Spans of Rust, Python, Markdown, and TSX are in ascending order without overlaps
    // and cut at character boundaries.
    #[test]
    fn spans_are_ordered_non_overlapping_and_on_char_boundaries() {
        // Arrange: Build per-language samples that contain Japanese text.
        let samples = [
            (Language::Rust, "// 日本語\nfn 関数() { let s = \"あ\"; }\n"),
            (Language::Python, "# 日本語\ns = \"あ\"\n"),
            (
                Language::Markdown,
                "# 見出し *強調*\n\n```rust\nfn a() {}\n```\n",
            ),
            (Language::Tsx, "const a = <b c=\"あ\">{d}</b>;\n"),
        ];
        for (language, text) in samples {
            // Act: Parse it.
            let spans = highlight(language, text);

            // Assert: There are Spans, in ascending order without overlaps, cut at character
            // boundaries.
            assert!(!spans.is_empty(), "{language:?}");
            let mut end = 0;
            for span in &spans {
                assert!(span.range.start >= end, "{language:?}: {spans:?}");
                assert!(span.range.start < span.range.end);
                assert!(text.is_char_boundary(span.range.start));
                assert!(text.is_char_boundary(span.range.end));
                end = span.range.end;
            }
        }
    }

    // Summary: Text of exactly `MAX_HIGHLIGHT_BYTES` is parsed, and one byte more returns empty.
    #[test]
    fn text_over_max_bytes_is_not_highlighted() {
        // Arrange: Build a comment line of exactly `MAX_HIGHLIGHT_BYTES` and a text one byte
        // longer.
        let line = format!("// {}\n", "a".repeat(60));
        let exact = line.repeat(MAX_HIGHLIGHT_BYTES / line.len());
        assert_eq!(exact.len(), MAX_HIGHLIGHT_BYTES);
        let over = format!("{exact}\n");

        // Act & Assert: Exactly the limit returns Spans, and above it returns empty.
        assert!(!highlight(Language::Rust, &exact).is_empty());
        assert_eq!(highlight(Language::Rust, &over), []);
    }

    // Summary: The extension decides the language, and unsupported extensions and paths without an
    // extension decide none.
    #[test]
    fn language_is_decided_by_extension() {
        // Arrange: Build a table of paths and the expected languages.
        let cases = [
            ("a.rs", Some(Language::Rust)),
            ("a.ts", Some(Language::TypeScript)),
            ("a.tsx", Some(Language::Tsx)),
            ("a.js", Some(Language::JavaScript)),
            ("a.mjs", Some(Language::JavaScript)),
            ("a.cjs", Some(Language::JavaScript)),
            ("a.jsx", Some(Language::JavaScript)),
            ("a.py", Some(Language::Python)),
            ("a.go", Some(Language::Go)),
            ("a.md", Some(Language::Markdown)),
            ("a.markdown", Some(Language::Markdown)),
            ("a.json", Some(Language::Json)),
            ("a.yaml", Some(Language::Yaml)),
            ("a.yml", Some(Language::Yaml)),
            ("a.toml", Some(Language::Toml)),
            ("dir.rs/a.RS", Some(Language::Rust)),
            ("a.txt", None),
            ("a.rs.bak", None),
            ("Makefile", None),
            ("rs", None),
        ];
        for (path, expected) in cases {
            // Act & Assert: The language is as in the table.
            assert_eq!(
                Language::from_path(&PathBuf::from(path)),
                expected,
                "{path}"
            );
        }
    }

    fn spans_of(ranges: &[(Range<usize>, Style)]) -> Vec<Span> {
        ranges
            .iter()
            .map(|(range, style)| Span {
                range: range.clone(),
                style: *style,
            })
            .collect()
    }

    fn ranges_of(spans: &[Span]) -> Vec<Range<usize>> {
        spans.iter().map(|span| span.range.clone()).collect()
    }

    // Summary: An insertion leaves earlier ranges, shifts later ranges by the inserted length, and
    // stretches a range when it lands inside.
    #[test]
    fn inserting_shifts_later_spans_and_grows_the_span_around_it() {
        // Arrange: Three ranges: 0..3, 5..9, and 12..15.
        let spans = spans_of(&[
            (0..3, Style::Keyword),
            (5..9, Style::String),
            (12..15, Style::Comment),
        ]);

        // Act: Insert two bytes between ranges (at 4) and inside a range (at 7).
        let mut between = spans.clone();
        shift_spans(&mut between, &[(4..4, 2)]);
        let mut inside = spans.clone();
        shift_spans(&mut inside, &[(7..7, 2)]);

        // Assert: The insertion between ranges shifts the later two by two, and the insertion
        // inside stretches 5..9 to 5..11.
        assert_eq!(ranges_of(&between), [0..3, 7..11, 14..17]);
        assert_eq!(ranges_of(&inside), [0..3, 5..11, 14..17]);
        assert_eq!(inside[1].style, Style::String);
    }

    // Summary: An insertion at the end of a range does not stretch it, and an insertion at the
    // start shifts the whole range.
    #[test]
    fn inserting_at_span_edges_does_not_extend_the_span() {
        // Arrange: A range of 5..9.
        let spans = spans_of(&[(5..9, Style::String)]);

        // Act: Insert one byte at the end (9) and at the start (5).
        let mut at_end = spans.clone();
        shift_spans(&mut at_end, &[(9..9, 1)]);
        let mut at_start = spans.clone();
        shift_spans(&mut at_start, &[(5..5, 1)]);

        // Assert: Insertion at the end leaves 5..9 as it is, and insertion at the start makes it
        // 6..10.
        assert_eq!(at_end[0].range, 5..9);
        assert_eq!(at_start[0].range, 6..10);
    }

    // Summary: A deletion removes ranges entirely inside the deleted range, trims ranges it
    // overlaps, and closes up later ranges.
    #[test]
    fn deleting_removes_trims_and_shifts_spans() {
        // Arrange: Ranges 0..3, 5..9, 10..12, and 14..16.
        let spans = spans_of(&[
            (0..3, Style::Keyword),
            (5..9, Style::String),
            (10..12, Style::Number),
            (14..16, Style::Comment),
        ]);

        // Act: Delete 4..11 (5..9 entirely, and the first half of 10..12 overlaps).
        let mut spans = spans;
        shift_spans(&mut spans, &[(4..11, 0)]);

        // Assert: 5..9 is removed, 10..12 is trimmed to 4..5, and 14..16 moves up by seven.
        assert_eq!(ranges_of(&spans), [0..3, 4..5, 7..9]);
        assert_eq!(spans[1].style, Style::Number);
    }

    // Summary: Language names resolve aliases and case differences to the same language, and an
    // unknown name gives `None`.
    #[test]
    fn language_is_found_by_name() {
        // Act & Assert: Look up an alias, uppercase, an unknown name, and an empty name.
        assert_eq!(Language::from_name("rust"), Some(Language::Rust));
        assert_eq!(Language::from_name("RS"), Some(Language::Rust));
        assert_eq!(Language::from_name("yml"), Some(Language::Yaml));
        assert_eq!(Language::from_name("js"), Some(Language::JavaScript));
        assert_eq!(Language::from_name("Golang"), Some(Language::Go));
        assert_eq!(Language::from_name("jsonc"), Some(Language::Json));
        assert_eq!(
            Language::from_name("typescript"),
            Some(Language::TypeScript)
        );
        assert_eq!(
            Language::from_name("javascript"),
            Some(Language::JavaScript)
        );
        assert_eq!(Language::from_name("python"), Some(Language::Python));
        assert_eq!(Language::from_name("brainfuck"), None);
        assert_eq!(Language::from_name(""), None);
    }

    // Summary: Replacing a range with a string of another length attaches the outer parts of
    // overlapping ranges before and after the replacement.
    #[test]
    fn replacing_keeps_the_outer_parts_of_overlapping_spans() {
        // Arrange: Ranges 2..8 and 10..14.
        let mut spans = spans_of(&[(2..8, Style::Comment), (10..14, Style::String)]);

        // Act: Replace 6..12 with one byte.
        shift_spans(&mut spans, &[(6..12, 1)]);

        // Assert: 2..8 loses its tail and becomes 2..6, and 10..14 loses its head and becomes 7..9.
        assert_eq!(ranges_of(&spans), [2..6, 7..9]);
    }

    // Summary: Applying several separate replacements at once gives the same result as applying
    // them one by one from the back.
    #[test]
    fn several_edits_shift_like_one_at_a_time() {
        // Arrange: Three replacements spanning the gaps between, the insides of, and the edges of
        // ranges, and several ranges.
        let spans = spans_of(&[
            (0..3, Style::Keyword),
            (5..9, Style::String),
            (10..12, Style::Number),
            (14..16, Style::Comment),
            (20..30, Style::Comment),
        ]);
        let edits = [(1..2, 4), (6..6, 3), (11..15, 0)];

        // Act: Apply them all at once, and apply them one at a time from the last replacement.
        let mut together = spans.clone();
        shift_spans(&mut together, &edits);
        let mut one_by_one = spans;
        for edit in edits.iter().rev() {
            shift_spans(&mut one_by_one, std::slice::from_ref(edit));
        }

        // Assert: The ranges and the styles are the same.
        assert_eq!(together, one_by_one);
        assert_eq!(together[0].range, 0..6);
    }
}

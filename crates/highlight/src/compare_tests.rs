//! Tests that compare the results of `Document` with the results of running `Highlighter` over the
//! whole text (`highlighter_spans`).

use std::ops::Range;

use super::*;
use crate::index_tests::{SAMPLE, char_boundary_down, char_boundary_up, random_edit};
use crate::reference::highlighter_spans;

struct Case {
    name: &'static str,
    language: Language,
    text: &'static str,
}

const CASES: [Case; 10] = [
    Case {
        name: "rust",
        language: Language::Rust,
        text: include_str!("../tests/fixtures/sample.rs"),
    },
    Case {
        name: "typescript",
        language: Language::TypeScript,
        text: include_str!("../tests/fixtures/sample.ts"),
    },
    Case {
        name: "tsx",
        language: Language::Tsx,
        text: include_str!("../tests/fixtures/sample.tsx"),
    },
    Case {
        name: "javascript",
        language: Language::JavaScript,
        text: include_str!("../tests/fixtures/sample.js"),
    },
    Case {
        name: "python",
        language: Language::Python,
        text: include_str!("../tests/fixtures/sample.py"),
    },
    Case {
        name: "go",
        language: Language::Go,
        text: include_str!("../tests/fixtures/sample.go"),
    },
    Case {
        name: "json",
        language: Language::Json,
        text: include_str!("../tests/fixtures/sample.json"),
    },
    Case {
        name: "yaml",
        language: Language::Yaml,
        text: include_str!("../tests/fixtures/sample.yaml"),
    },
    Case {
        name: "markdown",
        language: Language::Markdown,
        text: include_str!("../tests/fixtures/sample.md"),
    },
    Case {
        name: "toml",
        language: Language::Toml,
        text: include_str!("../tests/fixtures/sample.toml"),
    },
];

fn normalized(spans: &[Span], range: &Range<usize>) -> Vec<Span> {
    let mut out: Vec<Span> = Vec::new();
    for span in spans {
        let start = span.range.start.max(range.start);
        let end = span.range.end.min(range.end);
        if start >= end {
            continue;
        }
        match out.last_mut() {
            Some(last) if last.style == span.style && last.range.end == start => {
                last.range.end = end;
            }
            _ => out.push(Span {
                range: start..end,
                style: span.style,
            }),
        }
    }
    out
}

pub(crate) fn mismatch(
    actual: &[Span],
    expected: &[Span],
    text: &str,
    range: &Range<usize>,
) -> Option<String> {
    let actual = normalized(actual, range);
    let expected = normalized(expected, range);
    if actual == expected {
        return None;
    }
    let show = |spans: &[Span], at: usize| {
        spans
            .get(at)
            .map(|span| format!("{:?} {:?}", span.range, span.style))
            .unwrap_or_default()
    };
    let at = actual
        .iter()
        .zip(&expected)
        .position(|(a, b)| a != b)
        .unwrap_or(actual.len().min(expected.len()));
    let from = actual
        .get(at)
        .or(expected.get(at))
        .map_or(range.start, |span| span.range.start);
    let mut context_start = from.saturating_sub(30);
    while !text.is_char_boundary(context_start) {
        context_start -= 1;
    }
    let mut context_end = (from + 30).min(text.len());
    while !text.is_char_boundary(context_end) {
        context_end += 1;
    }
    Some(format!(
        "window {range:?}: new {} / expected {} ({} and {} items): {:?}",
        show(&actual, at),
        show(&expected, at),
        actual.len(),
        expected.len(),
        &text[context_start..context_end],
    ))
}

fn document_of(language: Language, text: &str) -> Document {
    let mut document = Document::new(language);
    document.update(text.to_owned());
    document
}

fn line_starts(text: &str) -> Vec<usize> {
    std::iter::once(0)
        .chain(text.match_indices('\n').map(|(index, _)| index + 1))
        .filter(|&start| start < text.len())
        .collect()
}

const WINDOW_SEED: u64 = 0x9e37_79b9_7f4a_7c15;
const EDIT_SEED: u64 = 0x2545_f491_4f6c_dd1d;
const TREE_SEED: u64 = 0x1234_5678_9abc_def1;
const EDIT_STEPS: usize = 200;
const RESET_EVERY: usize = 5;
const MIN_COMPARED_PER_CASE: usize = 10;
const MIN_COMPARED_TREES: usize = 33;

pub(crate) struct Random(pub(crate) u64);

impl Random {
    pub(crate) fn below(&mut self, bound: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % bound as u64) as usize
    }
}

// Summary: The `spans` of the whole range match the result of running `Highlighter` over the whole
// text.
#[test]
fn whole_range_matches_the_highlighter() {
    for case in &CASES {
        // Act: Parse the whole sample and take the Spans of the whole range.
        let document = document_of(case.language, case.text);
        let whole = 0..case.text.len();

        // Assert: They match when adjacent identical colors are merged before comparing.
        let found = mismatch(
            &document.spans(whole.clone()),
            &highlighter_spans(case.language, case.text),
            case.text,
            &whole,
        );
        assert_eq!(found, None, "{}", case.name);
    }
}

// Summary: The `spans` of a window in the middle match the `Highlighter` result cut by the same
// window.
#[test]
fn windows_match_the_highlighter() {
    let mut problems = Vec::new();
    for case in &CASES {
        // Act: Take windows of several sizes whose edges are at line starts and in the middle of
        // lines.
        let document = document_of(case.language, case.text);
        let expected = highlighter_spans(case.language, case.text);
        let starts = line_starts(case.text);
        let mut windows: Vec<Range<usize>> = Vec::new();
        for lines in [1, 3, 20, 100] {
            for (index, &start) in starts.iter().enumerate() {
                let end = starts
                    .get(index + lines)
                    .copied()
                    .unwrap_or(case.text.len());
                windows.push(start..end);
            }
        }
        let mut random = Random(WINDOW_SEED);
        for _ in 0..300 {
            let mut start = random.below(case.text.len());
            let mut end = (start + 1 + random.below(400)).min(case.text.len());
            while !case.text.is_char_boundary(start) {
                start -= 1;
            }
            while !case.text.is_char_boundary(end) {
                end += 1;
            }
            windows.push(start..end);
        }

        // Assert: Every window matches the `Highlighter` result cut by that window.
        for window in windows {
            if let Some(found) = mismatch(
                &document.spans(window.clone()),
                &expected,
                case.text,
                &window,
            ) {
                problems.push(format!("{}: {found}", case.name));
            }
        }
    }
    assert!(
        problems.is_empty(),
        "{}\n{}",
        problems.len(),
        problems[..problems.len().min(12)].join("\n")
    );
}

pub(crate) const SNIPPETS: [&str; 34] = [
    " ",
    "\n",
    "x",
    "ab",
    "{",
    "}",
    "(",
    ")",
    "\"",
    "'",
    "`",
    "/*",
    "*/",
    "//",
    "$",
    "日本",
    "let ",
    "!",
    ";",
    "<",
    ">",
    "\n    foo(1);\n",
    "```",
    "```rust\n",
    "# ",
    "*",
    "**",
    "[",
    "](x)",
    "> ",
    "- ",
    "|",
    "<div>",
    "\n\n",
];

// Summary: After a series of edits, `update` and `spans` match the result of running `Highlighter`
// over the new string.
#[test]
fn edits_match_the_highlighter() {
    let mut problems = Vec::new();
    let mut compared_by_case = Vec::new();
    for case in &CASES {
        // Arrange: Parse the sample.
        let mut compared = 0;
        let mut random = Random(EDIT_SEED);
        let mut text = case.text.to_owned();
        let mut document = document_of(case.language, &text);
        for step in 0..EDIT_STEPS {
            // Act: Insert or delete at a random position, and update; every fixed number of steps,
            // go back to the sample.
            if step % RESET_EVERY == 0 {
                text = case.text.to_owned();
            }
            let mut at = random.below(text.len() + 1);
            while !text.is_char_boundary(at) {
                at -= 1;
            }
            if random.below(3) == 0 && at < text.len() {
                let mut end = (at + 1 + random.below(6)).min(text.len());
                while !text.is_char_boundary(end) {
                    end += 1;
                }
                text.replace_range(at..end, "");
            } else {
                text.insert_str(at, SNIPPETS[random.below(SNIPPETS.len())]);
            }
            document.update(text.clone());
            let expected = highlighter_spans(case.language, &text);
            let fresh = document_of(case.language, &text);
            let whole = 0..text.len();
            let window = {
                let mut start = random.below(text.len().max(1));
                while !text.is_char_boundary(start) {
                    start -= 1;
                }
                let mut end = (start + 1 + random.below(600)).min(text.len());
                while !text.is_char_boundary(end) {
                    end += 1;
                }
                start..end
            };

            // Assert: A document parsed from scratch matches `Highlighter` both for the whole text
            // and for windows. A document with a syntax error can recover from the error
            // differently between parsing with the previous tree and parsing from scratch, so the
            // result of parsing with the previous tree is compared only for documents without
            // syntax errors.
            let has_error = fresh.tree().unwrap().root_node().has_error();
            compared += usize::from(!has_error);
            for range in [whole, window] {
                for (label, spans) in [("from scratch", &fresh), ("after the edit", &document)] {
                    if label == "after the edit" && has_error {
                        continue;
                    }
                    if let Some(found) =
                        mismatch(&spans.spans(range.clone()), &expected, &text, &range)
                    {
                        problems.push(format!("step {} {} {label}: {found}", step, case.name));
                    }
                }
            }
        }
        compared_by_case.push((case.name, compared));
    }
    assert!(
        problems.is_empty(),
        "{}\n{}",
        problems.len(),
        problems[..problems.len().min(12)].join("\n")
    );
    for (name, compared) in compared_by_case {
        assert!(
            compared > MIN_COMPARED_PER_CASE,
            "{name} was compared only {compared} times"
        );
    }
}

fn node_positions(
    tree: &tree_sitter::Tree,
) -> Vec<(String, usize, usize, tree_sitter::Point, tree_sitter::Point)> {
    let mut out = Vec::new();
    let mut cursor = tree.walk();
    loop {
        let node = cursor.node();
        out.push((
            node.kind().to_owned(),
            node.start_byte(),
            node.end_byte(),
            node.start_position(),
            node.end_position(),
        ));
        if cursor.goto_first_child() || cursor.goto_next_sibling() {
            continue;
        }
        loop {
            if !cursor.goto_parent() {
                return out;
            }
            if cursor.goto_next_sibling() {
                break;
            }
        }
    }
}

// Summary: After a series of edits, the tree has the same node kinds and the same byte, line, and
// column positions as a tree parsed from scratch from the new string.
#[test]
fn incremental_tree_has_the_positions_of_a_fresh_parse() {
    // Arrange: Parse the Rust sample.
    let case = &CASES[0];
    let mut random = Random(TREE_SEED);
    let mut text = case.text.to_owned();
    let mut document = document_of(case.language, &text);
    let mut compared = 0;
    for step in 0..300 {
        // Act: Do one insertion or deletion that spans lines, and update; every fixed number of
        // steps, go back to the sample.
        if step % RESET_EVERY == 0 {
            text = case.text.to_owned();
        }
        let mut at = random.below(text.len() + 1);
        while !text.is_char_boundary(at) {
            at -= 1;
        }
        if step % 3 == 2 && at + 30 < text.len() {
            let mut end = at + 1 + random.below(30);
            while !text.is_char_boundary(end) {
                end += 1;
            }
            text.replace_range(at..end, "");
        } else {
            text.insert_str(at, ["\n// 日本語\n", "  ", "\n", "x"][random.below(4)]);
        }
        document.update(text.clone());
        let mut parser = tree_sitter::Parser::new();
        parser
            .set_language(
                &config::layer_config(config::Grammar::Rust)
                    .unwrap()
                    .language,
            )
            .unwrap();
        let fresh = parser.parse(&text, None).unwrap();
        if fresh.root_node().has_error() {
            continue;
        }

        // Assert: For documents without syntax errors, the node positions are the same as in the
        // tree parsed from scratch.
        compared += 1;
        assert_eq!(
            node_positions(document.tree().unwrap()),
            node_positions(&fresh),
            "step {step}"
        );
    }
    assert!(
        compared > MIN_COMPARED_TREES,
        "compared only {compared} times"
    );
}

// Summary: The embedded language of a JavaScript tagged template is decided over the whole
// document, including the tag name after the end of the window.
#[test]
fn combined_injection_language_is_decided_by_the_whole_document() {
    // Arrange: Build a document in which a tagged template whose language name is JSON is followed
    // by one whose name cannot be treated as a language.
    let text = "const a = json`{\"k\": 1}`;\nconst b = other`x`;\n";
    let document = document_of(Language::JavaScript, text);
    let reference = highlighter_spans(Language::JavaScript, text);
    let first_line = 0..text.find('\n').unwrap();

    // Act: Compare with `Highlighter` using a window of only the first line.
    let window = mismatch(
        &document.spans(first_line.clone()),
        &reference,
        text,
        &first_line,
    );

    // Assert: They match (the last tag name is not JSON, so there is no JSON embedding).
    assert_eq!(window, None);
}

// Summary: After a series of random edits to a document with tagged templates, `update` and `spans`
// still match `Highlighter`.
#[test]
fn tagged_template_edits_match_the_highlighter() {
    let mut problems = Vec::new();
    let mut kinds = std::collections::BTreeSet::new();
    let mut compared = 0;
    for seed in [EDIT_SEED, WINDOW_SEED, TREE_SEED] {
        // Arrange: Parse the JavaScript sample.
        let mut random = Random(seed);
        let mut text = SAMPLE.to_owned();
        let mut document = document_of(Language::JavaScript, &text);
        for step in 0..EDIT_STEPS {
            // Act: Every fixed number of steps go back to the sample, make a random edit, and
            // update.
            if step % RESET_EVERY == 0 {
                text = SAMPLE.to_owned();
                document.update(text.clone());
            }
            let before = text.clone();
            kinds.insert(random_edit(&mut text, &mut random));
            if text == before {
                continue;
            }
            document.update(text.clone());

            // Assert: For documents without syntax errors, both the whole text and the windows
            // match `Highlighter`. Documents with syntax errors are not compared.
            let fresh = document_of(Language::JavaScript, &text);
            if fresh.tree().unwrap().root_node().has_error() {
                continue;
            }
            compared += 1;
            let expected = highlighter_spans(Language::JavaScript, &text);
            let start = char_boundary_down(&text, random.below(text.len()));
            let end = char_boundary_up(&text, (start + 1 + random.below(600)).min(text.len()));
            for range in [0..text.len(), start..end] {
                if let Some(found) =
                    mismatch(&document.spans(range.clone()), &expected, &text, &range)
                {
                    problems.push(format!("seed {seed:#x} step {step}: {found}"));
                }
            }
        }
    }
    assert!(
        problems.is_empty(),
        "{}\n{}",
        problems.len(),
        problems[..problems.len().min(12)].join("\n")
    );
    assert_eq!(kinds.len(), 6);
    assert!(
        compared > MIN_COMPARED_PER_CASE,
        "compared only {compared} times"
    );
}

// Summary: It still matches `Highlighter` after a replacement whose common suffix starts in the
// middle of a character.
#[test]
fn replacing_a_char_that_shares_trailing_bytes_matches_the_highlighter() {
    // Arrange: Parse a document that contains a CJK character whose UTF-8 bytes are E6 97 A5.
    let mut document = document_of(Language::Rust, "// 日\nfn a() {}\n");

    // Act: Replace it with another CJK character whose UTF-8 bytes are E5 97 A5.
    let text = "// 嗥\nfn a() {}\n";
    document.update(text.to_owned());

    // Assert: The whole text matches.
    let whole = 0..text.len();
    let found = mismatch(
        &document.spans(whole.clone()),
        &highlighter_spans(Language::Rust, text),
        text,
        &whole,
    );
    assert_eq!(found, None);
}

// Summary: The `spans` of any window fit inside the window, are in ascending order without
// overlaps, and have no empty ranges.
#[test]
fn spans_stay_inside_the_window_in_order() {
    let mut problems = Vec::new();
    for case in &CASES {
        // Act: Take `spans` with windows of one line and of three lines whose edges are at line
        // starts.
        let document = document_of(case.language, case.text);
        let starts = line_starts(case.text);
        for (index, &start) in starts.iter().enumerate() {
            for lines in [1, 3] {
                let end = starts
                    .get(index + lines)
                    .copied()
                    .unwrap_or(case.text.len());
                let mut previous_end = start;
                for span in document.spans(start..end) {
                    // Assert: Each starts inside the window, after the end of the previous Span.
                    let well_formed = span.range.start >= previous_end
                        && span.range.start < span.range.end
                        && span.range.end <= end;
                    if !well_formed {
                        problems.push(format!("{} {:?} {:?}", case.name, start..end, span.range));
                    }
                    previous_end = span.range.end;
                }
            }
        }
    }
    assert!(problems.is_empty(), "{problems:?}");
}

// Summary: Even for functions that use the same name in sibling scopes, a reference resolves only
// to the definition in its own scope, and matches `Highlighter`.
#[test]
fn locals_of_sibling_scopes_match_the_highlighter() {
    // Arrange: Line up a function with parameters `window` and `require` and a function without
    // them.
    let text = "function a(window, require) { return window + require(1); }\nfunction b() { return window + require(2); }\n";
    let second = text.find("function b").unwrap()..text.len();

    // Act & Assert: For JavaScript and TypeScript, the whole text and the window at
    // line 2 (1-based) match.
    for language in [Language::JavaScript, Language::TypeScript] {
        let document = document_of(language, text);
        let reference = highlighter_spans(language, text);
        for window in [0..text.len(), second.clone()] {
            let found = mismatch(&document.spans(window.clone()), &reference, text, &window);
            assert_eq!(found, None, "{language:?}");
        }
    }
}

// Summary: It matches `Highlighter` even when the last byte of an embedding is the start of a
// window.
#[test]
fn window_starting_at_the_last_byte_of_an_injection_matches_the_highlighter() {
    // Arrange: Parse a Rust document that contains a macro call.
    let text = "fn f() {\n    println!(\"{}\", g(h(1)));\n    vec![g(2), h(3)];\n}\n";
    let document = document_of(Language::Rust, text);
    let reference = highlighter_spans(Language::Rust, text);

    // Act: Take windows that start at each byte of the closing brackets.
    let mut problems = Vec::new();
    for (start, _) in text.match_indices([')', ']']) {
        let window = start..text.len();
        if let Some(found) = mismatch(&document.spans(window.clone()), &reference, text, &window) {
            problems.push(found);
        }
    }

    // Assert: All match.
    assert!(problems.is_empty(), "{problems:?}");
}

// Summary: For an identifier inside an embedding, the color from the embedded tree takes priority
// over the color of the identifier in the outer tree.
#[test]
fn inner_layer_wins_over_the_outer_layer_for_the_same_range() {
    // Arrange: Parse a Rust document in which a macro argument contains a call to a function whose
    // name starts with an uppercase letter.
    let text = "fn f() { println!(\"{}\", Foo(x)); vec![BAR(1)]; }\n";
    let document = document_of(Language::Rust, text);

    // Act: Take `spans` of the whole text.
    let found = mismatch(
        &document.spans(0..text.len()),
        &highlighter_spans(Language::Rust, text),
        text,
        &(0..text.len()),
    );

    // Assert: It matches `Highlighter`.
    assert_eq!(found, None);
}

const EXTRA: [(Language, &str); 8] = [
    (
        Language::JavaScript,
        "const a = 1;\nfunction f(a, b = a) {\n  const c = () => { let a = b; return a + c; };\n  { let b = 2; b; }\n  for (const a of [1]) { a; }\n  try {} catch (e) { e; }\n  return a;\n}\nclass K { m(a) { return a; } static s = a; }\nconst { x, y: [z] } = obj;\nx; z; a; f; K;\nlabel: for (;;) { break label; }\nconst t = sql`select ${a} from t`;\nconst h = html`<div class=\"${a}\">日本語</div>`;\nfoo(function a() { return a; });\n",
    ),
    (
        Language::TypeScript,
        "interface I { a: number }\nfunction g<T>(a: T, b: I): T {\n  const c = (a: number) => a;\n  type A = typeof a;\n  enum E { X = 1 }\n  namespace N { export const q = 1; }\n  return a;\n}\nabstract class B<T> { constructor(private a: T) {} abstract m(): void; }\nlet v: string = `x${1}`;\nexport default g;\n",
    ),
    (
        Language::Tsx,
        "const C = ({ a, b }: P) => <div className={a} {...b}>{a}<span>{b}</span></div>;\nfunction D() { const [s, set] = useState(0); return <C a={s} b={set} />; }\n",
    ),
    (
        Language::Rust,
        "macro_rules! m { ($a:expr) => { $a + 1 }; }\nfn main() {\n    let a = m!(1);\n    println!(\"{} {a}\", a);\n    let r = r#\"raw\"#; let c = 'x'; let l: &'static str = \"日本\";\n    #[derive(Debug)] struct S<'a> { x: &'a str }\n    /// doc `code`\n    fn f() {}\n}\n",
    ),
    (
        Language::Python,
        "import os\n@dec\nclass A(B):\n    \"\"\"doc\"\"\"\n    def f(self, a=1, *args, **kw):\n        \"\"\"doc2\"\"\"\n        x = lambda y: y + a\n        return f\"{a!r:>{x}}\" + 'ab'\n\nasync def g():\n    async with a as b:\n        await b\n    match x:\n        case [1, *r]: pass\n",
    ),
    (
        Language::Go,
        "package main\nimport \"fmt\"\ntype T struct { A int `json:\"a\"` }\nfunc (t *T) M(a int) (b int, err error) {\n\tfor i := range a { fmt.Println(i, t.A) }\n\treturn\n}\nfunc main() { var x = []int{1}; _ = x; go func() {}() }\n",
    ),
    (
        Language::Yaml,
        "a: &x\n  - b\n  - 'c'\n  - \"d\"\nk: *x\nm: |\n  text\n  more\n# c\n---\nq: !!str 1\n",
    ),
    (
        Language::Toml,
        "[a.b]\nx = 1\ny = \"s\"\nz = [1, 2]\n[[c]]\nd = { e = 1979-05-27T07:32:00Z }\n",
    ),
];

// Summary: For a short document, every window whose edges are line starts and every fifth character
// position matches `Highlighter`.
#[test]
fn extra_windows_match_the_highlighter() {
    let mut problems = Vec::new();
    for (language, text) in EXTRA {
        // Act: Narrow down the positions to use as edges, and take every window of their
        // combinations.
        let document = document_of(language, text);
        let expected = highlighter_spans(language, text);
        let heads = line_starts(text);
        let bounds: Vec<usize> = (0..=text.len())
            .filter(|&i| text.is_char_boundary(i) && (i % 5 == 0 || heads.contains(&i)))
            .collect();
        for &start in &bounds {
            for &end in bounds.iter().filter(|&&end| end > start) {
                let window = start..end;

                // Assert: Every window matches.
                if let Some(found) =
                    mismatch(&document.spans(window.clone()), &expected, text, &window)
                {
                    problems.push(format!("{language:?}: {found}"));
                    break;
                }
            }
        }
    }
    assert!(
        problems.is_empty(),
        "{}\n{}",
        problems.len(),
        problems[..problems.len().min(25)].join("\n")
    );
}

// Summary: After edits that include multibyte characters, emoji, and CRLF, the tree and `spans`
// match a document parsed from scratch.
#[test]
fn multibyte_edits_match_a_fresh_document() {
    let steps = [
        "// 日本語\nfn a() {}\n",
        "// 日木語\nfn a() {}\n",
        "// 日木\nfn a() {}\n",
        "// 日本本\nfn a() {}\n",
        "// 💩💩\nfn a() {}\n",
        "// 💩🤩\nfn a() {}\n",
        "// 💩\r\nfn a() {}\n",
        "",
        "x",
        "é",
        "è",
        "fn é() {}",
        "fn è() {}",
        "fn () {}",
    ];
    let mut document = Document::new(Language::Rust);
    for text in steps {
        // Act: Update on top of the previous document, and compare with a document parsed from
        // scratch.
        document.update(text.to_owned());
        let fresh = document_of(Language::Rust, text);

        // Assert: The tree shape and the whole Spans are the same.
        assert_eq!(
            document.tree().unwrap().root_node().to_sexp(),
            fresh.tree().unwrap().root_node().to_sexp(),
            "{text:?}"
        );
        assert_eq!(
            document.spans(0..text.len()),
            fresh.spans(0..text.len()),
            "{text:?}"
        );
    }
}

// Summary: Even for a range that sticks out of the document or a reversed range, `spans` does not
// panic and returns only what is inside the document.
#[test]
fn out_of_bounds_ranges_are_clipped() {
    let document = document_of(Language::Rust, "fn a() {}\n");

    // Act: Pass a range larger than the document and a reversed range.
    let beyond = document.spans(0..1_000_000);
    let (start, end) = (5, 2);
    let reversed = document.spans(start..end);

    // Assert: The large range fits inside the document, and the reversed range becomes empty.
    assert_eq!(beyond.last().map(|span| span.range.end <= 10), Some(true));
    assert_eq!(reversed, []);
}

// Summary: A reference to a variable whose value is a function defined before the window is drawn
// with the color of that definition (function) and matches `Highlighter`.
#[test]
fn reference_to_a_definition_before_the_window_takes_its_color() {
    // Arrange: Parse a document with a variable whose value is a function and a call that passes
    // it.
    let text =
        "function f(list) {\n  const handler = (x) => x + 1;\n  return list.map(handler);\n}\n";
    let document = document_of(Language::JavaScript, text);
    let window = text.find("return").unwrap()..text.len();

    // Act: Take `spans` of the window starting at `return`.
    let found = mismatch(
        &document.spans(window.clone()),
        &highlighter_spans(Language::JavaScript, text),
        text,
        &window,
    );

    // Assert: It matches `Highlighter`.
    assert_eq!(found, None);
}

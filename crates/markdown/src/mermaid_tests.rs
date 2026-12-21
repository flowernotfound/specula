use super::*;
use crate::parse_reusing;
fn parse(text: &str) -> Vec<Block> {
    crate::parse(text, TEST_COLORS, "Image")
}

const FLOWCHART: &str = "flowchart TD\n  A[開始] --> B[終わり]";
const KINDS: [(&str, &str); 7] = [
    ("flowchart", FLOWCHART),
    ("sequence", "sequenceDiagram\n  A->>B: hello"),
    ("class", "classDiagram\n  class Animal {\n    +name\n  }"),
    ("state", "stateDiagram-v2\n  [*] --> Ready\n  Ready --> [*]"),
    ("er", "erDiagram\n  CUSTOMER ||--o{ ORDER : places"),
    (
        "gantt",
        "gantt\n  title 計画\n  dateFormat YYYY-MM-DD\n  section 一\n  作業 :a1, 2026-01-01, 3d",
    ),
    ("pie", "pie title 割合\n  \"A\" : 40\n  \"B\" : 60"),
];

fn fenced(info: &str, code: &str) -> String {
    format!("```{info}\n{code}\n```\n")
}

fn diagram_of(text: &str) -> Result<Svg, DiagramError> {
    let blocks = parse(text);
    let [
        Block {
            kind: BlockKind::Mermaid { diagram, .. },
            ..
        },
    ] = blocks.as_slice()
    else {
        panic!("expected exactly one Mermaid block: {blocks:?}");
    };
    diagram.clone()
}

fn svg_of(text: &str) -> Svg {
    diagram_of(text).unwrap_or_else(|error| panic!("expected the diagram to be drawn: {error:?}"))
}

// Summary: Each of the seven diagram kinds becomes an SVG that starts with `<svg`.
#[test]
fn the_seven_kinds_of_diagram_become_svg() {
    // Act & Assert: For each kind the parse result is `Ok` and the SVG starts with `<svg`.
    for (name, code) in KINDS {
        let svg = svg_of(&fenced("mermaid", code));
        assert!(svg.starts_with("<svg"), "{name}: {svg:?}");
    }
}

// Summary: Only when the first word of the info string is `mermaid` (case-insensitive) does the
// block become `Mermaid`.
#[test]
fn only_a_first_word_of_mermaid_makes_a_mermaid_block() {
    // Arrange: Build nine code blocks with different info strings.
    let kind_of = |info: &str| {
        let blocks = parse(&fenced(info, FLOWCHART));
        match &blocks[0].kind {
            BlockKind::Mermaid { .. } => "mermaid",
            BlockKind::Code { .. } => "code",
            other => panic!("expected code: {other:?}"),
        }
    };

    // Act & Assert: Only blocks whose first word is `mermaid` in any case are `Mermaid`, and the
    // others are `Code`.
    let cases = [
        ("mermaid", "mermaid"),
        ("Mermaid", "mermaid"),
        ("MERMAID", "mermaid"),
        ("mermaid title", "mermaid"),
        ("mermaidx", "code"),
        ("xmermaid", "code"),
        ("rust", "code"),
        ("", "code"),
        ("rust mermaid", "code"),
    ];
    for (info, expected) in cases {
        assert_eq!(kind_of(info), expected, "{info:?}");
    }

    // Assert: A code block inside a quote also becomes `Mermaid`.
    let blocks = parse("> ```mermaid\n> flowchart TD\n>   A --> B\n> ```\n");
    let BlockKind::Quote { blocks: inner, .. } = &blocks[0].kind else {
        panic!("expected a quote: {blocks:?}");
    };
    assert!(matches!(
        inner[0],
        BlockKind::Mermaid { diagram: Ok(_), .. }
    ));
}

// Summary: A diagram with a syntax error and a diagram outside the seven kinds each become an `Err`
// with a non-empty error message.
#[test]
fn broken_and_unsupported_diagrams_are_errors() {
    // Arrange: A flowchart with an error, a `journey` outside the seven kinds, and a string that is
    // not a diagram declaration.
    let cases = [
        ("syntax error", "flowchart TD\n  A -->"),
        (
            "outside the seven kinds",
            "journey\n  title x\n  section a\n    t: 5: me",
        ),
        ("not a diagram", "hello world"),
    ];

    // Act & Assert: Each is an `Err`, and the code is kept as it was.
    for (name, code) in cases {
        let blocks = parse(&fenced("mermaid", code));
        let BlockKind::Mermaid {
            code: kept,
            diagram,
        } = &blocks[0].kind
        else {
            panic!("expected a Mermaid block: {blocks:?}");
        };
        assert_eq!(kept, code, "{name}");
        assert!(diagram.is_err(), "{name}: {diagram:?}");
    }
}

// Summary: The SVGs of the seven kinds do not use `foreignObject` and put label text in `<text>`.
#[test]
fn svg_keeps_labels_as_text_elements() {
    // Act & Assert: For each kind there is no `<foreignObject`, and the Japanese labels of the
    // flowchart appear in the SVG.
    for (name, code) in KINDS {
        let svg = svg_of(&fenced("mermaid", code));
        assert!(!svg.contains("<foreignObject"), "{name}");
    }
    let svg = svg_of(&fenced("mermaid", FLOWCHART));
    let texts = text_elements(&svg);
    for label in ["開始", "終わり"] {
        assert!(
            texts.iter().any(|text| text.contains(label)),
            "{label}: {svg:?}"
        );
    }
}

fn text_elements(svg: &str) -> Vec<&str> {
    svg.match_indices("<text")
        .filter_map(|(start, _)| {
            let rest = &svg[start..];
            rest.find("</text>").map(|end| &rest[..end])
        })
        .collect()
}

// Summary: The SVG is drawn with the `TEST_COLORS` colors, does not use merman's default dark
// colors, and has no filled rectangle as the diagram background.
#[test]
fn svg_uses_the_given_colors_with_a_transparent_background() {
    // Arrange: For each kind, the `TEST_COLORS` colors that should appear in the diagram (box
    // background, border, text, line, group, note, series).
    let expected: [(&str, &[&str]); 7] = [
        (
            "flowchart",
            &["#24202f", "#3a3548", "#ddd8e8", "#8c86a0", "#1b1824"],
        ),
        (
            "sequence",
            &["#24202f", "#3a3548", "#ddd8e8", "#8c86a0", "#2c2838"],
        ),
        (
            "class",
            &["#24202f", "#3a3548", "#ddd8e8", "#8c86a0", "#2a2636"],
        ),
        (
            "state",
            &["#24202f", "#3a3548", "#ddd8e8", "#8c86a0", "#1b1824"],
        ),
        ("er", &["#3a3548", "#ddd8e8", "#8c86a0", "#1b1824"]),
        ("gantt", &["#3a3548", "#2a2636", "#ff8a4c"]),
        ("pie", &["#ddd8e8", "#ff8a4c", "#ff5c8a"]),
    ];
    assert_eq!(expected.map(|(name, _)| name), KINDS.map(|(name, _)| name));

    // Act & Assert: For each kind, all expected colors are present, merman's dark box color is
    // absent, the root start tag has no background setting, and the background group has no
    // rectangle.
    for ((name, code), (_, colors)) in KINDS.into_iter().zip(expected) {
        let svg = svg_of(&fenced("mermaid", code)).to_lowercase();
        for color in colors {
            assert!(svg.contains(color), "{name}: {color}");
        }
        assert!(!svg.contains("#1f2020"), "{name}");
        let root = &svg[..svg.find('>').unwrap()];
        assert!(!root.contains("background"), "{name}: {root}");
        let canvas_start = svg
            .find("<g class=\"merman-theme-canvas\"")
            .unwrap_or_else(|| panic!("{name}: expected a background pair"));
        let canvas = &svg[canvas_start..];
        let canvas = &canvas[..canvas.find("</g>").unwrap()];
        assert!(!canvas.contains("<rect"), "{name}: {canvas}");
    }
}

// Summary: Every field of a given color set appears somewhere in the diagram SVG.
#[test]
fn every_field_of_the_colors_reaches_the_svg() {
    // Arrange: A color set that gives each field a color distinct from the others, and diagrams
    // that use it (flowchart, sequence, gantt, and a pie with eight slices).
    let colors = DiagramColors {
        edge_label: 0x010203,
        node: 0x111213,
        node_border: 0x212223,
        text: 0x313233,
        line: 0x414243,
        cluster: 0x515253,
        cluster_border: 0x616263,
        note: 0x717273,
        series: [
            0x818283, 0x919293, 0xa1a2a3, 0xb1b2b3, 0xc1c2c3, 0xd1d2d3, 0xe1e2e3, 0xf1f2f3,
        ],
    };
    let slices: String = (0..8)
        .map(|i| format!("  \"S{i}\" : {}\n", i + 1))
        .collect();
    let cases = [
        (
            "flowchart TD\n  subgraph S\n    A -- はい --> B\n  end".to_owned(),
            vec![
                "#010203", "#111213", "#212223", "#313233", "#414243", "#515253",
            ],
        ),
        (
            "sequenceDiagram\n  A->>B: hello\n  Note over A: メモ".to_owned(),
            vec!["#111213", "#313233", "#414243", "#616263", "#717273"],
        ),
        (
            "gantt\n  dateFormat YYYY-MM-DD\n  section 一\n  作業 :a1, 2026-01-01, 3d".to_owned(),
            vec!["#515253", "#616263", "#818283"],
        ),
        (
            format!("pie\n{slices}"),
            vec![
                "#818283", "#919293", "#a1a2a3", "#b1b2b3", "#c1c2c3", "#d1d2d3", "#e1e2e3",
                "#f1f2f3",
            ],
        ),
    ];

    // Act & Assert: For each diagram, all assigned colors are in the SVG.
    for (code, hexes) in cases {
        let svg = render(&code, colors).unwrap().to_lowercase();
        for hex in hexes {
            assert!(svg.contains(hex), "{code}: {hex}");
        }
    }
}

// Summary: A different color set redraws a diagram with the same code, and the same color set
// reuses the previous diagram.
#[test]
fn a_diagram_is_drawn_again_only_when_the_colors_differ() {
    // Arrange: A document parsed with `TEST_COLORS` and a color set that differs only in the box
    // background.
    let first = parse(NESTED);
    let previous = Diagrams::of(&first, TEST_COLORS);
    let other = DiagramColors {
        node: 0x102030,
        ..TEST_COLORS
    };
    let calls = render_calls();

    // Act: Reparse with the same color set, and then with the different color set.
    let same = parse_reusing(NESTED, &previous, TEST_COLORS, "Image");
    let after_same = render_calls();
    let changed = parse_reusing(NESTED, &previous, other, "Image");

    // Assert: Nothing is drawn with the same color set, all four diagrams are redrawn with the
    // different one, and the new color appears in the SVG.
    assert_eq!(after_same - calls, 0);
    assert_eq!(render_calls() - after_same, 4);
    for diagram in all_diagrams(&changed) {
        assert!(diagram.to_lowercase().contains("#102030"));
    }
    for diagram in all_diagrams(&same) {
        assert!(!diagram.to_lowercase().contains("#102030"));
    }
}

// Summary: The definition for edge labels has the `DiagramColors::edge_label` fill.
#[test]
fn an_edge_label_has_the_edge_label_color() {
    // Arrange: Draw a flowchart with a labeled edge and a flowchart with an unlabeled edge, using a
    // color set whose `edge_label` color appears in no other field.
    let colors = DiagramColors {
        edge_label: 0x010203,
        ..TEST_COLORS
    };
    let labeled = render("flowchart TD\n  A[開始] -- はい --> B[終わり]", colors).unwrap();
    let plain = render(FLOWCHART, colors).unwrap();

    // Act: Extract the definition used by edge labels (the target of the `use` reference inside
    // `edgeLabels`).
    let edge_labels = &labeled[labeled.find("<g class=\"edgeLabels\">").unwrap()..];
    let reference = &edge_labels[edge_labels.find("href=\"#").unwrap() + "href=\"".len()..];
    let id = &reference[..reference.find('"').unwrap()];
    let definition = &labeled[labeled.find(&format!("id=\"{}\"", &id[1..])).unwrap()..];
    let definition = &definition[..definition.find("<text").unwrap()];

    // Assert: The definition has the `edge_label` fill, and the diagram without labels has no such
    // fill.
    let fill = "fill=\"#010203\"";
    assert!(definition.contains(fill), "{definition}");
    assert!(!plain.contains(fill));
}

// Summary: The themeCSS that a user writes in an init directive or front matter does not appear in
// the diagram SVG.
#[test]
fn a_user_theme_css_is_ignored() {
    // Arrange: A diagram with themeCSS in an init directive and a diagram with themeCSS in the
    // front matter config.
    let directive = fenced(
        "mermaid",
        "%%{init: {\"themeCSS\": \".node rect{fill:#ff0001;}\"}}%%\nflowchart TD\n  A --> B",
    );
    let front_matter = fenced(
        "mermaid",
        "---\nconfig:\n  themeCSS: \".node rect{fill:#ff0001;}\"\n---\nflowchart TD\n  A --> B",
    );

    // Act: Render both to SVG.
    let directive = svg_of(&directive);
    let front_matter = svg_of(&front_matter);

    // Assert: The CSS that was written appears in neither SVG.
    assert!(!directive.contains("ff0001"));
    assert!(!front_matter.contains("ff0001"));
}

// Summary: A code block inside a list item also becomes `Mermaid`.
#[test]
fn a_diagram_in_a_list_item_is_a_mermaid_block() {
    // Arrange: A list that has a mermaid code block inside an item.
    let text = "- item\n\n  ```mermaid\n  flowchart TD\n    A --> B\n  ```\n";

    // Act: Parse it.
    let blocks = parse(text);

    // Assert: The second block of the item is a `Mermaid` block that was drawn.
    let BlockKind::List { items, .. } = &blocks[0].kind else {
        panic!("expected a list: {blocks:?}");
    };
    assert!(matches!(
        items[0].blocks[1],
        BlockKind::Mermaid { diagram: Ok(_), .. }
    ));
}

// Summary: The engine's report that no diagram is detected becomes the unknown-kind error.
#[test]
fn the_engines_no_diagram_report_is_an_unknown_kind() {
    // Act & Assert: `NoDiagram` is the unknown-kind error.
    assert_eq!(error_of(&RenderError::NoDiagram), DiagramError::TypeUnknown);
}

// Summary: A diagram outside the seven kinds and a string that is not a diagram become error
// kinds, while syntax errors keep merman's message.
#[test]
fn errors_are_kinds_for_unsupported_and_unknown_diagrams() {
    // Act & Assert: `journey` reports it is unsupported, a non-diagram string reports the kind is
    // unknown, and a syntax error is neither of the two kinds.
    assert_eq!(
        diagram_of(&fenced("mermaid", "journey\n  title x")),
        Err(DiagramError::UnsupportedType("journey".to_owned()))
    );
    assert_eq!(
        diagram_of(&fenced("mermaid", "hello world")),
        Err(DiagramError::TypeUnknown)
    );
    let DiagramError::Other(syntax) =
        diagram_of(&fenced("mermaid", "flowchart TD\n  A -->")).unwrap_err()
    else {
        panic!("expected the engine's own message");
    };
    assert!(syntax.contains("flowchart"), "{syntax}");
}

const NESTED: &str = "```mermaid\nflowchart TD\n  A --> B\n```\n\n> ```mermaid\n> flowchart TD\n>   C --> D\n> ```\n\n- ```mermaid\n  flowchart TD\n    E --> F\n  ```\n\n脚注[^1]\n\n[^1]:\n    ```mermaid\n    flowchart TD\n      G --> H\n    ```\n";

fn diagrams_in(kind: &BlockKind, out: &mut Vec<Svg>) {
    match kind {
        BlockKind::Mermaid { diagram, .. } => out.push(diagram.clone().unwrap()),
        BlockKind::Quote { blocks, .. } | BlockKind::Footnote { blocks, .. } => {
            blocks.iter().for_each(|kind| diagrams_in(kind, out));
        }
        BlockKind::List { items, .. } => items
            .iter()
            .flat_map(|item| &item.blocks)
            .for_each(|kind| diagrams_in(kind, out)),
        _ => {}
    }
}

fn all_diagrams(blocks: &[Block]) -> Vec<Svg> {
    let mut found = Vec::new();
    blocks
        .iter()
        .for_each(|block| diagrams_in(&block.kind, &mut found));
    found
}

// Summary: On reparse, a diagram with the same code as before reuses the previous SVG (the same
// `Arc`) without calling Mermaid, and only new diagrams are built.
#[test]
fn unchanged_diagrams_are_reused_when_parsing_again() {
    // Arrange: Parse a document that has one diagram each in the body, a quote, a list, and a
    // footnote.
    let first = parse(NESTED);
    let previous = all_diagrams(&first);
    assert_eq!(previous.len(), 4);
    let calls = render_calls();

    // Act: Add text outside the diagrams and one new diagram, and reparse with the previous
    // diagrams passed in.
    let edited = format!(
        "{NESTED}\n追記\n\n{}",
        fenced("mermaid", "flowchart TD\n  X --> Y")
    );
    let second = parse_reusing(
        &edited,
        &Diagrams::of(&first, TEST_COLORS),
        TEST_COLORS,
        "Image",
    );

    // Assert: Mermaid was called only once, for the new diagram, and the previous four keep the
    // same `Arc`.
    assert_eq!(render_calls() - calls, 1);
    let reused = all_diagrams(&second);
    assert_eq!(reused.len(), 5);
    for (before, after) in previous.iter().zip(&reused) {
        assert!(before.is_same(after));
    }
}

// Summary: Past the deadline, diagram building returns an `Err` saying it took too long.
#[test]
fn rendering_stops_after_the_deadline() {
    // Arrange: A flowchart with many nodes that takes a long time to draw.
    let chain: String = (0..250)
        .map(|i| format!("  N{i} --> N{}\n", i + 1))
        .collect();
    let code = format!("flowchart LR\n{chain}");

    // Act: Draw with a deadline of one millisecond.
    let result = draw(&code, TEST_COLORS, Duration::from_millis(1));

    // Assert: The result is an `Err` saying it took too long.
    assert_eq!(result, Err(DiagramError::TooSlow));
}

// Summary: Even when diagram building panics, the caller receives an `Err`.
#[test]
fn a_panic_while_rendering_becomes_an_error() {
    // Act: Pass a panicking function through the panic catcher.
    let result = catching_panics(|| panic!("panic while drawing"));

    // Assert: The result is an `Err` saying the diagram cannot be drawn.
    assert_eq!(result, Err(DiagramError::Panicked));
}

// Summary: Only a diagram whose logical size (width x height) exceeds `MAX_DIAGRAM_AREA` is treated
// as too large.
#[test]
fn only_diagrams_above_the_area_limit_are_too_large() {
    // Arrange: A viewBox whose area is exactly the limit and a viewBox that exceeds it by one.
    let svg = |width: u32, height: u32| format!("<svg viewBox=\"-24 -21 {width} {height}\">");

    // Act & Assert: Exactly the limit is not too large, and anything above is too large; an
    // unreadable viewBox is not too large.
    assert!(!is_too_large(&svg(2000, 2000)));
    assert!(is_too_large(&svg(2001, 2000)));
    assert!(!is_too_large("<svg>"));
}

const UNREACHABLE_DEADLINE: Duration = Duration::from_secs(60);

// Summary: A diagram larger than the limit becomes an `Err` saying it is too large to draw.
#[test]
fn a_huge_diagram_is_an_error() {
    // Arrange: A flowchart with 250 nodes chained horizontally, wider than fifty thousand.
    let chain: String = (0..250)
        .map(|i| format!("  N{i} --> N{}\n", i + 1))
        .collect();

    // Act: Draw with a long deadline that is not reached even under heavy load.
    let result = draw(
        &format!("flowchart LR\n{chain}"),
        TEST_COLORS,
        UNREACHABLE_DEADLINE,
    );

    // Assert: The result is an `Err` saying it is too large to draw.
    assert_eq!(result, Err(DiagramError::TooLarge));
}

// Summary: `Svg` values of the same string are equal and hash the same even with different `Arc`s,
// and differ when the strings differ.
#[test]
fn svgs_with_the_same_text_are_equal() {
    // Arrange: Two `Svg` values built separately from the same string, and an `Svg` of a different
    // string.
    let (first, second, other) = (Svg::new("<svg/>"), Svg::new("<svg/>"), Svg::new("<svg />"));

    // Act & Assert: The two are equal and hash the same, they do not share an `Arc`, and they are
    // not equal to the different string.
    let hash = |svg: &Svg| {
        let mut hasher = DefaultHasher::new();
        svg.hash(&mut hasher);
        hasher.finish()
    };
    assert_eq!(first, second);
    assert_eq!(hash(&first), hash(&second));
    assert!(!first.is_same(&second));
    assert!(first.is_same(&first.clone()));
    assert_ne!(first, other);
}

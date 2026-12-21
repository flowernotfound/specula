use super::*;

const LABELED_FLOWCHART: &str = "```mermaid\nflowchart TD\n  A[開始] -- はい --> B[終わり]\n```\n";

fn diagram_svg(text: &str) -> markdown::Svg {
    crate::parse_for_test(text)
        .into_iter()
        .find_map(|block| match block.kind {
            markdown::BlockKind::Mermaid { diagram, .. } => diagram.ok(),
            _ => None,
        })
        .expect("a diagram that can be drawn")
}

fn plain_svg(width: f32, height: f32) -> String {
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{width}\" height=\"{height}\"><rect width=\"{width}\" height=\"{height}\" fill=\"red\"/></svg>"
    )
}

// Summary: The image's pixels are at twice the detail of the SVG's logical size, and the original
// size is the logical size.
#[test]
fn pixels_are_twice_as_fine_as_the_logical_size() {
    // Act: Turn a 100x50 SVG into an image.
    let diagram = rasterize(&plain_svg(100.0, 50.0)).unwrap();

    // Assert: The pixels are 200x100, and the original size is 100x50.
    let pixels = diagram.image.size(0);
    assert_eq!((pixels.width.0, pixels.height.0), (200, 100));
    assert_eq!(diagram.size, size(px(100.0), px(50.0)));
}

// Summary: A flowchart diagram has non-transparent pixels, and a red fill is laid out in
// blue-green-red order (BGRA).
#[test]
fn a_diagram_has_painted_pixels_and_red_is_bgra() {
    // Arrange: A flowchart SVG with edge labels, and an SVG filled with red.
    let flowchart = diagram_svg(LABELED_FLOWCHART);
    let red = plain_svg(4.0, 4.0);

    // Act: Turn both into images.
    let diagram = rasterize(&flowchart).unwrap();
    let red = rasterize(&red).unwrap();

    // Assert: The diagram has non-transparent pixels.
    let bytes = diagram.image.as_bytes(0).unwrap();
    assert!(bytes.as_chunks::<4>().0.iter().any(|pixel| pixel[3] > 0));

    // Assert: The first pixel of the red image is (0, 0, 255, 255) in BGRA.
    assert_eq!(&red.image.as_bytes(0).unwrap()[..4], [0, 0, 255, 255]);
}

// Summary: A semi-transparent red becomes straight-alpha BGRA (blue near 255, alpha near 128), and
// unfilled areas stay 0.
#[test]
fn a_translucent_fill_becomes_straight_alpha_bgra() {
    // Arrange: An SVG with only the left half filled with red at opacity 0.5.
    let svg = "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"4\" height=\"2\"><rect width=\"2\" height=\"2\" fill=\"red\" fill-opacity=\"0.5\"/></svg>";

    // Act: Turn it into an image.
    let diagram = rasterize(svg).unwrap();

    // Assert: The first pixel is about (0, 0, 255, 128) in BGRA.
    let bytes = diagram.image.as_bytes(0).unwrap();
    let row = bytes.as_chunks::<4>().0;
    let (painted, empty) = (row[0], row[7]);
    assert_eq!((painted[0], painted[1]), (0, 0));
    assert!((254..=255).contains(&painted[2]), "{painted:?}");
    assert!((127..=128).contains(&painted[3]), "{painted:?}");

    // Assert: The rightmost pixel is (0, 0, 0, 0).
    assert_eq!(empty, [0, 0, 0, 0]);
}

// Summary: Japanese text in an SVG without a background is drawn as non-transparent pixels.
#[cfg(target_os = "macos")]
#[test]
fn japanese_text_is_painted() {
    // Arrange: An SVG with no background rectangle and only Japanese text.
    let svg = "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"120\" height=\"40\"><text x=\"0\" y=\"30\" font-size=\"30\">日本語</text></svg>";

    // Act: Turn it into an image.
    let diagram = rasterize(svg).unwrap();

    // Assert: There are non-transparent pixels.
    let bytes = diagram.image.as_bytes(0).unwrap();
    assert!(bytes.as_chunks::<4>().0.iter().any(|pixel| pixel[3] > 0));
}

// Summary: `<image href>` in a diagram SVG is not read, and the pixels of the referenced file do
// not appear.
#[test]
fn an_image_href_in_the_svg_is_not_loaded() {
    // Arrange: An SVG file filled with red, and an SVG that references only it with `<image>`.
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("red.svg");
    std::fs::write(&path, plain_svg(10.0, 10.0)).unwrap();
    let svg = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"10\" height=\"10\"><image href=\"{}\" width=\"10\" height=\"10\"/></svg>",
        path.display()
    );

    // Act: Turn it into an image.
    let diagram = rasterize(&svg).unwrap();

    // Assert: There are no non-transparent pixels.
    let bytes = diagram.image.as_bytes(0).unwrap();
    assert!(bytes.as_chunks::<4>().0.iter().all(|pixel| pixel[3] == 0));
}

// Summary: A diagram with a side over 8192 pixels has its scale lowered so the side is exactly 8192
// pixels, and the original size does not change.
#[test]
fn a_very_tall_diagram_is_scaled_down_to_the_pixel_limit() {
    // Act: Turn an SVG of height 20000 into an image.
    let diagram = rasterize(&plain_svg(10.0, 20_000.0)).unwrap();

    // Assert: The height in pixels is 8192, and the original size is 10x20000.
    assert_eq!(diagram.image.size(0).height.0, 8192);
    assert_eq!(diagram.size, size(px(10.0), px(20_000.0)));
}

// Summary: A diagram that fits in 8192 pixels at twice the detail stays at twice, without lowering
// the scale.
#[test]
fn a_wide_diagram_within_the_pixel_limit_keeps_the_scale() {
    // Act: Turn an SVG of width 4000 into an image.
    let diagram = rasterize(&plain_svg(4000.0, 10.0)).unwrap();

    // Assert: The pixels are 8000x20.
    let pixels = diagram.image.size(0);
    assert_eq!((pixels.width.0, pixels.height.0), (8000, 20));
}

// Summary: The pixel count of a diagram with a fractional size is the rounded-up value.
#[test]
fn a_fractional_size_rounds_the_pixels_up() {
    // Act: Turn a 100.25x50.25 SVG into an image.
    let diagram = rasterize(&plain_svg(100.25, 50.25)).unwrap();

    // Assert: The pixels are 201x101.
    let pixels = diagram.image.size(0);
    assert_eq!((pixels.width.0, pixels.height.0), (201, 101));
}

// Summary: The theme's diagram colors take the sunset values.
#[test]
fn the_diagram_colors_come_from_the_dusk_theme() {
    // Act: Build the diagram colors from the sunset theme.
    let colors = ui::theme::Theme::DUSK.diagram();

    // Assert: The background, box, border, text, line, group, note, and the eight series colors
    // take the sunset values.
    assert_eq!(
        colors,
        markdown::DiagramColors {
            edge_label: 0x15131c,
            node: 0x24202f,
            node_border: 0x3a3548,
            text: 0xddd8e8,
            line: 0x8c86a0,
            cluster: 0x1b1824,
            cluster_border: 0x2a2636,
            note: 0x2c2838,
            series: [
                0xff8a4c, 0xff5c8a, 0x7fd6d0, 0xffd97a, 0xd49cff, 0x8fa8ff, 0xa8e6a3, 0xff6b81,
            ],
        }
    );
}

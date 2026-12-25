use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};

use gpui::{
    AppContext as _, Context, Entity, IntoElement, Modifiers, Pixels, Render, TestAppContext,
    VisualTestContext, Window, div, px, size,
};
use http_client::{AsyncBody, FakeHttpClient};

use super::blocks::{ALERT_TITLE_GAP_PX, BODY_LINE_HEIGHT, BODY_PX, FOOTNOTE_PX};
use super::images::{ImageKey, ImageState, key_of};
use super::tests::{Opened, bind_all_keys, open, rewrite, sources};
use super::*;
use ui::test_support::{assert_eventually, draw};

fn png(width: u32, height: u32) -> Vec<u8> {
    fn chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
        let mut crc = 0xffff_ffffu32;
        for byte in kind.iter().chain(data) {
            crc ^= u32::from(*byte);
            for _ in 0..8 {
                crc = if crc & 1 == 1 {
                    (crc >> 1) ^ 0xedb8_8320
                } else {
                    crc >> 1
                };
            }
        }
        let mut out = (data.len() as u32).to_be_bytes().to_vec();
        out.extend(kind);
        out.extend(data);
        out.extend((!crc).to_be_bytes());
        out
    }
    let mut raw = Vec::new();
    for _ in 0..height {
        raw.push(0);
        raw.extend(std::iter::repeat_n([200u8, 30, 30, 255], width as usize).flatten());
    }
    let (mut a, mut b) = (1u32, 0u32);
    for byte in &raw {
        a = (a + u32::from(*byte)) % 65521;
        b = (b + a) % 65521;
    }
    let mut zlib = vec![0x78, 0x01];
    let mut blocks = raw.chunks(65535).peekable();
    while let Some(block) = blocks.next() {
        zlib.push(u8::from(blocks.peek().is_none()));
        zlib.extend((block.len() as u16).to_le_bytes());
        zlib.extend((!(block.len() as u16)).to_le_bytes());
        zlib.extend(block);
    }
    zlib.extend(((b << 16) | a).to_be_bytes());
    let mut header = width.to_be_bytes().to_vec();
    header.extend(height.to_be_bytes());
    header.extend([8, 6, 0, 0, 0]);
    let mut out = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
    out.extend(chunk(b"IHDR", &header));
    out.extend(chunk(b"IDAT", &zlib));
    out.extend(chunk(b"IEND", &[]));
    out
}

pub(super) fn svg(width: u32, height: u32) -> Vec<u8> {
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{width}\" height=\"{height}\"><rect width=\"{width}\" height=\"{height}\" fill=\"red\"/></svg>"
    )
    .into_bytes()
}

struct FakeWeb {
    requests: Arc<Mutex<Vec<String>>>,
    gate: async_channel::Sender<()>,
}

impl FakeWeb {
    fn install(cx: &mut TestAppContext, routes: Vec<(&'static str, Option<Vec<u8>>)>) -> FakeWeb {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let (gate, wait) = async_channel::bounded(1);
        let client = FakeHttpClient::create({
            let requests = requests.clone();
            move |request| {
                let url = request.uri().to_string();
                requests.lock().unwrap().push(url.clone());
                let body = routes
                    .iter()
                    .find(|(route, _)| *route == url)
                    .and_then(|(_, body)| body.clone());
                let wait = wait.clone();
                async move {
                    wait.recv().await.ok();
                    let response = http_client::http::Response::builder();
                    Ok(match body {
                        Some(bytes) => response.status(200).body(AsyncBody::from(bytes)),
                        None => response.status(500).body(AsyncBody::default()),
                    }
                    .unwrap())
                }
            }
        });
        cx.update(|cx| cx.set_http_client(client));
        FakeWeb { requests, gate }
    }

    fn release(&self) {
        self.gate.close();
    }

    fn requests(&self) -> Vec<String> {
        self.requests.lock().unwrap().clone()
    }
}

fn state(opened: &Opened, cx: &VisualTestContext, src: &str) -> ImageState {
    opened
        .markdown
        .read_with(cx, |view, _| view.images.state_of(src))
}

fn is_loaded(state: &ImageState) -> bool {
    matches!(state, ImageState::Loaded { .. })
}

fn is_failed(state: &ImageState) -> bool {
    matches!(state, ImageState::Failed)
}

fn is_loading(state: &ImageState) -> bool {
    matches!(state, ImageState::Loading)
}

pub(super) fn open_doc<'a>(
    cx: &'a mut TestAppContext,
    files: &[(&str, Vec<u8>)],
    markdown: &str,
) -> (Opened, &'a mut VisualTestContext) {
    let (opened, cx) = open(cx, "start\n");
    for (name, bytes) in files {
        let path = opened.dir.path().join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }
    cx.simulate_resize(size(px(1000.0), px(1600.0)));
    rewrite(&opened, cx, markdown);
    cx.executor().advance_clock(PARSE_DELAY * 2);
    assert_eventually(cx, "the preview was not refreshed", |cx| {
        sources(&opened, cx) != ["start\n"]
    });
    (opened, cx)
}

pub(super) fn wait_for_images(opened: &Opened, cx: &mut VisualTestContext, srcs: &[&str]) {
    assert_eventually(cx, "the image load did not finish", |cx| {
        srcs.iter().all(|src| !is_loading(&state(opened, cx, src)))
    });
    draw(cx);
}

pub(super) fn shown(cx: &mut VisualTestContext, selector: &'static str) -> (f32, f32) {
    let bounds = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} is drawn"));
    (bounds.size.width.into(), bounds.size.height.into())
}

pub(super) fn assert_size(actual: (f32, f32), expected: (f32, f32)) {
    assert!(
        (actual.0 - expected.0).abs() < 0.6 && (actual.1 - expected.1).abs() < 0.6,
        "{actual:?} != {expected:?}"
    );
}

// Summary: The load target of `src` is decided as in the table for each scheme and form of writing.
#[test]
fn key_of_resolves_src_by_scheme() {
    // Arrange: A base directory.
    let base = Path::new("/docs/guide");

    // Act & Assert: For each table row, https becomes remote, a value without a scheme becomes a
    // normalized absolute path from the base directory, and other schemes and empty values become
    // `None`.
    let path = |text: &str| Some(ImageKey::Path(text.into()));
    let url = |text: &str| Some(ImageKey::Url(text.to_owned()));
    let cases = [
        ("relative path", "a.png", path("/docs/guide/a.png")),
        ("parent directory", "../img/b.svg", path("/docs/img/b.svg")),
        ("current directory", "./a.png", path("/docs/guide/a.png")),
        ("absolute path", "/abs/c.png", path("/abs/c.png")),
        (
            "encoded character",
            "my%20pic.png",
            path("/docs/guide/my pic.png"),
        ),
        (
            "# and after is dropped",
            "a.png#x",
            path("/docs/guide/a.png"),
        ),
        (
            "? and after is dropped",
            "a.png?v=1",
            path("/docs/guide/a.png"),
        ),
        (
            "https keeps ? and drops #",
            "https://img.test/a.png?v=1#x",
            url("https://img.test/a.png?v=1"),
        ),
        (
            "uppercase https",
            "HTTPS://img.test/a.png",
            url("HTTPS://img.test/a.png"),
        ),
        ("http is not loaded", "http://img.test/a.png", None),
        ("data is not loaded", "data:image/png;base64,AAAA", None),
        ("file is not loaded", "file:///etc/passwd", None),
        ("an omitted scheme is not loaded", "//img.test/a.png", None),
        ("empty", "", None),
    ];
    for (name, src, expected) in cases {
        assert_eq!(key_of(src, Some(base)), expected, "{name}");
    }

    // Assert: Without a base directory, a relative path is `None`.
    assert_eq!(key_of("a.png", None), None);
}

// Summary: The display size is the given value when both `width` and `height` exist, a value
// decided from the original ratio when only one exists, and the original size when neither exists.
#[test]
fn specified_size_follows_width_and_height() {
    // Arrange: An image whose original is 400x200, and combinations of specifications.
    let natural = size(px(400.0), px(200.0));
    let with = |width, height| markdown::Image {
        src: "a.svg".to_owned(),
        alt: String::new(),
        width,
        height,
        link: None,
    };

    // Act & Assert: The display size for each combination is as in the table.
    let cases = [
        ("neither", with(None, None), size(px(400.0), px(200.0))),
        (
            "width only",
            with(Some(100.0), None),
            size(px(100.0), px(50.0)),
        ),
        (
            "height only",
            with(None, Some(50.0)),
            size(px(100.0), px(50.0)),
        ),
        (
            "both",
            with(Some(100.0), Some(100.0)),
            size(px(100.0), px(100.0)),
        ),
    ];
    for (name, image, expected) in cases {
        assert_eq!(
            super::images::specified_size(natural, &image),
            expected,
            "{name}"
        );
    }
}

// Summary: A local PNG and SVG are loaded and drawn at the original size, an image wider than the
// column shrinks to the column width keeping its ratio, and an image with `width` gets that width.
#[gpui::test]
fn local_images_are_drawn_fitted_to_the_column(cx: &mut TestAppContext) {
    // Arrange: Open a document with a PNG (30x20), an SVG (1200x300) wider than the column (900px),
    // a narrow SVG (100x50), and `<img>` tags on an SVG whose original is 400x200 with width only,
    // width and height, and height only.
    let markdown = "![png](a.png)\n\n![wide](img/wide.svg)\n\n![narrow](./img/narrow.svg)\n\n<img src=\"img/sized.svg\" width=\"100\">\n\n<img src=\"img/both.svg\" width=\"100\" height=\"100\">\n\n<img src=\"img/tall.svg\" height=\"50\">\n";
    let files = [
        ("a.png", png(30, 20)),
        ("img/wide.svg", svg(1200, 300)),
        ("img/narrow.svg", svg(100, 50)),
        ("img/sized.svg", svg(400, 200)),
        ("img/both.svg", svg(400, 200)),
        ("img/tall.svg", svg(400, 200)),
    ];
    let (opened, cx) = open_doc(cx, &files, markdown);

    // Act: Wait for loading to finish and draw.
    wait_for_images(
        &opened,
        cx,
        &[
            "a.png",
            "img/wide.svg",
            "./img/narrow.svg",
            "img/sized.svg",
            "img/both.svg",
            "img/tall.svg",
        ],
    );

    // Assert: All are `Loaded`; the PNG and the narrow SVG are at the original size, the wide SVG
    // is width 900 with the same ratio, width only gives width 100 with the height from the ratio,
    // both given use those values, and height only gives height 50 with the width from the ratio.
    for src in [
        "a.png",
        "img/wide.svg",
        "./img/narrow.svg",
        "img/sized.svg",
        "img/both.svg",
        "img/tall.svg",
    ] {
        assert!(is_loaded(&state(&opened, cx, src)), "{src}");
    }
    assert_size(shown(cx, "image:a.png"), (30.0, 20.0));
    assert_size(shown(cx, "image:img/wide.svg"), (900.0, 225.0));
    assert_size(shown(cx, "image:./img/narrow.svg"), (100.0, 50.0));
    assert_size(shown(cx, "image:img/sized.svg"), (100.0, 50.0));
    assert_size(shown(cx, "image:img/both.svg"), (100.0, 100.0));
    assert_size(shown(cx, "image:img/tall.svg"), (100.0, 50.0));
}

// Summary: An `<img>` with `align="center"` is drawn centered in the column at the given width.
#[gpui::test]
fn centered_html_image_is_drawn_in_the_middle(cx: &mut TestAppContext) {
    // Arrange: Open an `<img>` of width 200 wrapped in a centering `<p>`, an image that is not
    // centered, and an image that spreads to the full column width.
    let markdown = "<p align=\"center\"><img src=\"mid.svg\" width=\"200\"></p>\n\n![left](left.svg)\n\n![wide](wide.svg)\n";
    let files = [
        ("mid.svg", svg(400, 400)),
        ("left.svg", svg(200, 200)),
        ("wide.svg", svg(1200, 100)),
    ];
    let (opened, cx) = open_doc(cx, &files, markdown);

    // Act: Wait for loading to finish and draw.
    wait_for_images(&opened, cx, &["mid.svg", "left.svg", "wide.svg"]);

    // Assert: The centered image is 200 wide and 200 tall, and its center is at the center of the
    // column (the full-width image). The non-centered image starts at the left edge of the column.
    assert_size(shown(cx, "image:mid.svg"), (200.0, 200.0));
    let mid = cx.debug_bounds("image:mid.svg").unwrap();
    let left = cx.debug_bounds("image:left.svg").unwrap();
    let column = cx.debug_bounds("image:wide.svg").unwrap();
    assert_eq!(left.left(), column.left());
    assert!((mid.center().x - column.center().x).abs() < px(1.0));
}

// Summary: Images in a paragraph of images only line up horizontally, and wrap when they do not fit
// in the column.
#[gpui::test]
fn images_of_a_paragraph_sit_side_by_side_and_wrap(cx: &mut TestAppContext) {
    // Arrange: Write three images of width 400 in one paragraph (400 + 4 + 400 fits in 900, and the
    // third goes to the next row).
    let markdown = "![a](a.svg) ![b](b.svg) ![c](c.svg)\n";
    let files = [
        ("a.svg", svg(400, 100)),
        ("b.svg", svg(400, 100)),
        ("c.svg", svg(400, 100)),
    ];
    let (opened, cx) = open_doc(cx, &files, markdown);

    // Act: Wait for loading to finish and draw.
    wait_for_images(&opened, cx, &["a.svg", "b.svg", "c.svg"]);

    // Assert: The first and second are on the same row with a 4px gap, and the third comes on the
    // row below the first with a 4px gap.
    let [a, b, c] = ["image:a.svg", "image:b.svg", "image:c.svg"]
        .map(|selector| cx.debug_bounds(selector).unwrap());
    assert_eq!(a.top(), b.top());
    assert!((b.left() - a.right() - px(4.0)).abs() < px(0.01));
    assert_eq!(c.left(), a.left());
    assert!((c.top() - a.bottom() - px(4.0)).abs() < px(0.01));
}

// Summary: An https image is fetched and drawn, an http image is not fetched and becomes alt text,
// and nothing is drawn while loading.
#[gpui::test]
fn only_https_images_are_fetched(cx: &mut TestAppContext) {
    // Arrange: Install a fake client that can fetch https images (with the response held back), and
    // open a document with an https image and an http image.
    let web = FakeWeb::install(cx, vec![("https://img.test/a.svg", Some(svg(60, 30)))]);
    let markdown = "![secure](https://img.test/a.svg)\n\n![plain](http://img.test/b.svg)\n";
    let (opened, cx) = open_doc(cx, &[], markdown);
    draw(cx);

    // Assert: While waiting for the response, the https image is loading and nothing is drawn, and
    // the http image is a failure and shows its alt text.
    assert!(is_loading(&state(&opened, cx, "https://img.test/a.svg")));
    assert!(is_failed(&state(&opened, cx, "http://img.test/b.svg")));
    assert!(cx.debug_bounds("image:https://img.test/a.svg").is_none());
    assert!(cx.debug_bounds("image-alt:secure").is_none());
    assert!(cx.debug_bounds("image-alt:plain").is_some());

    // Act: Return the response.
    web.release();
    wait_for_images(&opened, cx, &["https://img.test/a.svg"]);

    // Assert: Only the https image gets one request, becomes `Loaded`, and is drawn.
    assert_eq!(web.requests(), ["https://img.test/a.svg"]);
    assert!(is_loaded(&state(&opened, cx, "https://img.test/a.svg")));
    assert_size(shown(cx, "image:https://img.test/a.svg"), (60.0, 30.0));
}

// Summary: Even if the same image is written twice in one document, it is loaded once, rewriting
// the document does not reload it, and an image that is no longer used leaves the table.
#[gpui::test]
fn an_image_is_loaded_once_per_view(cx: &mut TestAppContext) {
    // Arrange: Open a document with the same https image written twice, using a fake client that
    // returns the response.
    let web = FakeWeb::install(cx, vec![("https://img.test/a.svg", Some(svg(60, 30)))]);
    web.release();
    let markdown = "![one](https://img.test/a.svg)\n\n![two](https://img.test/a.svg)\n";
    let (opened, cx) = open_doc(cx, &[], markdown);
    wait_for_images(&opened, cx, &["https://img.test/a.svg"]);

    // Assert: There is one request, and both blocks are at least the image height (30px).
    assert_eq!(web.requests(), ["https://img.test/a.svg"]);
    let list = opened.markdown.read_with(cx, |view, _| view.list_state());
    for block in 0..2 {
        assert!(list.bounds_for_item(block).unwrap().size.height >= px(30.0));
    }

    // Act: Keep the image, add a paragraph after it, and rewrite.
    rewrite(&opened, cx, &format!("{markdown}\nafter\n"));
    cx.executor().advance_clock(PARSE_DELAY * 2);
    assert_eventually(cx, "the preview was not refreshed", |cx| {
        sources(&opened, cx).len() == 3
    });

    // Assert: The requests do not increase, and the image stays as one entry in the table.
    assert_eq!(web.requests(), ["https://img.test/a.svg"]);
    assert_eq!(
        opened.markdown.read_with(cx, |view, _| view.images.len()),
        1
    );

    // Act: Delete all images and rewrite.
    rewrite(&opened, cx, "after\n");
    cx.executor().advance_clock(PARSE_DELAY * 2);
    assert_eventually(cx, "the preview was not refreshed", |cx| {
        sources(&opened, cx) == ["after\n"]
    });

    // Assert: An image that no block uses leaves the table.
    assert_eq!(
        opened.markdown.read_with(cx, |view, _| view.images.len()),
        0
    );
}

// Summary: A missing file, a broken PNG, and a URL that could not be fetched each fail, with alt
// text drawn and no image drawn.
#[gpui::test]
fn images_that_cannot_be_read_show_the_alt_text(cx: &mut TestAppContext) {
    // Arrange: Open a document with a missing file, a `broken.png` whose content is not a PNG, and
    // a URL that returns 500.
    let web = FakeWeb::install(cx, vec![]);
    web.release();
    let markdown =
        "![missing](none.png)\n\n![broken](broken.png)\n\n![remote](https://img.test/x.png)\n";
    let files = [("broken.png", b"not an image".to_vec())];
    let (opened, cx) = open_doc(cx, &files, markdown);

    // Act: Wait for loading to finish and draw.
    wait_for_images(
        &opened,
        cx,
        &["none.png", "broken.png", "https://img.test/x.png"],
    );

    // Assert: All three are `Failed`, the alt text is drawn, and no image is drawn.
    for src in ["none.png", "broken.png", "https://img.test/x.png"] {
        assert!(is_failed(&state(&opened, cx, src)), "{src}");
    }
    for selector in ["image-alt:missing", "image-alt:broken", "image-alt:remote"] {
        assert!(cx.debug_bounds(selector).is_some(), "{selector}");
    }
    for selector in [
        "image:none.png",
        "image:broken.png",
        "image:https://img.test/x.png",
    ] {
        assert!(cx.debug_bounds(selector).is_none(), "{selector}");
    }
    assert_eq!(web.requests(), ["https://img.test/x.png"]);
}

// Summary: When an image finishes loading, the height of its block changes to fit the image, and
// the next block comes below the image without overlapping.
#[gpui::test]
fn a_loaded_image_makes_room_before_the_next_block(cx: &mut TestAppContext) {
    // Arrange: With a fake client that holds back the response, open a document with an image block
    // and a paragraph, and draw it while still loading.
    let web = FakeWeb::install(cx, vec![("https://img.test/a.svg", Some(svg(300, 200)))]);
    let (opened, cx) = open_doc(cx, &[], "![a](https://img.test/a.svg)\n\nnext\n");
    draw(cx);
    let list = opened.markdown.read_with(cx, |view, _| view.list_state());
    let before_image = list.bounds_for_item(0).unwrap();
    let before_next = list.bounds_for_item(1).unwrap();

    // Act: Return the response, wait for loading to finish, and draw.
    web.release();
    wait_for_images(&opened, cx, &["https://img.test/a.svg"]);

    // Assert: The image block grows taller by the image height (200px), the next block moves down
    // by the same amount, and starts below the bottom edge of the image.
    let after_image = list.bounds_for_item(0).unwrap();
    let after_next = list.bounds_for_item(1).unwrap();
    assert!((after_image.size.height - before_image.size.height - px(200.0)).abs() < px(0.6));
    assert!((after_next.top() - before_next.top() - px(200.0)).abs() < px(0.6));
    let image = cx.debug_bounds("image:https://img.test/a.svg").unwrap();
    assert!(after_next.top() >= image.bottom());
}

// Summary: `src` values that point to the same file in different forms of writing merge into one
// table entry, and are loaded once.
#[gpui::test]
fn different_spellings_of_one_file_share_one_entry(cx: &mut TestAppContext) {
    // Arrange: Open a document that writes `d/a.svg` in three forms: `d/a.svg`, `./d/a.svg`, and
    // `d/../d/a.svg`.
    let markdown = "![x](d/a.svg)\n\n![y](./d/a.svg)\n\n![z](d/../d/a.svg)\n";
    let (opened, cx) = open_doc(cx, &[("d/a.svg", svg(40, 20))], markdown);

    // Act: Wait for loading to finish.
    wait_for_images(&opened, cx, &["d/a.svg"]);

    // Assert: The table has one entry, loading happened once, and all three forms are `Loaded`.
    assert_eq!(
        opened.markdown.read_with(cx, |view, _| view.images.len()),
        1
    );
    assert_eq!(
        opened.markdown.read_with(cx, |view, _| view.images.loads),
        1
    );
    for src in ["d/a.svg", "./d/a.svg", "d/../d/a.svg"] {
        assert!(is_loaded(&state(&opened, cx, src)), "{src}");
    }
}

// Summary: When an image of an already measured item below the screen finishes loading, that item's
// height changes by the image's amount.
#[gpui::test]
fn a_block_below_the_screen_is_remeasured_when_its_image_loads(cx: &mut TestAppContext) {
    // Arrange: With a fake client that holds back the response, open a document with an image block
    // and a paragraph after a run of long paragraphs, and draw it while still loading.
    let web = FakeWeb::install(cx, vec![("https://img.test/a.svg", Some(svg(300, 200)))]);
    let filler: String = (0..45)
        .map(|index| format!("paragraph {index}\n\n"))
        .collect();
    let markdown = format!("{filler}![a](https://img.test/a.svg)\n\nnext\n");
    let (opened, cx) = open_doc(cx, &[], &markdown);
    draw(cx);
    let list = opened.markdown.read_with(cx, |view, _| view.list_state());
    let (image_block, next_block) = (45, 46);
    let before_image = list.bounds_for_item(image_block).unwrap();
    let before_next = list.bounds_for_item(next_block).unwrap();
    assert!(before_image.top() > list.viewport_bounds().bottom());

    // Act: Return the response, wait for loading to finish, and draw.
    web.release();
    wait_for_images(&opened, cx, &["https://img.test/a.svg"]);

    // Assert: The image block grows taller by the image height (200px), and the next block moves
    // down by the same amount. Both stay off the screen.
    let after_image = list.bounds_for_item(image_block).unwrap();
    let after_next = list.bounds_for_item(next_block).unwrap();
    assert!((after_image.size.height - before_image.size.height - px(200.0)).abs() < px(0.6));
    assert!((after_next.top() - before_next.top() - px(200.0)).abs() < px(0.6));
    assert!(after_image.top() > list.viewport_bounds().bottom());
}

// Summary: Pressing an image wrapped in a link opens its destination in the same way as the link.
#[gpui::test]
fn clicking_a_linked_image_opens_its_link(cx: &mut TestAppContext) {
    // Arrange: Open a paragraph of two images, each wrapped in a link.
    let markdown = "[![a](x.svg)](https://a.test/) [![b](y.svg)](https://b.test/)\n";
    let files = [("x.svg", svg(100, 40)), ("y.svg", svg(100, 40))];
    let (opened, cx) = open_doc(cx, &files, markdown);
    wait_for_images(&opened, cx, &["x.svg", "y.svg"]);

    // Act: Press the second image.
    let second = cx.debug_bounds("image:y.svg").unwrap().center();
    cx.simulate_click(second, Modifiers::default());

    // Assert: The URL of the second link opens in the default app.
    assert_eq!(cx.opened_url().as_deref(), Some("https://b.test/"));

    // Act: Press the first image.
    let first = cx.debug_bounds("image:x.svg").unwrap().center();
    cx.simulate_click(first, Modifiers::default());

    // Assert: The URL of the first link opens.
    assert_eq!(cx.opened_url().as_deref(), Some("https://a.test/"));
}

// Summary: Over an image with a link the cursor is a pointing hand, and over an image without a
// link it stays an I-beam.
#[gpui::test]
fn cursor_over_an_image_follows_its_link(cx: &mut TestAppContext) {
    // Arrange: Open a paragraph with an image wrapped in a link and an image without a link.
    let markdown = "[![a](x.svg)](https://a.test/) ![b](y.svg)\n";
    let files = [("x.svg", svg(100, 40)), ("y.svg", svg(100, 40))];
    let (opened, cx) = open_doc(cx, &files, markdown);
    wait_for_images(&opened, cx, &["x.svg", "y.svg"]);
    let cursor_over = |cx: &mut VisualTestContext, selector: &'static str| {
        let center = cx.debug_bounds(selector).unwrap().center();
        cx.simulate_mouse_move(center, None, Modifiers::default());
        draw(cx);
        cx.read(|cx| cx.debug_state()["windows"][0]["cursor_style"].clone())
    };

    // Act & Assert: Over the image with a link, the cursor becomes a pointing hand.
    assert_eq!(cursor_over(cx, "image:x.svg"), "PointingHand");

    // Act & Assert: Over the image without a link, the cursor becomes an I-beam.
    assert_eq!(cursor_over(cx, "image:y.svg"), "IBeam");
}

pub(super) struct Holder {
    pub(super) file: Entity<file_view::FileView>,
    pub(super) markdown: Option<Entity<MarkdownView>>,
}

impl Render for Holder {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().children(self.markdown.clone())
    }
}

// Summary: When the preview is closed, the loaded images are held nowhere and are also removed from
// the draw cache.
#[gpui::test]
fn closing_the_preview_releases_the_images(cx: &mut TestAppContext) {
    // Arrange: Build a Markdown preview that contains images, and load and draw the images.
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("a.svg"), svg(40, 40)).unwrap();
    let path = dir.path().join("note.md");
    fs::write(&path, "![a](a.svg)\n").unwrap();
    cx.executor().allow_parking();
    cx.update(ui::test_support::install_defaults);
    cx.update(bind_all_keys);
    let (holder, cx) = cx.add_window_view(|window, cx| Holder {
        file: cx.new(|cx| file_view::FileView::new(path, window, cx)),
        markdown: None,
    });
    let file = holder.read_with(cx, |holder, _| holder.file.clone());
    let markdown = cx.new(|cx| MarkdownView::new(&file, cx));
    holder.update(cx, |holder, _| holder.markdown = Some(markdown.clone()));
    cx.simulate_resize(size(px(800.0), px(600.0)));
    assert_eventually(cx, "the image was not loaded", |cx| {
        markdown.read_with(cx, |view, _| !view.images.loaded_images().is_empty())
    });
    draw(cx);
    assert!(cx.debug_bounds("image:a.svg").is_some());
    let weak = markdown.read_with(cx, |view, _| {
        Arc::downgrade(&view.images.loaded_images()[0])
    });
    assert!(weak.upgrade().is_some());
    let atlas_drops = markdown.read_with(cx, |view, _| view.images.atlas_drops.clone());
    assert_eq!(atlas_drops.get(), 0);

    // Act: Remove it from the display and release the preview.
    holder.update(cx, |holder, cx| {
        holder.markdown = None;
        cx.notify();
    });
    drop(markdown);
    draw(cx);

    // Assert: No `Arc` reference remains (a `Weak` cannot be resolved), and the one loaded image
    // has been removed from the draw cache.
    assert!(weak.upgrade().is_none());
    assert_eq!(atlas_drops.get(), 1);
}

// Summary: The five alert kinds each have their own color and name.
#[test]
fn each_alert_has_its_name_and_color() {
    use markdown::Alert;

    // Act & Assert: The names and colors of the five kinds are as in the theme's alert fields and
    // the table.
    let theme = ui::theme::Theme::DUSK;
    let colors = theme.markdown.alerts;
    let table = [
        (Alert::Note, "Note", colors.note),
        (Alert::Tip, "Tip", colors.tip),
        (Alert::Important, "Important", colors.important),
        (Alert::Warning, "Warning", colors.warning),
        (Alert::Caution, "Caution", colors.caution),
    ];
    for (alert, name, color) in table {
        assert_eq!(super::blocks::alert_style(&theme, alert), (name, color));
    }
}

fn block_height(markdown: &str, cx: &mut TestAppContext) -> Pixels {
    let blocks = crate::parse_for_test(markdown);
    let code = blocks::CodeSpans::of(&blocks);
    let (_, cx) = cx.add_window_view(|_, _| gpui::Empty);
    let layouts = Layouts::default();
    let images = images::ImageView::default();
    cx.draw(
        gpui::point(px(0.0), px(0.0)),
        size(px(600.0), px(600.0)),
        |_, _| {
            let decor = Decor::new(
                0,
                &|_, _, _| Vec::new(),
                &layouts,
                &images,
                &crate::texts::EN,
            );
            div()
                .w(px(600.0))
                .debug_selector(|| "root".into())
                .child(blocks::block(
                    &ui::theme::Theme::DUSK,
                    &blocks[0].kind,
                    &code,
                    &decor,
                ))
        },
    );
    cx.debug_bounds("root").unwrap().size.height
}

// Summary: An alert is taller than a quote with the same content by one row of its name and the
// gap.
#[gpui::test]
fn alert_adds_a_title_row(cx: &mut TestAppContext) {
    // Act: Draw a quote and an alert with the same body text.
    let quote = block_height("> text\n", cx);
    let alert = block_height("> [!NOTE]\n> text\n", cx);

    // Assert: The alert is taller than the quote by the height of one body row and the gap below
    // the name.
    let title_row = px(BODY_PX * BODY_LINE_HEIGHT + ALERT_TITLE_GAP_PX);
    assert!((alert - quote - title_row).abs() < px(1.0));
}

// Summary: A footnote definition uses smaller text than a body paragraph, so its row height is
// lower.
#[gpui::test]
fn footnote_text_is_smaller_than_a_paragraph(cx: &mut TestAppContext) {
    // Act: Draw a paragraph and a footnote definition with the same body text.
    let paragraph = block_height("text\n", cx);
    let footnote = block_height("[^1]: text\n", cx);

    // Assert: The paragraph is the height of one row of body text, and the definition is the height
    // of one row of footnote text.
    assert!((paragraph - px(BODY_PX * BODY_LINE_HEIGHT)).abs() < px(1.0));
    assert!((footnote - px(FOOTNOTE_PX * BODY_LINE_HEIGHT)).abs() < px(1.0));
}

// Summary: Pressing a footnote reference brings the block of its definition to the top.
#[gpui::test]
fn clicking_a_footnote_reference_scrolls_to_its_definition(cx: &mut TestAppContext) {
    // Arrange: Open a document where the first paragraph has a footnote reference, a run of long
    // paragraphs comes between, then the definition, and then another run of long paragraphs.
    let filler: String = (0..60)
        .map(|index| format!("paragraph {index}\n\n"))
        .collect();
    let markdown = format!("see[^note] here\n\n{filler}[^note]: the note\n\n{filler}");
    let (opened, cx) = open_doc(cx, &[], &markdown);
    let definition = sources(&opened, cx)
        .iter()
        .position(|source| source.starts_with("[^note]"))
        .expect("there is a definition block");
    let list = opened.markdown.read_with(cx, |view, _| view.list_state());
    assert_eq!(list.logical_scroll_top().item_ix, 0);

    // Act: Press the `[1]` in the first paragraph.
    let spot = opened
        .markdown
        .read_with(cx, |view, _| view.link_spot(0))
        .expect("there is a reference link");
    cx.simulate_click(spot, Modifiers::default());
    draw(cx);

    // Assert: The block of the definition comes to the top.
    assert_eq!(list.logical_scroll_top().item_ix, definition);
}

// Summary: The alt text of an image that cannot be drawn is labelled with the word of the
// language of the screens, and a switch changes the word at once.
#[gpui::test]
fn the_alt_text_of_a_failed_image_is_labelled_in_the_chosen_language(cx: &mut TestAppContext) {
    // Arrange: Open a document with an image that does not exist, and draw it.
    let (opened, cx) = open_doc(cx, &[], "![missing](none.png)\n");
    wait_for_images(&opened, cx, &["none.png"]);

    // Assert: The label is in English.
    assert!(cx.debug_bounds("image-alt-text:[Image: missing]").is_some());

    // Act: Switch the screens to Japanese.
    cx.update(|_, cx| ui::test_support::use_language(cx, ui::settings::Language::Ja));
    draw(cx);

    // Assert: The label is in Japanese.
    assert!(cx.debug_bounds("image-alt-text:[画像: missing]").is_some());
}

// Summary: The image word in the parsed text follows the language of the screens, and a switch
// parses the document again.
#[gpui::test]
fn the_image_word_in_the_text_follows_the_language(cx: &mut TestAppContext) {
    // Arrange: Open a document that has an image in a paragraph, and wait for the first parse.
    let (opened, cx) = open_doc(cx, &[], "a ![logo](x.png) b\n");
    let parses = opened.markdown.read_with(cx, |view, _| view.parse_runs());
    let paragraph = |opened: &Opened, cx: &mut VisualTestContext| {
        opened.markdown.read_with(cx, |view, _| {
            match &view.rendered.as_ref().unwrap().blocks[0].kind {
                markdown::BlockKind::Paragraph(content) => content.text.clone(),
                other => panic!("expected a paragraph: {other:?}"),
            }
        })
    };

    // Assert: The text uses the English word.
    assert_eq!(paragraph(&opened, cx), "a [Image: logo] b");

    // Act: Switch the screens to Japanese.
    cx.update(|_, cx| ui::test_support::use_language(cx, ui::settings::Language::Ja));

    // Assert: The document is parsed again, and the text uses the Japanese word.
    assert_eventually(cx, "the document was not parsed again", |cx| {
        opened.markdown.read_with(cx, |view, _| view.parse_runs()) > parses
            && paragraph(&opened, cx) == "a [画像: logo] b"
    });
}

// Summary: After the file is moved to another folder, relative images are looked for there
// without an edit.
#[gpui::test]
fn images_are_resolved_again_after_a_move(cx: &mut TestAppContext) {
    // Arrange: A preview whose image exists only in `sub/`.
    let (opened, cx) = open_doc(cx, &[("sub/a.svg", svg(40, 40))], "![a](a.svg)\n");
    wait_for_images(&opened, cx, &["a.svg"]);
    assert!(is_failed(&state(&opened, cx, "a.svg")));

    // Act: Move the file into `sub/`.
    let moved = opened.dir.path().join("sub/note.md");
    fs::rename(opened.path(), &moved).unwrap();
    opened.file.update(cx, |file, cx| file.set_path(moved, cx));
    cx.run_until_parked();

    // Assert: The image loads.
    assert_eventually(cx, "the image did not load", |cx| {
        is_loaded(&state(&opened, cx, "a.svg"))
    });
}

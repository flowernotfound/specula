use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui::{
    AppContext as _, Bounds, Entity, Modifiers, Pixels, RenderImage, ScrollDelta, ScrollEvent,
    TestAppContext, VisualTestContext, point, px, size,
};
use tempfile::TempDir;
use ui::test_support::{assert_eventually_in, draw, is_drawn};

use super::*;
use crate::test_support::{Page, encrypted_pdf, pdf};

const WIDTH: f32 = 800.0;
const HEIGHT: f32 = 628.0;

fn file(bytes: &[u8]) -> (TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.pdf");
    fs::write(&path, bytes).unwrap();
    (dir, path)
}

fn open<'a>(
    cx: &'a mut TestAppContext,
    path: &Path,
) -> (Entity<ImageView>, &'a mut VisualTestContext) {
    cx.update(|cx| {
        ui::test_support::install_defaults(cx);
        bind_keys(cx);
    });
    let path = path.to_path_buf();
    let window = cx.open_window(size(px(WIDTH), px(HEIGHT)), |_, cx| {
        ImageView::pdf(path, cx)
    });
    let view = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(*window, cx).into_mut();
    cx.run_until_parked();
    cx.update(|window, cx| {
        let handle = view.read(cx).focus_handle().clone();
        window.focus(&handle, cx);
        window.activate_window();
    });
    assert_eventually_in(&view, cx, "the PDF was not opened", |view| {
        !view.is_loading()
    });
    draw(cx);
    cx.run_until_parked();
    draw(cx);
    (view, cx)
}

fn pages(count: usize, width: u32, height: u32) -> Vec<u8> {
    pdf(&vec![Page::new(width, height); count])
}

fn zoom(view: &Entity<ImageView>, cx: &mut VisualTestContext) -> f32 {
    view.read_with(cx, |view, _| view.zoom()).expect("a zoom")
}

fn original(view: &Entity<ImageView>, cx: &mut VisualTestContext) -> (f32, f32) {
    let size = view
        .read_with(cx, |view, _| view.original_size())
        .expect("a size");
    (size.width, size.height)
}

fn drawn(view: &Entity<ImageView>, cx: &mut VisualTestContext) -> Vec<usize> {
    view.read_with(cx, |view, _| view.drawn_pages())
}

fn picture(view: &Entity<ImageView>, cx: &mut VisualTestContext, page: usize) -> Arc<RenderImage> {
    view.read_with(cx, |view, _| view.page_picture(page))
        .expect("the pixels of the page")
}

fn pixels(view: &Entity<ImageView>, cx: &mut VisualTestContext, page: usize) -> (i32, i32) {
    let size = picture(view, cx, page).size(0);
    (size.width.0, size.height.0)
}

fn in_atlas(cx: &mut VisualTestContext, image: &RenderImage) -> bool {
    cx.update(|window, _| window.has_image_frame_atlas_entry(image.id, 0))
}

fn bounds(cx: &mut VisualTestContext, selector: &'static str) -> Bounds<Pixels> {
    cx.debug_bounds(selector).expect(selector)
}

fn rect(x: f32, y: f32, width: f32, height: f32) -> Bounds<Pixels> {
    Bounds::new(point(px(x), px(y)), size(px(width), px(height)))
}

fn keys(cx: &mut VisualTestContext, keystroke: &str, times: usize) {
    for _ in 0..times {
        cx.simulate_keystrokes(keystroke);
    }
    draw(cx);
    cx.run_until_parked();
    draw(cx);
}

fn scroll(cx: &mut VisualTestContext, y: f32) {
    let position = point(px(400.0), px(300.0));
    cx.simulate_mouse_move(position, None, Modifiers::default());
    cx.simulate_event(ScrollEvent {
        position,
        delta: ScrollDelta::Pixels(point(px(0.0), px(y))),
        ..Default::default()
    });
    draw(cx);
    cx.run_until_parked();
    draw(cx);
}

fn resize(cx: &mut VisualTestContext, width: f32, height: f32) {
    cx.simulate_resize(size(px(width), px(height)));
    draw(cx);
    cx.run_until_parked();
    draw(cx);
}

fn settle_scale(cx: &mut VisualTestContext) {
    cx.executor().advance_clock(SCALE_SETTLE_DELAY);
    cx.run_until_parked();
    draw(cx);
}

fn screen_scale(cx: &mut VisualTestContext) -> f32 {
    cx.update(|window, _| window.scale_factor())
}

// Summary: The extension pdf in any case makes a PDF, and other names do not.
#[test]
fn pdfs_are_judged_by_the_extension() {
    let cases = [
        ("a.pdf", true),
        ("a.PDF", true),
        ("a.Pdf", true),
        ("a.png", false),
        ("pdf", false),
        (".pdf", false),
        ("a.pdf.txt", false),
    ];
    for (name, expected) in cases {
        // Act & Assert: The judgment is that of the case.
        assert_eq!(is_pdf(Path::new(name)), expected, "{name}");
    }
}

// Summary: The pages are in one column with gaps of 16 points, each in the middle, and the widest
// one is enlarged to the width of the area with the top of the first page at the top, and
// scrolling stops at the bottom of the last page.
#[gpui::test]
fn the_first_view_fits_the_widest_page_to_the_width(cx: &mut TestAppContext) {
    // Arrange: Three pages of different sizes, the widest 400 points.
    let (_dir, path) = file(&pdf(&[
        Page::new(200, 100),
        Page::new(400, 50),
        Page::new(100, 300),
    ]));

    // Act: Open it in an area of 800 by 600.
    let (view, cx) = open(cx, &path);

    // Assert: The column is 400 by 482 points, shown twice as large.
    assert_eq!(original(&view, cx), (400.0, 482.0));
    assert_eq!(zoom(&view, cx), 2.0);
    assert_eq!(
        bounds(cx, "image-view-page:0"),
        rect(200.0, 0.0, 400.0, 200.0)
    );
    assert_eq!(
        bounds(cx, "image-view-page:1"),
        rect(0.0, 232.0, 800.0, 100.0)
    );
    assert_eq!(
        bounds(cx, "image-view-page:2"),
        rect(300.0, 364.0, 200.0, 600.0)
    );

    // Act: Scroll far past the end.
    scroll(cx, -9000.0);

    // Assert: The bottom of the last page is at the bottom of the area.
    assert_eq!(
        bounds(cx, "image-view-page:2"),
        rect(300.0, 0.0, 200.0, 600.0)
    );
}

// Summary: An untouched view fits the width again on a resize, a zoomed one does not, and the
// reset key brings the fitting back.
#[gpui::test]
fn the_width_is_fitted_until_the_user_zooms(cx: &mut TestAppContext) {
    // Arrange: Pages 400 points wide.
    let (_dir, path) = file(&pages(3, 400, 400));
    let (view, cx) = open(cx, &path);

    // Act: Make the window narrower.
    resize(cx, 600.0, HEIGHT);

    // Assert: The width is fitted again.
    assert_eq!(zoom(&view, cx), 1.5);

    // Act: Zoom in, then widen the window.
    keys(cx, "cmd-=", 1);
    resize(cx, WIDTH, HEIGHT);

    // Assert: The zoom stays.
    assert!((zoom(&view, cx) - 1.8).abs() < 1e-4);

    // Act: Reset.
    keys(cx, "cmd-0", 1);

    // Assert: The width is fitted, not 100%.
    assert_eq!(zoom(&view, cx), 2.0);
}

// Summary: Only the pages in the area and one before and after them have pixels, and those of a
// page that leaves this range are released from the atlas.
#[gpui::test]
fn only_pages_near_the_area_keep_pixels(cx: &mut TestAppContext) {
    // Arrange: Ten pages, each 400 by 400 points, shown as 800 by 800 in an area 600 high.
    let (_dir, path) = file(&pages(10, 400, 400));

    // Act: Open it.
    let (view, cx) = open(cx, &path);

    // Assert: The first page and the next one are drawn.
    assert_eq!(drawn(&view, cx), [0, 1]);
    let first = picture(&view, cx, 0);
    assert!(in_atlas(cx, &first));

    // Act: Scroll to the top of the fifth page.
    scroll(cx, -4.0 * 832.0);

    // Assert: The fifth page and its neighbors are drawn, and the first left the atlas.
    assert_eq!(drawn(&view, cx), [3, 4, 5]);
    assert!(!in_atlas(cx, &first));

    // Act: Scroll so that the fifth and sixth pages are in the area.
    scroll(cx, -400.0);

    // Assert: One page beyond each of them is drawn too.
    assert_eq!(drawn(&view, cx), [3, 4, 5, 6]);
}

// Summary: A new zoom draws the pages again only after it has stayed for a while, with pixels for
// the zoom and the scale of the screen.
#[gpui::test]
fn pages_are_drawn_again_once_the_zoom_settles(cx: &mut TestAppContext) {
    // Arrange: A page shown twice as large.
    let (_dir, path) = file(&pages(1, 400, 400));
    let (view, cx) = open(cx, &path);
    let scale = screen_scale(cx);
    let first = (800.0 * scale) as i32;
    assert_eq!(pixels(&view, cx, 0), (first, first));

    // Act: Zoom in.
    let old = picture(&view, cx, 0);
    keys(cx, "cmd-=", 1);

    // Assert: The pixels are still the first ones.
    assert_eq!(pixels(&view, cx, 0), (first, first));
    assert_eq!(picture(&view, cx, 0).id, old.id);

    // Act: Let the zoom settle.
    settle_scale(cx);

    // Assert: The pixels are those of the new zoom, and the old ones left the atlas.
    let second = (400.0 * zoom(&view, cx) * scale).ceil() as i32;
    assert!(second > first);
    assert_eq!(pixels(&view, cx, 0), (second, second));
    assert!(!in_atlas(cx, &old));
}

// Summary: Every page in the area is drawn again at a new zoom.
#[gpui::test]
fn every_page_in_the_area_is_drawn_again(cx: &mut TestAppContext) {
    // Arrange: Pages shown as 800 by 400, two of them in an area 600 high.
    let (_dir, path) = file(&pages(3, 400, 200));
    let (view, cx) = open(cx, &path);
    let scale = screen_scale(cx);

    // Act: Zoom in and let it settle.
    keys(cx, "cmd-=", 1);
    settle_scale(cx);

    // Assert: Both pages have the pixels of the new zoom.
    let zoom = zoom(&view, cx);
    let expected = (
        (400.0 * zoom * scale).ceil() as i32,
        (200.0 * zoom * scale).ceil() as i32,
    );
    assert_eq!(pixels(&view, cx, 0), expected);
    assert_eq!(pixels(&view, cx, 1), expected);
}

// Summary: A page narrower than a twentieth of the area starts above 2000%, and zooming in there
// does not shrink it.
#[gpui::test]
fn zooming_in_on_a_narrow_page_never_shrinks_it(cx: &mut TestAppContext) {
    // Arrange: A page 10 points wide, shown 80 times as large.
    let (_dir, path) = file(&pages(1, 10, 10));
    let (view, cx) = open(cx, &path);
    assert_eq!(zoom(&view, cx), 80.0);

    // Act: Zoom in.
    keys(cx, "cmd-=", 1);

    // Assert: The zoom stays.
    assert_eq!(zoom(&view, cx), 80.0);

    // Act: Zoom out, then in twice.
    keys(cx, "cmd--", 1);
    keys(cx, "cmd-=", 2);

    // Assert: It is back at the fitting zoom and no further.
    assert_eq!(zoom(&view, cx), 80.0);
}

// Summary: A resize that puts another page at the middle updates the bar on the next frame.
#[gpui::test]
fn the_bar_asks_for_a_frame_for_a_new_page(cx: &mut TestAppContext) {
    // Arrange: A zoomed view with the second page just above the middle, and no frame left to
    // deliver.
    let (_dir, path) = file(&pages(3, 400, 400));
    let (_view, cx) = open(cx, &path);
    keys(cx, "cmd-=", 1);
    settle_scale(cx);
    scroll(cx, -640.0);
    assert!(is_drawn(
        cx,
        "image-view-page-position:Page 2 of 3".to_string()
    ));
    ui::test_support::advance_frame(cx);
    draw(cx);

    // Act: Make the window lower and deliver the frame.
    cx.simulate_resize(size(px(WIDTH), px(428.0)));
    cx.run_until_parked();
    ui::test_support::advance_frame(cx);
    cx.run_until_parked();

    // Assert: The bar has the first page.
    assert!(is_drawn(
        cx,
        "image-view-page-position:Page 1 of 3".to_string()
    ));
}

// Summary: The pixels of a page stop at 16384 on a side and at 32 million in total.
#[gpui::test]
fn the_pixels_of_a_page_are_capped(cx: &mut TestAppContext) {
    // Arrange: A square page of 400 by 400 points.
    let (_dir, path) = file(&pages(1, 400, 400));
    let (view, cx) = open(cx, &path);

    // Act: Zoom in to the end and let it settle.
    keys(cx, "cmd-=", 40);
    settle_scale(cx);

    // Assert: The total is capped.
    assert_eq!(zoom(&view, cx), 20.0);
    assert_eq!(pixels(&view, cx, 0), (5656, 5656));

    // Act: Replace it with a long thin page, and zoom in to the end.
    fs::write(&path, pages(1, 2000, 10)).unwrap();
    view.update(cx, |view, cx| view.reload(cx));
    assert_eventually_in(&view, cx, "the new page was not opened", |view| {
        view.original_size()
            .is_some_and(|size| size.width == 2000.0)
    });
    draw(cx);
    keys(cx, "cmd-=", 40);
    settle_scale(cx);

    // Assert: The longer side is capped.
    assert_eq!(pixels(&view, cx, 0), (16384, 82));
}

// Summary: The bar shows the number of the page at the middle of the height, or of the page above
// a gap there, with the number of pages and the zoom, in the language of the screens.
#[gpui::test]
fn the_bar_shows_the_page_at_the_middle(cx: &mut TestAppContext) {
    // Arrange: Three pages, each 800 high with gaps of 32.
    let (_dir, path) = file(&pages(3, 400, 400));

    // Act: Open it.
    let (_view, cx) = open(cx, &path);

    // Assert: The first page and the zoom are shown.
    assert!(is_drawn(
        cx,
        "image-view-page-position:Page 1 of 3".to_string()
    ));
    assert!(is_drawn(cx, "image-view-zoom:200%".to_string()));
    assert!(!is_drawn(cx, "image-view-size:400 × 1232".to_string()));

    // Act: Scroll until the middle is in the gap below the first page.
    scroll(cx, -515.0);

    // Assert: The page above the gap is shown.
    assert!(is_drawn(
        cx,
        "image-view-page-position:Page 1 of 3".to_string()
    ));

    // Act: Scroll until the middle is in the second page and the top is in the first.
    scroll(cx, -25.0);

    // Assert: The second page is shown.
    assert!(is_drawn(
        cx,
        "image-view-page-position:Page 2 of 3".to_string()
    ));

    // Act: Switch the screens to Japanese.
    cx.update(|_, cx| ui::test_support::use_language(cx, ui::settings::Language::Ja));
    draw(cx);

    // Assert: The position is in Japanese.
    assert!(is_drawn(
        cx,
        "image-view-page-position:2 / 3 ページ".to_string()
    ));
}

// Summary: A broken PDF or one without pages, and one that needs a password, each show their
// reason in English and in Japanese.
#[gpui::test]
fn an_unreadable_pdf_shows_its_reason(cx: &mut TestAppContext) {
    // Arrange: A view of a text named as a PDF.
    let (_dir, path) = file(b"not a PDF\n");
    let (view, cx) = open(cx, &path);
    let cases = [
        (
            b"not a PDF\n".to_vec(),
            "This file is damaged, has no pages, or isn't a PDF.",
            "ファイルが壊れているか、ページが無いか、PDF ではありません",
        ),
        (
            encrypted_pdf("secret"),
            "This PDF is protected by a password.",
            "パスワードで保護された PDF です",
        ),
        (
            pdf(&[]),
            "This file is damaged, has no pages, or isn't a PDF.",
            "ファイルが壊れているか、ページが無いか、PDF ではありません",
        ),
    ];
    for (bytes, english, japanese) in cases {
        // Act: Read the file of the case.
        cx.update(|_, cx| ui::test_support::use_language(cx, ui::settings::Language::En));
        fs::write(&path, bytes).unwrap();
        view.update(cx, |view, cx| view.reload(cx));
        cx.run_until_parked();
        draw(cx);

        // Assert: The failure and the reason are in English.
        assert!(is_drawn(
            cx,
            "image-view-failed:Couldn't load the PDF".to_string()
        ));
        assert!(is_drawn(cx, format!("image-view-error:{english}")));

        // Act: Switch the screens to Japanese.
        cx.update(|_, cx| ui::test_support::use_language(cx, ui::settings::Language::Ja));
        draw(cx);

        // Assert: They are in Japanese.
        assert!(is_drawn(
            cx,
            "image-view-failed:PDF を読み込めません".to_string()
        ));
        assert!(is_drawn(cx, format!("image-view-error:{japanese}")));
    }
}

// Summary: A PDF that may not be read shows the message of the system.
#[gpui::test]
fn a_pdf_without_read_permission_shows_why(cx: &mut TestAppContext) {
    // Arrange: A PDF that nobody may read.
    let (_dir, path) = file(&pages(1, 400, 400));
    fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).unwrap();
    let reason = fs::read(&path).unwrap_err();

    // Act: Open it.
    let (_view, cx) = open(cx, &path);
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();

    // Assert: The reason is the message.
    assert!(is_drawn(cx, format!("image-view-error:{reason}")));
}

// Summary: A reload with pages laid out differently in a column of the same size fits the width
// again.
#[gpui::test]
fn a_reload_with_another_layout_fits_again(cx: &mut TestAppContext) {
    // Arrange: A short page above a square one, zoomed in.
    let (_dir, path) = file(&pdf(&[Page::new(400, 200), Page::new(400, 400)]));
    let (view, cx) = open(cx, &path);
    keys(cx, "cmd-=", 1);
    settle_scale(cx);
    let old = picture(&view, cx, 0);

    // Act: Swap the pages and reload.
    fs::write(&path, pdf(&[Page::new(400, 400), Page::new(400, 200)])).unwrap();
    view.update(cx, |view, cx| view.reload(cx));
    assert_eventually_in(&view, cx, "the new pages were not drawn", |view| {
        view.page_picture(0).is_some_and(|image| image.id != old.id)
    });
    draw(cx);
    draw(cx);

    // Assert: The width is fitted again from the top.
    assert_eq!(zoom(&view, cx), 2.0);
    assert_eq!(
        bounds(cx, "image-view-page:0"),
        rect(0.0, 0.0, 800.0, 800.0)
    );
}

// Summary: A rewritten PDF is drawn anew, with the zoom and position kept while the number and
// sizes of the pages stay, and fitted again when they change.
#[gpui::test]
fn a_reload_draws_the_new_pages(cx: &mut TestAppContext) {
    // Arrange: Three white pages, zoomed and scrolled.
    let (_dir, path) = file(&pages(3, 400, 400));
    let (view, cx) = open(cx, &path);
    keys(cx, "cmd-=", 1);
    settle_scale(cx);
    scroll(cx, -100.0);
    let zoomed = zoom(&view, cx);
    let position = bounds(cx, "image-view-page:0");
    let old = picture(&view, cx, 0);
    assert!(in_atlas(cx, &old));

    // Act: Fill the pages with black and reload.
    let black = Page::new(400, 400).with_black_rect(0, 0, 400, 400);
    fs::write(&path, pdf(&vec![black; 3])).unwrap();
    view.update(cx, |view, cx| view.reload(cx));
    assert_eventually_in(&view, cx, "the new pages were not drawn", |view| {
        view.page_picture(0).is_some_and(|image| image.id != old.id)
    });
    draw(cx);

    // Assert: The new pixels are black, the old ones are released and nothing moved.
    let new = picture(&view, cx, 0);
    assert_eq!(
        new.as_bytes(0).map(|bytes| &bytes[..4]),
        Some(&[0, 0, 0, 255][..])
    );
    assert!(!in_atlas(cx, &old));
    assert_eq!(zoom(&view, cx), zoomed);
    assert_eq!(bounds(cx, "image-view-page:0"), position);

    // Act: Write pages of another width and reload.
    fs::write(&path, pages(3, 200, 400)).unwrap();
    view.update(cx, |view, cx| view.reload(cx));
    assert_eventually_in(&view, cx, "the new sizes were not read", |view| {
        view.original_size().is_some_and(|size| size.width == 200.0)
    });
    draw(cx);
    draw(cx);

    // Assert: The width is fitted again from the top.
    assert_eq!(zoom(&view, cx), 4.0);
    assert_eq!(
        bounds(cx, "image-view-page:0").origin,
        point(px(0.0), px(0.0))
    );

    // Act: Zoom out, then add a page and reload.
    keys(cx, "cmd--", 1);
    fs::write(&path, pages(4, 200, 400)).unwrap();
    view.update(cx, |view, cx| view.reload(cx));
    assert_eventually_in(&view, cx, "the added page was not read", |view| {
        view.original_size()
            .is_some_and(|size| size.height == 1648.0)
    });
    draw(cx);
    draw(cx);

    // Assert: The width is fitted again.
    assert_eq!(zoom(&view, cx), 4.0);
}

// Summary: A turned page takes its turned width and height in the column.
#[gpui::test]
fn a_rotated_page_is_laid_out_turned(cx: &mut TestAppContext) {
    // Arrange: A wide page turned by 90 degrees.
    let (_dir, path) = file(&pdf(&[Page::new(400, 200).rotated(90)]));

    // Act: Open it.
    let (view, cx) = open(cx, &path);

    // Assert: It is tall.
    assert_eq!(original(&view, cx), (200.0, 400.0));
    assert_eq!(
        bounds(cx, "image-view-page:0"),
        rect(0.0, 0.0, 800.0, 1600.0)
    );
}

// Summary: A deleted PDF keeps its pages and marks the title.
#[gpui::test]
fn a_deleted_pdf_keeps_its_pages(cx: &mut TestAppContext) {
    // Arrange: An open PDF.
    let (_dir, path) = file(&pages(1, 400, 400));
    let (view, cx) = open(cx, &path);

    // Act: Delete the file and reload.
    fs::remove_file(&path).unwrap();
    view.update(cx, |view, cx| view.reload(cx));
    cx.run_until_parked();

    // Assert: The title is marked and the page stays.
    assert_eq!(
        view.read_with(cx, |view, cx| view.title(cx)),
        "a.pdf (Deleted)"
    );
    assert_eq!(drawn(&view, cx), [0]);
}

struct Hideable {
    view: Entity<ImageView>,
    shown: bool,
}

impl Render for Hideable {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .children(self.shown.then(|| self.view.clone()))
    }
}

// Summary: A PDF view draws no page until it is on screen, releases the pixels when it is hidden
// and draws them again when it is shown.
#[gpui::test]
fn a_hidden_pdf_keeps_no_pixels(cx: &mut TestAppContext) {
    // Arrange: A view of a PDF that is not on screen.
    let (_dir, path) = file(&pages(1, 400, 400));
    cx.update(ui::test_support::install_defaults);
    let window = cx.open_window(size(px(WIDTH), px(HEIGHT)), |_, cx| Hideable {
        view: cx.new(|cx| ImageView::pdf(path, cx)),
        shown: false,
    });
    let root = window.root(cx).unwrap();
    let view = root.read_with(cx, |root, _| root.view.clone());
    let cx = VisualTestContext::from_window(*window, cx).into_mut();
    assert_eventually_in(&view, cx, "the PDF was not opened", |view| {
        !view.is_loading()
    });
    draw(cx);
    let set_shown = |cx: &mut VisualTestContext, shown: bool| {
        root.update(cx, |root, cx| {
            root.shown = shown;
            cx.notify();
        });
        draw(cx);
        cx.run_until_parked();
        draw(cx);
    };

    // Assert: Nothing is drawn.
    assert!(drawn(&view, cx).is_empty());

    // Act: Show it.
    set_shown(cx, true);

    // Assert: The page is drawn.
    let shown = picture(&view, cx, 0);
    assert!(in_atlas(cx, &shown));

    // Act: Hide it.
    set_shown(cx, false);

    // Assert: The pixels are released.
    assert!(drawn(&view, cx).is_empty());
    assert!(!in_atlas(cx, &shown));

    // Act: Show it again.
    set_shown(cx, true);

    // Assert: The page is drawn again.
    assert_eq!(drawn(&view, cx), [0]);
}

// Summary: A zoom that has not settled when the view is hidden draws nothing afterwards.
#[gpui::test]
fn a_pdf_hidden_before_the_zoom_settles_draws_nothing(cx: &mut TestAppContext) {
    // Arrange: A PDF on screen, zoomed a moment ago.
    let (_dir, path) = file(&pages(1, 400, 400));
    cx.update(|cx| {
        ui::test_support::install_defaults(cx);
        bind_keys(cx);
    });
    let window = cx.open_window(size(px(WIDTH), px(HEIGHT)), |_, cx| Hideable {
        view: cx.new(|cx| ImageView::pdf(path, cx)),
        shown: true,
    });
    let root = window.root(cx).unwrap();
    let view = root.read_with(cx, |root, _| root.view.clone());
    let cx = VisualTestContext::from_window(*window, cx).into_mut();
    cx.update(|window, cx| {
        let handle = view.read(cx).focus_handle().clone();
        window.focus(&handle, cx);
        window.activate_window();
    });
    assert_eventually_in(&view, cx, "the page was not drawn", |view| {
        !view.drawn_pages().is_empty()
    });
    draw(cx);
    keys(cx, "cmd-=", 1);

    // Act: Hide it, then let the zoom settle.
    root.update(cx, |root, cx| {
        root.shown = false;
        cx.notify();
    });
    draw(cx);
    settle_scale(cx);

    // Assert: No page has pixels.
    assert!(drawn(&view, cx).is_empty());
}

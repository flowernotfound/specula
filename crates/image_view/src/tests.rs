use std::cell::RefCell;
use std::collections::VecDeque;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    AppContext as _, Bounds, Entity, Modifiers, MouseButton, PinchEvent, Pixels, RenderImage,
    ScrollDelta, ScrollEvent, TestAppContext, VisualTestContext, point, px, size,
};
use image::codecs::gif::GifEncoder;
use image::{Delay, Frame, Rgba, RgbaImage};
use tempfile::TempDir;
use ui::test_support::{assert_eventually_in, draw, is_drawn};

use super::*;
use crate::test_support::png;

const WIDTH: f32 = 800.0;
const HEIGHT: f32 = 628.0;

fn file(name: &str, bytes: &[u8]) -> (TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(name);
    fs::write(&path, bytes).unwrap();
    (dir, path)
}

fn show(
    cx: &mut TestAppContext,
    make: impl FnOnce(&mut Context<ImageView>) -> ImageView + 'static,
) -> (Entity<ImageView>, &mut VisualTestContext) {
    cx.update(|cx| {
        ui::test_support::install_defaults(cx);
        bind_keys(cx);
    });
    let window = cx.open_window(size(px(WIDTH), px(HEIGHT)), |_, cx| make(cx));
    let view = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(*window, cx).into_mut();
    cx.run_until_parked();
    cx.update(|window, cx| {
        let handle = view.read(cx).focus_handle().clone();
        window.focus(&handle, cx);
        window.activate_window();
    });
    (view, cx)
}

fn open<'a>(
    cx: &'a mut TestAppContext,
    path: &Path,
) -> (Entity<ImageView>, &'a mut VisualTestContext) {
    let path = path.to_path_buf();
    let (view, cx) = show(cx, move |cx| ImageView::new(path, cx));
    assert_eventually_in(&view, cx, "the image was not loaded", |view| {
        !view.is_loading()
    });
    draw(cx);
    (view, cx)
}

fn bounds(cx: &mut VisualTestContext, selector: &'static str) -> Bounds<Pixels> {
    cx.debug_bounds(selector).expect(selector)
}

fn zoom(view: &Entity<ImageView>, cx: &mut VisualTestContext) -> f32 {
    view.read_with(cx, |view, _| view.zoom()).expect("a zoom")
}

fn image_of(view: &Entity<ImageView>, cx: &mut VisualTestContext) -> Arc<RenderImage> {
    view.read_with(cx, |view, _| view.loaded_image())
        .expect("an image")
}

fn width_of(view: &Entity<ImageView>, cx: &mut VisualTestContext) -> Option<i32> {
    view.read_with(cx, |view, _| {
        view.loaded_image().map(|image| image.size(0).width.0)
    })
}

fn in_atlas(cx: &mut VisualTestContext, image: &RenderImage) -> bool {
    cx.update(|window, _| window.has_image_frame_atlas_entry(image.id, 0))
}

fn keys(cx: &mut VisualTestContext, keystroke: &str, times: usize) {
    for _ in 0..times {
        cx.simulate_keystrokes(keystroke);
    }
    draw(cx);
}

fn image_pixel_at(
    view: &Entity<ImageView>,
    cx: &mut VisualTestContext,
    position: Point<Pixels>,
) -> (f32, f32) {
    let relative = position - bounds(cx, "image-view-picture").origin;
    let zoom = zoom(view, cx);
    (f32::from(relative.x) / zoom, f32::from(relative.y) / zoom)
}

fn assert_close(actual: (f32, f32), expected: (f32, f32)) {
    assert!(
        (actual.0 - expected.0).abs() < 1.0 && (actual.1 - expected.1).abs() < 1.0,
        "{actual:?} is not {expected:?}"
    );
}

// Summary: The listed extensions in any case are images, and other names, SVG included, are not.
#[test]
fn images_are_judged_by_the_extension() {
    let cases = [
        ("a.png", true),
        ("a.jpg", true),
        ("a.jpeg", true),
        ("a.gif", true),
        ("a.webp", true),
        ("a.bmp", true),
        ("a.tif", true),
        ("a.tiff", true),
        ("a.ico", true),
        ("a.PNG", true),
        ("photo.JpEg", true),
        ("a.svg", false),
        ("a.txt", false),
        ("a.pdf", false),
        ("png", false),
        (".png", false),
        ("a", false),
        ("a.png.txt", false),
    ];
    for (name, expected) in cases {
        // Act & Assert: The judgment is that of the case.
        assert_eq!(is_image(Path::new(name)), expected, "{name}");
    }
}

// Summary: A small image is drawn at its own size and a large one is shrunk to fit, both in the
// middle of the area.
#[gpui::test]
fn the_first_view_is_centered_and_never_enlarged(cx: &mut TestAppContext) {
    // Arrange: A small image and a large one, with an area of 800 by 600.
    let (_small_dir, small) = file("small.png", &png(40, 20));
    let (_large_dir, large) = file("large.png", &png(1600, 400));
    let cases = [
        (small, 1.0, 380.0, 290.0, 40.0, 20.0),
        (large, 0.5, 0.0, 200.0, 800.0, 200.0),
    ];
    for (path, expected, x, y, width, height) in cases {
        // Act: Open the image.
        let (view, cx) = open(cx, &path);

        // Assert: The zoom and the drawn rectangle are those of the case.
        assert_eq!(
            bounds(cx, "image-view-area").size,
            size(px(800.0), px(600.0))
        );
        assert_eq!(zoom(&view, cx), expected);
        assert_eq!(
            bounds(cx, "image-view-picture"),
            Bounds::new(point(px(x), px(y)), size(px(width), px(height)))
        );
    }
}

// Summary: The keys zoom in and out within 10% and 2000%, and reset to the zoom of the first view.
#[gpui::test]
fn keys_zoom_within_the_range_and_reset(cx: &mut TestAppContext) {
    // Arrange: Open an image that is shrunk to half.
    let (_dir, path) = file("a.png", &png(1600, 400));
    let (view, cx) = open(cx, &path);

    // Act: Zoom in once.
    keys(cx, "cmd-=", 1);

    // Assert: The zoom grew.
    assert!((zoom(&view, cx) - 0.6).abs() < 1e-4);

    // Act: Zoom out once.
    keys(cx, "cmd--", 1);

    // Assert: The zoom shrank back.
    assert!((zoom(&view, cx) - 0.5).abs() < 1e-4);

    // Act: Zoom in far past the end.
    keys(cx, "cmd-=", 40);

    // Assert: It stops at 2000%.
    assert_eq!(zoom(&view, cx), 20.0);

    // Act: Zoom out far past the end.
    keys(cx, "cmd--", 60);

    // Assert: It stops at 10%.
    assert_eq!(zoom(&view, cx), 0.1);

    // Act: Reset.
    keys(cx, "cmd-0", 1);

    // Assert: The zoom is the first one, not 100%.
    assert_eq!(zoom(&view, cx), 0.5);
}

// Summary: Pinching and scrolling with the command key keep the pixel under the pointer.
#[gpui::test]
fn pinch_and_command_scroll_keep_the_pointed_pixel(cx: &mut TestAppContext) {
    // Arrange: Open an image that fills the area exactly, and point away from the center.
    let (_dir, path) = file("a.png", &png(800, 600));
    let (view, cx) = open(cx, &path);
    let pointer = point(px(200.0), px(150.0));
    cx.simulate_mouse_move(pointer, None, Modifiers::default());

    // Act: Pinch to twice the size.
    cx.simulate_event(PinchEvent {
        position: pointer,
        delta: 1.0,
        ..Default::default()
    });
    draw(cx);

    // Assert: The same pixel is under the pointer.
    assert_eq!(zoom(&view, cx), 2.0);
    assert_close(image_pixel_at(&view, cx, pointer), (200.0, 150.0));

    // Act: Scroll up by one doubling with the command key.
    cx.simulate_event(ScrollEvent {
        position: pointer,
        delta: ScrollDelta::Pixels(point(px(0.0), px(200.0))),
        modifiers: Modifiers::command(),
        ..Default::default()
    });
    draw(cx);

    // Assert: The same pixel is still under the pointer.
    assert_eq!(zoom(&view, cx), 4.0);
    assert_close(image_pixel_at(&view, cx, pointer), (200.0, 150.0));
}

// Summary: Scrolling and dragging move an image larger than the area, and stop at its edges.
#[gpui::test]
fn scroll_and_drag_pan_up_to_the_edges(cx: &mut TestAppContext) {
    // Arrange: Open an image that fills the area and enlarge it to 1600 by 1200 about the center.
    let (_dir, path) = file("a.png", &png(800, 600));
    let (view, cx) = open(cx, &path);
    let pointer = point(px(400.0), px(300.0));
    cx.simulate_mouse_move(pointer, None, Modifiers::default());
    cx.simulate_event(PinchEvent {
        position: pointer,
        delta: 1.0,
        ..Default::default()
    });
    draw(cx);
    assert_eq!(zoom(&view, cx), 2.0);
    let origin = |cx: &mut VisualTestContext| bounds(cx, "image-view-picture").origin;
    assert_eq!(origin(cx), point(px(-400.0), px(-300.0)));

    // Act: Scroll.
    cx.simulate_event(ScrollEvent {
        position: pointer,
        delta: ScrollDelta::Pixels(point(px(-30.0), px(-20.0))),
        ..Default::default()
    });
    draw(cx);

    // Assert: The image moved by as much.
    assert_eq!(origin(cx), point(px(-430.0), px(-320.0)));

    // Act: Drag.
    cx.simulate_mouse_down(pointer, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(
        pointer + point(px(50.0), px(40.0)),
        MouseButton::Left,
        Modifiers::default(),
    );
    cx.simulate_mouse_up(pointer, MouseButton::Left, Modifiers::default());
    draw(cx);

    // Assert: The image followed the pointer.
    assert_eq!(origin(cx), point(px(-380.0), px(-280.0)));

    // Act: Scroll far past the end.
    cx.simulate_event(ScrollEvent {
        position: pointer,
        delta: ScrollDelta::Pixels(point(px(-9000.0), px(-9000.0))),
        ..Default::default()
    });
    draw(cx);

    // Assert: The far corner of the image stays at the corner of the area.
    assert_eq!(origin(cx), point(px(-800.0), px(-600.0)));
}

// Summary: Reloading a rewritten file draws the new image and releases the old one.
#[gpui::test]
fn reload_draws_the_new_image_and_releases_the_old(cx: &mut TestAppContext) {
    // Arrange: Open an image, and keep it so that only an explicit release removes it.
    let (_dir, path) = file("a.png", &png(40, 20));
    let (view, cx) = open(cx, &path);
    let old = image_of(&view, cx);
    assert!(in_atlas(cx, &old));

    // Act: Rewrite the file and reload.
    fs::write(&path, png(60, 30)).unwrap();
    view.update(cx, |view, cx| view.reload(cx));
    assert_eventually_in(&view, cx, "the new image was not loaded", |view| {
        view.loaded_image()
            .is_some_and(|image| image.size(0).width.0 == 60)
    });
    draw(cx);

    // Assert: The new image is drawn at its size and the old one left the atlas.
    let new = image_of(&view, cx);
    assert!(in_atlas(cx, &new));
    assert!(!in_atlas(cx, &old));
    assert_eq!(
        bounds(cx, "image-view-picture").size,
        size(px(60.0), px(30.0))
    );
}

// Summary: The zoom survives a reload of the same size, and starts over for another size.
#[gpui::test]
fn reload_keeps_the_zoom_only_for_the_same_size(cx: &mut TestAppContext) {
    // Arrange: Open an image and zoom in.
    let (_dir, path) = file("a.png", &png(40, 20));
    let (view, cx) = open(cx, &path);
    keys(cx, "cmd-=", 1);
    let zoomed = zoom(&view, cx);
    let old = image_of(&view, cx);

    // Act: Reload an image of the same size.
    view.update(cx, |view, cx| view.reload(cx));
    assert_eventually_in(&view, cx, "the image was not reloaded", |view| {
        view.loaded_image().is_some_and(|image| image.id != old.id)
    });
    draw(cx);

    // Assert: The zoom is kept.
    assert_eq!(zoom(&view, cx), zoomed);

    // Act: Rewrite the file with another size and reload.
    fs::write(&path, png(60, 30)).unwrap();
    view.update(cx, |view, cx| view.reload(cx));
    assert_eventually_in(&view, cx, "the new image was not loaded", |view| {
        view.loaded_image()
            .is_some_and(|image| image.size(0).width.0 == 60)
    });
    draw(cx);

    // Assert: The zoom is the first one.
    assert_eq!(zoom(&view, cx), 1.0);
}

// Summary: When reloads overlap, the result of an earlier one that finishes late is not shown.
#[gpui::test]
fn only_the_latest_load_is_shown(cx: &mut TestAppContext) {
    // Arrange: A loader whose loads finish when the test says.
    let gates = Rc::new(RefCell::new(VecDeque::new()));
    let loader: Loader = Rc::new({
        let gates = gates.clone();
        move |path, cx| {
            let loading = load_file(path, cx);
            let (gate, wait) = async_channel::bounded::<()>(1);
            gates.borrow_mut().push_back(gate);
            Box::pin(async move {
                let loaded = loading.await;
                wait.recv().await.ok();
                loaded
            })
        }
    });
    let (_dir, first) = file("first.png", &png(40, 20));
    let (_other_dir, second) = file("second.png", &png(60, 30));
    let (view, cx) = show(cx, move |cx| ImageView::with_loader(first, loader, cx));
    cx.run_until_parked();

    // Act: Start a second load, finish it, then finish the first.
    view.update(cx, |view, cx| view.set_path(second, cx));
    cx.run_until_parked();
    let earlier = gates.borrow_mut().pop_front().unwrap();
    let later = gates.borrow_mut().pop_front().unwrap();
    later.try_send(()).ok();
    cx.run_until_parked();
    earlier.try_send(()).ok();
    cx.run_until_parked();

    // Assert: The image of the second load stays.
    assert_eq!(width_of(&view, cx), Some(60));
}

fn unreadable_reason(view: &Entity<ImageView>, cx: &mut VisualTestContext) -> String {
    view.read_with(cx, |view, _| match &view.state {
        State::Failed(Failure::Unreadable { reason }) => reason.to_string(),
        _ => String::new(),
    })
}

// Summary: A file that cannot be decoded shows the failure and the decoder's reason, also when a
// reload finds it so, and the next reload recovers.
#[gpui::test]
fn a_broken_file_shows_why_and_recovers(cx: &mut TestAppContext) {
    // Arrange: A PNG cut short.
    let (_dir, path) = file("a.png", &png(40, 20)[..20]);

    // Act: Open it.
    let (view, cx) = open(cx, &path);

    // Assert: The failure and a reason are drawn.
    assert!(is_drawn(
        cx,
        "image-view-failed:Couldn't load the image".to_string()
    ));
    let reason = unreadable_reason(&view, cx);
    assert!(!reason.is_empty());
    assert!(is_drawn(cx, format!("image-view-error:{reason}")));

    // Act: Write an image and reload.
    fs::write(&path, png(40, 20)).unwrap();
    view.update(cx, |view, cx| view.reload(cx));
    assert_eventually_in(&view, cx, "the image was not loaded", |view| {
        view.loaded_image().is_some()
    });
    draw(cx);
    let old = image_of(&view, cx);

    // Assert: The image is drawn.
    assert!(in_atlas(cx, &old));

    // Act: Cut the file short and reload.
    fs::write(&path, &png(40, 20)[..20]).unwrap();
    view.update(cx, |view, cx| view.reload(cx));
    assert_eventually_in(&view, cx, "the failure was not shown", |view| {
        view.loaded_image().is_none() && !view.is_loading()
    });
    draw(cx);

    // Assert: The failure and its reason are shown, and the old image left the atlas.
    assert!(is_drawn(
        cx,
        "image-view-failed:Couldn't load the image".to_string()
    ));
    let reason = unreadable_reason(&view, cx);
    assert!(!reason.is_empty());
    assert!(is_drawn(cx, format!("image-view-error:{reason}")));
    assert!(!in_atlas(cx, &old));
}

// Summary: The bar shows the size of the image in pixels and the current zoom.
#[gpui::test]
fn the_bar_shows_the_size_and_zoom(cx: &mut TestAppContext) {
    // Arrange: An image that is shrunk to half.
    let (_dir, path) = file("a.png", &png(1600, 400));

    // Act: Open it.
    let (_view, cx) = open(cx, &path);

    // Assert: The bar has the width, the height and 50%.
    assert!(is_drawn(cx, "image-view-size:1600 × 400".to_string()));
    assert!(is_drawn(cx, "image-view-zoom:50%".to_string()));

    // Act: Zoom in.
    keys(cx, "cmd-=", 1);

    // Assert: The bar has the new zoom.
    assert!(is_drawn(cx, "image-view-zoom:60%".to_string()));
}

fn resize(cx: &mut VisualTestContext, width: f32, height: f32) {
    cx.simulate_resize(size(px(width), px(height)));
    draw(cx);
}

fn picture(cx: &mut VisualTestContext) -> Bounds<Pixels> {
    bounds(cx, "image-view-picture")
}

fn rect(x: f32, y: f32, width: f32, height: f32) -> Bounds<Pixels> {
    Bounds::new(point(px(x), px(y)), size(px(width), px(height)))
}

fn pinch(cx: &mut VisualTestContext, position: Point<Pixels>, delta: f32) {
    cx.simulate_mouse_move(position, None, Modifiers::default());
    cx.simulate_event(PinchEvent {
        position,
        delta,
        ..Default::default()
    });
    draw(cx);
}

fn scroll(cx: &mut VisualTestContext, x: f32, y: f32, modifiers: Modifiers) {
    let position = point(px(400.0), px(300.0));
    cx.simulate_mouse_move(position, None, Modifiers::default());
    cx.simulate_event(ScrollEvent {
        position,
        delta: ScrollDelta::Pixels(point(px(x), px(y))),
        modifiers,
        ..Default::default()
    });
    draw(cx);
}

fn drag(cx: &mut VisualTestContext, x: f32, y: f32) {
    let from = point(px(400.0), px(300.0));
    cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(
        from + point(px(x), px(y)),
        MouseButton::Left,
        Modifiers::default(),
    );
    cx.simulate_mouse_up(from, MouseButton::Left, Modifiers::default());
    draw(cx);
}

// Summary: An image the user has not zoomed or moved is fitted and centered again when the area
// changes its size, also after a reset.
#[gpui::test]
fn an_untouched_view_is_fitted_again_on_resize(cx: &mut TestAppContext) {
    // Arrange: An image that is shrunk to half.
    let (_dir, path) = file("a.png", &png(1600, 400));
    let (_view, cx) = open(cx, &path);

    // Act: Narrow the window.
    resize(cx, 400.0, 628.0);

    // Assert: The image fits the new area in its middle.
    assert_eq!(picture(cx), rect(0.0, 250.0, 400.0, 100.0));

    // Act: Widen it past the size of the image.
    resize(cx, 2000.0, 628.0);

    // Assert: The image is at its own size in the middle.
    assert_eq!(picture(cx), rect(200.0, 100.0, 1600.0, 400.0));

    // Act: Zoom, reset, then narrow the window.
    keys(cx, "cmd-=", 1);
    keys(cx, "cmd-0", 1);
    resize(cx, 400.0, 628.0);

    // Assert: The image follows the area again.
    assert_eq!(picture(cx), rect(0.0, 250.0, 400.0, 100.0));
}

// Summary: A click, and a scroll and a drag that move nothing, leave the view following the area.
#[gpui::test]
fn input_that_moves_nothing_keeps_the_view_following(cx: &mut TestAppContext) {
    // Arrange: An image that fits the area.
    let (_dir, path) = file("a.png", &png(1600, 400));
    let (_view, cx) = open(cx, &path);

    // Act: Scroll, drag and click, then narrow the window.
    scroll(cx, -30.0, -20.0, Modifiers::default());
    drag(cx, 50.0, 40.0);
    drag(cx, 0.0, 0.0);
    resize(cx, 400.0, 628.0);

    // Assert: The image fits the new area.
    assert_eq!(picture(cx), rect(0.0, 250.0, 400.0, 100.0));
}

// Summary: After the user zooms by keys, pinch or command scroll, a resize keeps the zoom.
#[gpui::test]
fn a_zoomed_view_keeps_its_zoom_on_resize(cx: &mut TestAppContext) {
    // Arrange: An image at its own size, and each way of zooming it.
    type Zoom = fn(&mut VisualTestContext);
    let cases: [(&str, Zoom); 3] = [
        ("keys", |cx| keys(cx, "cmd-=", 1)),
        ("pinch", |cx| pinch(cx, point(px(400.0), px(300.0)), 0.2)),
        ("command scroll", |cx| {
            scroll(cx, 0.0, 200.0 * 1.2_f32.log2(), Modifiers::command())
        }),
    ];
    let (_dir, path) = file("a.png", &png(40, 20));
    for (name, act) in cases {
        cx.update(|cx| cx.clear_key_bindings());
        let (view, cx) = open(cx, &path);

        // Act: Zoom, then resize.
        act(cx);
        resize(cx, 400.0, 428.0);

        // Assert: The zoom is the chosen one, and the image is in the middle.
        assert!((zoom(&view, cx) - 1.2).abs() < 1e-4, "{name}");
        assert_eq!(picture(cx).center(), point(px(200.0), px(200.0)), "{name}");
    }
}

// Summary: After the user moves an image by scroll or drag, a resize and a reload of the same size
// keep the zoom and position.
#[gpui::test]
fn a_moved_view_is_kept_on_resize_and_reload(cx: &mut TestAppContext) {
    // Arrange: An image enlarged to 1600 by 1200, then scrolled and dragged off center.
    let (_dir, path) = file("a.png", &png(800, 600));
    let (view, cx) = open(cx, &path);
    pinch(cx, point(px(400.0), px(300.0)), 1.0);
    scroll(cx, -30.0, -20.0, Modifiers::default());
    drag(cx, 10.0, 5.0);
    assert_eq!(picture(cx), rect(-420.0, -315.0, 1600.0, 1200.0));

    // Act: Resize.
    resize(cx, 700.0, 528.0);

    // Assert: The zoom and position are kept.
    assert_eq!(picture(cx), rect(-420.0, -315.0, 1600.0, 1200.0));

    // Act: Rewrite the file with an image of the same size and reload.
    let old = image_of(&view, cx);
    fs::write(&path, png(800, 600)).unwrap();
    view.update(cx, |view, cx| view.reload(cx));
    assert_eventually_in(&view, cx, "the image was not reloaded", |view| {
        view.loaded_image().is_some_and(|image| image.id != old.id)
    });
    draw(cx);

    // Assert: The zoom and position are kept.
    assert_eq!(picture(cx), rect(-420.0, -315.0, 1600.0, 1200.0));
}

// Summary: A reload of the same size leaves an untouched view following the area.
#[gpui::test]
fn a_reload_keeps_an_untouched_view_following(cx: &mut TestAppContext) {
    // Arrange: A reloaded image.
    let (_dir, path) = file("a.png", &png(1600, 400));
    let (view, cx) = open(cx, &path);
    let old = image_of(&view, cx);
    view.update(cx, |view, cx| view.reload(cx));
    assert_eventually_in(&view, cx, "the image was not reloaded", |view| {
        view.loaded_image().is_some_and(|image| image.id != old.id)
    });
    draw(cx);

    // Act: Narrow the window.
    resize(cx, 400.0, 628.0);

    // Assert: The image fits the new area.
    assert_eq!(picture(cx), rect(0.0, 250.0, 400.0, 100.0));
}

// Summary: An image more than ten times the area fits entirely at first, and zooming out goes back
// no further than that.
#[gpui::test]
fn a_huge_image_fits_below_the_smallest_zoom(cx: &mut TestAppContext) {
    // Arrange: An image 25 times as wide as the area.
    let (_dir, path) = file("a.png", &png(20000, 100));

    // Act: Open it.
    let (view, cx) = open(cx, &path);

    // Assert: The whole width is shown.
    assert_eq!(zoom(&view, cx), 0.04);
    assert_eq!(picture(cx), rect(0.0, 298.0, 800.0, 4.0));

    // Act: Zoom in once, then out far past the fit.
    keys(cx, "cmd-=", 1);
    keys(cx, "cmd--", 10);

    // Assert: It stops at the fitting zoom.
    assert_eq!(zoom(&view, cx), 0.04);
}

// Summary: Bytes of no raster format, SVG and an empty file included, fail as an unsupported format
// under an image extension.
#[gpui::test]
fn an_unsupported_format_is_said_so(cx: &mut TestAppContext) {
    // Arrange: A text, an SVG and an empty file, each named as a PNG.
    let cases: [&[u8]; 3] = [
        b"not an image\n",
        b"<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"4\" height=\"4\"/>",
        b"",
    ];
    for bytes in cases {
        let (_dir, path) = file("a.png", bytes);
        cx.update(|cx| cx.clear_key_bindings());

        // Act: Open it.
        let (view, cx) = open(cx, &path);

        // Assert: The reason names the format.
        assert!(view.read_with(cx, |view, _| view.loaded_image().is_none()));
        assert!(is_drawn(
            cx,
            "image-view-error:This isn't a supported image format.".to_string()
        ));
    }
}

// Summary: Every extension shown as an image has the image icon.
#[test]
fn every_image_extension_has_the_image_icon() {
    for extension in EXTENSIONS {
        // Act & Assert: The icon of a file with the extension is the image icon.
        let name = format!("a.{extension}");
        assert_eq!(
            ui::assets::file_icon(Path::new(&name)),
            ui::assets::Icon::Image,
            "{name}"
        );
    }
}

struct OffsetFromWindowOrigin(Entity<ImageView>);

impl Render for OffsetFromWindowOrigin {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .pl(px(100.0))
            .pt(px(50.0))
            .child(self.0.clone())
    }
}

fn open_offset<'a>(
    cx: &'a mut TestAppContext,
    path: &Path,
) -> (Entity<ImageView>, &'a mut VisualTestContext) {
    cx.update(|cx| {
        ui::test_support::install_defaults(cx);
        bind_keys(cx);
    });
    let path = path.to_path_buf();
    let window = cx.open_window(size(px(WIDTH), px(HEIGHT)), |_, cx| {
        OffsetFromWindowOrigin(cx.new(|cx| ImageView::new(path, cx)))
    });
    let view = window
        .root(cx)
        .unwrap()
        .read_with(cx, |root, _| root.0.clone());
    let cx = VisualTestContext::from_window(*window, cx).into_mut();
    assert_eventually_in(&view, cx, "the image was not loaded", |view| {
        !view.is_loading()
    });
    cx.update(|window, cx| {
        let handle = view.read(cx).focus_handle().clone();
        window.focus(&handle, cx);
        window.activate_window();
    });
    draw(cx);
    (view, cx)
}

// Summary: An area away from the top left of the window has the image in its own middle.
#[gpui::test]
fn the_image_is_placed_from_the_origin_of_the_area(cx: &mut TestAppContext) {
    // Arrange: An image twice as wide as the area of 700 by 550.
    let (_dir, path) = file("a.png", &png(1400, 400));

    // Act: Open it in the offset view.
    let (_view, cx) = open_offset(cx, &path);

    // Assert: The picture is centered from the corner of the area at (100, 50).
    assert_eq!(
        bounds(cx, "image-view-area"),
        rect(100.0, 50.0, 700.0, 550.0)
    );
    assert_eq!(picture(cx), rect(100.0, 225.0, 700.0, 200.0));
}

// Summary: In an area away from the top left of the window, pinching and scrolling with the command
// key keep the pixel under the pointer.
#[gpui::test]
fn the_pointer_anchor_is_taken_from_the_origin_of_the_area(cx: &mut TestAppContext) {
    // Arrange: An image that fills the area, and a pointer away from the center.
    let (_dir, path) = file("a.png", &png(700, 550));
    let (view, cx) = open_offset(cx, &path);
    let pointer = point(px(300.0), px(200.0));

    // Act: Pinch to twice the size.
    pinch(cx, pointer, 1.0);

    // Assert: The same pixel is under the pointer.
    assert_eq!(zoom(&view, cx), 2.0);
    assert_close(image_pixel_at(&view, cx, pointer), (200.0, 150.0));

    // Act: Scroll up by one doubling with the command key.
    cx.simulate_event(ScrollEvent {
        position: pointer,
        delta: ScrollDelta::Pixels(point(px(0.0), px(200.0))),
        modifiers: Modifiers::command(),
        ..Default::default()
    });
    draw(cx);

    // Assert: The same pixel is still under the pointer.
    assert_eq!(zoom(&view, cx), 4.0);
    assert_close(image_pixel_at(&view, cx, pointer), (200.0, 150.0));
}

// Summary: The zoom keys keep the pixel at the center of the area.
#[gpui::test]
fn the_zoom_keys_keep_the_center_of_the_area(cx: &mut TestAppContext) {
    // Arrange: An overflowing image moved off its middle, in the offset view.
    let (_dir, path) = file("a.png", &png(700, 550));
    let (view, cx) = open_offset(cx, &path);
    let center = point(px(450.0), px(325.0));
    pinch(cx, center, 1.0);
    cx.simulate_event(ScrollEvent {
        position: center,
        delta: ScrollDelta::Pixels(point(px(-100.0), px(-60.0))),
        ..Default::default()
    });
    draw(cx);
    let before = image_pixel_at(&view, cx, center);

    // Act: Zoom in.
    keys(cx, "cmd-=", 1);

    // Assert: The same pixel is at the center.
    assert_close(image_pixel_at(&view, cx, center), before);

    // Act: Zoom out.
    keys(cx, "cmd--", 1);

    // Assert: The same pixel is at the center.
    assert_close(image_pixel_at(&view, cx, center), before);
}

// Summary: The pointer no longer moves the image after the button is released, even when it comes
// back with the button held.
#[gpui::test]
fn releasing_the_button_ends_the_drag(cx: &mut TestAppContext) {
    // Arrange: An overflowing image that has been dragged.
    let (_dir, path) = file("a.png", &png(800, 600));
    let (_view, cx) = open(cx, &path);
    pinch(cx, point(px(400.0), px(300.0)), 1.0);
    drag(cx, 50.0, 40.0);
    let released = picture(cx);

    // Act: Move with the button held, without pressing it on the image again.
    cx.simulate_mouse_move(
        point(px(100.0), px(100.0)),
        MouseButton::Left,
        Modifiers::default(),
    );
    draw(cx);

    // Assert: The image stays.
    assert_eq!(picture(cx), released);
}

// Summary: A move without the left button ends the drag, so a later move with it pressed does not
// pan.
#[gpui::test]
fn a_move_without_the_button_ends_the_drag(cx: &mut TestAppContext) {
    // Arrange: An overflowing image with the button pressed on it and never released.
    let (_dir, path) = file("a.png", &png(800, 600));
    let (_view, cx) = open(cx, &path);
    pinch(cx, point(px(400.0), px(300.0)), 1.0);
    let pressed = picture(cx);
    cx.simulate_mouse_down(
        point(px(400.0), px(300.0)),
        MouseButton::Left,
        Modifiers::default(),
    );

    // Act: Move with no button.
    cx.simulate_mouse_move(point(px(450.0), px(340.0)), None, Modifiers::default());
    draw(cx);

    // Assert: The image stays.
    assert_eq!(picture(cx), pressed);

    // Act: Move with the left button pressed.
    cx.simulate_mouse_move(
        point(px(100.0), px(100.0)),
        MouseButton::Left,
        Modifiers::default(),
    );
    draw(cx);

    // Assert: The image stays.
    assert_eq!(picture(cx), pressed);
}

// Summary: A named pipe with an image extension fails to load without waiting for a writer.
#[gpui::test]
fn a_named_pipe_fails_without_blocking(cx: &mut TestAppContext) {
    // Arrange: A named pipe that nothing writes to.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.png");
    let made = std::process::Command::new("mkfifo")
        .arg(&path)
        .status()
        .unwrap();
    assert!(made.success());
    let mut loading = cx.update(|cx| load_file(path, cx));

    // Act: Load it on a thread, so that a blocked read does not hang the test.
    let load = std::thread::spawn(move || {
        let mut context = std::task::Context::from_waker(std::task::Waker::noop());
        match loading.as_mut().poll(&mut context) {
            std::task::Poll::Ready(loaded) => loaded.err(),
            std::task::Poll::Pending => None,
        }
    });
    ui::test_support::assert_eventually(cx, "the load is blocked", |_| load.is_finished());

    // Assert: The failure is that the file cannot be read.
    let error = load.join().unwrap();
    assert!(
        matches!(&error, Some(LoadError::Unreadable(reason)) if reason.contains("not a regular file")),
        "{error:?}"
    );
}

// Summary: The failure of a file in no supported format is said in Japanese when the screens are.
#[gpui::test]
fn the_failure_is_said_in_japanese(cx: &mut TestAppContext) {
    // Arrange: A text named as a PNG, shown as a failure.
    let (_dir, path) = file("a.png", b"not an image\n");
    let (_view, cx) = open(cx, &path);

    // Act: Switch the screens to Japanese.
    cx.update(|_, cx| ui::test_support::use_language(cx, ui::settings::Language::Ja));
    draw(cx);

    // Assert: The message and the reason are in Japanese.
    assert!(is_drawn(
        cx,
        "image-view-failed:画像を読み込めません".to_string()
    ));
    assert!(is_drawn(
        cx,
        "image-view-error:対応している画像の形式ではありません".to_string()
    ));
}

// Summary: A file that does not exist from the start shows the failure.
#[gpui::test]
fn a_missing_file_shows_the_failure(cx: &mut TestAppContext) {
    // Arrange: A path with nothing at it.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("none.png");

    // Act: Open it.
    let (view, cx) = open(cx, &path);

    // Assert: The failure is drawn and the title is the plain name.
    assert!(is_drawn(
        cx,
        "image-view-failed:Couldn't load the image".to_string()
    ));
    assert_eq!(view.read_with(cx, |view, cx| view.title(cx)), "none.png");
}

// Summary: The mark of a deleted file goes away when the file is written again.
#[gpui::test]
fn a_file_written_back_loses_the_deleted_mark(cx: &mut TestAppContext) {
    // Arrange: A shown image whose file is then removed.
    let (_dir, path) = file("a.png", &png(40, 20));
    let (view, cx) = open(cx, &path);
    fs::remove_file(&path).unwrap();
    view.update(cx, |view, cx| view.reload(cx));
    assert_eventually_in(&view, cx, "the file was not marked", |view| view.deleted);
    assert_eq!(
        view.read_with(cx, |view, cx| view.title(cx)),
        "a.png (Deleted)"
    );

    // Act: Write the file again and reload.
    fs::write(&path, png(40, 20)).unwrap();
    view.update(cx, |view, cx| view.reload(cx));

    // Assert: The title is the plain name.
    assert_eventually_in(&view, cx, "the mark stayed", |view| !view.deleted);
    assert_eq!(view.read_with(cx, |view, cx| view.title(cx)), "a.png");
}

// Summary: The bar gets the zoom on the next frame, after opening and after a resize.
#[gpui::test]
fn the_bar_asks_for_a_frame_for_a_new_zoom(cx: &mut TestAppContext) {
    // Arrange: A window that has shown a large image, before the frame it asks for.
    let (_dir, path) = file("a.png", &png(1600, 400));
    let (view, cx) = show(cx, move |cx| ImageView::new(path, cx));
    let next_frame = |cx: &mut VisualTestContext| {
        cx.run_until_parked();
        cx.update(|window, cx| window.simulate_next_frame(cx));
        cx.run_until_parked();
    };

    assert_eventually_in(&view, cx, "the image was not loaded", |view| {
        !view.is_loading()
    });

    // Act: Deliver the frame.
    next_frame(cx);

    // Assert: The bar has the zoom.
    assert!(is_drawn(cx, "image-view-zoom:50%".to_string()));

    // Act: Narrow the window and deliver the frame.
    cx.simulate_resize(size(px(400.0), px(628.0)));
    next_frame(cx);

    // Assert: The bar has the new zoom.
    assert!(is_drawn(cx, "image-view-zoom:25%".to_string()));
}

// Summary: An image with a side over 16384 pixels is held scaled down to that limit with its
// aspect ratio, while the bar and the fit use its original size.
#[gpui::test]
fn an_oversized_image_is_scaled_down_but_keeps_its_size(cx: &mut TestAppContext) {
    // Arrange: Images at and over the limit, in an area of 800 by 600.
    let cases = [
        ((16384, 2), (16384, 2), 800.0 / 16384.0, "16384 × 2"),
        ((20000, 2), (16384, 2), 0.04, "20000 × 2"),
        ((2, 20000), (2, 16384), 0.03, "2 × 20000"),
        ((20000, 100), (16384, 82), 0.04, "20000 × 100"),
    ];
    for ((width, height), held, fit, dimensions) in cases {
        let (_dir, path) = file("a.png", &png(width, height));
        cx.update(|cx| cx.clear_key_bindings());

        // Act: Open it.
        let (view, cx) = open(cx, &path);

        // Assert: The held image is within the limit, and the rest follows the original size.
        let image = image_of(&view, cx);
        let size = image.size(0);
        assert_eq!((size.width.0, size.height.0), held, "{dimensions}");
        assert_eq!(zoom(&view, cx), fit, "{dimensions}");
        assert!(
            is_drawn(cx, format!("image-view-size:{dimensions}")),
            "{dimensions}"
        );
    }
}

// Summary: Every frame of an oversized animation is scaled down, with its delay kept.
#[gpui::test]
fn every_frame_of_an_oversized_animation_is_scaled_down(cx: &mut TestAppContext) {
    // Arrange: A GIF of two frames, wider than the limit.
    let mut bytes = Vec::new();
    {
        let mut encoder = GifEncoder::new(&mut bytes);
        for (red, delay) in [(200, 100), (20, 300)] {
            let buffer = RgbaImage::from_pixel(20000, 2, Rgba([red, 0, 0, 255]));
            let delay = Delay::from_numer_denom_ms(delay, 1);
            encoder
                .encode_frame(Frame::from_parts(buffer, 0, 0, delay))
                .unwrap();
        }
    }
    let (_dir, path) = file("a.gif", &bytes);

    // Act: Open it.
    let (view, cx) = open(cx, &path);

    // Assert: Both frames are within the limit and keep their delays and colors.
    let image = image_of(&view, cx);
    assert_eq!(image.frame_count(), 2);
    for (index, delay) in [(0, 100), (1, 300)] {
        let size = image.size(index);
        assert_eq!((size.width.0, size.height.0), (16384, 2), "{index}");
        assert_eq!(image.delay(index).numer_denom_ms(), (delay, 1), "{index}");
    }
    let first_pixel = |index| image.as_bytes(index).map(|bytes| &bytes[..4]);
    assert_eq!(first_pixel(0), Some(&[0, 0, 200, 255][..]));
    assert_eq!(first_pixel(1), Some(&[0, 0, 20, 255][..]));
}

// Summary: A reload with another original size starts the zoom over, even when the scaled-down
// images are of the same size.
#[gpui::test]
fn reload_compares_the_original_sizes(cx: &mut TestAppContext) {
    // Arrange: Open an oversized image and zoom in.
    let (_dir, path) = file("a.png", &png(20000, 2));
    let (view, cx) = open(cx, &path);
    keys(cx, "cmd-=", 1);
    let old = image_of(&view, cx);

    // Act: Rewrite the file with another oversized width and reload.
    fs::write(&path, png(18000, 2)).unwrap();
    view.update(cx, |view, cx| view.reload(cx));
    assert_eventually_in(&view, cx, "the new image was not loaded", |view| {
        view.loaded_image().is_some_and(|image| image.id != old.id)
    });
    draw(cx);

    // Assert: The zoom is the fit of the new original size.
    assert_eq!(zoom(&view, cx), 800.0 / 18000.0);
}

const SMALL_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="20">
    <rect width="40" height="20" fill="red"/>
</svg>"#;
const WIDER_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="60" height="30">
    <rect width="60" height="30" fill="red"/>
</svg>"#;
const BROKEN_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="40""#;

fn open_svg<'a>(
    cx: &'a mut TestAppContext,
    text: &str,
) -> (Entity<ImageView>, &'a mut VisualTestContext) {
    let (view, cx) = show(cx, |cx| ImageView::svg(PathBuf::from("/nowhere/a.svg"), cx));
    set_text(&view, cx, text);
    (view, cx)
}

fn set_text(view: &Entity<ImageView>, cx: &mut VisualTestContext, text: &str) {
    let text = text.to_owned();
    view.update(cx, |view, cx| view.set_svg_text(text, cx));
    cx.run_until_parked();
    draw(cx);
}

fn settle_scale(cx: &mut VisualTestContext) {
    cx.executor().advance_clock(SCALE_SETTLE_DELAY);
    cx.run_until_parked();
    draw(cx);
}

fn pixels_of(view: &Entity<ImageView>, cx: &mut VisualTestContext) -> (i32, i32) {
    let size = image_of(view, cx).size(0);
    (size.width.0, size.height.0)
}

fn svg_error(view: &Entity<ImageView>, cx: &mut VisualTestContext) -> Option<String> {
    view.read_with(cx, |view, _| match &view.source {
        Source::SvgText(svg) => svg.error.as_ref().map(ToString::to_string),
        Source::File(_) | Source::Pdf(_) => None,
    })
}

// Summary: An SVG is drawn at the size it declares, with pixels for the scale of the screen.
#[gpui::test]
fn an_svg_is_drawn_at_its_size(cx: &mut TestAppContext) {
    // Act: Give an SVG of 40 by 20, and let the scale settle on a screen of scale 2.
    let (view, cx) = open_svg(cx, SMALL_SVG);
    settle_scale(cx);

    // Assert: The picture is 40 by 20 on the screen and 80 by 40 in pixels.
    assert_eq!(
        bounds(cx, "image-view-picture").size,
        size(px(40.0), px(20.0))
    );
    assert!(is_drawn(cx, "image-view-size:40 × 20".to_string()));
    assert_eq!(pixels_of(&view, cx), (80, 40));
}

// Summary: A text that cannot be parsed keeps the last picture and shows why, also after a zoom,
// until a text that can be parsed replaces both.
#[gpui::test]
fn a_broken_text_keeps_the_last_picture(cx: &mut TestAppContext) {
    // Arrange: A drawn SVG.
    let (view, cx) = open_svg(cx, SMALL_SVG);
    settle_scale(cx);
    let drawn = image_of(&view, cx);

    // Act: Give a text cut short.
    set_text(&view, cx, BROKEN_SVG);

    // Assert: The same picture stays, and the reason is drawn.
    assert_eq!(image_of(&view, cx).id, drawn.id);
    let reason = svg_error(&view, cx).expect("a reason");
    assert!(is_drawn(cx, format!("image-view-svg-error:{reason}")));

    // Act: Zoom in and let the scale settle.
    keys(cx, "cmd-=", 1);
    settle_scale(cx);

    // Assert: The last SVG is redrawn larger, and the reason stays.
    assert_eq!(pixels_of(&view, cx), (96, 48));
    assert!(is_drawn(cx, format!("image-view-svg-error:{reason}")));

    // Act: Give a text that can be parsed.
    set_text(&view, cx, WIDER_SVG);

    // Assert: The new picture is drawn and the reason is gone.
    assert_eq!(
        view.read_with(cx, |view, _| view.original_size()),
        Some(size(60.0, 30.0))
    );
    assert_eq!(svg_error(&view, cx), None);
    assert!(!is_drawn(cx, format!("image-view-svg-error:{reason}")));
}

// Summary: A view that never had a readable text shows the failure and its reason.
#[gpui::test]
fn a_text_never_parsed_shows_the_failure(cx: &mut TestAppContext) {
    // Act: Give a text cut short to a new view.
    let (view, cx) = open_svg(cx, BROKEN_SVG);

    // Assert: The failure and a reason are drawn.
    assert!(is_drawn(
        cx,
        "image-view-failed:Couldn't load the image".to_string()
    ));
    let reason = unreadable_reason(&view, cx);
    assert!(!reason.is_empty());
    assert!(is_drawn(cx, format!("image-view-error:{reason}")));
}

// Summary: A text still being drawn when the text becomes unavailable does not replace the failure.
#[gpui::test]
fn a_drawing_under_way_does_not_replace_the_unavailable_text(cx: &mut TestAppContext) {
    // Arrange: A new view of SVG text.
    let (view, cx) = show(cx, |cx| ImageView::svg(PathBuf::from("/nowhere/a.svg"), cx));

    // Act: Give a text, and say it is unavailable without letting the drawing finish.
    view.update(cx, |view, cx| {
        view.set_svg_text(SMALL_SVG.to_owned(), cx);
        view.set_svg_unavailable(|_| "gone".to_owned(), cx);
    });
    cx.run_until_parked();
    draw(cx);

    // Assert: The failure and its reason are drawn.
    assert_eq!(view.read_with(cx, |view, _| view.original_size()), None);
    assert!(is_drawn(cx, "image-view-error:gone".to_string()));
}

// Summary: A text given after the text was unavailable ends the failure at once.
#[gpui::test]
fn a_new_text_ends_the_unavailable_failure(cx: &mut TestAppContext) {
    // Arrange: A view that says its text is unavailable.
    let (view, cx) = show(cx, |cx| ImageView::svg(PathBuf::from("/nowhere/a.svg"), cx));
    view.update(cx, |view, cx| {
        view.set_svg_unavailable(|_| "gone".to_owned(), cx)
    });
    draw(cx);

    // Act: Give a text, without letting the drawing finish.
    let loading = view.update(cx, |view, cx| {
        view.set_svg_text(SMALL_SVG.to_owned(), cx);
        view.is_loading()
    });

    // Assert: The view is loading.
    assert!(loading);
}

// Summary: A text given while an earlier one is being drawn is the one shown.
#[gpui::test]
fn the_latest_text_is_shown(cx: &mut TestAppContext) {
    // Arrange: A new view of SVG text.
    let (view, cx) = show(cx, |cx| ImageView::svg(PathBuf::from("/nowhere/a.svg"), cx));

    // Act: Give two texts without letting the first finish.
    view.update(cx, |view, cx| {
        view.set_svg_text(SMALL_SVG.to_owned(), cx);
        view.set_svg_text(WIDER_SVG.to_owned(), cx);
    });
    cx.run_until_parked();

    // Assert: The second one is shown.
    assert_eq!(
        view.read_with(cx, |view, _| view.original_size()),
        Some(size(60.0, 30.0))
    );
}

// Summary: A scale that settles while the SVG is being drawn is drawn once that drawing ends.
#[gpui::test]
fn a_scale_settled_during_a_drawing_is_drawn_after_it(cx: &mut TestAppContext) {
    // Arrange: A drawn SVG on a screen of scale 2.
    let (view, cx) = open_svg(cx, SMALL_SVG);
    settle_scale(cx);

    // Act: Give a wider text, and settle a scale of 4 as the timer does, before the drawing ends.
    let was_drawing = view.update(cx, |view, cx| {
        view.set_svg_text(WIDER_SVG.to_owned(), cx);
        let Source::SvgText(svg) = &mut view.source else {
            panic!("the view is not of SVG text");
        };
        let was_drawing = svg.rendering;
        svg.redraw.settled_scale = Some(4.0);
        view.render_svg(cx);
        was_drawing
    });
    cx.run_until_parked();

    // Assert: The scale settled during a drawing, and the wider picture has the pixels of the new
    // scale.
    assert!(was_drawing);
    assert_eq!(pixels_of(&view, cx), (240, 120));
}

// Summary: Zooms that follow each other within the settle delay are drawn only after the last one
// has settled.
#[gpui::test]
fn zooming_without_a_pause_does_not_redraw_the_svg(cx: &mut TestAppContext) {
    // Arrange: A drawn SVG of 40 by 20 on a screen of scale 2.
    let (view, cx) = open_svg(cx, SMALL_SVG);
    settle_scale(cx);

    for _ in 0..3 {
        // Act: Zoom in, and let less than the settle delay pass.
        keys(cx, "cmd-=", 1);
        cx.executor().advance_clock(SCALE_SETTLE_DELAY * 2 / 3);
        cx.run_until_parked();

        // Assert: The pixels are still those of the first view.
        assert_eq!(pixels_of(&view, cx), (80, 40));
    }

    // Act: Let the last zoom settle.
    settle_scale(cx);

    // Assert: The pixels are those of the last zoom.
    assert_eq!(pixels_of(&view, cx), (139, 70));
}

// Summary: After a zoom the SVG is redrawn with pixels for the new zoom, once the zoom has settled.
#[gpui::test]
fn zooming_redraws_the_svg_after_it_settles(cx: &mut TestAppContext) {
    // Arrange: A drawn SVG of 40 by 20 on a screen of scale 2.
    let (view, cx) = open_svg(cx, SMALL_SVG);
    settle_scale(cx);

    // Act: Zoom in three times.
    keys(cx, "cmd-=", 3);

    // Assert: The pixels are still those of the first view.
    assert_eq!(pixels_of(&view, cx), (80, 40));

    // Act: Let the zoom settle.
    settle_scale(cx);

    // Assert: There are 1.728 times as many pixels on each side, and the zoom is kept.
    assert_eq!(pixels_of(&view, cx), (139, 70));
    assert!((zoom(&view, cx) - 1.728).abs() < 1e-4);
}

// Summary: The pixels of a side stop at 16384 however far the SVG is zoomed.
#[gpui::test]
fn pixels_stop_at_the_largest_side(cx: &mut TestAppContext) {
    // Arrange: A thin SVG 1000 wide.
    let thin = r#"<svg xmlns="http://www.w3.org/2000/svg" width="1000" height="1"/>"#;
    let (view, cx) = open_svg(cx, thin);

    // Act: Zoom to 2000% and let it settle.
    keys(cx, "cmd-=", 40);
    settle_scale(cx);

    // Assert: The longer side is at the limit.
    assert_eq!(zoom(&view, cx), 20.0);
    assert_eq!(pixels_of(&view, cx), (16384, 17));
}

// Summary: The pixels of the whole picture stop at 32,000,000 however far the SVG is zoomed, and
// the size and zoom stay those of the SVG.
#[gpui::test]
fn pixels_stop_at_the_largest_total(cx: &mut TestAppContext) {
    // Arrange: A square SVG 1000 wide.
    let square = r#"<svg xmlns="http://www.w3.org/2000/svg" width="1000" height="1000"/>"#;
    let (view, cx) = open_svg(cx, square);

    // Act: Zoom to 2000% and let it settle.
    keys(cx, "cmd-=", 40);
    settle_scale(cx);

    // Assert: The pixels are the largest square within the limit, shown at 2000% of 1000.
    assert_eq!(pixels_of(&view, cx), (5656, 5656));
    assert_eq!(zoom(&view, cx), 20.0);
    assert_eq!(
        bounds(cx, "image-view-picture").size,
        size(px(20000.0), px(20000.0))
    );
    assert!(is_drawn(cx, "image-view-size:1000 × 1000".to_string()));
}

// Summary: A redrawn picture and the picture of a closed view leave the atlas.
#[gpui::test]
fn old_svg_pictures_are_released(cx: &mut TestAppContext) {
    // Arrange: A view of SVG text drawn inside a window that stays, and its picture.
    let (view, cx) = open_svg(cx, SMALL_SVG);
    settle_scale(cx);
    let first = image_of(&view, cx);
    assert!(in_atlas(cx, &first));

    // Act: Give another text.
    set_text(&view, cx, WIDER_SVG);
    let second = image_of(&view, cx);

    // Assert: Only the new picture is in the atlas.
    assert!(!in_atlas(cx, &first));
    assert!(in_atlas(cx, &second));

    // Act: Zoom, and let the scale settle.
    keys(cx, "cmd-=", 1);
    settle_scale(cx);

    // Assert: The picture before the zoom left the atlas.
    assert!(!in_atlas(cx, &second));
    let third = image_of(&view, cx);
    assert!(in_atlas(cx, &third));

    // Act: Close the view.
    cx.update(|window, cx| window.replace_root(cx, |_, _| gpui::Empty));
    drop(view);
    cx.update(|_, _| {});
    cx.run_until_parked();

    // Assert: Its picture left the atlas.
    assert!(!in_atlas(cx, &third));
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

fn open_hidden_svg(
    cx: &mut TestAppContext,
) -> (Entity<Hideable>, Entity<ImageView>, &mut VisualTestContext) {
    cx.update(|cx| {
        ui::test_support::install_defaults(cx);
        bind_keys(cx);
    });
    let window = cx.open_window(size(px(WIDTH), px(HEIGHT)), |_, cx| Hideable {
        view: cx.new(|cx| ImageView::svg(PathBuf::from("/nowhere/a.svg"), cx)),
        shown: false,
    });
    let root = window.root(cx).unwrap();
    let view = root.read_with(cx, |root, _| root.view.clone());
    let cx = VisualTestContext::from_window(*window, cx).into_mut();
    set_text(&view, cx, SMALL_SVG);
    (root, view, cx)
}

fn set_shown(root: &Entity<Hideable>, cx: &mut VisualTestContext, shown: bool) {
    root.update(cx, |root, cx| {
        root.shown = shown;
        cx.notify();
    });
    draw(cx);
}

fn parsed_width(view: &Entity<ImageView>, cx: &mut VisualTestContext) -> Option<f32> {
    view.read_with(cx, |view, _| match &view.source {
        Source::SvgText(svg) => svg.last_parsed.as_ref().map(|tree| tree.size().width()),
        Source::File(_) | Source::Pdf(_) => None,
    })
}

// Summary: A view of SVG text that has not been on screen has drawn nothing, and draws its picture
// when it is shown.
#[gpui::test]
fn an_svg_is_drawn_only_once_it_is_on_screen(cx: &mut TestAppContext) {
    // Act: Give a text to a view that is not on screen.
    let (root, view, cx) = open_hidden_svg(cx);

    // Assert: Nothing is parsed or drawn.
    assert_eq!(parsed_width(&view, cx), None);
    assert!(view.read_with(cx, |view, _| view.loaded_image().is_none()));

    // Act: Show the view.
    set_shown(&root, cx, true);

    // Assert: The picture is drawn.
    let image = image_of(&view, cx);
    assert!(in_atlas(cx, &image));
}

// Summary: Hiding a view of SVG text releases its pixels, edits while hidden are not drawn, and
// showing it again draws the latest text at the zoom the user chose.
#[gpui::test]
fn a_hidden_svg_releases_its_pixels_and_does_not_redraw(cx: &mut TestAppContext) {
    // Arrange: A zoomed SVG on screen.
    let (root, view, cx) = open_hidden_svg(cx);
    set_shown(&root, cx, true);
    cx.update(|window, cx| {
        let handle = view.read(cx).focus_handle().clone();
        window.focus(&handle, cx);
        window.activate_window();
    });
    draw(cx);
    keys(cx, "cmd-=", 1);
    settle_scale(cx);
    let zoomed = zoom(&view, cx);
    let shown = image_of(&view, cx);

    // Act: Hide the view.
    set_shown(&root, cx, false);

    // Assert: The picture left the view and the atlas.
    assert!(view.read_with(cx, |view, _| view.loaded_image().is_none()));
    assert!(!in_atlas(cx, &shown));

    // Act: Give a wider text.
    set_text(&view, cx, WIDER_SVG);

    // Assert: It is neither parsed nor drawn.
    assert_eq!(parsed_width(&view, cx), Some(40.0));
    assert!(view.read_with(cx, |view, _| view.loaded_image().is_none()));

    // Act: Show the view again.
    set_shown(&root, cx, true);

    // Assert: The wider picture has the fitting zoom of its size, and the scale of the last zoom.
    assert_eq!(pixels_of(&view, cx), (144, 72));
    assert_eq!(zoom(&view, cx), 1.0);
    assert!(zoomed > 1.0);
}

// Summary: A drawing that ends after its view was hidden leaves the view without pixels.
#[gpui::test]
fn a_drawing_that_ends_while_hidden_is_not_kept(cx: &mut TestAppContext) {
    // Arrange: A drawn SVG on screen.
    let (root, view, cx) = open_hidden_svg(cx);
    set_shown(&root, cx, true);

    // Act: Give a wider text, and hide the view before the drawing ends.
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.set_svg_text(WIDER_SVG.to_owned(), cx);
        });
        root.update(cx, |root, cx| {
            root.shown = false;
            cx.notify();
        });
        window.refresh();
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();

    // Assert: The wider text is parsed, and no picture is kept.
    assert_eq!(parsed_width(&view, cx), Some(60.0));
    assert!(view.read_with(cx, |view, _| view.loaded_image().is_none()));
}

// Summary: A text that cannot be parsed, given while hidden, shows the last picture and why when
// the view is shown again.
#[gpui::test]
fn a_broken_text_given_while_hidden_keeps_the_last_picture(cx: &mut TestAppContext) {
    // Arrange: An SVG that was drawn and then hidden.
    let (root, view, cx) = open_hidden_svg(cx);
    set_shown(&root, cx, true);
    set_shown(&root, cx, false);

    // Act: Give a text cut short, and show the view.
    set_text(&view, cx, BROKEN_SVG);
    set_shown(&root, cx, true);

    // Assert: The last picture is drawn again with the reason.
    assert_eq!(
        view.read_with(cx, |view, _| view.original_size()),
        Some(size(40.0, 20.0))
    );
    let reason = svg_error(&view, cx).expect("a reason");
    assert!(is_drawn(cx, format!("image-view-svg-error:{reason}")));
}

// Summary: An SVG nested close to the limit of usvg is drawn from a thread with a 512 KB stack, the
// size of the background threads of macOS.
#[test]
fn a_deeply_nested_svg_is_drawn_from_a_small_stack() {
    // Arrange: A rectangle inside 1000 groups.
    let text = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="20">{}<rect width="4" height="4"/>{}</svg>"#,
        "<g>".repeat(1000),
        "</g>".repeat(1000)
    );

    // Act: Draw it from a small stack.
    let drawn = std::thread::Builder::new()
        .stack_size(512 * 1024)
        .spawn(move || rasterize_svg(SvgInput::Text(text.into()), 1.0).map(|_| ()))
        .unwrap()
        .join()
        .unwrap();

    // Assert: The drawing succeeds.
    assert_eq!(drawn, Ok(()));
}

// Summary: Text inside an SVG is drawn with the fonts of the system.
#[gpui::test]
fn text_in_an_svg_is_drawn(cx: &mut TestAppContext) {
    // Arrange: An SVG that holds nothing but a text.
    let text = r#"<svg xmlns="http://www.w3.org/2000/svg" width="80" height="40">
        <text x="5" y="30" font-size="30">Ab</text>
    </svg>"#;

    // Act: Draw it.
    let (view, cx) = open_svg(cx, text);

    // Assert: Some pixel is opaque.
    let image = image_of(&view, cx);
    let pixels = image.as_bytes(0).unwrap();
    assert!(
        pixels
            .as_chunks::<4>()
            .0
            .iter()
            .any(|pixel| pixel[3] == 255)
    );
}

// Summary: A file that an SVG links to as an image is not read.
#[gpui::test]
fn linked_image_files_are_not_read(cx: &mut TestAppContext) {
    // Arrange: An SVG that links to another SVG file by its absolute path.
    let (_dir, linked) = file("linked.svg", SMALL_SVG.as_bytes());
    let text = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="20">
            <image width="40" height="20" href="{}"/>
        </svg>"#,
        linked.display()
    );

    // Act: Draw it.
    let (view, cx) = open_svg(cx, &text);

    // Assert: Every pixel is transparent.
    let image = image_of(&view, cx);
    assert!(image.as_bytes(0).unwrap().iter().all(|byte| *byte == 0));
}

// Summary: A drawing of a text that cannot be parsed, which carries a newly settled scale, still
// redraws the last picture at that scale.
#[gpui::test]
fn a_failed_drawing_still_draws_the_new_scale(cx: &mut TestAppContext) {
    // Arrange: A drawn SVG on a screen of scale 2.
    let (view, cx) = open_svg(cx, SMALL_SVG);
    settle_scale(cx);

    // Act: Settle a scale of 4 during a drawing, then give a broken text before that drawing ends.
    view.update(cx, |view, cx| {
        view.set_svg_text(WIDER_SVG.to_owned(), cx);
        let Source::SvgText(svg) = &mut view.source else {
            panic!("the view is not of SVG text");
        };
        svg.redraw.settled_scale = Some(4.0);
        view.set_svg_text(BROKEN_SVG.to_owned(), cx);
    });
    cx.run_until_parked();

    // Assert: The last picture has the pixels of the new scale.
    assert_eq!(pixels_of(&view, cx), (160, 80));
}

// Summary: A picture replaced by an unavailable text leaves the atlas.
#[gpui::test]
fn an_unavailable_text_releases_the_picture(cx: &mut TestAppContext) {
    // Arrange: A drawn SVG.
    let (view, cx) = open_svg(cx, SMALL_SVG);
    settle_scale(cx);
    let drawn = image_of(&view, cx);
    assert!(in_atlas(cx, &drawn));

    // Act: Say that the text is unavailable.
    view.update(cx, |view, cx| {
        view.set_svg_unavailable(|_| "gone".to_owned(), cx)
    });
    draw(cx);

    // Assert: The picture left the atlas.
    assert!(!in_atlas(cx, &drawn));
}

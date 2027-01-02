//! Tests of the picture of SVG file tabs in the window.

use std::fs;
use std::path::{Path, PathBuf};

use file_view::FileFailure;
use gpui::TestAppContext;

use tempfile::TempDir;
use ui::test_support::{assert_eventually, draw_frame, is_drawn_in_first_window};
use watch::Changes;

use super::tabs::Showing;
use super::test_support::*;

const ROWS: [&str; 4] = ["a.svg", "b.SVG", "note.md", "plain.txt"];

fn svg(width: u32) -> String {
    format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="20"/>"#)
}

fn open_svg_window(cx: &mut TestAppContext) -> (Fixture, TempDir, PathBuf) {
    let fixture = setup(cx);
    let (dir, root) = folder("proj");
    fs::write(root.join("a.svg"), svg(40)).unwrap();
    fs::write(root.join("b.SVG"), svg(50)).unwrap();
    fs::write(root.join("note.md"), "# note\n").unwrap();
    fs::write(root.join("plain.txt"), svg(70)).unwrap();
    open_active_window(cx, Some(&root));
    assert_tree_rows(cx, &ROWS);
    (fixture, dir, root)
}

fn file_tabs_showing(cx: &mut TestAppContext) -> Vec<(String, Option<Showing>)> {
    with_workspace(cx, |workspace, _, cx| {
        workspace
            .panes
            .leaves()
            .into_iter()
            .flat_map(|pane| &workspace.panes[pane].tabs)
            .filter(|tab| tab.file().is_some())
            .map(|tab| {
                let showing = tab.rendered.as_ref().map(|rendered| rendered.showing);
                (tab.title(cx), showing)
            })
            .collect()
    })
}

fn row(title: &str, showing: Option<Showing>) -> (String, Option<Showing>) {
    (title.to_owned(), showing)
}

fn widths(cx: &mut TestAppContext) -> Vec<Option<f32>> {
    let views = svg_views(cx);
    cx.update(|cx| {
        views
            .iter()
            .map(|view| view.read(cx).original_size().map(|size| size.width))
            .collect()
    })
}

fn assert_widths(cx: &mut TestAppContext, expected: &[f32]) {
    let expected: Vec<Option<f32>> = expected.iter().copied().map(Some).collect();
    assert_eventually(cx, "the pictures do not have the widths", |cx| {
        widths(cx) == expected
    });
}

fn active_content_has_focus(cx: &mut TestAppContext) -> bool {
    with_workspace(cx, |workspace, window, cx| {
        let pane = workspace.panes.focused_pane();
        pane.tabs[pane.active]
            .content_focus_handle(cx)
            .is_some_and(|handle| handle.is_focused(window))
    })
}

fn input(cx: &mut TestAppContext, typed: &str) {
    let window = cx.windows()[0];
    cx.simulate_input(window, typed);
    cx.run_until_parked();
}

fn picture_is_drawn(cx: &mut TestAppContext) -> bool {
    draw_frame(cx);
    is_drawn_in_first_window(cx, "image-view-picture".to_string())
}

fn rename(cx: &mut TestAppContext, from: &Path, to: &Path) {
    fs::rename(from, to).unwrap();
    with_workspace(cx, |workspace, window, cx| {
        workspace.follow_rename(from, to, window, cx)
    });
    cx.run_until_parked();
    draw_frame(cx);
}

// Summary: SVG files, their extension in any case, open in the source and switch to the picture
// and back, while Markdown opens in the preview.
#[gpui::test]
fn svg_files_open_in_source_and_switch_to_the_picture(cx: &mut TestAppContext) {
    let _fixture = open_svg_window(cx);
    let cases = [("a.svg", 40.0), ("b.SVG", 50.0)];
    for (index, (name, width)) in cases.into_iter().enumerate() {
        // Act: Open the file.
        open_pinned_and_loaded(cx, name);

        // Assert: The source is shown.
        assert_eq!(
            file_tabs_showing(cx)[index],
            row(name, Some(Showing::Source))
        );
        assert!(!picture_is_drawn(cx));

        // Act: Switch.
        type_keys(cx, "cmd-shift-v");

        // Assert: The picture of the file is drawn and has focus.
        assert_eq!(
            file_tabs_showing(cx)[index],
            row(name, Some(Showing::Preview))
        );
        assert_eventually(cx, "the picture was not drawn", picture_is_drawn);
        assert_eq!(widths(cx)[index], Some(width));
        assert!(active_content_has_focus(cx));
        assert!(!file_view_has_focus(cx));

        // Act: Switch again.
        type_keys(cx, "cmd-shift-v");

        // Assert: The source is back with focus.
        assert_eq!(
            file_tabs_showing(cx)[index],
            row(name, Some(Showing::Source))
        );
        assert!(!picture_is_drawn(cx));
        assert!(file_view_has_focus(cx));
    }

    // Act: Open a Markdown file.
    open_pinned_and_loaded(cx, "note.md");

    // Assert: It is in the preview.
    assert_eq!(
        file_tabs_showing(cx)[2],
        row("note.md", Some(Showing::Preview))
    );
}

// Summary: Opening the preview to the side of an SVG adds one tab with its picture in another pane,
// and the next time moves to that tab.
#[gpui::test]
fn the_side_preview_of_an_svg_is_its_picture(cx: &mut TestAppContext) {
    // Arrange: A loaded SVG tab.
    let _fixture = open_svg_window(cx);
    open_pinned_and_loaded(cx, "a.svg");
    let (source_pane, _) = source_tab(cx);

    // Act: Open the preview to the side.
    type_keys(cx, "cmd-k v");

    // Assert: A focused tab in another pane draws the picture, and the file tab shows the source.
    let sides = side_tabs(cx);
    assert_eq!(sides.len(), 1);
    assert_ne!(sides[0].0, source_pane);
    assert_eq!(file_tabs_showing(cx), [row("a.svg", Some(Showing::Source))]);
    assert!(picture_is_drawn(cx));
    assert_eq!(widths(cx), [None, Some(40.0)]);
    assert!(active_content_has_focus(cx));

    // Act: Go back to the source and do it again.
    focus_pane_now(cx, source_pane);
    type_keys(cx, "cmd-k v");

    // Assert: The same tab has focus and there is no second one.
    assert_eq!(side_tabs(cx), sides);
    let focused = with_workspace(cx, |workspace, _, _| workspace.panes.focused());
    assert_eq!(focused, sides[0].0);
}

// Summary: Unsaved edits of an SVG reach both the picture of its tab and the one to the side.
#[gpui::test]
fn unsaved_edits_reach_both_pictures(cx: &mut TestAppContext) {
    // Arrange: An SVG with a side preview, and the focus back on the source.
    let (_fixture, _dir, root) = open_svg_window(cx);
    open_pinned_and_loaded(cx, "a.svg");
    let (source_pane, _) = source_tab(cx);
    type_keys(cx, "cmd-k v");
    focus_pane_now(cx, source_pane);

    for width in [80, 90] {
        // Act: Replace the text without saving.
        type_keys(cx, "cmd-a");
        input(cx, &svg(width));

        // Assert: The picture to the side has the new width, and the file is as it was.
        assert_eventually(cx, "the side picture is not redrawn", |cx| {
            draw_frame(cx);
            widths(cx) == [None, Some(width as f32)]
        });
        assert_eq!(disk(&root, "a.svg"), svg(40));

        // Act: Switch the tab to its picture.
        type_keys(cx, "cmd-shift-v");

        // Assert: Both pictures have the new width.
        assert_widths(cx, &[width as f32, width as f32]);

        // Act: Switch back.
        type_keys(cx, "cmd-shift-v");
        draw_frame(cx);

        // Assert: The source has focus again.
        assert!(file_view_has_focus(cx));
    }
}

// Summary: Moving the cursor in the source of an SVG does not draw its picture again.
#[gpui::test]
fn moving_the_cursor_does_not_redraw_the_picture(cx: &mut TestAppContext) {
    // Arrange: A loaded SVG tab in its source, with its picture drawn to the side.
    let _fixture = open_svg_window(cx);
    open_pinned_and_loaded(cx, "a.svg");
    let (source_pane, _) = source_tab(cx);
    type_keys(cx, "cmd-k v");
    focus_pane_now(cx, source_pane);
    assert_eventually(cx, "the side picture was not drawn", |cx| {
        draw_frame(cx);
        widths(cx) == [None, Some(40.0)]
    });
    let view = svg_views(cx)[1].clone();
    let image = cx.update(|cx| view.read(cx).loaded_image().unwrap().id);

    // Act: Move the cursor.
    type_keys(cx, "right");
    draw_frame(cx);
    cx.run_until_parked();

    // Assert: The cursor moved, and the picture is the same image.
    let file = file_views(cx)[0].clone();
    assert_eq!(cx.update(|cx| file.read(cx).saved_position().byte), 1);
    assert_eq!(
        cx.update(|cx| view.read(cx).loaded_image().unwrap().id),
        image
    );
}

// Summary: A renamed file gets the view that suits its new extension, if any, starting in the
// source, and loses its side preview when the kind changes.
#[gpui::test]
fn renaming_changes_the_kind_of_picture(cx: &mut TestAppContext) {
    // Arrange: Two SVG tabs with a side preview each, and a text tab.
    let (_fixture, _dir, root) = open_svg_window(cx);
    open_pinned_and_loaded(cx, "a.svg");
    type_keys(cx, "cmd-k v");
    let (first_pane, _) = source_tab(cx);
    focus_pane_now(cx, first_pane);
    open_pinned_and_loaded(cx, "b.SVG");
    type_keys(cx, "cmd-k v");
    focus_pane_now(cx, first_pane);
    open_pinned_and_loaded(cx, "plain.txt");
    assert_eq!(side_tabs(cx).len(), 2);

    // Act: Rename one SVG to another SVG name.
    rename(cx, &root.join("a.svg"), &root.join("c.svg"));

    // Assert: Both side previews stay, and the pictures of the renamed file have its new path.
    assert_eq!(side_tabs(cx).len(), 2);
    let views = svg_views(cx);
    let renamed = cx.update(|cx| {
        views
            .iter()
            .filter(|view| view.read(cx).path() == root.join("c.svg"))
            .count()
    });
    assert_eq!(renamed, 2);

    // Act: Rename that one to Markdown, the other to text, and the text to SVG.
    rename(cx, &root.join("c.svg"), &root.join("c.md"));
    rename(cx, &root.join("b.SVG"), &root.join("b.txt"));
    rename(cx, &root.join("plain.txt"), &root.join("plain.svg"));

    // Assert: Each tab has the kind of its new name, and no side preview is left.
    assert_eq!(
        file_tabs_showing(cx),
        [
            row("c.md", Some(Showing::Source)),
            row("b.txt", None),
            row("plain.svg", Some(Showing::Source)),
        ]
    );
    assert!(side_tabs(cx).is_empty());
    assert_eq!(file_tab_preview_views(cx).len(), 1);

    // Act: Switch the tab of the new SVG to its picture.
    type_keys(cx, "cmd-shift-v");

    // Assert: The picture has the width of the text.
    assert_widths(cx, &[70.0]);
}

// Summary: The tab of an SVG holds pixels only while its picture is on screen.
#[gpui::test]
fn an_svg_tab_holds_pixels_only_while_its_picture_is_shown(cx: &mut TestAppContext) {
    // Act: Open an SVG, which shows its source.
    let _fixture = open_svg_window(cx);
    open_pinned_and_loaded(cx, "a.svg");
    draw_frame(cx);

    // Assert: No picture is held.
    assert_eq!(widths(cx), [None]);

    // Act: Switch to the picture.
    type_keys(cx, "cmd-shift-v");

    // Assert: The picture is held.
    assert_widths(cx, &[40.0]);

    // Act: Open another file in the same pane.
    open_pinned_and_loaded(cx, "plain.txt");
    draw_frame(cx);
    draw_frame(cx);

    // Assert: The hidden picture is released.
    assert_eq!(widths(cx), [None]);
}

// Summary: When an SVG with unsaved edits conflicts while its picture is shown, the tab switches to
// the source and focus moves to the source.
#[gpui::test]
fn conflict_switches_an_svg_picture_to_source(cx: &mut TestAppContext) {
    // Arrange: An edited SVG showing its picture, with the folder watcher stopped.
    let (_fixture, _dir, root) = open_svg_window(cx);
    open_pinned_and_loaded(cx, "a.svg");
    type_keys(cx, "Z");
    type_keys(cx, "cmd-shift-v");
    assert_eq!(
        file_tabs_showing(cx),
        [row("a.svg", Some(Showing::Preview))]
    );
    stop_watching(cx);

    // Act: Rewrite it externally and deliver the change.
    fs::write(root.join("a.svg"), svg(60)).unwrap();
    apply(cx, Changes::Paths(vec![root.join("a.svg")]));

    // Assert: The source is shown with focus, and the tab is conflicted.
    assert_eventually(cx, "the tab did not switch to the source", |cx| {
        file_tabs_showing(cx) == [row("a.svg", Some(Showing::Source))]
    });
    assert!(file_view_has_focus(cx));
    assert!(with_workspace(cx, |workspace, _, cx| {
        workspace.panes.focused_pane().tabs[0].conflicted(cx)
    }));
}

fn is_failure_drawn(cx: &mut TestAppContext) -> bool {
    let reason = cx.update(|cx| FileFailure::Binary.message(cx));
    draw_frame(cx);
    is_drawn_in_first_window(cx, format!("image-view-error:{reason}"))
}

// Summary: The picture of an SVG that cannot be read as text says why, also after it was drawn, and
// is drawn again when the file is text again.
#[gpui::test]
fn an_svg_without_text_shows_why_instead_of_its_picture(cx: &mut TestAppContext) {
    // Arrange: A binary file named as an SVG, opened with the folder watcher stopped.
    let (_fixture, _dir, root) = open_svg_window(cx);
    stop_watching(cx);
    let path = root.join("a.svg");
    fs::write(&path, b"\0\x01\x02").unwrap();
    open_pinned(cx, "a.svg");

    // Act: Switch to the picture.
    type_keys(cx, "cmd-shift-v");

    // Assert: The reason is drawn.
    assert_eventually(cx, "the reason was not drawn", is_failure_drawn);

    // Act: Make the file text again.
    fs::write(&path, svg(60)).unwrap();
    apply(cx, Changes::Paths(vec![path.clone()]));

    // Assert: The picture is drawn.
    assert_widths(cx, &[60.0]);
    assert!(picture_is_drawn(cx));

    // Act: Make it binary once more.
    fs::write(&path, b"\0\x01\x02").unwrap();
    apply(cx, Changes::Paths(vec![path]));

    // Assert: The reason replaces the picture.
    assert_eventually(cx, "the reason was not drawn", is_failure_drawn);
    assert!(!picture_is_drawn(cx));
}

//! Tests of image and PDF tabs in the window.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui::{RenderImage, TestAppContext};
use image_view::test_support::{Page, pdf, png};
use tempfile::TempDir;
use ui::assets::Icon;
use ui::test_support::{assert_eventually, draw_frame, is_drawn_in_first_window};
use watch::Changes;

use super::tabs::TabContent;
use super::test_support::*;
use super::*;

const ROWS: [&str; 6] = ["sub/", "a.png", "b.PNG", "c.txt", "d.svg", "e.jpeg"];

fn open_image_window(cx: &mut TestAppContext) -> (Fixture, TempDir, PathBuf) {
    let fixture = setup(cx);
    let (dir, root) = folder("proj");
    fs::create_dir(root.join("sub")).unwrap();
    fs::write(root.join("a.png"), png(40, 20)).unwrap();
    fs::write(root.join("b.PNG"), png(60, 30)).unwrap();
    fs::write(root.join("c.txt"), "charlie\n").unwrap();
    fs::write(root.join("d.svg"), "<svg/>\n").unwrap();
    fs::write(root.join("e.jpeg"), png(10, 10)).unwrap();
    open_active_window(cx, Some(&root));
    assert_tree_rows(cx, &ROWS);
    (fixture, dir, root)
}

fn file_tab_rows(cx: &mut TestAppContext) -> Vec<(String, &'static str, bool)> {
    with_workspace(cx, |workspace, _, cx| {
        workspace
            .panes
            .leaves()
            .into_iter()
            .flat_map(|pane| &workspace.panes[pane].tabs)
            .filter_map(|tab| {
                let kind = match tab.content {
                    TabContent::File(_) => "text",
                    TabContent::Image(_) => "image",
                    _ => return None,
                };
                Some((tab.title(cx), kind, tab.preview))
            })
            .collect()
    })
}

fn row(title: &str, kind: &'static str, preview: bool) -> (String, &'static str, bool) {
    (title.to_owned(), kind, preview)
}

fn widths(cx: &mut TestAppContext) -> Vec<Option<i32>> {
    let views = image_views(cx);
    cx.update(|cx| {
        views
            .iter()
            .map(|view| {
                view.read(cx)
                    .loaded_image()
                    .map(|image| image.size(0).width.0)
            })
            .collect()
    })
}

fn assert_widths(cx: &mut TestAppContext, expected: &[i32]) {
    let expected: Vec<Option<i32>> = expected.iter().copied().map(Some).collect();
    assert_eventually(cx, "the images do not have the widths", |cx| {
        widths(cx) == expected
    });
}

fn image_paths(cx: &mut TestAppContext) -> Vec<PathBuf> {
    let views = image_views(cx);
    cx.update(|cx| {
        views
            .iter()
            .map(|view| view.read(cx).path().to_path_buf())
            .collect()
    })
}

fn shown_image(cx: &mut TestAppContext) -> Arc<RenderImage> {
    wait_for_images(cx);
    let view = image_views(cx).remove(0);
    cx.update(|cx| view.read(cx).loaded_image()).unwrap()
}

fn in_atlas(cx: &mut TestAppContext, image: &RenderImage) -> bool {
    let window = cx.windows()[0];
    cx.update_window(window, |_, window, _| {
        window.has_image_frame_atlas_entry(image.id, 0)
    })
    .unwrap()
}

fn rename(cx: &mut TestAppContext, from: &Path, to: &Path) {
    fs::rename(from, to).unwrap();
    with_workspace(cx, |workspace, window, cx| {
        workspace.follow_rename(from, to, window, cx)
    });
    cx.run_until_parked();
    draw_frame(cx);
}

fn open_path(cx: &mut TestAppContext, path: &Path) {
    let path = path.to_path_buf();
    with_workspace(cx, |workspace, window, cx| {
        workspace.open_file(path, false, None, None, window, cx)
    });
    cx.run_until_parked();
    draw_frame(cx);
}

fn active_content_has_focus(cx: &mut TestAppContext) -> bool {
    with_workspace(cx, |workspace, window, cx| {
        let pane = workspace.panes.focused_pane();
        pane.tabs
            .get(pane.active)
            .and_then(|tab| tab.content_focus_handle(cx))
            .is_some_and(|handle| handle.is_focused(window))
    })
}

// Summary: Files with an image extension open as image tabs in the pane of the file tabs, and
// other files, SVG included, open as text tabs.
#[gpui::test]
fn images_open_as_image_tabs(cx: &mut TestAppContext) {
    // Arrange: A folder with images, a text and an SVG.
    let _fixture = open_image_window(cx);

    // Act: Open each of them in a regular tab.
    for name in ["a.png", "c.txt", "b.PNG", "d.svg", "e.jpeg"] {
        open_pinned(cx, name);
    }

    // Assert: The images are image tabs, beside the text tabs in one pane.
    assert_eq!(
        file_tab_rows(cx),
        [
            row("a.png", "image", false),
            row("c.txt", "text", false),
            row("b.PNG", "image", false),
            row("d.svg", "text", false),
            row("e.jpeg", "image", false),
        ]
    );
    let file_panes = with_workspace(cx, |workspace, _, _| {
        workspace
            .panes
            .leaves()
            .into_iter()
            .filter(|pane| {
                workspace.panes[*pane]
                    .tabs
                    .iter()
                    .any(|tab| tab.shows_file())
            })
            .count()
    });
    assert_eq!(file_panes, 1);

    // Assert: The image tab has the image icon.
    let id = with_workspace(cx, |workspace, _, _| {
        workspace
            .panes
            .values()
            .flat_map(|pane| &pane.tabs)
            .find(|tab| tab.image().is_some())
            .map(|tab| tab.id)
            .unwrap()
    });
    assert!(is_drawn_in_first_window(
        cx,
        format!("tab-icon-{id}-{}", Icon::Image.path())
    ));
}

// Summary: A single click in the tree opens an image in the preview tab, the next one replaces
// it, and a double click keeps it.
#[gpui::test]
fn images_use_the_preview_tab(cx: &mut TestAppContext) {
    // Arrange: A folder with images.
    let _fixture = open_image_window(cx);

    // Act: Click one image.
    open_preview(cx, "a.png");

    // Assert: It is in a preview tab.
    assert_eq!(file_tab_rows(cx), [row("a.png", "image", true)]);

    // Act: Click another image.
    open_preview(cx, "b.PNG");

    // Assert: The preview tab shows that one.
    assert_eq!(file_tab_rows(cx), [row("b.PNG", "image", true)]);

    // Act: Double-click it.
    click_file(cx, "b.PNG", 2);

    // Assert: The tab is kept.
    assert_eq!(file_tab_rows(cx), [row("b.PNG", "image", false)]);
}

// Summary: Closing an image tab removes its image from the atlas.
#[gpui::test]
fn closing_an_image_tab_releases_the_image(cx: &mut TestAppContext) {
    // Arrange: A drawn image tab, keeping the image so that only an explicit release removes it.
    let _fixture = open_image_window(cx);
    open_pinned(cx, "a.png");
    let image = shown_image(cx);
    assert!(in_atlas(cx, &image));

    // Act: Close the tab.
    dispatch(cx, CloseTab);
    draw_frame(cx);

    // Assert: The image left the atlas.
    assert!(image_views(cx).is_empty());
    assert!(!in_atlas(cx, &image));
}

// Summary: An image tab reads the file again on a real change, on a passed path, and on a notice of
// dropped events.
#[gpui::test]
fn image_tabs_follow_changes_in_the_folder(cx: &mut TestAppContext) {
    // Arrange: An image tab.
    let (_fixture, _dir, root) = open_image_window(cx);
    open_pinned(cx, "a.png");
    assert_widths(cx, &[40]);

    // Act: Rewrite the file under the real watcher.
    fs::write(root.join("a.png"), png(50, 20)).unwrap();

    // Assert: The new image is read.
    assert_widths(cx, &[50]);

    // Act: Rewrite it with the watcher stopped, and pass its path.
    stop_watching(cx);
    fs::write(root.join("a.png"), png(70, 20)).unwrap();
    apply(cx, Changes::Paths(vec![root.join("a.png")]));

    // Assert: The new image is read.
    assert_widths(cx, &[70]);

    // Act: Rewrite it and pass a notice of dropped events.
    fs::write(root.join("a.png"), png(80, 20)).unwrap();
    apply(cx, Changes::Rescan);

    // Assert: The new image is read.
    assert_widths(cx, &[80]);
}

// Summary: An image outside the folder is watched on its own, also after a rename.
#[gpui::test]
fn an_image_outside_the_folder_is_watched(cx: &mut TestAppContext) {
    // Arrange: Open an image of another folder.
    let _fixture = open_image_window(cx);
    let (_other, outside) = folder("outside");
    fs::write(outside.join("x.png"), png(40, 20)).unwrap();
    open_path(cx, &outside.join("x.png"));
    assert_widths(cx, &[40]);

    // Act: Rewrite it.
    fs::write(outside.join("x.png"), png(50, 20)).unwrap();

    // Assert: The new image is read.
    assert_widths(cx, &[50]);

    // Act: Rename it, then rewrite it.
    rename(cx, &outside.join("x.png"), &outside.join("y.png"));
    assert_widths(cx, &[50]);
    fs::write(outside.join("y.png"), png(60, 20)).unwrap();

    // Assert: The new image is read.
    assert_widths(cx, &[60]);
}

// Summary: Renaming an image keeps it an image tab with the new path, and a change of the
// extension between an image and a text swaps the content of the tab.
#[gpui::test]
fn renaming_follows_the_extension(cx: &mut TestAppContext) {
    // Arrange: A focused image tab.
    let (_fixture, _dir, root) = open_image_window(cx);
    open_path(cx, &root.join("a.png"));
    wait_for_images(cx);

    // Act: Rename it to another image name.
    rename(cx, &root.join("a.png"), &root.join("z.png"));

    // Assert: The same kind of tab has the new path.
    assert_eq!(file_tab_rows(cx), [row("z.png", "image", false)]);
    assert_eq!(image_paths(cx), [root.join("z.png")]);
    assert_widths(cx, &[40]);

    // Act: Rename it to a text name.
    rename(cx, &root.join("z.png"), &root.join("z.txt"));

    // Assert: The tab is a focused text tab.
    assert_eq!(file_tab_rows(cx), [row("z.txt", "text", false)]);
    assert!(active_content_has_focus(cx));

    // Act: Rename it back to an image name.
    rename(cx, &root.join("z.txt"), &root.join("z.png"));

    // Assert: The tab is a focused image tab again.
    assert_eq!(file_tab_rows(cx), [row("z.png", "image", false)]);
    assert!(active_content_has_focus(cx));
    assert_widths(cx, &[40]);
}

// Summary: A text with unsaved changes stays a text tab when renamed to an image name.
#[gpui::test]
fn renaming_an_unsaved_text_keeps_its_changes(cx: &mut TestAppContext) {
    // Arrange: A text tab with an unsaved change.
    let (_fixture, _dir, root) = open_image_window(cx);
    open_pinned(cx, "c.txt");
    wait_for_files_loaded(cx);
    type_keys(cx, "x");

    // Act: Rename the file to an image name.
    rename(cx, &root.join("c.txt"), &root.join("c.png"));

    // Assert: The tab is still the text with the change.
    assert_eq!(file_tab_rows(cx), [row("c.png", "text", false)]);
    let text = file_views(cx).remove(0);
    assert_eq!(
        cx.update(|cx| text.read(cx).text()).as_deref(),
        Some("xcharlie\n")
    );
}

// Summary: Renaming an image onto another open image closes the tab of the replaced one.
#[gpui::test]
fn renaming_onto_an_open_image_closes_its_tab(cx: &mut TestAppContext) {
    // Arrange: Two image tabs.
    let (_fixture, _dir, root) = open_image_window(cx);
    open_pinned(cx, "a.png");
    open_pinned(cx, "e.jpeg");

    // Act: Rename one onto the other.
    rename(cx, &root.join("a.png"), &root.join("e.jpeg"));

    // Assert: One tab shows the moved file.
    assert_eq!(file_tab_rows(cx), [row("e.jpeg", "image", false)]);
    assert_widths(cx, &[40]);
}

// Summary: Trashing an open image keeps what is shown and marks the tab as deleted.
#[gpui::test]
fn trashing_marks_the_image_tab_as_deleted(cx: &mut TestAppContext) {
    // Arrange: An image tab.
    let (_fixture, _dir, root) = open_image_window(cx);
    open_pinned(cx, "a.png");
    assert_widths(cx, &[40]);

    // Act: Move the file to the Trash.
    with_workspace(cx, |workspace, window, cx| {
        workspace.trash(root.join("a.png"), true, window, cx)
    });

    // Assert: The title gets the suffix and the image stays.
    assert_eventually(cx, "the tab was not marked", |cx| {
        file_tab_rows(cx) == [row("a.png (Deleted)", "image", false)]
    });
    assert_eq!(widths(cx), [Some(40)]);
}

// Summary: Opening an image that a tab already shows goes to that tab.
#[gpui::test]
fn an_open_image_is_not_opened_twice(cx: &mut TestAppContext) {
    // Arrange: A pinned image tab behind a text tab.
    let _fixture = open_image_window(cx);
    open_pinned(cx, "a.png");
    open_pinned(cx, "c.txt");

    // Act: Open the image again.
    open_pinned(cx, "a.png");

    // Assert: There is one tab of each, and the image tab is active.
    assert_eq!(
        file_tab_rows(cx),
        [row("a.png", "image", false), row("c.txt", "text", false)]
    );
    let active = with_workspace(cx, |workspace, _, cx| {
        let pane = workspace.panes.focused_pane();
        pane.tabs[pane.active].title(cx)
    });
    assert_eq!(active, "a.png");
}

// Summary: A file opened while a terminal has the focus goes to the pane of the image tab focused
// before it.
#[gpui::test]
fn a_focused_image_pane_takes_the_next_file(cx: &mut TestAppContext) {
    // Arrange: A text and an image in two panes beside the terminal, the text pane focused last.
    let (_fixture, _dir, root) = open_image_window(cx);
    let terminal_pane = focused_pane_id(cx);
    open_pinned(cx, "c.txt");
    open_pinned(cx, "a.png");
    let text_pane = focused_pane_id(cx);
    let from = tab_point(cx, text_pane, 1, 0.5);
    let to = body_point(cx, text_pane, 0.9, 0.5);
    drag_tab(cx, from, to);
    let image_pane = focused_pane_id(cx);
    assert_ne!(image_pane, text_pane);
    focus_pane_now(cx, text_pane);

    // Act: Focus the image pane, then the terminal, and open another image.
    focus_pane_now(cx, image_pane);
    focus_pane_now(cx, terminal_pane);
    open_path(cx, &root.join("e.jpeg"));

    // Assert: It is in the pane of the first image.
    let titles = with_workspace(cx, |workspace, _, cx| {
        workspace.panes[image_pane]
            .tabs
            .iter()
            .map(|tab| tab.title(cx))
            .collect::<Vec<_>>()
    });
    assert_eq!(titles, ["a.png", "e.jpeg"]);
}

// Summary: A preview tab stays one when a rename swaps its content between a text and an image.
#[gpui::test]
fn renaming_across_kinds_keeps_the_preview_tab(cx: &mut TestAppContext) {
    // Arrange: A text in the preview tab.
    let (_fixture, _dir, root) = open_image_window(cx);
    open_preview(cx, "c.txt");
    wait_for_files_loaded(cx);

    // Act: Rename it to an image name.
    rename(cx, &root.join("c.txt"), &root.join("c.png"));

    // Assert: The image is in a preview tab.
    assert_eq!(file_tab_rows(cx), [row("c.png", "image", true)]);

    // Act: Rename it back.
    rename(cx, &root.join("c.png"), &root.join("c.txt"));

    // Assert: The text is in a preview tab.
    assert_eq!(file_tab_rows(cx), [row("c.txt", "text", true)]);
}

// Summary: Renaming a Markdown file with a side preview to an image name closes the side preview.
#[gpui::test]
fn renaming_markdown_to_an_image_closes_its_side_preview(cx: &mut TestAppContext) {
    // Arrange: A Markdown tab with a side preview.
    let (_fixture, _, _) = open_side_by_side(cx);
    let text = file_views(cx).remove(0);
    let from = cx.update(|cx| text.read(cx).path().to_path_buf());
    assert_eq!(side_tabs(cx).len(), 1);

    // Act: Rename the file to an image name.
    rename(cx, &from, &from.with_extension("png"));

    // Assert: The side preview is gone and the tab shows the image.
    assert!(side_tabs(cx).is_empty());
    assert_eq!(file_tab_rows(cx), [row("note.png", "image", false)]);
}

// Summary: A text outside the folder that is renamed to an image name is watched as an image.
#[gpui::test]
fn a_renamed_outside_file_stays_watched(cx: &mut TestAppContext) {
    // Arrange: A text tab of another folder.
    let _fixture = open_image_window(cx);
    let (_other, outside) = folder("outside");
    fs::write(outside.join("x.txt"), "xray\n").unwrap();
    open_path(cx, &outside.join("x.txt"));
    wait_for_files_loaded(cx);

    // Act: Rename it to an image name, then write an image.
    rename(cx, &outside.join("x.txt"), &outside.join("x.png"));
    wait_for_images(cx);
    fs::write(outside.join("x.png"), png(60, 30)).unwrap();

    // Assert: The image is read.
    assert_widths(cx, &[60]);
}

// Summary: The tooltip of an image tab is its path.
#[gpui::test]
fn an_image_tab_has_its_path_as_the_tooltip(cx: &mut TestAppContext) {
    // Arrange: An image tab.
    let (_fixture, _dir, root) = open_image_window(cx);
    open_pinned(cx, "a.png");

    // Act: Take the tooltip of the tab.
    let tooltip = with_workspace(cx, |workspace, _, cx| {
        workspace
            .panes
            .values()
            .flat_map(|pane| &pane.tabs)
            .find(|tab| tab.image().is_some())
            .map(|tab| tab.tooltip(cx))
    });

    // Assert: It is the path of the file.
    assert_eq!(tooltip, Some(root.join("a.png").display().to_string()));
}

fn pdf_views_shown(cx: &mut TestAppContext) -> Vec<bool> {
    let views = image_views(cx);
    cx.update(|cx| views.iter().map(|view| view.read(cx).shows_pdf()).collect())
}

fn drawn_pdf_page(cx: &mut TestAppContext) -> Arc<RenderImage> {
    let view = image_views(cx).remove(0);
    assert_eventually(cx, "the page was not drawn", |cx| {
        draw_frame(cx);
        cx.update(|cx| view.read(cx).page_picture(0).is_some())
    });
    draw_frame(cx);
    cx.update(|cx| view.read(cx).page_picture(0)).unwrap()
}

// Summary: A file with the extension pdf in any case opens as an image tab that shows a PDF, with
// the icon of a document.
#[gpui::test]
fn pdfs_open_as_image_tabs(cx: &mut TestAppContext) {
    // Arrange: A folder with two PDFs.
    let (_fixture, _dir, root) = open_image_window(cx);
    let bytes = pdf(&[Page::new(200, 100)]);
    fs::write(root.join("f.pdf"), &bytes).unwrap();
    fs::write(root.join("g.PDF"), &bytes).unwrap();

    // Act: Open both.
    open_path(cx, &root.join("f.pdf"));
    open_path(cx, &root.join("g.PDF"));
    wait_for_images(cx);

    // Assert: They are image tabs of PDFs.
    assert_eq!(
        file_tab_rows(cx),
        [row("f.pdf", "image", false), row("g.PDF", "image", false)]
    );
    assert_eq!(pdf_views_shown(cx), [true, true]);

    // Assert: The tab has the icon of a text document.
    let id = with_workspace(cx, |workspace, _, _| {
        workspace
            .panes
            .values()
            .flat_map(|pane| &pane.tabs)
            .find(|tab| tab.image().is_some())
            .map(|tab| tab.id)
            .unwrap()
    });
    assert!(is_drawn_in_first_window(
        cx,
        format!("tab-icon-{id}-{}", Icon::FileText.path())
    ));
}

// Summary: Closing a PDF tab removes the pixels of its pages from the atlas.
#[gpui::test]
fn closing_a_pdf_tab_releases_its_pages(cx: &mut TestAppContext) {
    // Arrange: A drawn PDF tab, keeping the pixels so that only an explicit release removes them.
    let (_fixture, _dir, root) = open_image_window(cx);
    fs::write(root.join("f.pdf"), pdf(&[Page::new(200, 100)])).unwrap();
    open_path(cx, &root.join("f.pdf"));
    let page = drawn_pdf_page(cx);
    assert!(in_atlas(cx, &page));

    // Act: Close the tab.
    dispatch(cx, CloseTab);
    draw_frame(cx);

    // Assert: The page left the atlas.
    assert!(image_views(cx).is_empty());
    assert!(!in_atlas(cx, &page));
}

// Summary: A renamed PDF keeps its view, and a change of the extension to or from pdf reopens the
// tab in the view for the new name.
#[gpui::test]
fn renaming_a_pdf_follows_the_extension(cx: &mut TestAppContext) {
    // Arrange: A focused PDF tab.
    let (_fixture, _dir, root) = open_image_window(cx);
    fs::write(root.join("f.pdf"), pdf(&[Page::new(200, 100)])).unwrap();
    open_path(cx, &root.join("f.pdf"));
    wait_for_images(cx);
    let first = image_views(cx).remove(0);

    // Act: Rename it to another PDF name.
    rename(cx, &root.join("f.pdf"), &root.join("z.pdf"));

    // Assert: The same view has the new path.
    assert_eq!(image_views(cx), [first]);
    assert_eq!(image_paths(cx), [root.join("z.pdf")]);

    // Act: Rename it to an image name.
    rename(cx, &root.join("z.pdf"), &root.join("z.png"));

    // Assert: The tab is a focused view of an image.
    assert_eq!(file_tab_rows(cx), [row("z.png", "image", false)]);
    assert_eq!(pdf_views_shown(cx), [false]);
    assert!(active_content_has_focus(cx));

    // Act: Rename it back to a PDF name.
    rename(cx, &root.join("z.png"), &root.join("z.pdf"));

    // Assert: The tab is a view of a PDF.
    assert_eq!(pdf_views_shown(cx), [true]);

    // Act: Rename it to a text name.
    rename(cx, &root.join("z.pdf"), &root.join("z.txt"));

    // Assert: The tab is a text tab.
    assert_eq!(file_tab_rows(cx), [row("z.txt", "text", false)]);

    // Act: Rename it to a PDF name.
    rename(cx, &root.join("z.txt"), &root.join("y.pdf"));

    // Assert: The tab is a view of a PDF again.
    assert_eq!(file_tab_rows(cx), [row("y.pdf", "image", false)]);
    assert_eq!(pdf_views_shown(cx), [true]);
}

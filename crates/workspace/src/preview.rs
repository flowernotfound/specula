use std::path::Path;

use gpui::{Context, Entity, EntityId, WeakEntity, Window};

use crate::pane_tree::{Axis, Direction, PaneId};
use file_view::FileView;
use markdown_view::{FileLink, MarkdownView};
use project::Position;

use super::Workspace;
use super::tabs::{Showing, TabContent, new_side_preview_tab};

impl Workspace {
    pub(super) fn toggle_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let focused = self.panes.focused();
        let Some(pane) = self.panes.get_mut(focused) else {
            return;
        };
        let Some(rendered) = pane
            .tabs
            .get_mut(pane.active)
            .and_then(|tab| tab.rendered.as_mut())
        else {
            return;
        };
        rendered.showing = match rendered.showing {
            Showing::Preview => Showing::Source,
            Showing::Source => Showing::Preview,
        };
        if !self.sidebar_has_focus(window, cx) {
            self.focus_active(window, cx);
        }
        cx.notify();
    }

    pub(super) fn open_preview_to_side(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.sidebar_has_focus(window, cx) {
            return;
        }
        let source_pane = self.panes.focused();
        let Some(pane) = self.panes.get_mut(source_pane) else {
            return;
        };
        let Some(tab) = pane.tabs.get_mut(pane.active) else {
            return;
        };
        let (Some(rendered), TabContent::File(file)) = (tab.rendered.as_mut(), &tab.content) else {
            return;
        };
        rendered.showing = Showing::Source;
        tab.preview = false;
        let (source_tab, file) = (tab.id, file.clone());
        if let Some(existing) = self.side_previews_of(source_tab).first() {
            self.select_tab_with_id(*existing, window, cx);
            return;
        }
        let tab = new_side_preview_tab(source_tab, &file, window, cx);
        let target = match self.panes.neighbor(source_pane, Direction::Right) {
            Some(target) => target,
            None => {
                let Some(id) = self.panes.split(source_pane, Axis::Horizontal) else {
                    return;
                };
                id
            }
        };
        self.panes
            .get_mut(target)
            .expect("pane exists")
            .push_tab(tab);
        self.cancel_selection_drag_in(source_pane, cx);
        self.focus_pane(target, window, cx);
    }

    pub(super) fn sync_preview_to_source(
        &mut self,
        source_tab: u64,
        preview: &WeakEntity<MarkdownView>,
        cx: &mut Context<Self>,
    ) {
        let (Some(file), Some(preview)) = (self.visible_source_file(source_tab), preview.upgrade())
        else {
            return;
        };
        let line = file.read(cx).top_line();
        preview.update(cx, |preview, cx| preview.sync_to_top_line(line, cx));
    }

    pub(super) fn sync_source_to_preview(
        &mut self,
        source_tab: u64,
        preview: &Entity<MarkdownView>,
        cx: &mut Context<Self>,
    ) {
        let (Some(file), Some(line)) = (
            self.visible_source_file(source_tab),
            preview.read(cx).top_line(),
        ) else {
            return;
        };
        file.update(cx, |file, cx| file.sync_scroll_to_line(line, cx));
    }

    fn visible_source_file(&self, source_tab: u64) -> Option<Entity<FileView>> {
        let (pane, index) = self.locate_tab(source_tab)?;
        let tab = &self.panes[pane].tabs[index];
        tab.previewing().is_none().then(|| tab.file().cloned())?
    }

    fn locate_file_tab(&self, file: EntityId) -> Option<(PaneId, usize)> {
        self.panes.iter().find_map(|(id, pane)| {
            pane.tabs
                .iter()
                .position(|tab| tab.file().is_some_and(|view| view.entity_id() == file))
                .map(|index| (*id, index))
        })
    }

    pub(super) fn switch_to_source_on_new_conflict(
        &mut self,
        file: &Entity<FileView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let conflicted = file.read(cx).has_conflict();
        let Some((pane_id, index)) = self.locate_file_tab(file.entity_id()) else {
            return;
        };
        let pane = self.panes.get_mut(pane_id).expect("pane exists");
        let is_active = pane.active == index;
        let Some(rendered) = pane.tabs[index].rendered.as_mut() else {
            return;
        };
        let newly_conflicted = conflicted && !rendered.conflicted;
        rendered.conflicted = conflicted;
        if newly_conflicted && rendered.showing == Showing::Preview {
            rendered.showing = Showing::Source;
            if is_active && pane_id == self.panes.focused() && !self.sidebar_has_focus(window, cx) {
                self.focus_active(window, cx);
            }
            cx.notify();
        }
    }

    pub(super) fn open_link(
        &mut self,
        link: FileLink,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let FileLink { path, line, anchor } = link;
        let position = line.map(|line| Position { line, column: None });
        self.open_file(path.clone(), false, position, None, window, cx);
        let Some(anchor) = anchor else {
            return;
        };
        let view = self
            .panes
            .values()
            .flat_map(|pane| &pane.tabs)
            .find(|tab| tab.file().is_some_and(|file| file.read(cx).path() == path))
            .and_then(|tab| tab.rendered.as_ref())
            .and_then(|rendered| rendered.view.markdown())
            .cloned();
        if let Some(view) = view {
            view.update(cx, |view, cx| view.show_anchor(&anchor, cx));
        }
    }

    pub(super) fn open_link_from_side_preview(
        &mut self,
        preview: &Entity<MarkdownView>,
        source_path: &Path,
        link: FileLink,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match link.anchor.as_deref() {
            Some(anchor) if link.line.is_none() && link.path == source_path => {
                preview.update(cx, |preview, cx| preview.show_anchor(anchor, cx));
            }
            _ => self.open_link(link, window, cx),
        }
    }

    pub(super) fn side_previews_of(&self, source_tab: u64) -> Vec<u64> {
        self.panes
            .values()
            .flat_map(|pane| &pane.tabs)
            .filter(|tab| {
                matches!(&tab.content, TabContent::SidePreview(side) if side.source_tab == source_tab)
            })
            .map(|tab| tab.id)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};

    use gpui::{Entity, Modifiers, TestAppContext, point, px};
    use tempfile::TempDir;
    use watch::Changes;

    use crate::pane_tree::{Direction, PaneId};
    use crate::tab_drag::{DropTarget, Zone};
    use file_view::FileView;
    use markdown_view::{FileLink, MarkdownView};
    use project::Position;
    use ui::test_support::{assert_eventually, draw_frame};

    use super::super::tabs::{Showing, Tab, TabContent};
    use super::super::test_support::*;
    use super::super::*;

    fn markdown_state(cx: &mut TestAppContext, name: &str) -> (Option<Showing>, bool) {
        with_workspace(cx, |workspace, _, cx| {
            let tab = workspace
                .panes
                .values()
                .flat_map(|pane| &pane.tabs)
                .find(|tab| {
                    tab.file()
                        .is_some_and(|file| file.read(cx).path().ends_with(name))
                })
                .expect("the tab exists");
            (
                tab.rendered.as_ref().map(|rendered| rendered.showing),
                tab.previewing().is_some(),
            )
        })
    }

    fn visible_content_has_focus(cx: &mut TestAppContext) -> bool {
        with_workspace(cx, |workspace, window, cx| {
            let pane = workspace.panes.focused_pane();
            pane.tabs[pane.active]
                .content_focus_handle(cx)
                .is_some_and(|handle| handle.is_focused(window))
        })
    }

    fn preview_view(cx: &mut TestAppContext, name: &str) -> Entity<MarkdownView> {
        with_workspace(cx, |workspace, _, cx| {
            workspace
                .panes
                .values()
                .flat_map(|pane| &pane.tabs)
                .find(|tab| {
                    tab.file()
                        .is_some_and(|file| file.read(cx).path().ends_with(name))
                })
                .and_then(|tab| tab.rendered.as_ref())
                .and_then(|rendered| rendered.view.markdown())
                .cloned()
                .expect("the preview exists")
        })
    }

    fn preview_sources(cx: &mut TestAppContext, name: &str) -> Vec<String> {
        let view = preview_view(cx, name);
        cx.update(|cx| view.read(cx).block_sources())
    }

    fn assert_preview_sources(cx: &mut TestAppContext, name: &str, expected: &[&str]) {
        assert_eventually(cx, "the condition was not met", |cx| {
            cx.executor().advance_clock(markdown_view::PARSE_DELAY);
            preview_sources(cx, name) == expected
        });
    }

    // Summary: `.md` and `.markdown` open in the preview, and other extensions open in the source
    // as before.
    #[gpui::test]
    fn markdown_files_open_in_preview_and_others_in_source(cx: &mut TestAppContext) {
        // Arrange: Open a window with a folder containing `.md`, `.markdown`, `.rs`, and `.txt`.
        let _fixture = open_markdown_window(cx);

        // Act: Open the four files in regular tabs.
        for name in ["note.md", "doc.markdown", "main.rs", "plain.txt"] {
            open_pinned_and_loaded(cx, name);
        }

        // Assert: The two Markdown files show the preview, and the other two have no preview and
        // show the source (the preview of `note.md` has those two blocks).
        assert_eq!(
            markdown_state(cx, "note.md"),
            (Some(Showing::Preview), true)
        );
        assert_eq!(
            markdown_state(cx, "doc.markdown"),
            (Some(Showing::Preview), true)
        );
        assert_eq!(markdown_state(cx, "main.rs"), (None, false));
        assert_eq!(markdown_state(cx, "plain.txt"), (None, false));
        assert_preview_sources(cx, "note.md", &["# note\n", "first paragraph\n"]);
    }

    // Summary: Cmd+Shift+V switches between the preview and the source of the same tab, and focus
    // moves to the one now visible.
    #[gpui::test]
    fn toggle_preview_switches_content_and_moves_focus(cx: &mut TestAppContext) {
        // Arrange: Open `note.md` (the preview is visible and has focus).
        let _fixture = open_markdown_window(cx);
        open_pinned_and_loaded(cx, "note.md");
        assert_eq!(
            markdown_state(cx, "note.md"),
            (Some(Showing::Preview), true)
        );
        assert!(visible_content_has_focus(cx));

        // Act: Press Cmd+Shift+V.
        type_keys(cx, "cmd-shift-v");

        // Assert: The source is visible and the source (`FileView`) has focus.
        assert_eq!(
            markdown_state(cx, "note.md"),
            (Some(Showing::Source), false)
        );
        assert!(visible_content_has_focus(cx));
        assert!(file_view_has_focus(cx));

        // Act: Press it again.
        type_keys(cx, "cmd-shift-v");

        // Assert: It returns to the preview and the preview has focus.
        assert_eq!(
            markdown_state(cx, "note.md"),
            (Some(Showing::Preview), true)
        );
        assert!(visible_content_has_focus(cx));
        assert!(!file_view_has_focus(cx));
    }

    // Summary: On a tab that is not Markdown, the switch action does nothing.
    #[gpui::test]
    fn toggle_preview_does_nothing_on_other_files(cx: &mut TestAppContext) {
        // Arrange: Open `main.rs`.
        let _fixture = open_markdown_window(cx);
        open_pinned_and_loaded(cx, "main.rs");

        // Act: Press Cmd+Shift+V.
        type_keys(cx, "cmd-shift-v");

        // Assert: There is no preview, and the source keeps focus.
        assert_eq!(markdown_state(cx, "main.rs"), (None, false));
        assert!(file_view_has_focus(cx));
    }

    // Summary: The switch is remembered per tab, and switching one does not change the state of the
    // other.
    #[gpui::test]
    fn preview_state_is_kept_per_tab(cx: &mut TestAppContext) {
        // Arrange: Open two `.md` files in regular tabs (`other.md` is active).
        let _fixture = open_markdown_window(cx);
        open_pinned_and_loaded(cx, "note.md");
        open_pinned_and_loaded(cx, "other.md");

        // Act: Switch only the active `other.md`.
        type_keys(cx, "cmd-shift-v");

        // Assert: `other.md` is the source and `note.md` stays the preview.
        assert_eq!(
            markdown_state(cx, "other.md"),
            (Some(Showing::Source), false)
        );
        assert_eq!(
            markdown_state(cx, "note.md"),
            (Some(Showing::Preview), true)
        );

        // Act: Move to the `note.md` tab and back to the `other.md` tab.
        dispatch(cx, SelectTab(0));
        assert_eq!(
            markdown_state(cx, "note.md"),
            (Some(Showing::Preview), true)
        );
        dispatch(cx, SelectTab(1));

        // Assert: `other.md` stays the source.
        assert_eq!(
            markdown_state(cx, "other.md"),
            (Some(Showing::Source), false)
        );
        assert!(visible_content_has_focus(cx));
    }

    // Summary: Unsaved text typed in the source appears when switching to the preview.
    #[gpui::test]
    fn unsaved_typing_appears_in_the_preview(cx: &mut TestAppContext) {
        // Arrange: Open `note.md`, switch to the source, and type "Z" at the start.
        let _fixture = open_markdown_window(cx);
        let path = with_workspace(cx, |workspace, _, _| workspace.folder.clone().unwrap());
        open_pinned_and_loaded(cx, "note.md");
        type_keys(cx, "cmd-shift-v");
        type_keys(cx, "Z");

        // Act: Switch to the preview.
        type_keys(cx, "cmd-shift-v");

        // Assert: The first block of the preview contains "Z", and the file has not been rewritten.
        assert_preview_sources(cx, "note.md", &["Z# note\n", "first paragraph\n"]);
        assert_eq!(disk(&path, "note.md"), "# note\n\nfirst paragraph\n");
    }

    // Summary: When the file is rewritten externally, the preview blocks are renewed.
    #[gpui::test]
    fn external_rewrite_reaches_the_preview(cx: &mut TestAppContext) {
        // Arrange: Open `note.md` and stop the folder watcher.
        let _fixture = open_markdown_window(cx);
        let path = with_workspace(cx, |workspace, _, _| workspace.folder.clone().unwrap());
        open_pinned_and_loaded(cx, "note.md");
        stop_watching(cx);

        // Act: Rewrite it externally and deliver the change.
        fs::write(path.join("note.md"), "# rewritten\n\nsecond\n\nthird\n").unwrap();
        apply(cx, Changes::Paths(vec![path.join("note.md")]));

        // Assert: The preview blocks have the new contents.
        assert_preview_sources(cx, "note.md", &["# rewritten\n", "second\n", "third\n"]);
    }

    // Summary: When a file with unsaved edits is rewritten externally and conflicts, the view
    // switches to the source and focus moves to the source.
    #[gpui::test]
    fn conflict_switches_the_tab_to_source(cx: &mut TestAppContext) {
        // Arrange: Open `note.md` as source and type "Z", return to the preview, and stop the
        // folder watcher.
        let _fixture = open_markdown_window(cx);
        let path = with_workspace(cx, |workspace, _, _| workspace.folder.clone().unwrap());
        open_pinned_and_loaded(cx, "note.md");
        type_keys(cx, "cmd-shift-v");
        type_keys(cx, "Z");
        type_keys(cx, "cmd-shift-v");
        assert_eq!(
            markdown_state(cx, "note.md"),
            (Some(Showing::Preview), true)
        );
        stop_watching(cx);

        // Act: Rewrite it externally with different contents and deliver the change.
        fs::write(path.join("note.md"), "# theirs\n").unwrap();
        apply(cx, Changes::Paths(vec![path.join("note.md")]));

        // Assert: It switches to the source, the source has focus, and the state is a conflict.
        assert_eventually(cx, "the condition was not met", |cx| {
            markdown_state(cx, "note.md") == (Some(Showing::Source), false)
        });
        assert!(file_view_has_focus(cx));
        assert!(with_workspace(cx, |workspace, _, cx| {
            workspace.panes.focused_pane().tabs[0].conflicted(cx)
        }));
    }

    // Summary: Closing a tab that has a preview frees the `MarkdownView` and the `FileView`.
    #[gpui::test]
    fn closing_a_markdown_tab_releases_its_views(cx: &mut TestAppContext) {
        // Arrange: Open `note.md` and take weak references to the preview and the `FileView`.
        let _fixture = open_markdown_window(cx);
        open_pinned_and_loaded(cx, "note.md");
        let view = preview_view(cx, "note.md").downgrade();
        let file = with_workspace(cx, |workspace, _, _| {
            workspace.panes.focused_pane().tabs[0]
                .file()
                .unwrap()
                .downgrade()
        });
        assert!(view.upgrade().is_some());

        // Act: Close the tab.
        dispatch(cx, CloseTab);
        cx.run_until_parked();

        // Assert: Both are freed.
        assert!(view.upgrade().is_none());
        assert!(file.upgrade().is_none());
    }

    // Summary: Returning to the preview during a conflict is not sent back to the source merely
    // because the conflict continues.
    #[gpui::test]
    fn returning_to_the_preview_during_a_conflict_is_kept(cx: &mut TestAppContext) {
        // Arrange: Cause a conflict so that it switches to the source, then return to the preview.
        let _fixture = open_markdown_window(cx);
        let path = with_workspace(cx, |workspace, _, _| workspace.folder.clone().unwrap());
        open_pinned_and_loaded(cx, "note.md");
        type_keys(cx, "cmd-shift-v");
        type_keys(cx, "Z");
        type_keys(cx, "cmd-shift-v");
        stop_watching(cx);
        fs::write(path.join("note.md"), "# theirs\n").unwrap();
        apply(cx, Changes::Paths(vec![path.join("note.md")]));
        assert_eventually(cx, "the condition was not met", |cx| {
            markdown_state(cx, "note.md") == (Some(Showing::Source), false)
        });
        type_keys(cx, "cmd-shift-v");
        assert_eq!(
            markdown_state(cx, "note.md"),
            (Some(Showing::Preview), true)
        );

        // Act: Emit a `FileView` notification while the conflict continues.
        with_workspace(cx, |workspace, _, cx| {
            let file = workspace.panes.focused_pane().tabs[0]
                .file()
                .unwrap()
                .clone();
            file.update(cx, |_, cx| cx.notify());
        });
        cx.run_until_parked();

        // Assert: The conflict continues and it stays on the preview.
        assert!(with_workspace(cx, |workspace, _, cx| {
            workspace.panes.focused_pane().tabs[0].conflicted(cx)
        }));
        assert_eq!(
            markdown_state(cx, "note.md"),
            (Some(Showing::Preview), true)
        );
    }

    // Summary: Cmd+S while viewing the preview saves the contents fixed in the source to the file.
    #[gpui::test]
    fn save_works_while_previewing(cx: &mut TestAppContext) {
        // Arrange: Open `note.md` as source, type "Z", and return to the preview.
        let _fixture = open_markdown_window(cx);
        let path = with_workspace(cx, |workspace, _, _| workspace.folder.clone().unwrap());
        open_pinned_and_loaded(cx, "note.md");
        type_keys(cx, "cmd-shift-v");
        type_keys(cx, "Z");
        type_keys(cx, "cmd-shift-v");
        assert_eq!(dirty_flags(cx), [true]);

        // Act: Press Cmd+S.
        type_keys(cx, "cmd-s");

        // Assert: The file contains "Z", the unsaved mark is gone, and it stays on the preview.
        assert_eventually(cx, "the condition was not met", |_| {
            disk(&path, "note.md") == "Z# note\n\nfirst paragraph\n"
        });
        assert_eventually(cx, "the condition was not met", |cx| {
            dirty_flags(cx) == [false]
        });
        assert_eq!(
            markdown_state(cx, "note.md"),
            (Some(Showing::Preview), true)
        );
    }

    // Summary: Cmd+F while viewing the preview opens the search field on the preview and searches
    // within the displayed text.
    #[gpui::test]
    fn find_from_the_preview_searches_inside_the_preview(cx: &mut TestAppContext) {
        // Arrange: Open `note.md` in the preview and confirm that the preview is visible.
        let _fixture = open_markdown_window(cx);
        open_pinned_and_loaded(cx, "note.md");
        assert_eq!(
            markdown_state(cx, "note.md"),
            (Some(Showing::Preview), true)
        );
        let view = preview_view(cx, "note.md");

        // Act: Press Cmd+F and enter "first".
        type_keys(cx, "cmd-f");
        view.update(cx, |view, cx| view.set_find_text("first", cx));

        // Assert: It stays on the preview, the preview's search field opens, and one match is
        // found. The source's search field does not open.
        assert_eq!(
            markdown_state(cx, "note.md"),
            (Some(Showing::Preview), true)
        );
        assert_eventually(cx, "the condition was not met", |cx| {
            view.read_with(cx, |view, cx| view.find_count_label(cx))
                .as_deref()
                == Some("1/1")
        });
        assert!(with_workspace(cx, |workspace, _, cx| {
            !workspace.panes.focused_pane().tabs[0]
                .file()
                .unwrap()
                .read(cx)
                .find_open()
        }));
    }

    fn long_guide(path: &Path) -> PathBuf {
        let guide = path.join("guide.md");
        let paragraphs: String = (0..80).map(|n| format!("paragraph {n}\n\n")).collect();
        fs::write(
            &guide,
            format!("# Top\n\n{paragraphs}# Target Section\n\nend\n"),
        )
        .unwrap();
        guide
    }

    // Summary: Opening a `.md` link with a `#heading` fragment makes that tab's preview show the
    // heading's block once parsing finishes.
    #[gpui::test]
    fn opening_a_markdown_link_with_an_anchor_shows_that_heading(cx: &mut TestAppContext) {
        // Arrange: Create a long `.md` with the heading near the end.
        let (_fixture, _dir, path) = open_markdown_window(cx);
        let guide = long_guide(&path);

        // Act: Open that `.md` as a link with the heading name.
        with_workspace(cx, |workspace, window, cx| {
            let link = FileLink {
                path: guide.clone(),
                line: None,
                anchor: Some("target-section".to_owned()),
            };
            workspace.open_link(link, window, cx)
        });
        wait_for_files_loaded(cx);

        // Assert: The preview is visible, and the heading's block (second from the end) is in view.
        assert_eq!(
            markdown_state(cx, "guide.md"),
            (Some(Showing::Preview), true)
        );
        let view = preview_view(cx, "guide.md");
        assert_eventually(cx, "the condition was not met", |cx| {
            draw_frame(cx);
            view.read_with(cx, |view, _| {
                let heading = view.block_sources().len() - 2;
                let list = view.list_state();
                let viewport = list.viewport_bounds();
                heading > 0
                    && list.bounds_for_item(heading).is_some_and(|bounds| {
                        bounds.top() >= viewport.top() && bounds.top() < viewport.bottom()
                    })
            })
        });
    }

    // Summary: Opening a link with a `#heading` fragment to an already open `.md` tab makes its
    // preview jump to the heading.
    #[gpui::test]
    fn opening_an_anchor_in_an_already_open_markdown_jumps(cx: &mut TestAppContext) {
        // Arrange: Open a long `.md` in the preview (at the top).
        let (_fixture, _dir, path) = open_markdown_window(cx);
        let guide = long_guide(&path);
        with_workspace(cx, |workspace, window, cx| {
            workspace.open_file(guide.clone(), false, None, None, window, cx)
        });
        wait_for_files_loaded(cx);
        let view = preview_view(cx, "guide.md");
        assert_eventually(cx, "the condition was not met", |cx| {
            view.read_with(cx, |view, _| !view.block_sources().is_empty())
        });

        // Act: Open the same file with the heading name.
        with_workspace(cx, |workspace, window, cx| {
            let link = FileLink {
                path: guide.clone(),
                line: None,
                anchor: Some("target-section".to_owned()),
            };
            workspace.open_link(link, window, cx)
        });
        draw_frame(cx);

        // Assert: The heading's block comes into view.
        assert_eventually(cx, "the condition was not met", |cx| {
            draw_frame(cx);
            view.read_with(cx, |view, _| {
                let heading = view.block_sources().len() - 2;
                let list = view.list_state();
                let viewport = list.viewport_bounds();
                list.bounds_for_item(heading)
                    .is_some_and(|bounds| bounds.top() < viewport.bottom())
            })
        });
    }

    // Summary: Opening a link with a line specified selects that line in the source and shows it.
    #[gpui::test]
    fn opening_a_link_with_a_line_shows_the_source_there(cx: &mut TestAppContext) {
        // Arrange: Create a five-line `.md` and open a window with no `.md` open.
        let (_fixture, _dir, path) = open_markdown_window(cx);
        fs::write(path.join("lines.md"), "one\ntwo\nthree\nfour\nfive\n").unwrap();

        // Act: Open `lines.md` as a link with line 2 (1-based).
        with_workspace(cx, |workspace, window, cx| {
            let link = FileLink {
                path: path.join("lines.md"),
                line: Some(2),
                anchor: None,
            };
            workspace.open_link(link, window, cx)
        });
        wait_for_files_loaded(cx);
        draw_frame(cx);

        // Assert: The source is visible, the cursor is on line 2 (1-based), which is
        // line 1 (0-based), and that line's text is selected.
        assert_eq!(
            markdown_state(cx, "lines.md"),
            (Some(Showing::Source), false)
        );
        assert_eq!(active_cursor_line(cx), 1);
        assert_eq!(selected_text_of_active_file(cx).as_deref(), Some("two"));
    }

    // Summary: Clicking a link to another file in the preview opens that file's tab.
    #[gpui::test]
    fn clicking_a_link_in_the_preview_opens_that_file(cx: &mut TestAppContext) {
        // Arrange: Open in the preview a `.md` that contains only a link to another file.
        let (_fixture, _dir, path) = open_markdown_window(cx);
        fs::write(path.join("linker.md"), "see [other](other.md)\n").unwrap();
        with_workspace(cx, |workspace, window, cx| {
            workspace.open_file(path.join("linker.md"), false, None, None, window, cx)
        });
        wait_for_files_loaded(cx);
        let view = preview_view(cx, "linker.md");
        let mut spot = None;
        assert_eventually(cx, "the condition was not met", |cx| {
            draw_frame(cx);
            spot = view.read_with(cx, |view, _| view.link_spot(0));
            spot.is_some()
        });
        let spot = spot.unwrap();

        // Act: Press and release on the link text.
        click(cx, f32::from(spot.x), f32::from(spot.y), 1);
        wait_for_files_loaded(cx);

        // Assert: A tab for `other.md` is open.
        assert!(tab_titles(cx).contains(&"other.md".to_owned()));
    }

    fn open_note_at_line_3(cx: &mut TestAppContext) {
        with_workspace(cx, |workspace, window, cx| {
            let path = workspace.folder.clone().unwrap().join("note.md");
            let position = Some(Position {
                line: 3,
                column: None,
            });
            workspace.open_file(path, false, position, None, window, cx);
        });
        wait_for_files_loaded(cx);
        draw_frame(cx);
    }

    fn active_cursor_line(cx: &mut TestAppContext) -> usize {
        with_workspace(cx, |workspace, _, cx| {
            let pane = workspace.panes.focused_pane();
            pane.tabs[pane.active]
                .file()
                .unwrap()
                .read(cx)
                .cursor_pos()
                .0
        })
    }

    // Summary: A `.md` newly opened with a position is opened in the source, and that line is
    // selected.
    #[gpui::test]
    fn markdown_opened_at_a_position_shows_the_source_there(cx: &mut TestAppContext) {
        // Arrange: Open a window with no `.md` open.
        let _fixture = open_markdown_window(cx);

        // Act: Open `note.md` with the position line 3 (1-based).
        open_note_at_line_3(cx);

        // Assert: The source is visible, the source has focus, and line 3 (1-based) is selected.
        assert_eq!(
            markdown_state(cx, "note.md"),
            (Some(Showing::Source), false)
        );
        assert!(file_view_has_focus(cx));
        assert_eventually(cx, "the condition was not met", |cx| {
            draw_frame(cx);
            active_cursor_line(cx) == 2
        });
    }

    // Summary: Arriving with a position at a `.md` open in the preview switches to the source and
    // selects that line.
    #[gpui::test]
    fn position_switches_an_open_preview_to_the_source(cx: &mut TestAppContext) {
        // Arrange: Open `note.md` in the preview.
        let _fixture = open_markdown_window(cx);
        open_pinned_and_loaded(cx, "note.md");
        assert_eq!(
            markdown_state(cx, "note.md"),
            (Some(Showing::Preview), true)
        );

        // Act: Open the same file with the position line 3 (1-based).
        open_note_at_line_3(cx);

        // Assert: The source is visible and line 3 (1-based) is selected.
        assert_eq!(
            markdown_state(cx, "note.md"),
            (Some(Showing::Source), false)
        );
        assert_eventually(cx, "the condition was not met", |cx| {
            draw_frame(cx);
            active_cursor_line(cx) == 2
        });
    }

    // Summary: Opening without a position leaves a `.md` that is already open in the preview as the
    // preview.
    #[gpui::test]
    fn opening_without_a_position_keeps_the_preview(cx: &mut TestAppContext) {
        // Arrange: Open `note.md` in the preview.
        let _fixture = open_markdown_window(cx);
        open_pinned_and_loaded(cx, "note.md");

        // Act: Open the same file again without a position.
        with_workspace(cx, |workspace, window, cx| {
            let path = workspace.folder.clone().unwrap().join("note.md");
            workspace.open_file(path, false, None, None, window, cx);
        });

        // Assert: It stays on the preview.
        assert_eq!(
            markdown_state(cx, "note.md"),
            (Some(Showing::Preview), true)
        );
    }

    // Summary: When the sidebar has focus, Cmd+Shift+V switches the view but does not move focus.
    #[gpui::test]
    fn toggle_preview_keeps_the_sidebar_focus(cx: &mut TestAppContext) {
        // Arrange: Open `note.md` and move focus to the sidebar.
        let _fixture = open_markdown_window(cx);
        open_pinned_and_loaded(cx, "note.md");
        with_workspace(cx, |workspace, window, cx| {
            workspace.focus_visible_sidebar(window, cx)
        });
        assert!(with_workspace(cx, |workspace, window, cx| workspace
            .sidebar_has_focus(window, cx)));

        // Act: Press Cmd+Shift+V.
        type_keys(cx, "cmd-shift-v");

        // Assert: It switches to the source and focus stays on the sidebar.
        assert_eq!(
            markdown_state(cx, "note.md"),
            (Some(Showing::Source), false)
        );
        assert!(with_workspace(cx, |workspace, window, cx| workspace
            .sidebar_has_focus(window, cx)));
    }

    fn open_split_window(cx: &mut TestAppContext) -> (Fixture, TempDir, PathBuf) {
        open_split_window_with(cx, &split_doc())
    }

    fn source_file(cx: &mut TestAppContext) -> Entity<FileView> {
        with_workspace(cx, |workspace, _, _| {
            workspace
                .panes
                .values()
                .flat_map(|pane| &pane.tabs)
                .find(|tab| tab.rendered.is_some())
                .and_then(Tab::file)
                .cloned()
                .expect("the source tab exists")
        })
    }

    fn side_preview(cx: &mut TestAppContext) -> Entity<MarkdownView> {
        with_workspace(cx, |workspace, _, _| {
            workspace
                .panes
                .values()
                .flat_map(|pane| &pane.tabs)
                .find_map(|tab| match &tab.content {
                    TabContent::SidePreview(side) => side.view.markdown().cloned(),
                    _ => None,
                })
                .expect("the side preview exists")
        })
    }

    fn wheel_in(cx: &mut TestAppContext, pane: PaneId, delta: gpui::ScrollDelta) {
        let rect = pane_rect(cx, pane);
        send_mouse(
            cx,
            gpui::ScrollEvent {
                position: point(
                    px(rect.x + rect.width / 2.0),
                    px(rect.y + rect.height / 2.0),
                ),
                delta,
                modifiers: Modifiers::none(),
                touch_phase: gpui::TouchPhase::Moved,
                source: gpui::ScrollSource::Pointer,
            },
        );
    }

    fn wheel_lines(cx: &mut TestAppContext, pane: PaneId, lines: f32) {
        wheel_in(cx, pane, gpui::ScrollDelta::Lines(point(0.0, -lines)));
    }

    fn wheel_pixels(cx: &mut TestAppContext, pane: PaneId, pixels: f32) {
        wheel_in(
            cx,
            pane,
            gpui::ScrollDelta::Pixels(point(px(0.0), px(-pixels))),
        );
    }

    fn source_top_line(cx: &mut TestAppContext) -> f32 {
        let file = source_file(cx);
        cx.update(|cx| file.read(cx).top_line())
    }

    fn source_scroll_y(cx: &mut TestAppContext) -> f32 {
        let file = source_file(cx);
        cx.update(|cx| f32::from(file.read(cx).scroll().y))
    }

    fn preview_position(cx: &mut TestAppContext) -> (usize, f32) {
        let list = {
            let view = side_preview(cx);
            cx.update(|cx| view.read(cx).list_state())
        };
        let top = list.logical_scroll_top();
        let height = list
            .bounds_for_item(top.item_ix)
            .map_or(0.0, |bounds| f32::from(bounds.size.height));
        let fraction = if height > 0.0 {
            f32::from(top.offset_in_item) / height
        } else {
            0.0
        };
        (top.item_ix, fraction)
    }

    fn block_height(cx: &mut TestAppContext, block: usize) -> f32 {
        let view = side_preview(cx);
        let list = cx.update(|cx| view.read(cx).list_state());
        f32::from(
            list.bounds_for_item(block)
                .expect("the item was measured")
                .size
                .height,
        )
    }

    fn expected_block(line: f32) -> (usize, f32) {
        if line < 2.0 {
            return (0, line / 2.0);
        }
        let block = 1 + ((line - 2.0) / 2.0).floor() as usize;
        (block, (line - 2.0 - 2.0 * (block - 1) as f32) / 2.0)
    }

    fn expected_line(block: usize, fraction: f32) -> f32 {
        2.0 * block as f32 + 2.0 * fraction
    }

    fn assert_preview_at_source(cx: &mut TestAppContext) {
        assert_eventually(cx, "the condition was not met", |cx| {
            draw_frame(cx);
            let (block, fraction) = expected_block(source_top_line(cx));
            let (actual_block, actual_fraction) = preview_position(cx);
            actual_block == block && (actual_fraction - fraction).abs() < 0.03
        });
    }

    fn assert_source_at_preview(cx: &mut TestAppContext) {
        assert_eventually(cx, "the condition was not met", |cx| {
            draw_frame(cx);
            let (block, fraction) = preview_position(cx);
            (source_top_line(cx) - expected_line(block, fraction)).abs() < 0.1
        });
    }

    // Summary: Cmd+K V creates, in a new pane on the right, a tab titled "Preview: "
    // followed by the file name, and aligns it with the source
    // position.
    #[gpui::test]
    fn open_to_side_creates_a_preview_tab_aligned_with_the_source(cx: &mut TestAppContext) {
        // Arrange: Switch `note.md` to the source, scroll to line 23 (0-based), and return to the
        // preview display.
        let (_fixture, _dir, _path) = open_split_window(cx);
        type_keys(cx, "cmd-shift-v");
        let (source_pane, _) = source_tab(cx);
        wheel_lines(cx, source_pane, 23.0);
        assert_eq!(source_top_line(cx), 23.0);
        type_keys(cx, "cmd-shift-v");
        assert_eq!(
            markdown_state(cx, "note.md"),
            (Some(Showing::Preview), true)
        );
        let panes_before = pane_ids(cx).len();

        // Act: Press Cmd+K V.
        type_keys(cx, "cmd-k v");

        // Assert: One pane is added, and that pane has only the tab for "Preview: "
        // followed by `note.md`.
        assert_eq!(pane_ids(cx).len(), panes_before + 1);
        let sides = side_tabs(cx);
        assert_eq!(sides.len(), 1);
        assert_eq!(sides[0].2, "Preview: note.md");
        assert_ne!(sides[0].0, source_pane);
        assert_eq!(
            with_workspace(cx, |workspace, _, _| workspace.panes[sides[0].0].tabs.len()),
            1
        );

        // Assert: That pane has focus, and the original tab shows the source.
        assert_eq!(focused_pane_id(cx), sides[0].0);
        assert_eq!(
            markdown_state(cx, "note.md"),
            (Some(Showing::Source), false)
        );

        // Assert: The top of the preview is half of block 11 (the position corresponding to
        // line 23 (0-based)).
        assert_eq!(expected_block(23.0), (11, 0.5));
        assert_preview_at_source(cx);
        assert_eq!(preview_position(cx).0, 11);
    }

    // Summary: The title of a side preview tab follows the language of the settings.
    #[gpui::test]
    fn the_side_preview_title_follows_the_language(cx: &mut TestAppContext) {
        // Arrange: Open `note.md` to the side.
        let (_fixture, _dir, _path) = open_split_window(cx);
        type_keys(cx, "cmd-k v");
        assert_eq!(side_tabs(cx)[0].2, "Preview: note.md");

        // Act: Switch to Japanese.
        cx.update(|cx| ui::test_support::use_language(cx, ui::settings::Language::Ja));

        // Assert: The title is the Japanese one, with the file name as it is.
        assert_eq!(side_tabs(cx)[0].2, "プレビュー: note.md");
    }

    // Summary: If there is a pane to the right for Cmd+K V, a tab is added to that pane without a
    // new split.
    #[gpui::test]
    fn open_to_side_reuses_the_pane_on_the_right(cx: &mut TestAppContext) {
        // Arrange: Open `note.md`, split to the right (a terminal goes in the right pane), and
        // return to the left pane.
        let (_fixture, _dir, _path) = open_split_window(cx);
        let (source_pane, _) = source_tab(cx);
        dispatch(cx, SplitRight);
        let right = focused_pane_id(cx);
        assert_ne!(right, source_pane);
        focus_pane_now(cx, source_pane);
        let panes_before = pane_ids(cx).len();

        // Act: Press Cmd+K V.
        type_keys(cx, "cmd-k v");

        // Assert: No pane is added, and the preview tab is placed after the terminal tab in the
        // right pane and brought to the front.
        assert_eq!(pane_ids(cx).len(), panes_before);
        let sides = side_tabs(cx);
        assert_eq!(sides.len(), 1);
        assert_eq!(sides[0].0, right);
        with_workspace(cx, |workspace, _, _| {
            let pane = &workspace.panes[right];
            assert_eq!(pane.tabs.len(), 2);
            assert_eq!(pane.active, 1);
        });
    }

    // Summary: A second Cmd+K V creates no new tab and moves focus to the side preview.
    #[gpui::test]
    fn open_to_side_twice_focuses_the_existing_tab(cx: &mut TestAppContext) {
        // Arrange: After the first Cmd+K V, return focus to the source pane.
        let (_fixture, source_pane, side_pane) = open_side_by_side(cx);
        focus_pane_now(cx, source_pane);
        let panes = pane_ids(cx).len();

        // Act: Press Cmd+K V again.
        type_keys(cx, "cmd-k v");

        // Assert: No tab or pane is added, and focus moves to the side preview.
        assert_eq!(side_tabs(cx).len(), 1);
        assert_eq!(pane_ids(cx).len(), panes);
        assert_eq!(focused_pane_id(cx), side_pane);

        // Act: Press it on the side preview tab.
        type_keys(cx, "cmd-k v");

        // Assert: Nothing is added.
        assert_eq!(side_tabs(cx).len(), 1);
        assert_eq!(pane_ids(cx).len(), panes);
    }

    // Summary: On the tab of a file that is not `.md`, Cmd+K V does nothing.
    #[gpui::test]
    fn open_to_side_ignores_other_files(cx: &mut TestAppContext) {
        // Arrange: Open `main.rs` in the source pane, side by side.
        let (_fixture, source_pane, _) = open_side_by_side(cx);
        let panes = pane_ids(cx).len();
        focus_pane_now(cx, source_pane);
        open_pinned_and_loaded(cx, "main.rs");

        // Act: Press Cmd+K V.
        type_keys(cx, "cmd-k v");

        // Assert: No side preview and no pane is added.
        assert_eq!(side_tabs(cx).len(), 1);
        assert_eq!(pane_ids(cx).len(), panes);
    }

    // Summary: On a terminal tab, Cmd+K V does nothing.
    #[gpui::test]
    fn open_to_side_ignores_terminal_tabs(cx: &mut TestAppContext) {
        // Arrange: Open a window with only a terminal tab.
        let _fixture = setup(cx);
        open_active_window(cx, None);
        let panes = pane_ids(cx).len();

        // Act: Press Cmd+K V.
        type_keys(cx, "cmd-k v");

        // Assert: Neither a pane nor a side preview is added.
        assert_eq!(pane_ids(cx).len(), panes);
        assert!(side_tabs(cx).is_empty());
    }

    // Summary: When a side preview already exists, pressing Cmd+K V on the original tab that was
    // returned to the preview returns the original tab to the source.
    #[gpui::test]
    fn open_to_side_again_switches_the_source_back_from_its_preview(cx: &mut TestAppContext) {
        // Arrange: Open the side preview, and return the original tab to the preview with
        // Cmd+Shift+V.
        let (_fixture, source_pane, _) = open_side_by_side(cx);
        focus_pane_now(cx, source_pane);
        type_keys(cx, "cmd-shift-v");
        assert_eq!(
            markdown_state(cx, "note.md"),
            (Some(Showing::Preview), true)
        );
        let panes = pane_ids(cx).len();

        // Act: Press Cmd+K V.
        type_keys(cx, "cmd-k v");

        // Assert: The original tab returns to the source display, and no side preview is added.
        assert_eq!(
            markdown_state(cx, "note.md"),
            (Some(Showing::Source), false)
        );
        assert_eq!(side_tabs(cx).len(), 1);
        assert_eq!(pane_ids(cx).len(), panes);
    }

    // Summary: When the original tab is a provisional tab, Cmd+K V pins it.
    #[gpui::test]
    fn open_to_side_pins_a_preview_source_tab(cx: &mut TestAppContext) {
        // Arrange: Open `note.md` as a provisional tab.
        let _fixture = setup(cx);
        let (_dir, path) = folder("proj");
        fs::write(path.join("note.md"), split_doc()).unwrap();
        open_active_window(cx, Some(&path));
        assert_tree_rows(cx, &["note.md"]);
        open_preview(cx, "note.md");
        wait_for_files_loaded(cx);
        let (source_pane, _) = source_tab(cx);
        assert_eq!(
            file_tabs(cx, source_pane),
            vec![("note.md".to_owned(), true)]
        );
        focus_pane_now(cx, source_pane);

        // Act: Press Cmd+K V.
        type_keys(cx, "cmd-k v");

        // Assert: The original tab is no longer provisional.
        assert_eq!(
            file_tabs(cx, source_pane),
            vec![("note.md".to_owned(), false)]
        );
    }

    // Summary: When the sidebar has focus, Cmd+K V does nothing.
    #[gpui::test]
    fn open_to_side_ignores_the_sidebar_focus(cx: &mut TestAppContext) {
        // Arrange: Open `note.md` and move focus to the sidebar.
        let (_fixture, _dir, _path) = open_split_window(cx);
        with_workspace(cx, |workspace, window, cx| {
            workspace.focus_visible_sidebar(window, cx)
        });
        assert!(with_workspace(cx, |workspace, window, cx| workspace
            .sidebar_has_focus(window, cx)));
        let panes = pane_ids(cx).len();

        // Act: Press Cmd+K V.
        type_keys(cx, "cmd-k v");

        // Assert: No side preview or pane is added, and the display of the original tab does not
        // change.
        assert!(side_tabs(cx).is_empty());
        assert_eq!(pane_ids(cx).len(), panes);
        assert_eq!(
            markdown_state(cx, "note.md"),
            (Some(Showing::Preview), true)
        );
    }

    // Summary: On the tab of a side preview, Cmd+Shift+V does nothing.
    #[gpui::test]
    fn toggle_preview_does_nothing_on_a_side_preview(cx: &mut TestAppContext) {
        // Arrange: Open the side preview (it has focus).
        let (_fixture, _, side_pane) = open_side_by_side(cx);
        assert_eq!(focused_pane_id(cx), side_pane);
        let tabs = side_tabs(cx);

        // Act: Press Cmd+Shift+V.
        type_keys(cx, "cmd-shift-v");

        // Assert: The side preview tab is as it was, and the original tab stays on the source
        // display.
        assert_eq!(side_tabs(cx), tabs);
        assert_eq!(focused_pane_id(cx), side_pane);
        assert_eq!(
            markdown_state(cx, "note.md"),
            (Some(Showing::Source), false)
        );
    }

    // Summary: Scrolling the source with the wheel, PageDown, or cursor movement makes the top
    // block and the ratio of the preview match it.
    #[gpui::test]
    fn scrolling_the_source_moves_the_preview(cx: &mut TestAppContext) {
        // Arrange: Open the side preview and return focus to the source pane.
        let (_fixture, source_pane, _) = open_side_by_side(cx);
        focus_pane_now(cx, source_pane);

        // Act: Move the source with the wheel to line 23 (0-based).
        wheel_lines(cx, source_pane, 23.0);

        // Assert: The top of the preview becomes half of block 11.
        assert_preview_at_source(cx);
        assert_eq!(preview_position(cx).0, 11);

        // Act: Press PageDown.
        let before = source_top_line(cx);
        type_keys(cx, "pagedown");

        // Assert: The source moves and the preview catches up.
        assert!(source_top_line(cx) > before + 5.0);
        assert_preview_at_source(cx);

        // Act: Move the cursor to the end of the document (the processing that reveals the cursor
        // scrolls).
        let before = source_top_line(cx);
        type_keys(cx, "cmd-down");

        // Assert: The source moves a long way and the preview catches up.
        assert!(source_top_line(cx) > before + 100.0);
        assert_preview_at_source(cx);
        assert!(preview_position(cx).0 > 200);
    }

    // Summary: Jumping to a match in the source's search field makes the preview follow.
    #[gpui::test]
    fn finding_in_the_source_moves_the_preview(cx: &mut TestAppContext) {
        // Arrange: Open the side preview and open the search field in the source pane.
        let (_fixture, source_pane, _) = open_side_by_side(cx);
        focus_pane_now(cx, source_pane);
        type_keys(cx, "cmd-f");

        // Act: Type a word from a distant paragraph into the search field.
        type_keys(cx, "p a r a g r a p h space 2 5 0");

        // Assert: The source moves beyond line 400 (0-based), and the preview follows.
        assert_eventually(cx, "the condition was not met", |cx| {
            draw_frame(cx);
            source_top_line(cx) > 400.0
        });
        assert_preview_at_source(cx);
    }

    // Summary: Opening with a line specified moves the source to that line and the preview follows.
    #[gpui::test]
    fn revealing_a_line_in_the_source_moves_the_preview(cx: &mut TestAppContext) {
        // Arrange: Open the side preview.
        let (_fixture, _, _) = open_side_by_side(cx);
        let path = with_workspace(cx, |workspace, _, _| workspace.folder.clone().unwrap());

        // Act: Open `note.md` with line 501 (1-based) specified.
        with_workspace(cx, |workspace, window, cx| {
            workspace.open_file(
                path.join("note.md"),
                false,
                Some(Position {
                    line: 501,
                    column: None,
                }),
                None,
                window,
                cx,
            )
        });

        // Assert: The source moves beyond line 400 (0-based), and the preview follows.
        assert_eventually(cx, "the condition was not met", |cx| {
            draw_frame(cx);
            source_top_line(cx) > 400.0
        });
        assert_preview_at_source(cx);
    }

    // Summary: Scrolling the preview with the wheel, PageDown, or search movement makes the top
    // line of the source match the position of the block and ratio.
    #[gpui::test]
    fn scrolling_the_preview_moves_the_source(cx: &mut TestAppContext) {
        // Arrange: Open the side preview (the preview pane has focus).
        let (_fixture, _, side_pane) = open_side_by_side(cx);
        draw_frame(cx);
        let heading = block_height(cx, 0);
        let paragraph = block_height(cx, 1);

        // Act: Move the preview with the wheel to half of block 11.
        wheel_pixels(cx, side_pane, heading + 10.5 * paragraph);

        // Assert: The preview ratio is around 0.5, and the top of the source matches the line at
        // that position.
        let (block, fraction) = preview_position(cx);
        assert_eq!(block, 11);
        assert!((fraction - 0.5).abs() < 0.05, "fraction = {fraction}");
        assert_source_at_preview(cx);
        assert!((source_top_line(cx) - 23.0).abs() < 0.2);

        // Act: Press PageDown.
        let before = source_top_line(cx);
        type_keys(cx, "pagedown");

        // Assert: The source catches up.
        assert!(source_top_line(cx) > before + 5.0);
        assert_source_at_preview(cx);

        // Act: Jump to a distant block by search.
        type_keys(cx, "cmd-f");
        let view = side_preview(cx);
        view.update(cx, |view, cx| view.set_find_text("paragraph 250", cx));

        // Assert: The source moves beyond line 400 (0-based) and matches the preview.
        assert_eventually(cx, "the condition was not met", |cx| {
            draw_frame(cx);
            source_top_line(cx) > 400.0
        });
        assert_source_at_preview(cx);
    }

    // Summary: Scrolling one side once writes to the other side once, and the position of the
    // originating side does not change.
    #[gpui::test]
    fn one_scroll_writes_to_the_other_side_once(cx: &mut TestAppContext) {
        // Arrange: Open the side preview and run one draw.
        let (_fixture, source_pane, side_pane) = open_side_by_side(cx);
        focus_pane_now(cx, source_pane);
        draw_frame(cx);
        let file = source_file(cx);
        let preview = side_preview(cx);
        let writes = |cx: &mut TestAppContext| {
            cx.update(|cx| (file.read(cx).sync_writes(), preview.read(cx).sync_writes()))
        };
        let (source_before, preview_before) = writes(cx);

        // Act: Scroll the source once.
        wheel_lines(cx, source_pane, 23.0);
        let scrolled = source_scroll_y(cx);
        draw_frame(cx);
        draw_frame(cx);

        // Assert: There is one write to the preview and none to the source.
        let (source_after, preview_after) = writes(cx);
        assert_eq!(preview_after - preview_before, 1);
        assert_eq!(source_after - source_before, 0);

        // Assert: The source position stays at the amount it was moved.
        assert_eq!(source_scroll_y(cx), scrolled);

        // Act: Scroll the preview once.
        let position = preview_position(cx);
        wheel_pixels(cx, side_pane, 300.0);
        let moved = preview_position(cx);
        draw_frame(cx);
        draw_frame(cx);

        // Assert: There is one write to the source and the writes to the preview do not increase.
        assert_ne!(moved.0, position.0);
        let (source_last, preview_last) = writes(cx);
        assert_eq!(source_last - source_after, 1);
        assert_eq!(preview_last - preview_after, 0);

        // Assert: The preview position stays as it was moved.
        assert_eq!(preview_position(cx).0, moved.0);
        assert!((preview_position(cx).1 - moved.1).abs() < 0.03);
    }

    // Summary: Even when the file is rewritten externally, no sync write happens from either side.
    #[gpui::test]
    fn rewriting_the_file_does_not_sync(cx: &mut TestAppContext) {
        // Arrange: Open the side preview, scroll the source a little to let it settle, and stop the
        // folder watcher.
        let (_fixture, source_pane, _) = open_side_by_side(cx);
        let path = with_workspace(cx, |workspace, _, _| workspace.folder.clone().unwrap());
        focus_pane_now(cx, source_pane);
        wheel_lines(cx, source_pane, 23.0);
        assert_preview_at_source(cx);
        stop_watching(cx);
        let file = source_file(cx);
        let preview = side_preview(cx);
        let writes = |cx: &mut TestAppContext| {
            cx.update(|cx| (file.read(cx).sync_writes(), preview.read(cx).sync_writes()))
        };
        let before = writes(cx);
        let blocks = cx.update(|cx| preview.read(cx).block_sources().len());

        // Act: Rewrite externally by adding a paragraph at the end.
        fs::write(path.join("note.md"), format!("{}tail\n\n", split_doc())).unwrap();
        apply(cx, Changes::Paths(vec![path.join("note.md")]));
        assert_eventually(cx, "the condition was not met", |cx| {
            cx.executor().advance_clock(markdown_view::PARSE_DELAY);
            draw_frame(cx);
            cx.update(|cx| preview.read(cx).block_sources().len()) == blocks + 1
        });

        // Assert: The writes to neither side have increased.
        assert_eq!(writes(cx), before);
    }

    // Summary: While the original tab shows the preview, scrolling the side preview does not move
    // the original tab's source.
    #[gpui::test]
    fn no_sync_while_the_source_tab_shows_its_preview(cx: &mut TestAppContext) {
        // Arrange: Open the side preview, and return the original tab to the preview with
        // Cmd+Shift+V.
        let (_fixture, source_pane, side_pane) = open_side_by_side(cx);
        focus_pane_now(cx, source_pane);
        type_keys(cx, "cmd-shift-v");
        assert_eq!(
            markdown_state(cx, "note.md"),
            (Some(Showing::Preview), true)
        );
        let file = source_file(cx);
        let writes = |cx: &mut TestAppContext| cx.update(|cx| file.read(cx).sync_writes());
        let before = (source_scroll_y(cx), writes(cx));

        // Act: Scroll the side preview.
        wheel_pixels(cx, side_pane, 600.0);
        draw_frame(cx);

        // Assert: The side preview moves, and the original tab's `FileView` does not move and
        // receives no writes.
        assert!(preview_position(cx).0 > 5);
        assert_eq!((source_scroll_y(cx), writes(cx)), before);
    }

    // Summary: The side preview shows unsaved edits.
    #[gpui::test]
    fn side_preview_shows_unsaved_edits(cx: &mut TestAppContext) {
        // Arrange: Open the side preview and return focus to the source of the original tab.
        let (_fixture, source_pane, _) = open_side_by_side(cx);
        let path = with_workspace(cx, |workspace, _, _| workspace.folder.clone().unwrap());
        focus_pane_now(cx, source_pane);

        // Act: Type "Z" at the start.
        type_keys(cx, "Z");

        // Assert: The first block of the side preview contains "Z", and the file has not been
        // rewritten yet.
        let preview = side_preview(cx);
        assert_eventually(cx, "the condition was not met", |cx| {
            cx.executor().advance_clock(markdown_view::PARSE_DELAY);
            cx.update(|cx| preview.read(cx).block_sources().first().cloned())
                == Some("Z# title\n".to_owned())
        });
        assert_eq!(disk(&path, "note.md"), split_doc());
    }

    // Summary: Cmd+S in the side preview saves the original file.
    #[gpui::test]
    fn saving_in_a_side_preview_writes_the_file(cx: &mut TestAppContext) {
        // Arrange: Open the side preview and type "Z" at the start of the original tab's source.
        let (_fixture, source_pane, side_pane) = open_side_by_side(cx);
        let path = with_workspace(cx, |workspace, _, _| workspace.folder.clone().unwrap());
        focus_pane_now(cx, source_pane);
        type_keys(cx, "Z");
        assert_eq!(disk(&path, "note.md"), split_doc());

        // Act: Move focus to the side preview and press Cmd+S.
        focus_pane_now(cx, side_pane);
        type_keys(cx, "cmd-s");

        // Assert: The file contains "Z".
        assert_eventually(cx, "the condition was not met", |_| {
            disk(&path, "note.md") == format!("Z{}", split_doc())
        });
    }

    // Summary: Closing the original tab also closes the side preview tab, and closing the side
    // preview leaves the original tab.
    #[gpui::test]
    fn closing_the_source_closes_the_side_preview_but_not_the_reverse(cx: &mut TestAppContext) {
        // Arrange: Open the side preview.
        let (_fixture, source_pane, side_pane) = open_side_by_side(cx);

        // Act: Close the side preview tab.
        dispatch(cx, CloseTab);

        // Assert: The side preview is gone and the original tab remains.
        assert!(side_tabs(cx).is_empty());
        assert!(!pane_ids(cx).contains(&side_pane));
        assert_eq!(
            markdown_state(cx, "note.md"),
            (Some(Showing::Source), false)
        );

        // Arrange: Open the side preview again.
        focus_pane_now(cx, source_pane);
        type_keys(cx, "cmd-k v");
        assert_eq!(side_tabs(cx).len(), 1);
        focus_pane_now(cx, source_pane);

        // Act: Close the original tab.
        dispatch(cx, CloseTab);

        // Assert: The side preview tab is gone too.
        assert!(side_tabs(cx).is_empty());
    }

    // Summary: Opening the same file from the tree after opening the side preview moves focus
    // to the original tab's pane.
    #[gpui::test]
    fn opening_the_file_again_selects_the_source_tab(cx: &mut TestAppContext) {
        // Arrange: Open the side preview (it has focus).
        let (_fixture, source_pane, side_pane) = open_side_by_side(cx);
        assert_eq!(focused_pane_id(cx), side_pane);
        let file_tabs_before = with_workspace(cx, |workspace, _, _| {
            workspace
                .panes
                .values()
                .flat_map(|pane| &pane.tabs)
                .filter(|tab| tab.file().is_some())
                .count()
        });

        // Act: Open `note.md` from the tree.
        open_pinned(cx, "note.md");

        // Assert: No file tab is added, and focus moves to the original tab's pane.
        let file_tabs_after = with_workspace(cx, |workspace, _, _| {
            workspace
                .panes
                .values()
                .flat_map(|pane| &pane.tabs)
                .filter(|tab| tab.file().is_some())
                .count()
        });
        assert_eq!(file_tabs_after, file_tabs_before);
        assert_eq!(focused_pane_id(cx), source_pane);
        assert_eq!(side_tabs(cx).len(), 1);
    }

    // Summary: In a side preview, clicking a link to a heading in the same file makes that side
    // preview jump to the heading.
    #[gpui::test]
    fn a_self_link_in_the_side_preview_jumps_inside_it(cx: &mut TestAppContext) {
        // Arrange: Open the side preview of a document that starts with a link to its own heading
        // "end".
        let text = format!("[go](note.md#end)\n\n{}# end\n", split_doc());
        let (_fixture, _, _) = open_side_by_side_with(cx, &text);
        draw_frame(cx);
        let link = side_preview(cx)
            .read_with(cx, |view, _| view.link_spot(0))
            .expect("the link is painted");
        assert_eq!(preview_position(cx).0, 0);

        // Act: Click the link.
        click(cx, f32::from(link.x), f32::from(link.y), 1);

        // Assert: The side preview jumps to the block of the heading "end".
        assert_eventually(cx, "the condition was not met", |cx| {
            draw_frame(cx);
            preview_position(cx).0 > 200
        });
        assert_eq!(side_tabs(cx).len(), 1);
    }

    // Summary: Even when the side preview's tab is moved to another pane, the preview follows the
    // source's scrolling.
    #[gpui::test]
    fn sync_continues_after_moving_the_side_preview_to_another_pane(cx: &mut TestAppContext) {
        // Arrange: Open the side preview, and move the side preview's tab to a new pane below the
        // source pane.
        let (_fixture, source_pane, side_pane) = open_side_by_side(cx);
        let (_, side_id, _) = side_tabs(cx)[0].clone();
        with_workspace(cx, |workspace, window, cx| {
            workspace.move_tab(
                side_id,
                DropTarget::Zone {
                    pane: source_pane,
                    zone: Zone::Edge(Direction::Down),
                },
                window,
                cx,
            )
        });
        draw_frame(cx);
        let moved_to = side_tabs(cx)[0].0;
        assert_ne!(moved_to, side_pane);
        assert_ne!(moved_to, source_pane);
        focus_pane_now(cx, source_pane);

        // Act: Scroll the source.
        wheel_lines(cx, source_pane, 23.0);

        // Assert: The preview follows.
        assert_preview_at_source(cx);
        assert_eq!(preview_position(cx).0, 11);
    }
}

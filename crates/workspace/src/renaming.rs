//! Moves the open tabs along when a file or folder is renamed in the tree.

use std::path::Path;

use gpui::{Context, Window};
use highlight::Language;
use project::moved_path;

use super::Workspace;
use super::tabs::{Showing, TabContent, new_markdown};
use super::watching::Watch;

impl Workspace {
    /// Gives the file tabs for `from`, or for files under it, their paths under `to`.
    pub(super) fn follow_rename(
        &mut self,
        from: &Path,
        to: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        for recent in &mut self.recent {
            if let Some(path) = moved_path(recent, from, to) {
                *recent = path;
            }
        }
        let moved: Vec<_> = self
            .panes
            .values()
            .flat_map(|pane| &pane.tabs)
            .filter_map(|tab| {
                let file = tab.file()?;
                let path = moved_path(file.read(cx).path(), from, to)?;
                Some((tab.id, file.clone(), path))
            })
            .collect();
        for (id, file, path) in moved {
            file.update(cx, |file, cx| file.set_path(path.clone(), cx));
            let watch = (!self.folder_watch_covers(&path))
                .then(|| Watch::file(&file, cx))
                .flatten();
            let Some((pane, index)) = self.locate_tab(id) else {
                continue;
            };
            let name = file.read(cx).file_name();
            for side in self.side_previews_of(id) {
                if let Some((pane, index)) = self.locate_tab(side)
                    && let Some(pane) = self.panes.get_mut(pane)
                    && let TabContent::SidePreview(side) = &mut pane.tabs[index].content
                {
                    side.name = name.clone();
                }
            }
            let tab = &mut self.panes.get_mut(pane).expect("pane exists").tabs[index];
            tab._watch = watch;
            let is_markdown = Language::from_path(&path) == Some(Language::Markdown);
            if is_markdown && tab.markdown.is_none() {
                tab.markdown = new_markdown(&file, window, cx).map(|mut markdown| {
                    markdown.showing = Showing::Source;
                    markdown.conflicted = file.read(cx).has_conflict();
                    markdown
                });
            } else if !is_markdown && tab.markdown.is_some() {
                self.drop_markdown(id, window, cx);
            }
        }
        cx.notify();
    }

    /// Removes the preview and the side previews of a tab whose file is no longer Markdown.
    fn drop_markdown(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let focused = window.focused(cx);
        let sides = self.side_previews_of(id);
        let mut lost_focus = false;
        for tab in self.panes.values().flat_map(|pane| &pane.tabs) {
            let view = match &tab.content {
                TabContent::SidePreview(side) if sides.contains(&tab.id) => &side.view,
                _ => match &tab.markdown {
                    Some(markdown) if tab.id == id => &markdown.view,
                    _ => continue,
                },
            };
            lost_focus |= view.read(cx).focus_handle().contains_focused(window, cx);
        }
        if let Some((pane, index)) = self.locate_tab(id)
            && let Some(pane) = self.panes.get_mut(pane)
        {
            pane.tabs[index].markdown = None;
        }
        for side in sides {
            if let Some((pane, index)) = self.locate_tab(side) {
                self.remove_tab(pane, index, window, cx);
            }
        }
        match focused {
            Some(handle) if !lost_focus => window.focus(&handle, cx),
            _ => self.focus_active(window, cx),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};

    use gpui::{Entity, TestAppContext};
    use tempfile::TempDir;
    use watch::Changes;

    use file_view::FileView;
    use ui::test_support::{assert_eventually, draw_frame};

    use super::super::tabs::{Showing, Tab, TabContent};
    use super::super::test_support::*;

    fn file(cx: &mut TestAppContext, path: &Path) -> Entity<FileView> {
        with_workspace(cx, |workspace, _, cx| {
            workspace
                .panes
                .values()
                .flat_map(|pane| &pane.tabs)
                .filter_map(Tab::file)
                .find(|file| file.read(cx).path() == path)
                .cloned()
                .unwrap_or_else(|| panic!("no tab for {}", path.display()))
        })
    }

    fn text(cx: &mut TestAppContext, view: &Entity<FileView>) -> String {
        view.read_with(cx, |view, _| view.text().unwrap())
    }

    fn input(cx: &mut TestAppContext, typed: &str) {
        let window = cx.windows()[0];
        cx.simulate_input(window, typed);
        cx.run_until_parked();
        draw_frame(cx);
    }

    fn click_file_pane(cx: &mut TestAppContext) {
        let pane = file_panes(cx)[0];
        let rect = pane_rect(cx, pane);
        click(cx, rect.x + rect.width / 2.0, rect.y + rect.height / 2.0, 1);
    }

    fn titles(cx: &mut TestAppContext) -> Vec<String> {
        let mut titles = with_workspace(cx, |workspace, _, cx| workspace.file_titles(cx));
        titles.sort();
        titles
    }

    /// Focuses the tree, moves to the row, and presses F2.
    fn start_rename(cx: &mut TestAppContext, row: &str) {
        let index = row_of(cx, row);
        with_workspace(cx, |workspace, window, cx| {
            workspace.focus_tree(false, window, cx)
        });
        draw_frame(cx);
        type_keys(cx, "up up up up up up up up up up");
        for _ in 0..index {
            type_keys(cx, "down");
        }
        type_keys(cx, "f2");
    }

    fn open_folder(cx: &mut TestAppContext, files: &[(&str, &str)]) -> (Fixture, PathBuf, TempDir) {
        let fixture = setup(cx);
        let (dir, path) = folder("proj");
        for (name, content) in files {
            let file = path.join(name);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, content).unwrap();
        }
        open_active_window(cx, Some(&path));
        (fixture, path, dir)
    }

    // Summary: The tabs of a renamed folder follow to the new paths, keep their unsaved edits,
    // cursor and history, and save there, also after the notifications of the move arrive.
    #[gpui::test]
    fn tabs_in_a_renamed_folder_keep_their_edits(cx: &mut TestAppContext) {
        // Arrange: Open two files of a folder and edit one.
        let (_fixture, root, _dir) =
            open_folder(cx, &[("d/a.txt", "alpha\n"), ("d/e/b.txt", "bravo\n")]);
        assert_tree_rows(cx, &["d/"]);
        click_file(cx, "d/", 1);
        assert_tree_rows(cx, &["d/", "  e/", "  a.txt"]);
        click_file(cx, "  e/", 1);
        assert_tree_rows(cx, &["d/", "  e/", "    b.txt", "  a.txt"]);
        open_pinned_and_loaded(cx, "    b.txt");
        open_pinned_and_loaded(cx, "  a.txt");
        input(cx, "X");
        let edited = file(cx, &root.join("d/a.txt"));
        let cursor = edited.read_with(cx, |view, _| view.cursor_pos());

        // Act: Rename the folder.
        start_rename(cx, "d/");
        input(cx, "m");
        type_keys(cx, "enter");

        // Assert: Both tabs have the new paths, and the edit and the cursor are kept.
        assert_eq!(
            edited.read_with(cx, |v, _| v.path().to_path_buf()),
            root.join("m/a.txt")
        );
        file(cx, &root.join("m/e/b.txt"));
        assert_eq!(text(cx, &edited), "Xalpha\n");
        assert!(edited.read_with(cx, |view, _| view.is_dirty()));
        assert_eq!(edited.read_with(cx, |view, _| view.cursor_pos()), cursor);

        // Act: Deliver the notifications of both places.
        with_workspace(cx, |workspace, _, cx| {
            workspace.apply_changes(Changes::Paths(vec![root.join("d"), root.join("m")]), cx)
        });
        cx.run_until_parked();

        // Assert: No tab is marked deleted or in conflict, and the edit is still there.
        assert_eq!(titles(cx), ["a.txt", "b.txt"]);
        assert!(!edited.read_with(cx, |view, _| view.has_conflict()));
        assert_eq!(text(cx, &edited), "Xalpha\n");

        // Act: Save.
        let save = edited.update(cx, |view, cx| view.save(cx));
        cx.executor().allow_parking();
        cx.foreground_executor().block_test(save).unwrap();

        // Assert: The new path has the edit and the old one does not exist.
        assert_eq!(
            fs::read_to_string(root.join("m/a.txt")).unwrap(),
            "Xalpha\n"
        );
        assert!(!root.join("d").exists());

        // Act: Undo.
        with_workspace(cx, |workspace, window, cx| {
            workspace.focus_active(window, cx)
        });
        draw_frame(cx);
        type_keys(cx, "cmd-z");

        // Assert: The edit is undone.
        assert_eq!(text(cx, &edited), "alpha\n");
    }

    // Summary: A renamed file shows its new name in the tab, and is listed as recent by it.
    #[gpui::test]
    fn a_renamed_file_keeps_its_tab(cx: &mut TestAppContext) {
        // Arrange: Open a file.
        let (_fixture, root, _dir) = open_folder(cx, &[("a.txt", "alpha\n")]);
        assert_tree_rows(cx, &["a.txt"]);
        open_pinned_and_loaded(cx, "a.txt");

        // Act: Rename it.
        start_rename(cx, "a.txt");
        input(cx, "b");
        type_keys(cx, "enter");

        // Assert: One tab, under the new name, and the old path is not remembered.
        assert_eq!(titles(cx), ["b.txt"]);
        with_workspace(cx, |workspace, _, _| {
            assert_eq!(workspace.recent, [root.join("b.txt")]);
        });

        // Act: Open the row of the new name.
        click_file(cx, "b.txt", 1);

        // Assert: The same tab is used.
        assert_eq!(titles(cx), ["b.txt"]);
    }

    // Summary: A click elsewhere while renaming renames, and the focus stays where the click put
    // it.
    #[gpui::test]
    fn a_click_elsewhere_renames_and_keeps_the_focus(cx: &mut TestAppContext) {
        // Arrange: Open a file and start to rename it.
        let (_fixture, root, _dir) = open_folder(cx, &[("a.txt", "alpha\n")]);
        assert_tree_rows(cx, &["a.txt"]);
        open_pinned_and_loaded(cx, "a.txt");
        start_rename(cx, "a.txt");
        input(cx, "b");

        // Act: Click in the file.
        click_file_pane(cx);

        // Assert: The tab follows, and typing goes into the file.
        let view = file(cx, &root.join("b.txt"));
        input(cx, "Y");
        assert!(text(cx, &view).contains('Y'));
    }

    fn markdown(cx: &mut TestAppContext) -> Option<Showing> {
        with_workspace(cx, |workspace, _, _| {
            workspace
                .panes
                .values()
                .flat_map(|pane| &pane.tabs)
                .find(|tab| tab.file().is_some())
                .and_then(|tab| tab.markdown.as_ref())
                .map(|markdown| markdown.showing)
        })
    }

    fn side_preview_names(cx: &mut TestAppContext) -> Vec<String> {
        with_workspace(cx, |workspace, _, _| {
            workspace
                .panes
                .values()
                .flat_map(|pane| &pane.tabs)
                .filter_map(|tab| match &tab.content {
                    TabContent::SidePreview(side) => Some(side.name.clone()),
                    _ => None,
                })
                .collect()
        })
    }

    // Summary: A side preview follows a Markdown name, and both previews close when the name stops
    // being Markdown and come back, showing the source, when it is again.
    #[gpui::test]
    fn previews_follow_the_new_name(cx: &mut TestAppContext) {
        // Arrange: Open a Markdown file with a preview to its side.
        let (_fixture, _root, _dir) = open_folder(cx, &[("note.md", "# note\n")]);
        assert_tree_rows(cx, &["note.md"]);
        open_pinned_and_loaded(cx, "note.md");
        with_workspace(cx, |workspace, window, cx| {
            workspace.open_preview_to_side(window, cx)
        });
        cx.run_until_parked();

        // Act: Rename to another Markdown name.
        start_rename(cx, "note.md");
        input(cx, "memo");
        type_keys(cx, "enter");

        // Assert: The side preview has the new name.
        assert_eq!(side_preview_names(cx), ["memo.md"]);

        // Act: Rename to a name that is not Markdown.
        start_rename(cx, "memo.md");
        type_keys(cx, "right right right right");
        type_keys(cx, "backspace backspace");
        input(cx, "txt");
        type_keys(cx, "enter");

        // Assert: Both previews are gone and the tree keeps the focus.
        assert_eq!(titles(cx), ["memo.txt"]);
        assert_eq!(markdown(cx), None);
        assert!(side_preview_names(cx).is_empty());
        assert!(tree_has_focus_now(cx));

        // Act: Make it Markdown again.
        start_rename(cx, "memo.txt");
        type_keys(cx, "right right right right right");
        type_keys(cx, "backspace backspace backspace");
        input(cx, "md");
        type_keys(cx, "enter");

        // Assert: The tab has a preview again, showing the source.
        assert_eq!(markdown(cx), Some(Showing::Source));
    }

    // Summary: A rename that takes the preview away from under the focus moves it to the file.
    #[gpui::test]
    fn losing_the_preview_under_the_focus_focuses_the_file(cx: &mut TestAppContext) {
        // Arrange: A Markdown file in the preview, being renamed to a plain name.
        let (_fixture, root, _dir) = open_folder(cx, &[("note.md", "# note\n")]);
        assert_tree_rows(cx, &["note.md"]);
        open_pinned_and_loaded(cx, "note.md");
        start_rename(cx, "note.md");
        type_keys(cx, "right right right right");
        type_keys(cx, "backspace backspace");
        input(cx, "txt");

        // Act: Click in the preview.
        click_file_pane(cx);
        cx.run_until_parked();
        draw_frame(cx);

        // Assert: The file has the focus and takes what is typed.
        let view = file(cx, &root.join("note.txt"));
        input(cx, "Y");
        assert!(text(cx, &view).contains('Y'));
    }

    // Summary: A file renamed to where the folder is not watched gets a watch of its own.
    #[gpui::test]
    fn a_file_moved_out_of_the_watched_part_is_watched(cx: &mut TestAppContext) {
        // Arrange: Open a file.
        let (_fixture, _root, _dir) = open_folder(cx, &[("a.txt", "alpha\n")]);
        assert_tree_rows(cx, &["a.txt"]);
        open_pinned_and_loaded(cx, "a.txt");

        // Act: Rename it into `.git`, which the folder watch ignores.
        start_rename(cx, "a.txt");
        input(cx, ".git/a");
        type_keys(cx, "enter");

        // Assert: The tab has its own watch.
        assert_eventually(cx, "the condition was not met", |cx| {
            with_workspace(cx, |workspace, _, _| {
                workspace
                    .panes
                    .values()
                    .flat_map(|pane| &pane.tabs)
                    .any(|tab| tab.file().is_some() && tab._watch.is_some())
            })
        });
    }
}

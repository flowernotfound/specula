//! Moves the open tabs along when a file or folder is renamed in the tree.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use file_view::FileView;
use gpui::{Context, Entity, FocusHandle, Window};
use image_view::ImageView;
use project::moved_path;

use super::Workspace;
use super::tabs::{RenderedKind, RenderedView, Showing, TabContent, new_file_tab, new_rendered};
use super::watching::Watch;

impl Workspace {
    pub(super) fn follow_rename_in_other_windows(
        from: &Path,
        to: &Path,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let current = window.window_handle().window_id();
        let others = cx
            .windows()
            .into_iter()
            .filter(|handle| handle.window_id() != current)
            .filter_map(|handle| handle.downcast::<Workspace>());
        for other in others {
            let followed = other.update(cx, |workspace, window, cx| {
                workspace.follow_rename(from, to, window, cx)
            });
            if let Err(error) = followed {
                log::warn!("cannot follow a rename in another window: {error}");
            }
        }
    }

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
        let mut listed = HashSet::new();
        self.recent.retain(|recent| listed.insert(recent.clone()));
        let moved: Vec<(u64, PathBuf)> = self
            .panes
            .values()
            .flat_map(|pane| &pane.tabs)
            .filter_map(|tab| Some((tab.id, moved_path(tab.path(cx)?, from, to)?)))
            .collect();
        self.close_tabs_of_missing_files(&moved, window, cx);
        for (id, path) in moved {
            let Some((pane, index)) = self.locate_tab(id) else {
                continue;
            };
            let tab = &self.panes[pane].tabs[index];
            let is_pdf = image_view::is_pdf(&path);
            let opens_in_image_view = is_pdf || image_view::is_image(&path);
            let keeps_text_view = !opens_in_image_view || tab.dirty_file(cx).is_some();
            match (tab.file().cloned(), tab.image().cloned()) {
                (Some(file), _) if keeps_text_view => {
                    self.follow_file_rename(id, file, path, window, cx)
                }
                (_, Some(image)) if opens_in_image_view && image.read(cx).shows_pdf() == is_pdf => {
                    self.follow_image_rename(id, image, path, cx)
                }
                _ => self.reopen_tab(id, path, window, cx),
            }
        }
        cx.notify();
    }

    fn follow_file_rename(
        &mut self,
        id: u64,
        file: Entity<FileView>,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        file.update(cx, |file, cx| file.set_path(path.clone(), cx));
        let watch = (!self.folder_watch_covers(&path))
            .then(|| Watch::file(&file, cx))
            .flatten();
        let name = file.read(cx).file_name();
        for side in self.side_previews_of(id) {
            if let Some((pane, index)) = self.locate_tab(side)
                && let Some(pane) = self.panes.get_mut(pane)
                && let TabContent::SidePreview(side) = &mut pane.tabs[index].content
            {
                side.name = name.clone();
                if let RenderedView::Svg(view) = &side.view {
                    view.update(cx, |view, cx| view.set_path(path.clone(), cx));
                }
            }
        }
        let Some((pane, index)) = self.locate_tab(id) else {
            return;
        };
        let tab = &mut self.panes.get_mut(pane).expect("pane exists").tabs[index];
        tab._watch = watch;
        let old_view = tab.rendered.as_ref().map(|rendered| rendered.view.clone());
        if old_view.as_ref().map(RenderedView::kind) == RenderedKind::of(&path) {
            if let Some(RenderedView::Svg(view)) = old_view {
                view.update(cx, |view, cx| view.set_path(path, cx));
            }
            return;
        }
        if old_view.is_some() {
            self.drop_previews(id, window, cx);
        }
        let rendered = new_rendered(&file, window, cx).map(|mut rendered| {
            rendered.showing = Showing::Source;
            rendered
        });
        if let Some((pane, index)) = self.locate_tab(id)
            && let Some(pane) = self.panes.get_mut(pane)
        {
            pane.tabs[index].rendered = rendered;
        }
    }

    fn follow_image_rename(
        &mut self,
        id: u64,
        image: Entity<ImageView>,
        path: PathBuf,
        cx: &mut Context<Self>,
    ) {
        image.update(cx, |image, cx| image.set_path(path.clone(), cx));
        let watch = (!self.folder_watch_covers(&path))
            .then(|| Watch::image(&image, cx))
            .flatten();
        if let Some((pane, index)) = self.locate_tab(id)
            && let Some(pane) = self.panes.get_mut(pane)
        {
            pane.tabs[index]._watch = watch;
        }
    }

    fn reopen_tab(&mut self, id: u64, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let had_focus = self.locate_tab(id).is_some_and(|(pane, index)| {
            self.panes[pane].tabs[index]
                .content_focus_handle(cx)
                .is_some_and(|handle| handle.contains_focused(window, cx))
        });
        self.drop_previews(id, window, cx);
        let needs_own_watch = !self.folder_watch_covers(&path);
        let Some((pane, index)) = self.locate_tab(id) else {
            return;
        };
        let preview = self.panes[pane].tabs[index].preview;
        let mut tab = new_file_tab(path, preview, None, needs_own_watch, window, cx);
        tab.id = id;
        let focus = tab.content_focus_handle(cx).filter(|_| had_focus);
        self.panes.get_mut(pane).expect("pane exists").tabs[index] = tab;
        if let Some(focus) = focus {
            window.focus(&focus, cx);
        }
    }

    fn close_tabs_of_missing_files(
        &mut self,
        moved: &[(u64, PathBuf)],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let missing: Vec<(u64, FocusHandle)> = self
            .panes
            .values()
            .flat_map(|pane| &pane.tabs)
            .filter(|tab| !moved.iter().any(|(id, _)| *id == tab.id))
            .filter_map(|tab| {
                let path = tab.path(cx)?;
                let replaced =
                    tab.dirty_file(cx).is_none() && moved.iter().any(|(_, moved)| moved == path);
                let content = tab.content_focus_handle(cx)?;
                replaced.then_some((tab.id, content))
            })
            .collect();
        for (id, content) in missing {
            let focused = window.focused(cx);
            let lost_focus = content.contains_focused(window, cx);
            if let Some((pane, index)) = self.locate_tab(id) {
                self.remove_tab(pane, index, window, cx);
            }
            match focused {
                Some(handle) if !lost_focus => window.focus(&handle, cx),
                _ => self.focus_active(window, cx),
            }
        }
    }

    fn drop_previews(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let focused = window.focused(cx);
        let sides = self.side_previews_of(id);
        let mut lost_focus = false;
        for tab in self.panes.values().flat_map(|pane| &pane.tabs) {
            let view = match &tab.content {
                TabContent::SidePreview(side) if sides.contains(&tab.id) => &side.view,
                _ => match &tab.rendered {
                    Some(rendered) if tab.id == id => &rendered.view,
                    _ => continue,
                },
            };
            lost_focus |= view.focus_handle(cx).contains_focused(window, cx);
        }
        if let Some((pane, index)) = self.locate_tab(id)
            && let Some(pane) = self.panes.get_mut(pane)
        {
            pane.tabs[index].rendered = None;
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
    use std::cell::RefCell;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::rc::Rc;

    use gpui::{Entity, TestAppContext};
    use sidebar::file_tree::FileTreeEvent;
    use tempfile::TempDir;
    use watch::Changes;

    use file_view::FileView;
    use markdown_view::MarkdownView;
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
                .and_then(|tab| tab.rendered.as_ref())
                .map(|rendered| rendered.showing)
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

    // Summary: A side preview follows a Markdown name, both previews close for another name, and
    // only the tab's own comes back, showing the source.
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

        // Assert: The tab has a preview again, showing the source, and there is no side preview.
        assert_eq!(markdown(cx), Some(Showing::Source));
        assert!(side_preview_names(cx).is_empty());
    }

    // Summary: A rename that takes the preview away from under the focus moves the focus to the
    // file.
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

    // Summary: A tab is under its new path as soon as the rename is announced, ahead of anything
    // queued meanwhile.
    #[gpui::test]
    fn the_tab_has_the_new_path_when_the_rename_is_announced(cx: &mut TestAppContext) {
        // Arrange: Open a file, and record its path whenever the tree announces a rename.
        let (_fixture, root, _dir) = open_folder(cx, &[("a.txt", "alpha\n")]);
        assert_tree_rows(cx, &["a.txt"]);
        open_pinned_and_loaded(cx, "a.txt");
        let view = file(cx, &root.join("a.txt"));
        let tree = with_workspace(cx, |workspace, _, _| {
            workspace.sidebar.as_ref().unwrap().tree.clone()
        });
        let seen = Rc::new(RefCell::new(Vec::new()));
        cx.update(|cx| {
            let seen = seen.clone();
            cx.subscribe(&tree, move |_, event, cx| {
                if let FileTreeEvent::Renamed { .. } = event {
                    seen.borrow_mut().push(view.read(cx).path().to_path_buf());
                }
            })
            .detach();
        });

        // Act: Rename it.
        start_rename(cx, "a.txt");
        input(cx, "b");
        type_keys(cx, "enter");

        // Assert: The path was already the new one.
        assert_eq!(*seen.borrow(), [root.join("b.txt")]);
    }

    // Summary: A tab for the same file in another window follows the rename and saves to the new
    // path.
    #[gpui::test]
    fn a_tab_in_another_window_follows(cx: &mut TestAppContext) {
        // Arrange: Windows for a folder and for a folder under it, with an edit in the second.
        let (_fixture, root, _dir) = open_folder(cx, &[("sub/a.txt", "alpha\n")]);
        let sub = root.join("sub");
        open_active_window(cx, Some(&sub));
        let outer = window_with_folder(cx, Some(&root));
        let inner = window_with_folder(cx, Some(&sub));
        inner
            .update(cx, |workspace, window, cx| {
                workspace.open_file(sub.join("a.txt"), false, None, None, window, cx)
            })
            .unwrap();
        wait_for_window_files_loaded(cx, inner);
        cx.simulate_input(inner.into(), "X");
        let view = inner
            .read_with(cx, |workspace, _| {
                workspace
                    .panes
                    .values()
                    .flat_map(|pane| &pane.tabs)
                    .find_map(Tab::file)
                    .cloned()
                    .unwrap()
            })
            .unwrap();

        // Act: Rename the folder from the first window.
        activate_window(cx, outer);
        assert_tree_rows(cx, &["sub/"]);
        start_rename(cx, "sub/");
        input(cx, "moved");
        type_keys(cx, "enter");

        // Assert: The other window's tab has the new path, and saving writes there.
        let path = root.join("moved/a.txt");
        assert_eq!(view.read_with(cx, |v, _| v.path().to_path_buf()), path);
        let save = view.update(cx, |view, cx| view.save(cx));
        cx.executor().allow_parking();
        cx.foreground_executor().block_test(save).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "Xalpha\n");
        assert!(!sub.exists());
    }

    // Summary: Renaming onto the name of a tab whose file is gone closes that tab, or keeps it with
    // its edits and a conflict if it has unsaved edits, and lists the path once as recent.
    #[gpui::test]
    fn a_rename_onto_a_missing_file_closes_its_tab_unless_edited(cx: &mut TestAppContext) {
        for edited in [false, true] {
            // Arrange: Two open files, one of which is removed from outside.
            let (_fixture, root, _dir) =
                open_folder(cx, &[("a.txt", "alpha\n"), ("b.txt", "bravo\n")]);
            assert_tree_rows(cx, &["a.txt", "b.txt"]);
            open_pinned_and_loaded(cx, "b.txt");
            if edited {
                input(cx, "X");
            }
            let old = file(cx, &root.join("b.txt"));
            open_pinned_and_loaded(cx, "a.txt");
            let renamed = file(cx, &root.join("a.txt"));
            fs::remove_file(root.join("b.txt")).unwrap();
            with_workspace(cx, |workspace, _, cx| {
                workspace.apply_changes(Changes::Paths(vec![root.join("b.txt")]), cx)
            });
            assert_eventually(cx, "the file is not marked deleted", |cx| {
                titles(cx).contains(&"b.txt (Deleted)".to_owned())
            });
            assert_tree_rows(cx, &["a.txt"]);

            // Act: Rename the other file to the name of the removed one, and deliver the
            // notification of the file that appeared there.
            start_rename(cx, "a.txt");
            input(cx, "b");
            type_keys(cx, "enter");
            with_workspace(cx, |workspace, _, cx| {
                workspace.apply_changes(Changes::Paths(vec![root.join("b.txt")]), cx)
            });
            cx.run_until_parked();

            // Assert: Only unsaved edits keep the old tab, which finds the file there and is in
            // conflict with it, while the renamed tab is clean.
            let expected: &[&str] = if edited {
                assert_eventually(cx, "the old tab did not take in the new file", |cx| {
                    old.read_with(cx, |view, _| view.has_conflict())
                        && titles(cx) == ["b.txt", "b.txt"]
                });
                assert_eq!(text(cx, &old), "Xbravo\n");
                assert!(old.read_with(cx, |view, _| view.is_dirty()));
                &["b.txt", "b.txt"]
            } else {
                assert_eq!(file(cx, &root.join("b.txt")), renamed);
                &["b.txt"]
            };
            assert_eq!(titles(cx), expected, "{edited}");
            assert_eq!(text(cx, &renamed), "alpha\n", "{edited}");
            assert!(
                !renamed.read_with(cx, |view, _| view.is_dirty()),
                "{edited}"
            );
            assert!(
                !renamed.read_with(cx, |view, _| view.has_conflict()),
                "{edited}"
            );
            with_workspace(cx, |workspace, _, _| {
                assert_eq!(workspace.recent, [root.join("b.txt")], "{edited}");
            });
            close_first_window(cx);
        }
    }

    fn click_link(cx: &mut TestAppContext, view: &Entity<MarkdownView>, index: usize) {
        let mut spot = None;
        assert_eventually(cx, "the link is not drawn", |cx| {
            draw_frame(cx);
            spot = view.read_with(cx, |view, _| view.link_spot(index));
            spot.is_some()
        });
        let spot = spot.unwrap();
        click(cx, f32::from(spot.x), f32::from(spot.y), 1);
    }

    // Summary: A side preview of a moved file follows a link to another file from the new folder, and
    // takes a link to itself as a place within the preview.
    #[gpui::test]
    fn a_side_preview_follows_links_from_the_new_folder(cx: &mut TestAppContext) {
        // Arrange: A side preview of a file with a link to itself and one that only resolves in
        // `sub/`.
        let (_fixture, _root, _dir) = open_folder(
            cx,
            &[
                ("linker.md", "[self](linker.md#top) [other](other.md)\n"),
                ("sub/other.md", "# other\n"),
            ],
        );
        assert_tree_rows(cx, &["sub/", "linker.md"]);
        open_pinned_and_loaded(cx, "linker.md");
        with_workspace(cx, |workspace, window, cx| {
            workspace.open_preview_to_side(window, cx)
        });
        cx.run_until_parked();
        let view = with_workspace(cx, |workspace, _, _| {
            workspace
                .panes
                .values()
                .flat_map(|pane| &pane.tabs)
                .find_map(|tab| match &tab.content {
                    TabContent::SidePreview(side) => side.view.markdown().cloned(),
                    _ => None,
                })
                .unwrap()
        });

        // Act: Move the file into `sub/`, and click the link to itself in the side preview.
        start_rename(cx, "linker.md");
        input(cx, "sub/linker");
        type_keys(cx, "enter");
        click_link(cx, &view, 0);

        // Assert: The focus did not leave for the file.
        assert!(!file_view_has_focus(cx));

        // Act: Click the link to the other file.
        click_link(cx, &view, 1);

        // Assert: The linked file is open.
        assert!(titles(cx).contains(&"other.md".to_owned()));
    }

    // Summary: A file in conflict that becomes Markdown does not count as newly in conflict, so
    // its preview stays when chosen.
    #[gpui::test]
    fn a_conflicted_file_renamed_to_markdown_can_be_previewed(cx: &mut TestAppContext) {
        // Arrange: A text file with unsaved edits and a conflict.
        let (_fixture, root, _dir) = open_folder(cx, &[("a.txt", "alpha\n")]);
        assert_tree_rows(cx, &["a.txt"]);
        open_pinned_and_loaded(cx, "a.txt");
        input(cx, "X");
        make_tab_conflicted(cx, &root, "a.txt");

        // Act: Rename it to Markdown, choose the preview, and let the file report a change.
        start_rename(cx, "a.txt");
        type_keys(cx, "right right right right right");
        type_keys(cx, "backspace backspace backspace");
        input(cx, "md");
        type_keys(cx, "enter");
        let view = file(cx, &root.join("a.md"));
        with_workspace(cx, |workspace, window, cx| {
            workspace.focus_active(window, cx);
            workspace.toggle_preview(window, cx);
        });
        view.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();

        // Assert: The preview is still shown.
        assert_eq!(markdown(cx), Some(Showing::Preview));
    }
}

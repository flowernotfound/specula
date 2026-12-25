//! Moves a file or folder of the tree to the Trash, asking first.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use gpui::{Context, PromptLevel, Window};
use ui::notice::show_notice;

use super::texts::texts;
use super::{Launch, Workspace};

impl Workspace {
    pub(super) fn trash(
        &mut self,
        path: PathBuf,
        skip_prompt: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.prompt_open {
            return;
        }
        if skip_prompt {
            self.move_to_trash(path, cx);
            return;
        }
        let unsaved = self.unsaved_files_under(&path, window, cx);
        let texts = texts(cx);
        let message = (texts.trash_prompt)(&name_of(&path));
        let detail = (unsaved > 0).then(|| (texts.trash_prompt_unsaved)(unsaved));
        self.prompt_open = true;
        let answer = window.prompt(
            PromptLevel::Warning,
            &message,
            detail.as_deref(),
            &[texts.trash_prompt_confirm, texts.cancel],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            let confirmed = matches!(answer.await, Ok(0));
            let _ = this.update(cx, |workspace, cx| {
                workspace.prompt_open = false;
                if confirmed {
                    workspace.move_to_trash(path, cx);
                }
            });
        })
        .detach();
    }

    /// Counts a file once however many windows have it open.
    fn unsaved_files_under(&self, path: &Path, window: &Window, cx: &Context<Self>) -> usize {
        let current = window.window_handle().window_id();
        let others = cx
            .windows()
            .into_iter()
            .filter(|handle| handle.window_id() != current)
            .filter_map(|handle| handle.downcast::<Workspace>())
            .filter_map(|handle| match handle.read(cx) {
                Ok(workspace) => Some(workspace),
                Err(error) => {
                    log::warn!("cannot look for unsaved changes in another window: {error}");
                    None
                }
            });
        std::iter::once(self)
            .chain(others)
            .flat_map(|workspace| workspace.dirty_files(cx))
            .map(|file| file.read(cx).path().to_path_buf())
            .filter(|file| file.starts_with(path))
            .collect::<HashSet<_>>()
            .len()
    }

    fn move_to_trash(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let Some(sidebar) = &self.sidebar else {
            return;
        };
        let tree = sidebar.tree.downgrade();
        let neighbor = sidebar.tree.read(cx).neighbor_of(&path);
        let trash = cx.global::<Launch>().trash;
        cx.spawn(async move |_, cx| {
            let target = path.clone();
            let moved = cx
                .background_executor()
                .spawn(async move { trash(&target) })
                .await;
            match moved {
                Ok(()) => {
                    // The window can have closed or changed folders during the move.
                    let _ = tree.update(cx, |tree, cx| tree.show_trashed(&path, neighbor, cx));
                }
                Err(error) => {
                    log::warn!("cannot move {} to the Trash: {error}", path.display());
                    cx.update(|cx| {
                        let message = (texts(cx).trash_failure)(&name_of(&path));
                        show_notice(PromptLevel::Warning, &message, &error.to_string(), cx);
                    });
                }
            }
        })
        .detach();
    }
}

fn name_of(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};

    use gpui::{Entity, TestAppContext};
    use settings::Language;
    use tempfile::TempDir;
    use watch::Changes;

    use file_view::FileView;
    use ui::test_support::{assert_eventually, draw_frame, use_language};

    use super::super::tabs::Tab;
    use super::super::test_support::*;

    fn open_folder(cx: &mut TestAppContext, files: &[&str]) -> (Fixture, PathBuf, TempDir) {
        let fixture = setup(cx);
        let (dir, root) = folder("proj");
        for name in files {
            let file = root.join(name);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, "text\n").unwrap();
        }
        open_active_window(cx, Some(&root));
        (fixture, root, dir)
    }

    fn select_row(cx: &mut TestAppContext, row: &str) {
        let index = row_of(cx, row);
        type_keys(cx, "cmd-shift-e");
        type_keys(cx, "up up up up up up up up up up");
        for _ in 0..index {
            type_keys(cx, "down");
        }
    }

    fn input(cx: &mut TestAppContext, typed: &str) {
        let window = cx.windows()[0];
        cx.simulate_input(window, typed);
        cx.run_until_parked();
        draw_frame(cx);
    }

    fn answer(cx: &mut TestAppContext, button: &str) {
        cx.simulate_prompt_answer(button);
        cx.run_until_parked();
        draw_frame(cx);
    }

    fn trashed() -> Vec<PathBuf> {
        TRASHED.with(|trashed| trashed.borrow().clone())
    }

    fn titles(cx: &mut TestAppContext) -> Vec<String> {
        with_workspace(cx, |workspace, _, cx| workspace.file_titles(cx))
    }

    fn file(cx: &mut TestAppContext) -> Entity<FileView> {
        with_workspace(cx, |workspace, _, _| {
            workspace
                .panes
                .values()
                .flat_map(|pane| &pane.tabs)
                .find_map(Tab::file)
                .cloned()
                .unwrap()
        })
    }

    fn prompt(message: &str, detail: &str) -> Option<(String, String)> {
        Some((message.to_owned(), detail.to_owned()))
    }

    fn ask_from(cx: &mut TestAppContext, how: &str, row: &str) {
        if how == "menu" {
            let y = row_y(row_of(cx, row));
            right_click(cx, y);
            let item = debug_bounds_of(cx, "file-tree-menu-trash").center();
            click(cx, f32::from(item.x), f32::from(item.y), 1);
        } else {
            select_row(cx, row);
            type_keys(cx, how);
        }
    }

    // Summary: The menu item, Backspace and Delete ask first; Cancel changes nothing, and
    // confirming moves the entry to the Trash.
    #[gpui::test]
    fn asking_to_trash_moves_only_after_confirming(cx: &mut TestAppContext) {
        for how in ["menu", "backspace", "delete"] {
            // Arrange: A folder with two files.
            let (_fixture, root, _dir) = open_folder(cx, &["a.txt", "b.txt"]);
            assert_tree_rows(cx, &["a.txt", "b.txt"]);

            // Act: Ask to trash the first one.
            ask_from(cx, how, "a.txt");

            // Assert: A confirmation names it, and nothing has moved.
            assert_eq!(
                cx.pending_prompt(),
                prompt("Do you want to move “a.txt” to the Trash?", ""),
                "{how}"
            );
            assert!(trashed().is_empty(), "{how}");

            // Act: Cancel.
            answer(cx, "Cancel");

            // Assert: Nothing changed.
            assert!(trashed().is_empty(), "{how}");
            assert_tree_rows(cx, &["a.txt", "b.txt"]);
            assert_eq!(selected_name(cx).as_deref(), Some("a.txt"), "{how}");

            // Act: Ask again and confirm.
            ask_from(cx, how, "a.txt");
            answer(cx, "Move to Trash");

            // Assert: The entry is in the Trash, its row is gone, the next one is selected and the
            // tree has the focus.
            assert_eq!(trashed(), [root.join("a.txt")], "{how}");
            assert_tree_rows(cx, &["b.txt"]);
            assert_eq!(selected_name(cx).as_deref(), Some("b.txt"), "{how}");
            assert!(tree_has_focus_now(cx), "{how}");
            close_first_window(cx);
        }
    }

    // Summary: Cmd+Backspace moves to the Trash without asking, also with unsaved edits, and the
    // tab stays with them and is marked deleted.
    #[gpui::test]
    fn cmd_backspace_trashes_at_once_and_keeps_the_tab(cx: &mut TestAppContext) {
        // Arrange: A file with unsaved edits.
        let (_fixture, root, _dir) = open_folder(cx, &["a.txt", "b.txt"]);
        assert_tree_rows(cx, &["a.txt", "b.txt"]);
        open_pinned_and_loaded(cx, "a.txt");
        input(cx, "X");
        let view = file(cx);

        // Act: Press Cmd+Backspace on it.
        select_row(cx, "a.txt");
        type_keys(cx, "cmd-backspace");

        // Assert: It moved with no confirmation.
        assert_eq!(cx.pending_prompt(), None);
        assert_eq!(trashed(), [root.join("a.txt")]);
        assert_tree_rows(cx, &["b.txt"]);
        assert!(tree_has_focus_now(cx));

        // Act: Deliver the notification of the removal.
        with_workspace(cx, |workspace, _, cx| {
            workspace.apply_changes(Changes::Paths(vec![root.join("a.txt")]), cx)
        });

        // Assert: The tab is marked deleted and keeps the edit.
        assert_eventually(cx, "the file is not marked deleted", |cx| {
            titles(cx) == ["a.txt (Deleted)"]
        });
        assert!(view.read_with(cx, |view, _| view.is_dirty()));
        assert_eq!(
            view.read_with(cx, |view, _| view.text().unwrap()),
            "Xtext\n"
        );
    }

    // Summary: The selection goes to the row after the trashed entry and what is under it, else
    // to the one before, else nowhere.
    #[gpui::test]
    fn the_selection_goes_to_the_next_or_previous_row(cx: &mut TestAppContext) {
        // Arrange: An open folder between files.
        let (_fixture, _root, _dir) = open_folder(cx, &["d/x.txt", "a.txt", "b.txt"]);
        assert_tree_rows(cx, &["d/", "a.txt", "b.txt"]);
        click_file(cx, "d/", 1);
        assert_tree_rows(cx, &["d/", "  x.txt", "a.txt", "b.txt"]);

        // Act: Trash the folder.
        select_row(cx, "d/");
        type_keys(cx, "cmd-backspace");

        // Assert: The row after its contents is selected.
        assert_tree_rows(cx, &["a.txt", "b.txt"]);
        assert_eq!(selected_name(cx).as_deref(), Some("a.txt"));

        // Act: Trash the last row.
        select_row(cx, "b.txt");
        type_keys(cx, "cmd-backspace");

        // Assert: The one before is selected.
        assert_tree_rows(cx, &["a.txt"]);
        assert_eq!(selected_name(cx).as_deref(), Some("a.txt"));

        // Act: Trash the only row.
        type_keys(cx, "cmd-backspace");

        // Assert: Nothing is selected.
        assert_tree_rows(cx, &[]);
        assert_eq!(selected_name(cx), None);
    }

    // Summary: Without a selection the keys do nothing to the folder of the window.
    #[gpui::test]
    fn the_root_is_not_trashed(cx: &mut TestAppContext) {
        // Arrange: Focus the tree with nothing selected.
        let (_fixture, _root, _dir) = open_folder(cx, &["a.txt"]);
        assert_tree_rows(cx, &["a.txt"]);
        with_workspace(cx, |workspace, window, cx| {
            workspace.focus_tree(false, window, cx)
        });
        draw_frame(cx);
        assert_eq!(selected_name(cx), None);

        // Act: Press the keys.
        type_keys(cx, "backspace delete cmd-backspace");

        // Assert: Nothing is asked or moved.
        assert_eq!(cx.pending_prompt(), None);
        assert!(trashed().is_empty());
    }

    // Summary: In the name field the keys edit the name and trash nothing.
    #[gpui::test]
    fn the_name_field_keeps_the_keys(cx: &mut TestAppContext) {
        // Arrange: Start to rename a file, with the caret at the end of the selected stem.
        let (_fixture, root, _dir) = open_folder(cx, &["abc.txt"]);
        assert_tree_rows(cx, &["abc.txt"]);
        select_row(cx, "abc.txt");
        type_keys(cx, "f2 right right right right right right right");

        // Act: Press Backspace and Delete, then confirm.
        type_keys(cx, "backspace delete enter");

        // Assert: One character is gone from the name, and nothing was asked or moved.
        assert_eq!(cx.pending_prompt(), None);
        assert!(trashed().is_empty());
        assert!(root.join("abc.tx").is_file());

        // Act: Rename again and press Cmd+Backspace.
        type_keys(cx, "f2 cmd-backspace");
        input(cx, "z");
        type_keys(cx, "enter");

        // Assert: The text before the caret is gone and nothing was moved.
        assert!(trashed().is_empty());
        assert!(root.join("z.tx").is_file());

        // Act: Press the keys in the field for a new file, while a row stays selected.
        type_keys(cx, "cmd-n");
        input(cx, "new");
        type_keys(cx, "backspace delete cmd-backspace");

        // Assert: Nothing is asked or moved.
        assert_eq!(cx.pending_prompt(), None);
        assert!(trashed().is_empty());
    }

    // Summary: The confirmation counts the files with unsaved changes at or under the entry, in
    // every window, each once.
    #[gpui::test]
    fn the_confirmation_counts_unsaved_files_of_every_window(cx: &mut TestAppContext) {
        // Arrange: Windows for a folder and for a folder under it.
        let (_fixture, root, _dir) = open_folder(cx, &["sub/a.txt", "sub/deep/b.txt", "out.txt"]);
        let sub = root.join("sub");
        open_active_window(cx, Some(&sub));
        let outer = window_with_folder(cx, Some(&root));
        let inner = window_with_folder(cx, Some(&sub));
        let edit = |cx: &mut TestAppContext, handle: gpui::WindowHandle<_>, path: PathBuf| {
            in_window(cx, handle, |workspace, window, cx| {
                workspace.open_file(path, false, None, None, window, cx)
            });
            wait_for_window_files_loaded(cx, handle);
            cx.simulate_input(handle.into(), "X");
            cx.run_until_parked();
        };
        activate_window(cx, outer);
        assert_tree_rows(cx, &["sub/", "out.txt"]);
        let ask = |cx: &mut TestAppContext, row: &str| {
            select_row(cx, row);
            type_keys(cx, "backspace");
            let detail = cx.pending_prompt().unwrap().1;
            answer(cx, "Cancel");
            detail
        };

        // Act: Ask while only a file outside the folder is unsaved.
        edit(cx, outer, root.join("out.txt"));
        let detail = ask(cx, "sub/");

        // Assert: No unsaved file is mentioned.
        assert_eq!(detail, "");

        // Act: Edit a file under the folder in the other window.
        activate_window(cx, inner);
        edit(cx, inner, sub.join("deep/b.txt"));
        activate_window(cx, outer);
        let detail = ask(cx, "sub/");

        // Assert: It is counted.
        assert_eq!(detail, "1 file with unsaved changes is included.");

        // Act: Edit another one in both windows.
        activate_window(cx, inner);
        edit(cx, inner, sub.join("a.txt"));
        activate_window(cx, outer);
        edit(cx, outer, sub.join("a.txt"));
        let detail = ask(cx, "sub/");

        // Assert: The file that two windows edited counts once.
        assert_eq!(detail, "2 files with unsaved changes are included.");

        // Act: Ask about the unsaved file itself.
        let detail = ask(cx, "out.txt");

        // Assert: It is counted.
        assert_eq!(detail, "1 file with unsaved changes is included.");
    }

    // Summary: A failed move shows the message of the OS, and the tree and the selection stay.
    #[gpui::test]
    fn a_failed_move_shows_the_reason(cx: &mut TestAppContext) {
        // Arrange: A Trash that fails.
        let (_fixture, root, _dir) = open_folder(cx, &["a.txt", "b.txt"]);
        assert_tree_rows(cx, &["a.txt", "b.txt"]);
        TRASH_FAILURE.set(Some("the volume has no Trash"));

        // Act: Trash a file.
        select_row(cx, "a.txt");
        type_keys(cx, "cmd-backspace");

        // Assert: A notice has the reason, and nothing changed.
        assert_eq!(
            cx.pending_prompt(),
            prompt(
                "Couldn't move “a.txt” to the Trash",
                "the volume has no Trash"
            )
        );
        answer(cx, "Close");
        assert!(root.join("a.txt").is_file());
        assert_tree_rows(cx, &["a.txt", "b.txt"]);
        assert_eq!(selected_name(cx).as_deref(), Some("a.txt"));
    }

    // Summary: The confirmation, its buttons and the failure follow the language.
    #[gpui::test]
    fn trashing_speaks_the_chosen_language(cx: &mut TestAppContext) {
        // Arrange: A file with unsaved changes, in Japanese.
        let (_fixture, root, _dir) = open_folder(cx, &["a.txt"]);
        assert_tree_rows(cx, &["a.txt"]);
        open_pinned_and_loaded(cx, "a.txt");
        input(cx, "X");
        cx.update(|cx| use_language(cx, Language::Ja));

        // Act: Ask to trash it.
        select_row(cx, "a.txt");
        type_keys(cx, "backspace");

        // Assert: The confirmation is Japanese.
        assert_eq!(
            cx.pending_prompt(),
            prompt(
                "a.txt をゴミ箱に入れますか？",
                "未保存の変更があるファイルが 1 件含まれます。"
            )
        );

        // Act: Cancel, and ask again with a Trash that fails, confirming.
        answer(cx, "キャンセル");
        TRASH_FAILURE.set(Some("reason"));
        type_keys(cx, "backspace");
        answer(cx, "ゴミ箱に入れる");

        // Assert: The failure is Japanese.
        assert_eq!(
            cx.pending_prompt(),
            prompt("a.txt をゴミ箱に入れられませんでした", "reason")
        );
        answer(cx, "閉じる");
        assert!(Path::new(&root.join("a.txt")).is_file());
    }
}

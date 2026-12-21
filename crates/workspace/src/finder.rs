use std::path::PathBuf;
use std::sync::Arc;

use gpui::{App, AppContext, Context, Entity, FocusHandle, Subscription, Task, Window};

use project::display::relative_to_folder;
use sidebar::file_finder::{FileFinder, FinderEvent};

use super::Workspace;

#[derive(Default)]
pub(super) struct FileList {
    pub(super) files: Option<Arc<Vec<PathBuf>>>,
    pub(super) stale: bool,
    pub(super) building: bool,
    task: Option<Task<()>>,
}

pub(super) struct OpenFinder {
    pub(super) finder: Entity<FileFinder>,
    previous_focus: Option<FocusHandle>,
    _events: Subscription,
    _focus_out: Subscription,
}

impl Workspace {
    fn refresh_file_list(&mut self, cx: &mut Context<Self>) {
        let Some(folder) = self.folder.clone() else {
            return;
        };
        let list = &mut self.file_list;
        let missing = list.files.is_none() && !list.building;
        if !list.stale && !missing {
            return;
        }
        list.stale = false;
        list.building = true;
        list.task = Some(cx.spawn(async move |this, cx| {
            let files = cx
                .background_executor()
                .spawn(async move { project::list_files(&folder) })
                .await;
            this.update(cx, |workspace, cx| workspace.finish_file_list(files, cx))
                .ok();
        }));
    }

    fn finish_file_list(&mut self, files: Vec<PathBuf>, cx: &mut Context<Self>) {
        let files = Arc::new(files);
        self.file_list.files = Some(files.clone());
        self.file_list.building = false;
        if let Some(open) = &self.finder {
            open.finder
                .update(cx, |finder, cx| finder.set_files(files, cx));
        }
    }

    pub(super) fn toggle_finder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.finder.is_some() {
            self.close_finder(true, window, cx);
            return;
        }
        self.refresh_file_list(cx);
        let recent: Vec<PathBuf> = self
            .recent
            .iter()
            .map(|path| relative_to_folder(self.folder.as_deref(), path))
            .collect();
        let files = match self.folder {
            Some(_) => self.file_list.files.clone(),
            None => Some(Arc::new(recent.clone())),
        };
        let finder = cx.new(|cx| FileFinder::new(files, recent, cx));
        let events = cx.subscribe_in(
            &finder,
            window,
            |workspace, _, event: &FinderEvent, window, cx| match event {
                FinderEvent::Dismiss => workspace.close_finder(true, window, cx),
                FinderEvent::Open { path, position } => {
                    let path = match &workspace.folder {
                        Some(folder) => folder.join(path),
                        None => path.clone(),
                    };
                    workspace.close_finder(false, window, cx);
                    workspace.open_file(path, false, *position, None, window, cx);
                }
            },
        );
        self.cancel_selection_drag_in(self.panes.focused(), cx);
        let previous_focus = window.focused(cx);
        let handle = finder.read(cx).focus_handle(cx);
        let focus_out = cx.on_focus_out(&handle, window, |workspace, _, window, cx| {
            workspace.close_finder(false, window, cx)
        });
        window.focus(&handle, cx);
        self.finder = Some(OpenFinder {
            finder,
            previous_focus,
            _events: events,
            _focus_out: focus_out,
        });
        cx.notify();
    }

    fn close_finder(&mut self, restore_focus: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = self.finder.take() else {
            return;
        };
        if restore_focus {
            match open
                .previous_focus
                .filter(|handle| self.is_focus_target(handle, cx))
            {
                Some(handle) => window.focus(&handle, cx),
                None => self.focus_active(window, cx),
            }
        }
        cx.notify();
    }

    fn is_focus_target(&self, handle: &FocusHandle, cx: &App) -> bool {
        let sidebar = self.sidebar.as_ref().filter(|sidebar| sidebar.visible);
        let sidebar_handles = sidebar.into_iter().flat_map(|sidebar| {
            let panel = sidebar.search.read(cx);
            [
                sidebar.tree.read(cx).focus_handle().clone(),
                panel.input_focus_handle(cx),
                panel.results_focus_handle().clone(),
            ]
        });
        let active_tabs = self
            .panes
            .values()
            .filter_map(|pane| pane.tabs.get(pane.active))
            .filter_map(|tab| tab.content_focus_handle(cx));
        sidebar_handles
            .chain(active_tabs)
            .chain([self.focus_handle.clone()])
            .any(|live| live == *handle)
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use gpui::{InputHandler, TestAppContext, px};
    use watch::Changes;

    use ui::test_support::assert_eventually;
    use ui::text_input::TextInputHandler;

    use super::super::test_support::*;

    fn finder_has_focus(cx: &mut TestAppContext) -> bool {
        with_workspace(cx, |workspace, window, cx| {
            workspace
                .finder
                .as_ref()
                .is_some_and(|open| open.finder.read(cx).focus_handle(cx).is_focused(window))
        })
    }

    // Summary: Cmd+P shows the input field and moves focus to it, and pressing Cmd+P again, Esc, or
    // clicking outside the field closes it and returns focus.
    #[gpui::test]
    fn cmd_p_toggles_finder_and_closing_restores_focus(cx: &mut TestAppContext) {
        // Arrange: Open a window with a folder. The terminal has focus.
        let (_fixture, _dir, _path) = open_finder_window(cx);
        assert!(focused_terminal_has_focus(cx));
        assert!(!finder_is_open(cx));

        // Act: Press Cmd+P.
        type_keys(cx, "cmd-p");

        // Assert: The field appears and focus moves to it.
        assert!(finder_is_open(cx));
        assert!(finder_has_focus(cx));
        assert!(!focused_terminal_has_focus(cx));

        // Act: Press Cmd+P again.
        type_keys(cx, "cmd-p");

        // Assert: The field closes and focus returns to the terminal.
        assert!(!finder_is_open(cx));
        assert!(focused_terminal_has_focus(cx));

        // Act: Open it and press Esc.
        open_finder_now(cx);
        type_keys(cx, "escape");

        // Assert: It closes and focus returns to the terminal.
        assert!(!finder_is_open(cx));
        assert!(focused_terminal_has_focus(cx));

        // Act: Open it, click inside the field, then click a tree row outside the field.
        open_finder_now(cx);
        click(cx, 500.0, 74.0, 1);
        let open_after_inside_click = finder_is_open(cx);
        click_file(cx, "a.txt", 1);

        // Assert: Clicking inside the field does not close it, and clicking outside closes it and
        // returns focus.
        assert!(open_after_inside_click);
        assert!(!finder_is_open(cx));
        assert!(focused_terminal_has_focus(cx));

        // Assert: The click does not reach the tree, and neither the tree selection nor the open
        // tabs change.
        let selected = with_workspace(cx, |workspace, _, cx| {
            let tree = workspace.sidebar.as_ref().unwrap().tree.read(cx);
            tree.selected().map(Path::to_path_buf)
        });
        assert_eq!(selected, None);
        assert_eq!(all_file_tabs(cx, workspace_handle(cx)), []);
    }

    // Summary: Typing lists fuzzy-search candidates in order of how well they match the file name,
    // with matched character positions, and excluded files do not appear.
    #[gpui::test]
    fn typing_lists_fuzzy_candidates_with_matched_positions(cx: &mut TestAppContext) {
        // Arrange: Open the field and wait for the list to be built.
        let (_fixture, _dir, _path) = open_finder_window(cx);
        open_finder_now(cx);
        wait_for_file_list(
            cx,
            &[
                ".gitignore",
                "a.txt",
                "b.txt",
                "c.txt",
                "docs/main/notes.txt",
                "src/main.rs",
                "設計.md",
            ],
        );

        // Act: Type `main`.
        type_keys(cx, "m a i n");

        // Assert: Files whose name is `main` rank above those matching only a directory name, and
        // the highlight positions cover the four characters of `main`.
        assert_finder_paths(cx, &["src/main.rs", "docs/main/notes.txt"]);
        let matched = with_workspace(cx, |workspace, _, cx| {
            let finder = workspace.finder.as_ref().unwrap().finder.read(cx);
            (
                finder.candidates()[0].matched.clone(),
                finder.candidates()[1].matched.clone(),
            )
        });
        assert_eq!(matched, (vec![4, 5, 6, 7], vec![5, 6, 7, 8]));

        // Act: Delete one character with Backspace and type the name of an excluded file.
        type_keys(cx, "backspace");
        let query = with_workspace(cx, |workspace, _, cx| {
            let finder = workspace.finder.as_ref().unwrap().finder.read(cx);
            finder.input().read(cx).text().to_owned()
        });
        type_keys(
            cx,
            "backspace backspace backspace backspace i g n o r e d . t x t",
        );

        // Assert: The input after deleting is `mai`. The excluded `ignored.txt` does not appear as
        // a candidate.
        assert_eq!(query, "mai");
        assert_finder_paths(cx, &[]);
    }

    // Summary: Up and down arrows, Ctrl+P, and Ctrl+N move the selection, and Enter opens in a
    // regular tab and moves focus to that tab.
    #[gpui::test]
    fn selecting_and_enter_opens_pinned_tab_with_focus(cx: &mut TestAppContext) {
        // Arrange: Open the field with two candidates for `main`.
        let (_fixture, _dir, _path) = open_finder_window(cx);
        open_finder_now(cx);
        type_keys(cx, "m a i n");
        assert_finder_paths(cx, &["src/main.rs", "docs/main/notes.txt"]);
        let selected = |cx: &mut TestAppContext| {
            with_workspace(cx, |workspace, _, cx| {
                workspace
                    .finder
                    .as_ref()
                    .unwrap()
                    .finder
                    .read(cx)
                    .selected()
            })
        };

        // Act: Move the selection.
        let mut seen = vec![selected(cx)];
        for key in ["down", "down", "up", "up", "ctrl-n", "ctrl-p"] {
            type_keys(cx, key);
            seen.push(selected(cx));
        }

        // Assert: It stops at the top and bottom ends, and ctrl-n and ctrl-p move it the same way.
        assert_eq!(seen, [0, 1, 1, 0, 0, 1, 0]);

        // Act: Select the second candidate and press Enter.
        type_keys(cx, "down");
        type_keys(cx, "enter");
        wait_for_files_loaded(cx);

        // Assert: The field closes, `notes.txt` opens in a regular tab, and focus is on that tab.
        assert!(!finder_is_open(cx));
        let pane = only_file_pane(cx);
        assert_eq!(file_tabs(cx, pane), [("notes.txt".to_owned(), false)]);
        assert!(file_view_has_focus(cx));
    }

    // Summary: Typing `path:line` searches with the `:line` part removed and moves to that line
    // after opening.
    #[gpui::test]
    fn path_with_line_opens_file_at_that_line(cx: &mut TestAppContext) {
        // Arrange: Open the field.
        let (_fixture, _dir, _path) = open_finder_window(cx);
        open_finder_now(cx);

        // Act: Type `main.rs:2` and press Enter.
        type_keys(cx, "m a i n . r s : 2");
        assert_finder_paths(cx, &["src/main.rs"]);
        type_keys(cx, "enter");
        wait_for_files_loaded(cx);

        // Assert: `src/main.rs` opens and line 2 (1-based) is selected.
        let handle = workspace_handle(cx);
        let view = active_file_view(cx, handle);
        assert_eq!(
            view.read_with(cx, |view, _| view.selected()),
            Some("l2".to_owned())
        );
    }

    // Summary: Opening with `path:line:column` scrolls horizontally until the column is visible.
    #[gpui::test]
    fn path_with_line_and_column_scrolls_to_the_column(cx: &mut TestAppContext) {
        // Arrange: Open the field in a folder that has a file with a very long line.
        let (_fixture, _dir, path) = open_finder_window(cx);
        fs::write(path.join("wide.txt"), format!("{}\n", "x".repeat(400))).unwrap();
        open_finder_now(cx);

        // Act: Type `wide.txt:1:300` and press Enter.
        type_keys(cx, "w i d e . t x t : 1 : 3 0 0");
        assert_finder_paths(cx, &["wide.txt"]);
        type_keys(cx, "enter");
        wait_for_files_loaded(cx);

        // Assert: It scrolls horizontally until column 300 (1-based) is within the visible range.
        let handle = workspace_handle(cx);
        let view = active_file_view(cx, handle);
        draw_window(cx, handle);
        let (scroll_x, x, visible) = in_window(cx, handle, |_, window, cx| {
            let view = view.read(cx);
            let (bounds, _) = view.viewport();
            (
                view.scroll().x,
                view.point_of(0, 299, window).x,
                bounds.right(),
            )
        });
        assert!(scroll_x > px(0.0));
        assert!(
            x < visible,
            "the column is to the right of the visible range: {x:?} {visible:?}"
        );
    }

    // Summary: With empty input, files opened from the tree, from outside, or from the field all
    // appear in this window, newest first.
    #[gpui::test]
    fn empty_query_lists_recent_files_newest_first(cx: &mut TestAppContext) {
        // Arrange: A window with no files open.
        let (_fixture, _dir, path) = open_finder_window(cx);

        // Act: Open the field and close it.
        open_finder_now(cx);
        let before = finder_paths(cx);
        type_keys(cx, "escape");

        // Assert: The candidates are empty.
        assert_eq!(before, Vec::<String>::new());

        // Act: Open `a.txt` in the tree, open `b.txt` from outside, and open the field.
        open_pinned(cx, "a.txt");
        open_file_now(cx, file_spec(&path.join("b.txt"), None, None));
        open_finder_now(cx);
        let after_two = finder_paths(cx);

        // Assert: `b.txt` and `a.txt` appear, newest first.
        assert_eq!(after_two, ["b.txt", "a.txt"]);

        // Act: Open `c.txt` from the field and reopen the field.
        type_keys(cx, "c . t x t");
        assert_eventually(cx, "the condition was not met", |cx| {
            finder_paths(cx)
                .first()
                .is_some_and(|first| first == "c.txt")
        });
        type_keys(cx, "enter");
        open_finder_now(cx);
        let after_three = finder_paths(cx);

        // Assert: `c.txt` is added at the top, in newest-first order.
        assert_eq!(after_three, ["c.txt", "b.txt", "a.txt"]);
    }

    // Summary: In a window without a folder, only recently opened files appear, as absolute paths.
    #[gpui::test]
    fn finder_without_folder_lists_only_recent_files(cx: &mut TestAppContext) {
        // Arrange: In a window without a folder, open a file.
        let _fixture = setup(cx);
        let (_dir, path) = folder("loose");
        fs::write(path.join("x.txt"), "x\n").unwrap();
        open_active_window(cx, None);
        open_file_now(cx, file_spec(&path.join("x.txt"), None, None));

        // Act: Open the field.
        open_finder_now(cx);

        // Assert: The opened file appears as an absolute path.
        let expected = path.join("x.txt").to_string_lossy().into_owned();
        assert_eq!(finder_paths(cx), [expected.as_str()]);
    }

    // Summary: Text being composed is not used for search, Enter during composition or right after
    // confirming does not open, and Enter after redrawing opens.
    #[gpui::test]
    fn enter_while_composing_japanese_does_not_open_file(cx: &mut TestAppContext) {
        // Arrange: Open `a.txt`, then open the field. `a.txt` appears as a recent file.
        let (_fixture, _dir, path) = open_finder_window(cx);
        open_file_now(cx, file_spec(&path.join("a.txt"), None, None));
        wait_for_files_loaded(cx);
        open_finder_now(cx);
        let handler = |cx: &mut TestAppContext| {
            with_workspace(cx, |workspace, _, cx| TextInputHandler {
                input: workspace
                    .finder
                    .as_ref()
                    .unwrap()
                    .finder
                    .read(cx)
                    .input()
                    .clone(),
            })
        };
        let mut input = handler(cx);

        // Act: Put the field in the composing state and press Enter.
        with_workspace(cx, |_, window, cx| {
            input.replace_and_mark_text_in_range(None, "せっけい", None, window, cx)
        });
        type_keys(cx, "enter");

        // Assert: The field stays open, no tab is added, and the composing text is not searched.
        assert!(finder_is_open(cx));
        assert_eq!(all_file_tabs(cx, workspace_handle(cx)).len(), 1);
        assert_eq!(finder_paths(cx), ["a.txt"]);

        // Act: Press Enter right after confirming with the Japanese word for "design", before
        // redrawing.
        with_workspace(cx, |_, window, cx| {
            input.replace_text_in_range(None, "設計", window, cx)
        });
        let window = cx.windows()[0];
        cx.simulate_keystrokes(window, "enter");

        // Assert: It does not open yet.
        assert!(finder_is_open(cx));
        assert_eq!(all_file_tabs(cx, workspace_handle(cx)).len(), 1);

        // Act: Press Enter after the search finishes and the field is redrawn.
        assert_finder_paths(cx, &["設計.md"]);
        type_keys(cx, "enter");
        wait_for_files_loaded(cx);

        // Assert: The Japanese-named design file opens.
        assert!(!finder_is_open(cx));
        let titles: Vec<String> = all_file_tabs(cx, workspace_handle(cx))
            .into_iter()
            .map(|(title, _)| title)
            .collect();
        assert_eq!(titles, ["a.txt", "設計.md"]);
    }

    // Summary: Cmd+P after receiving a watch change rebuilds the list, so a created file appears as
    // a candidate and a deleted file does not.
    #[gpui::test]
    fn changes_make_file_list_stale_and_next_cmd_p_rebuilds_it(cx: &mut TestAppContext) {
        // Arrange: Stop the real watcher, open the field, wait for the list to be built, and close
        // it.
        let (_fixture, _dir, path) = open_finder_window(cx);
        stop_watching(cx);
        open_finder_now(cx);
        wait_for_file_list(
            cx,
            &[
                ".gitignore",
                "a.txt",
                "b.txt",
                "c.txt",
                "docs/main/notes.txt",
                "src/main.rs",
                "設計.md",
            ],
        );
        type_keys(cx, "escape");
        let stale_before = with_workspace(cx, |workspace, _, _| workspace.file_list.stale);

        // Act: Create a file, delete another file, deliver the change, open the field, and type
        // `fresh`.
        fs::write(path.join("fresh.txt"), "").unwrap();
        fs::remove_file(path.join("b.txt")).unwrap();
        let changed = vec![path.join("fresh.txt"), path.join("b.txt")];
        let stale_after = with_workspace(cx, |workspace, _, cx| {
            workspace.apply_changes(Changes::Paths(changed), cx);
            workspace.file_list.stale
        });
        open_finder_now(cx);
        type_keys(cx, "f r e s h");

        // Assert: The stale mark is set, and the rebuilt list contains the created file.
        assert!(!stale_before);
        assert!(stale_after);
        assert_finder_paths(cx, &["fresh.txt"]);

        // Act: Delete `fresh` and type the name of the deleted file.
        type_keys(
            cx,
            "backspace backspace backspace backspace backspace b . t x t",
        );

        // Assert: The deleted file `b.txt` does not appear as a candidate.
        assert_finder_paths(cx, &[]);
    }

    // Summary: When focus leaves the field, the field closes and does not take focus from wherever
    // it went.
    #[gpui::test]
    fn finder_closes_when_focus_moves_elsewhere(cx: &mut TestAppContext) {
        // Arrange: Open the field in a window with a folder.
        let (_fixture, _dir, path) = open_finder_window(cx);
        open_finder_now(cx);

        // Act: Create a new tab.
        type_keys(cx, "cmd-t");

        // Assert: The field closes and the new tab's terminal has focus.
        assert!(!finder_is_open(cx));
        assert!(focused_terminal_has_focus(cx));

        // Act: Reopen the field and move focus to the tree.
        open_finder_now(cx);
        type_keys(cx, "cmd-shift-e");

        // Assert: The field closes and the tree has focus.
        assert!(!finder_is_open(cx));
        assert!(tree_has_focus_now(cx));

        // Act: Reopen the field and open a file from outside.
        open_finder_now(cx);
        open_file_now(cx, file_spec(&path.join("a.txt"), None, None));
        wait_for_files_loaded(cx);

        // Assert: The field closes and the file's tab has focus.
        assert!(!finder_is_open(cx));
        assert!(file_view_has_focus(cx));
    }

    // Summary: If the tab to return to is gone, focus goes back to the current pane when closing.
    #[gpui::test]
    fn closing_finder_focuses_active_pane_when_previous_tab_is_gone(cx: &mut TestAppContext) {
        // Arrange: Have two tabs and open the field from the second tab.
        let (_fixture, _dir, _path) = open_finder_window(cx);
        type_keys(cx, "cmd-t");
        open_finder_now(cx);

        // Act: Remove the second tab without moving focus, and press Esc.
        with_workspace(cx, |workspace, _, _| {
            let pane = workspace.panes.get_mut(workspace.panes.focused()).unwrap();
            pane.tabs.remove(pane.active);
            pane.active = 0;
        });
        type_keys(cx, "escape");

        // Assert: The field closes and the remaining tab's terminal has focus.
        assert!(!finder_is_open(cx));
        assert!(focused_terminal_has_focus(cx));
    }

    fn finder_query(cx: &mut TestAppContext) -> String {
        with_workspace(cx, |workspace, _, cx| {
            let finder = workspace.finder.as_ref().unwrap().finder.read(cx);
            finder.input().read(cx).text().to_owned()
        })
    }

    // Summary: In the field, Cmd+V uses only the first line (1-based) of the pasted text as input,
    // and Cmd+Backspace clears all input.
    #[gpui::test]
    fn finder_pastes_first_line_and_cmd_backspace_clears_query(cx: &mut TestAppContext) {
        // Arrange: Put two lines of text on the clipboard and open the field.
        let (_fixture, _dir, _path) = open_finder_window(cx);
        cx.update(|cx| {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string("a.txt\nb.txt".into()))
        });
        open_finder_now(cx);

        // Act: Press Cmd+V.
        type_keys(cx, "cmd-v");

        // Assert: Only `a.txt` from the first line (1-based) becomes the input, and its candidate
        // appears first.
        assert_eq!(finder_query(cx), "a.txt");
        assert_eventually(cx, "the condition was not met", |cx| {
            finder_paths(cx)
                .first()
                .is_some_and(|first| first == "a.txt")
        });

        // Act: Add one character, then press Cmd+Backspace.
        type_keys(cx, "x");
        let before = finder_query(cx);
        type_keys(cx, "cmd-backspace");

        // Assert: The input after adding is `a.txtx`, and after pressing it is empty and the
        // display returns to recent files.
        assert_eq!(before, "a.txtx");
        assert_eq!(finder_query(cx), "");
        assert_finder_paths(cx, &[]);
    }

    // Summary: Clicking a candidate row opens it in a regular tab and moves focus to that tab.
    #[gpui::test]
    fn clicking_candidate_row_opens_pinned_tab_with_focus(cx: &mut TestAppContext) {
        // Arrange: Open the field filtered to `main.rs`.
        let (_fixture, _dir, _path) = open_finder_window(cx);
        open_finder_now(cx);
        type_keys(cx, "m a i n . r s");
        assert_finder_paths(cx, &["src/main.rs"]);

        // Act: Click the first row.
        click(cx, 500.0, 113.0, 1);
        wait_for_files_loaded(cx);

        // Assert: The field closes, `main.rs` opens in a regular tab, and focus is on that tab.
        assert!(!finder_is_open(cx));
        let pane = only_file_pane(cx);
        assert_eq!(file_tabs(cx, pane), [("main.rs".to_owned(), false)]);
        assert!(file_view_has_focus(cx));
    }
}

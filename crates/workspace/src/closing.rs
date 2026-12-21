use gpui::{App, AsyncWindowContext, Context, Entity, PromptLevel, Window};

use file_view::{FileView, conflict_save_detail, report_save_error};
use ui::theme::{Color, Theme};

use super::Workspace;
use super::tabs::Tab;
use super::texts::{Texts, texts};

/// What is running that closing would end. It chooses the question of the confirmation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunningProcess {
    /// A process in this window.
    Window,
    /// A process in this tab.
    Tab,
    /// A process in a window, when quitting the whole application.
    Quit,
}

impl RunningProcess {
    fn question(self, texts: &Texts) -> &'static str {
        match self {
            RunningProcess::Window => texts.close_window_prompt,
            RunningProcess::Tab => texts.close_tab_prompt,
            RunningProcess::Quit => texts.quit_prompt,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CloseMark {
    Close,
    Dirty,
    Hidden,
}

impl Workspace {
    pub fn has_foreground_job(&self, cx: &App) -> bool {
        self.panes.values().any(|pane| pane.has_foreground_job(cx))
    }

    pub fn dirty_files(&self, cx: &App) -> Vec<Entity<FileView>> {
        self.panes
            .values()
            .flat_map(|pane| pane.dirty_files(cx))
            .collect()
    }

    pub(super) fn should_close_window(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let dirty = self.dirty_files(cx);
        let process = self
            .has_foreground_job(cx)
            .then_some(RunningProcess::Window);
        if dirty.is_empty() && process.is_none() {
            return true;
        }
        self.confirm_close(dirty, process, window, cx, |_, window, _| {
            window.remove_window()
        });
        false
    }

    pub(super) fn close_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.should_close_window(window, cx) {
            window.remove_window();
        }
    }

    /// If there is an unsaved file in `dirty`, first shows a save confirmation, and then, if there
    /// is a `process` (a running process), asks about that. Calls `on_close` only when every
    /// confirmation passes. If saving fails, shows the reason and stops.
    pub fn confirm_close(
        &mut self,
        dirty: Vec<Entity<FileView>>,
        process: Option<RunningProcess>,
        window: &mut Window,
        cx: &mut Context<Self>,
        on_close: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        if self.prompt_open {
            return;
        }
        self.prompt_open = true;
        cx.spawn_in(window, async move |this, cx| {
            let saved = dirty.is_empty() || ask_to_save(&dirty, cx).await;
            let proceed = saved
                && match process {
                    Some(process) => confirm_process(process, cx).await,
                    None => true,
                };
            let _ = this.update_in(cx, |workspace, window, cx| {
                workspace.prompt_open = false;
                if proceed {
                    on_close(workspace, window, cx);
                }
            });
        })
        .detach();
    }

    pub(super) fn close_mark(&self, tab: &Tab, selected: bool, cx: &App) -> CloseMark {
        if self.hovered_tab == Some(tab.id) {
            CloseMark::Close
        } else if tab.dirty_file(cx).is_some() {
            CloseMark::Dirty
        } else if selected {
            CloseMark::Close
        } else {
            CloseMark::Hidden
        }
    }

    pub(super) fn dirty_color(&self, tab: &Tab, cx: &App) -> Color {
        let theme = Theme::of(cx);
        if tab.conflicted(cx) {
            theme.status.conflict
        } else {
            theme.text.muted
        }
    }
}

/// Offers the save, discard, and cancel choices and saves if save is chosen. Returns true only when
/// it is fine to continue.
async fn ask_to_save(dirty: &[Entity<FileView>], cx: &mut AsyncWindowContext) -> bool {
    let answer = cx.update(|window, cx| {
        let names: Vec<String> = dirty.iter().map(|file| file.read(cx).file_name()).collect();
        let conflicted = dirty.iter().any(|file| file.read(cx).has_conflict());
        let texts = texts(cx);
        let (message, mut detail, save) = match names.as_slice() {
            [name] => (
                (texts.save_prompt_one)(name),
                texts.save_prompt_detail.to_owned(),
                texts.save,
            ),
            names => (
                (texts.save_prompt_many)(names.len()),
                names.join("\n"),
                texts.save_all,
            ),
        };
        if conflicted {
            detail = format!("{detail}\n{}", conflict_save_detail(cx));
        }
        window.prompt(
            PromptLevel::Warning,
            &message,
            Some(&detail),
            &[save, texts.discard, texts.cancel],
            cx,
        )
    });
    match answer {
        Ok(answer) => match answer.await {
            Ok(0) => save_all(dirty, cx).await,
            Ok(1) => true,
            _ => false,
        },
        Err(_) => false,
    }
}

/// Saves `files` in order. If any one fails, shows the reason and returns false. If a file went
/// back to unsaved because of typing during the save, returns false without showing the
/// confirmation again.
async fn save_all(files: &[Entity<FileView>], cx: &mut AsyncWindowContext) -> bool {
    for file in files {
        let Ok(saving) = cx.update(|_, cx| file.update(cx, |file, cx| file.save(cx))) else {
            return false;
        };
        if let Err(error) = saving.await {
            let closed = cx.update(|window, cx| {
                let name = file.read(cx).file_name();
                report_save_error(&name, &error, window, cx)
            });
            if let Ok(closed) = closed {
                closed.await;
            }
            return false;
        }
    }
    files.iter().all(|file| {
        cx.update(|_, cx| !file.read(cx).is_dirty())
            .unwrap_or(false)
    })
}

async fn confirm_process(process: RunningProcess, cx: &mut AsyncWindowContext) -> bool {
    let answer = cx.update(|window, cx| {
        let texts = texts(cx);
        window.prompt(
            PromptLevel::Warning,
            process.question(texts),
            Some(texts.close_prompt_detail),
            &[texts.close_prompt_confirm, texts.cancel],
            cx,
        )
    });
    match answer {
        Ok(answer) => answer.await == Ok(0),
        Err(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::rc::Rc;

    use gpui::{EntityInputHandler, Hsla, TestAppContext};

    use crate::pane_tree::PaneId;
    use ui::test_support::{assert_eventually, draw_frame, is_drawn_in_first_window};
    use ui::theme::Theme;

    use super::super::tabs::Tab;
    use super::super::test_support::*;
    use super::super::*;
    use super::*;

    const CONFLICT_SAVE_DETAIL: &str =
        "Some files have been changed on disk. Saving will overwrite them.";

    // Summary: A tab with a non-shell process running in the foreground asks for confirmation
    // before closing, and is not closed if canceled.
    #[gpui::test]
    fn closing_tab_with_foreground_job_asks_first(cx: &mut TestAppContext) {
        // Arrange: Open a tab where sleep runs in the foreground.
        let fixture = setup_with_script(cx, JOB_SCRIPT);
        open_active_window(cx, None);
        let (pid, _) = started(&fixture, 1).remove(0);
        wait_for_foreground_job(cx, true);

        // Act: Close the tab.
        dispatch(cx, CloseTab);

        // Assert: A confirmation appears and the tab is not closed yet.
        assert!(cx.has_pending_prompt());
        assert_eq!(tab_ids(cx).len(), 1);

        // Act: Cancel.
        cx.simulate_prompt_answer("Cancel");
        cx.run_until_parked();

        // Assert: Both the tab and the shell remain.
        assert_eq!(tab_ids(cx).len(), 1);
        assert!(is_alive(&pid));

        // Act: Close it again and choose to quit.
        dispatch(cx, CloseTab);
        cx.simulate_prompt_answer("End Process");
        cx.run_until_parked();

        // Assert: The tab closes and the shell ends.
        assert!(tab_ids(cx).is_empty());
        assert!(wait_until_dead(&pid));
    }

    // Summary: The close confirmation and its buttons are in the language of the settings.
    #[gpui::test]
    fn closing_prompts_follow_the_language(cx: &mut TestAppContext) {
        // Arrange: Open a tab with a foreground job, in Japanese.
        let fixture = setup_with_script(cx, JOB_SCRIPT);
        open_active_window(cx, None);
        started(&fixture, 1);
        wait_for_foreground_job(cx, true);
        cx.update(|cx| ui::test_support::use_language(cx, ui::settings::Language::Ja));

        // Act: Close the tab.
        dispatch(cx, CloseTab);

        // Assert: The question and the description are Japanese, and the buttons answer by their
        // Japanese labels.
        assert_eq!(
            cx.pending_prompt(),
            Some((
                "このタブで動いているプロセスを終了しますか？".to_owned(),
                "閉じると、動いているプロセスも終わります。".to_owned()
            ))
        );
        cx.simulate_prompt_answer("キャンセル");
        cx.run_until_parked();

        // Act: Close the window.
        dispatch(cx, CloseWindow);

        // Assert: The question names the window.
        assert_eq!(
            cx.pending_prompt().map(|(message, _)| message),
            Some("このウィンドウで動いているプロセスを終了しますか？".to_owned())
        );
        cx.simulate_prompt_answer("終了する");
        cx.run_until_parked();
    }

    // Summary: The save confirmation and its buttons are in the language of the settings.
    #[gpui::test]
    fn save_prompt_follows_the_language(cx: &mut TestAppContext) {
        // Arrange: Edit `a.txt`, with the language set to Japanese.
        let _fixture = open_viewer_window(cx);
        cx.update(|cx| ui::test_support::use_language(cx, ui::settings::Language::Ja));
        edit_file_tab(cx, "a.txt");

        // Act: Close the tab.
        dispatch(cx, CloseTab);

        // Assert: The question and the description are Japanese.
        assert_eq!(
            cx.pending_prompt(),
            Some((
                "『a.txt』への変更を保存しますか？".to_owned(),
                "保存しないと、変更は失われます。".to_owned()
            ))
        );
        cx.simulate_prompt_answer("保存しない");
        cx.run_until_parked();
    }

    // Summary: A tab at just a prompt closes without confirmation.
    #[gpui::test]
    fn closing_idle_tab_does_not_ask(cx: &mut TestAppContext) {
        // Arrange: Open a tab that is only waiting for input.
        let fixture = setup_with_script(cx, PROMPT_ONLY_SCRIPT);
        open_active_window(cx, None);
        started(&fixture, 1);

        // Act: Close the tab.
        dispatch(cx, CloseTab);

        // Assert: No confirmation appears and the tab closes.
        assert!(!cx.has_pending_prompt());
        assert!(tab_ids(cx).is_empty());
    }

    // Summary: A window with a tab that has a process running in the foreground asks for
    // confirmation before closing, and is not closed if canceled.
    #[gpui::test]
    fn closing_window_with_foreground_job_asks_first(cx: &mut TestAppContext) {
        // Arrange: Open a tab where sleep runs in the foreground.
        let fixture = setup_with_script(cx, JOB_SCRIPT);
        open_active_window(cx, None);
        started(&fixture, 1);
        wait_for_foreground_job(cx, true);

        // Act: Send the action that closes the window.
        dispatch(cx, CloseWindow);

        // Assert: A confirmation appears and the window remains.
        assert!(cx.has_pending_prompt());
        assert_eq!(window_count(cx), 1);

        // Act: Cancel.
        cx.simulate_prompt_answer("Cancel");
        cx.run_until_parked();

        // Assert: The window remains.
        assert_eq!(window_count(cx), 1);

        // Act: Send the query equivalent to the window's close button.
        let should_close = with_workspace(cx, |workspace, window, cx| {
            workspace.should_close_window(window, cx)
        });

        // Assert: It does not close and a confirmation appears.
        cx.run_until_parked();
        assert!(!should_close);
        assert!(cx.has_pending_prompt());

        // Act: Choose to quit.
        cx.simulate_prompt_answer("End Process");
        cx.run_until_parked();

        // Assert: The window closes.
        assert_eq!(window_count(cx), 0);
    }

    // Summary: A window at just a prompt does not ask for confirmation when closing.
    #[gpui::test]
    fn closing_idle_window_does_not_ask(cx: &mut TestAppContext) {
        // Arrange: Open a tab that is only waiting for input.
        let fixture = setup_with_script(cx, PROMPT_ONLY_SCRIPT);
        open_active_window(cx, None);
        started(&fixture, 1);

        // Act: Send the action that closes the window.
        dispatch(cx, CloseWindow);

        // Assert: No confirmation appears and the window closes.
        assert!(!cx.has_pending_prompt());
        assert_eq!(window_count(cx), 0);
    }

    // Summary: Closing a window ends the shell processes of that window.
    #[gpui::test]
    fn closing_window_ends_shell(cx: &mut TestAppContext) {
        // Arrange: Open a folder and read the shell's pid.
        let fixture = setup(cx);
        let (_dir, path) = folder("a");
        open(cx, Some(&path));
        let (pid, _) = started(&fixture, 1).remove(0);
        assert!(is_alive(&pid));

        // Act: Close the window.
        close_first_window(cx);

        // Assert: The shell process ends.
        assert!(wait_until_dead(&pid));
    }

    // Summary: A window with a pane that has a tab with a process running in the foreground asks
    // for confirmation before closing.
    #[gpui::test]
    fn closing_window_asks_when_split_pane_has_foreground_job(cx: &mut TestAppContext) {
        // Arrange: Split to the right, with a shell where sleep runs in the foreground.
        let fixture = setup_with_script(cx, JOB_SCRIPT);
        open_active_window(cx, None);
        started(&fixture, 1);
        dispatch(cx, SplitRight);
        started(&fixture, 2);
        wait_for_foreground_job(cx, true);

        // Act: Close the window.
        let window = cx.windows()[0];
        cx.dispatch_action(window, CloseWindow);

        // Assert: A confirmation appears and the window is still open.
        assert!(cx.has_pending_prompt());
        assert_eq!(window_count(cx), 1);
        cx.simulate_prompt_answer("End Process");
        cx.run_until_parked();
    }

    fn prompt_after_answering(cx: &mut TestAppContext, answer: &str) -> Option<(String, String)> {
        cx.simulate_prompt_answer(answer);
        cx.run_until_parked();
        cx.pending_prompt()
    }

    const BRAVO: &str = "bravo one\nbravo two\n";

    const BRAVO_EDITED: &str = "xbravo one\nbravo two\n";

    fn drawn_close_mark(cx: &mut TestAppContext, pane: PaneId, index: usize) -> CloseMark {
        let id = tab_id(cx, pane, index);
        match (
            is_drawn_in_first_window(cx, format!("tab-close-icon-{id}")),
            is_drawn_in_first_window(cx, format!("tab-dirty-dot-{id}")),
        ) {
            (true, false) => CloseMark::Close,
            (false, true) => CloseMark::Dirty,
            (false, false) => CloseMark::Hidden,
            (true, true) => panic!("two items are shown in the closing frame"),
        }
    }

    fn close_mark_of_first_tab(cx: &mut TestAppContext) -> CloseMark {
        let pane = with_workspace(cx, |workspace, _, _| workspace.panes.focused());
        drawn_close_mark(cx, pane, 0)
    }

    fn move_pointer_away(cx: &mut TestAppContext, pane: PaneId) {
        let (x, y) = body_point(cx, pane, 0.5, 0.5);
        mouse_move(cx, x, y, false);
    }

    // Summary: The close box is a dot on an unselected unsaved tab, an x on a selected saved tab,
    // and empty on an unselected saved tab; when the pointer is over it, it is an x whether saved
    // or unsaved; and the tab width does not change as the pointer enters or leaves.
    #[gpui::test]
    fn close_slot_shows_the_mark_of_each_state(cx: &mut TestAppContext) {
        // Arrange: Edit `a.txt` to make it unsaved, and open and select `b.txt`. The pointer is
        // outside the tabs.
        let _fixture = open_tab_window(cx);
        edit_file_tab(cx, "a.txt");
        open_pinned_and_loaded(cx, "b.txt");
        let pane = only_file_pane(cx);
        move_pointer_away(cx, pane);

        // Assert: The unselected unsaved `a.txt` shows a dot, and the selected saved `b.txt` shows
        // an x.
        assert_eq!(drawn_close_mark(cx, pane, 0), CloseMark::Dirty);
        assert_eq!(drawn_close_mark(cx, pane, 1), CloseMark::Close);
        let widths = (tab_width(cx, pane, 0), tab_width(cx, pane, 1));

        // Act: Put the pointer over the `a.txt` tab.
        move_pointer_to_tab(cx, pane, 0);

        // Assert: The dot of `a.txt` becomes an x, and the two tabs keep their widths.
        assert_eq!(drawn_close_mark(cx, pane, 0), CloseMark::Close);
        assert_eq!(widths, (tab_width(cx, pane, 0), tab_width(cx, pane, 1)));

        // Act: Open and select another file, and move the pointer away.
        open_pinned_and_loaded(cx, LONG_FILE_NAME);
        move_pointer_away(cx, pane);

        // Assert: The unselected saved `b.txt` shows nothing, the box remains, and the width does
        // not change.
        assert_eq!(drawn_close_mark(cx, pane, 1), CloseMark::Hidden);
        assert_eq!(widths.1, tab_width(cx, pane, 1));
        let id = tab_id(cx, pane, 1);
        assert!(is_drawn_in_first_window(cx, format!("tab-close-slot-{id}")));

        // Act: Put the pointer over the tab of the unselected saved `b.txt`.
        move_pointer_to_tab(cx, pane, 1);

        // Assert: The box of `b.txt` becomes an x, and the width does not change.
        assert_eq!(drawn_close_mark(cx, pane, 1), CloseMark::Close);
        assert_eq!(widths.1, tab_width(cx, pane, 1));
    }

    // Summary: On an unsaved tab, the close box is an x only while the pointer is over it, and
    // returns to a dot when it leaves.
    #[gpui::test]
    fn dirty_tab_shows_close_mark_only_while_hovered(cx: &mut TestAppContext) {
        // Arrange: Edit `a.txt` to make it unsaved. The pointer is outside the tab.
        let _fixture = open_viewer_window(cx);
        edit_file_tab(cx, "a.txt");
        let pane = with_workspace(cx, |workspace, _, _| workspace.panes.focused());
        let (inside_x, y) = tab_point(cx, pane, 0, 0.4);
        mouse_move(cx, inside_x + 400.0, y, false);

        // Assert: A dot shows in the close box.
        assert_eq!(close_mark_of_first_tab(cx), CloseMark::Dirty);

        // Act: Move the pointer to the middle of the tab.
        mouse_move(cx, inside_x, y, false);

        // Assert: The close box becomes an x.
        assert_eq!(close_mark_of_first_tab(cx), CloseMark::Close);

        // Act: Move the pointer outside the tab.
        mouse_move(cx, inside_x + 400.0, y, false);

        // Assert: The close box returns to a dot.
        assert_eq!(close_mark_of_first_tab(cx), CloseMark::Dirty);
    }

    // Summary: The tab of an edited file becomes unsaved, and is no longer unsaved after saving or
    // after Undo returns it to the saved state.
    #[gpui::test]
    fn file_tab_is_dirty_until_saved_or_undone(cx: &mut TestAppContext) {
        // Arrange: Open a folder and open `a.txt`.
        let _fixture = open_viewer_window(cx);
        let path = with_workspace(cx, |workspace, _, _| workspace.folder.clone().unwrap());
        open_pinned(cx, "a.txt");
        wait_for_files_loaded(cx);

        // Assert: Right after opening, it is not unsaved.
        assert_eq!(dirty_flags(cx), [false]);

        // Act: Type one character.
        type_keys(cx, "x");

        // Assert: It becomes unsaved.
        assert_eq!(dirty_flags(cx), [true]);

        // Act: Save.
        type_keys(cx, "cmd-s");
        assert_eventually(cx, "the condition was not met", |cx| {
            dirty_flags(cx) == [false]
        });

        // Assert: It has been written to the file.
        assert_eq!(disk(&path, "a.txt"), ALPHA_EDITED);

        // Act: Type one more character and Undo.
        type_keys(cx, "y");
        assert_eq!(dirty_flags(cx), [true]);
        type_keys(cx, "cmd-z");

        // Assert: It returns to the saved state and is not unsaved.
        assert_eq!(dirty_flags(cx), [false]);
    }

    fn close_dirty_tab_with(cx: &mut TestAppContext, answer: &str) -> (String, Vec<String>) {
        let _fixture = open_viewer_window(cx);
        let path = with_workspace(cx, |workspace, _, _| workspace.folder.clone().unwrap());
        edit_file_tab(cx, "a.txt");

        dispatch(cx, CloseTab);
        assert_eq!(
            cx.pending_prompt(),
            Some((
                "Do you want to save the changes to “a.txt”?".to_owned(),
                "Your changes will be lost if you don't save them.".to_owned()
            ))
        );
        cx.simulate_prompt_answer(answer);
        cx.run_until_parked();
        let titles = if answer == "Save" {
            assert_eventually(cx, "the condition was not met", |cx| {
                all_file_titles(cx).is_empty()
            });
            all_file_titles(cx)
        } else {
            all_file_titles(cx)
        };
        (disk(&path, "a.txt"), titles)
    }

    // Summary: Closing an unsaved tab and choosing the Save button writes the file and then
    // closes the tab.
    #[gpui::test]
    fn closing_a_dirty_tab_and_choosing_save_writes_then_closes(cx: &mut TestAppContext) {
        // Act: Close the unsaved tab and choose the Save button.
        let (content, titles) = close_dirty_tab_with(cx, "Save");

        // Assert: The edit is written to the file and the tab is closed.
        assert_eq!(content, ALPHA_EDITED);
        assert!(titles.is_empty());
    }

    // Summary: Closing an unsaved tab and choosing the Don't Save button closes the tab without
    // changing the file.
    #[gpui::test]
    fn closing_a_dirty_tab_and_choosing_not_to_save_closes_without_writing(
        cx: &mut TestAppContext,
    ) {
        // Act: Close the unsaved tab and choose the Don't Save button.
        let (content, titles) = close_dirty_tab_with(cx, "Don't Save");

        // Assert: The file is as it was and the tab is closed.
        assert_eq!(content, ALPHA);
        assert!(titles.is_empty());
    }

    // Summary: Closing an unsaved tab and choosing the Cancel button does nothing, and the tab
    // stays unsaved.
    #[gpui::test]
    fn closing_a_dirty_tab_and_cancelling_keeps_everything(cx: &mut TestAppContext) {
        // Act: Close the unsaved tab and choose the Cancel button.
        let (content, titles) = close_dirty_tab_with(cx, "Cancel");

        // Assert: The file is as it was, the tab remains, and it is still unsaved.
        assert_eq!(content, ALPHA);
        assert_eq!(titles, ["a.txt"]);
        assert_eq!(dirty_flags(cx), [true]);
    }

    // Summary: A saved tab closes without confirmation.
    #[gpui::test]
    fn closing_a_saved_tab_does_not_ask(cx: &mut TestAppContext) {
        // Arrange: A tab that was typed in and saved.
        let _fixture = open_viewer_window(cx);
        edit_file_tab(cx, "a.txt");
        type_keys(cx, "cmd-s");
        assert_eventually(cx, "the condition was not met", |cx| {
            dirty_flags(cx) == [false]
        });

        // Act: Close the tab.
        dispatch(cx, CloseTab);

        // Assert: No confirmation appears and the tab closes.
        assert!(!cx.has_pending_prompt());
        assert!(all_file_titles(cx).is_empty());
    }

    fn close_window_with_two_dirty_files(
        cx: &mut TestAppContext,
        answer: &str,
    ) -> (String, String, usize) {
        let _fixture = open_viewer_window(cx);
        let path = with_workspace(cx, |workspace, _, _| workspace.folder.clone().unwrap());
        edit_file_tab(cx, "a.txt");
        edit_file_tab(cx, "b.txt");

        dispatch(cx, CloseWindow);
        assert_eq!(
            cx.pending_prompt(),
            Some((
                "Do you want to save the changes to 2 files?".to_owned(),
                "a.txt\nb.txt".to_owned()
            ))
        );
        cx.simulate_prompt_answer(answer);
        cx.run_until_parked();
        if answer == "Save All" {
            assert_eventually(cx, "the condition was not met", |cx| window_count(cx) == 0);
        }
        (disk(&path, "a.txt"), disk(&path, "b.txt"), window_count(cx))
    }

    // Summary: Closing a window with two unsaved files and choosing the Save All button writes
    // both and then closes the window.
    #[gpui::test]
    fn closing_a_window_with_two_dirty_files_and_choosing_save_all(cx: &mut TestAppContext) {
        // Act: Close the window and choose the Save All button.
        let (a, b, windows) = close_window_with_two_dirty_files(cx, "Save All");

        // Assert: Both are written and the window is closed.
        assert_eq!(
            (a.as_str(), b.as_str(), windows),
            (ALPHA_EDITED, BRAVO_EDITED, 0)
        );
    }

    // Summary: Closing a window with two unsaved files and choosing the Don't Save button closes
    // the window without writing either.
    #[gpui::test]
    fn closing_a_window_with_two_dirty_files_and_discarding(cx: &mut TestAppContext) {
        // Act: Close the window and choose the Don't Save button.
        let (a, b, windows) = close_window_with_two_dirty_files(cx, "Don't Save");

        // Assert: Both are as they were and the window is closed.
        assert_eq!((a.as_str(), b.as_str(), windows), (ALPHA, BRAVO, 0));
    }

    // Summary: Closing a window with two unsaved files and choosing the Cancel button does
    // nothing.
    #[gpui::test]
    fn closing_a_window_with_two_dirty_files_and_cancelling(cx: &mut TestAppContext) {
        // Act: Close the window and choose the Cancel button.
        let (a, b, windows) = close_window_with_two_dirty_files(cx, "Cancel");

        // Assert: Both are as they were, the window remains, and both are still unsaved.
        assert_eq!((a.as_str(), b.as_str(), windows), (ALPHA, BRAVO, 1));
        assert_eq!(dirty_flags(cx), [true, true]);
    }

    // Summary: Closing a window with one unsaved file shows the same confirmation that names the file as
    // for a tab.
    #[gpui::test]
    fn closing_a_window_with_one_dirty_file_asks_about_that_file(cx: &mut TestAppContext) {
        // Arrange: Edit only one.
        let _fixture = open_viewer_window(cx);
        edit_file_tab(cx, "a.txt");

        // Act: Close the window.
        dispatch(cx, CloseWindow);

        // Assert: A confirmation naming the file appears.
        assert_eq!(
            cx.pending_prompt().map(|(message, _)| message),
            Some("Do you want to save the changes to “a.txt”?".to_owned())
        );
    }

    // Summary: Closing a window with both an unsaved file and a running process shows the save
    // confirmation first and then the process confirmation.
    #[gpui::test]
    fn closing_a_window_asks_about_files_before_processes(cx: &mut TestAppContext) {
        // Arrange: A window with a tab that has a process running in the foreground and a tab with
        // an edited file.
        let fixture = setup_with_script(cx, JOB_SCRIPT);
        let (_dir, path) = viewer_project();
        open_active_window(cx, Some(&path));
        started(&fixture, 1);
        wait_for_foreground_job(cx, true);
        assert_tree_rows(cx, &["sub/", "a.txt", "b.txt", "c.txt"]);
        edit_file_tab(cx, "a.txt");

        // Act: Close the window and choose the Don't Save button at the save confirmation.
        dispatch(cx, CloseWindow);
        let first = cx.pending_prompt().map(|(message, _)| message);
        let second = prompt_after_answering(cx, "Don't Save").map(|(message, _)| message);

        // Assert: The save confirmation comes first, then the process confirmation, and the window
        // still remains.
        assert_eq!(
            first.as_deref(),
            Some("Do you want to save the changes to “a.txt”?")
        );
        assert_eq!(
            second.as_deref(),
            Some("Do you want to end the process running in this window?")
        );
        assert_eq!(window_count(cx), 1);

        // Act: Cancel at the process confirmation.
        cx.simulate_prompt_answer("Cancel");
        cx.run_until_parked();

        // Assert: The window remains and the file is unchanged and still unsaved.
        assert_eq!(window_count(cx), 1);
        assert_eq!(disk(&path, "a.txt"), ALPHA);
        assert_eq!(dirty_flags(cx), [true]);

        // Act: Close it again and choose the Don't Save button and the End Process button.
        dispatch(cx, CloseWindow);
        prompt_after_answering(cx, "Don't Save");
        cx.simulate_prompt_answer("End Process");
        cx.run_until_parked();

        // Assert: The window closes and the file is unchanged.
        assert_eq!(window_count(cx), 0);
        assert_eq!(disk(&path, "a.txt"), ALPHA);
    }

    // Summary: Typing while the file is being written after choosing the Save button keeps the
    // tab open and unsaved, and the confirmation is not shown again.
    #[gpui::test]
    fn typing_while_saving_on_close_keeps_the_tab_dirty(cx: &mut TestAppContext) {
        // Arrange: Edit `a.txt` and set up a hook that types "Z" right after the save finishes.
        let _fixture = open_viewer_window(cx);
        let path = with_workspace(cx, |workspace, _, _| workspace.folder.clone().unwrap());
        edit_file_tab(cx, "a.txt");
        let file = with_workspace(cx, |workspace, _, _| {
            workspace
                .panes
                .values()
                .flat_map(|pane| &pane.tabs)
                .find_map(Tab::file)
                .cloned()
                .unwrap()
        });
        let typed = Rc::new(Cell::new(false));
        let _typing = cx.update(|cx| {
            let typed = typed.clone();
            cx.observe(&file, move |file, cx| {
                if file.read(cx).is_dirty() || typed.replace(true) {
                    return;
                }
                let window = cx.windows()[0];
                window
                    .update(cx, |_, window, cx| {
                        file.update(cx, |file, cx| {
                            file.replace_text_in_range(None, "Z", window, cx)
                        })
                    })
                    .unwrap();
            })
        });

        // Act: Close the tab and choose the Save button.
        dispatch(cx, CloseTab);
        cx.simulate_prompt_answer("Save");
        assert_eventually(cx, "the condition was not met", |_| typed.get());
        cx.run_until_parked();

        // Assert: The part typed as "Z" stays unsaved, the tab remains, and no confirmation
        // appeared.
        assert_eq!(all_file_titles(cx), ["a.txt"]);
        assert_eq!(dirty_flags(cx), [true]);
        assert_eq!(disk(&path, "a.txt"), ALPHA_EDITED);
        assert!(!cx.has_pending_prompt());
    }

    // Summary: When saving a read-only file fails, a window with the reason appears, the tab is not
    // closed, and the file is unchanged (it returns without checking in environments such as root
    // where writing succeeds).
    #[gpui::test]
    fn failing_to_save_while_closing_keeps_the_tab(cx: &mut TestAppContext) {
        // Arrange: Open a read-only `a.txt` and edit it.
        let _fixture = open_viewer_window(cx);
        let path = with_workspace(cx, |workspace, _, _| workspace.folder.clone().unwrap());
        fs::set_permissions(path.join("a.txt"), fs::Permissions::from_mode(0o444)).unwrap();
        if fs::OpenOptions::new()
            .write(true)
            .open(path.join("a.txt"))
            .is_ok()
        {
            return;
        }
        edit_file_tab(cx, "a.txt");

        // Act: Close the tab and choose the Save button.
        dispatch(cx, CloseTab);
        let error = prompt_after_answering(cx, "Save");
        let error = match error {
            Some(error) => error,
            None => {
                assert_eventually(cx, "the condition was not met", |cx| {
                    cx.has_pending_prompt()
                });
                cx.pending_prompt().unwrap()
            }
        };

        // Assert: A window with the reason the save was impossible appears.
        assert_eq!(error.0, "“a.txt” can't be saved");
        assert!(error.1.contains("Permission denied"), "{}", error.1);

        // Act: Close the window.
        cx.simulate_prompt_answer("OK");
        cx.run_until_parked();

        // Assert: The tab remains and is still unsaved, and the file is unchanged.
        assert_eq!(all_file_titles(cx), ["a.txt"]);
        assert_eq!(dirty_flags(cx), [true]);
        assert_eq!(disk(&path, "a.txt"), ALPHA);
    }

    fn dirty_dot_color_of_first_tab(cx: &mut TestAppContext) -> Hsla {
        let pane = with_workspace(cx, |workspace, _, _| workspace.panes.focused());
        let id = tab_id(cx, pane, 0);
        draw_frame(cx);
        let selector: &'static str = Box::leak(format!("tab-dirty-dot-{id}").into_boxed_str());
        let colors = backgrounds_at(cx, selector);
        *colors.last().unwrap()
    }

    // Summary: The dot of a conflicted tab is `status.conflict`, and the dot of a tab without
    // conflict stays `text.muted`.
    #[gpui::test]
    fn conflicted_tab_shows_the_dirty_dot_in_the_conflict_color(cx: &mut TestAppContext) {
        // Arrange: Edit `a.txt` to make it unsaved. The pointer is outside the tab.
        let _fixture = open_viewer_window(cx);
        let dir = with_workspace(cx, |workspace, _, _| workspace.folder.clone().unwrap());
        edit_file_tab(cx, "a.txt");
        let pane = with_workspace(cx, |workspace, _, _| workspace.panes.focused());
        let (inside_x, y) = tab_point(cx, pane, 0, 0.4);
        mouse_move(cx, inside_x + 400.0, y, false);

        // Assert: While there is no conflict, the dot is `text.muted`.
        assert_eq!(close_mark_of_first_tab(cx), CloseMark::Dirty);
        assert_eq!(
            dirty_dot_color_of_first_tab(cx),
            Hsla::from(Theme::DUSK.text.muted)
        );

        // Act: Rewrite the disk file to cause a conflict.
        make_first_tab_conflicted(cx, &dir);

        // Assert: The dot takes the color `status.conflict`.
        assert_eq!(close_mark_of_first_tab(cx), CloseMark::Dirty);
        assert_eq!(
            dirty_dot_color_of_first_tab(cx),
            Hsla::from(Theme::DUSK.status.conflict)
        );

        // Act: Put the pointer over the tab.
        mouse_move(cx, inside_x, y, false);

        // Assert: The close box becomes an x.
        assert_eq!(close_mark_of_first_tab(cx), CloseMark::Close);
    }

    // Summary: The description in the close confirmation adds the overwrite sentence only when it
    // includes a conflicted file.
    #[gpui::test]
    fn close_prompt_mentions_overwriting_only_for_conflicted_files(cx: &mut TestAppContext) {
        // Arrange: Edit `a.txt` to make it unsaved.
        let _fixture = open_viewer_window(cx);
        let dir = with_workspace(cx, |workspace, _, _| workspace.folder.clone().unwrap());
        edit_file_tab(cx, "a.txt");

        // Act: Close the tab.
        dispatch(cx, CloseTab);

        // Assert: There is no conflict, so the description is the usual one of the save prompt.
        assert_eq!(
            cx.pending_prompt(),
            Some((
                "Do you want to save the changes to “a.txt”?".to_owned(),
                "Your changes will be lost if you don't save them.".to_owned()
            ))
        );

        cx.simulate_prompt_answer("Cancel");
        cx.run_until_parked();

        // Act: Rewrite the disk file to cause a conflict, and close the tab.
        make_first_tab_conflicted(cx, &dir);
        dispatch(cx, CloseTab);

        // Assert: The overwrite sentence is added to the description.
        let (_, detail) = cx.pending_prompt().unwrap();
        assert_eq!(
            detail,
            format!("Your changes will be lost if you don't save them.\n{CONFLICT_SAVE_DETAIL}")
        );

        cx.simulate_prompt_answer("Cancel");
        cx.run_until_parked();
    }

    // Summary: With two unsaved files, even if only one is conflicted, the overwrite sentence is
    // added to the close confirmation description.
    #[gpui::test]
    fn close_prompt_with_two_dirty_files_mentions_overwriting_if_one_is_conflicted(
        cx: &mut TestAppContext,
    ) {
        // Arrange: Edit `a.txt` and `b.txt` to make them unsaved, and make only `a.txt` conflicted.
        let _fixture = open_viewer_window(cx);
        let dir = with_workspace(cx, |workspace, _, _| workspace.folder.clone().unwrap());
        edit_file_tab(cx, "a.txt");
        edit_file_tab(cx, "b.txt");
        make_tab_conflicted(cx, &dir, "a.txt");

        // Act: Close the window.
        dispatch(cx, CloseWindow);

        // Assert: The description gets the overwrite sentence added after the file names.
        let (_, detail) = cx.pending_prompt().unwrap();
        assert_eq!(detail, format!("a.txt\nb.txt\n{CONFLICT_SAVE_DETAIL}"));
        cx.simulate_prompt_answer("Cancel");
        cx.run_until_parked();
    }
}

//! Tests for the behavior of a single window. Helpers are in `test_support`.

use std::path::PathBuf;

use gpui::{PromptLevel, TestAppContext};
use ui::notice;
use ui::test_support::draw_frame;

use super::test_support::*;
use super::*;

// Summary: The shell of an opened window starts in the folder if there is one, and in the home
// directory otherwise.
#[gpui::test]
fn shell_starts_in_folder_or_home(cx: &mut TestAppContext) {
    // Arrange: Prepare one folder.
    let fixture = setup(cx);
    let (_dir, path) = folder("proj");

    // Act: Open a window with the folder and one without.
    open(cx, Some(&path));
    open(cx, None);

    // Assert: The first starts in proj and the second starts in the home directory.
    let cwds: Vec<PathBuf> = started(&fixture, 2)
        .into_iter()
        .map(|(_, cwd)| cwd)
        .collect();
    assert!(cwds.contains(&path));
    assert!(cwds.contains(&fixture.home.path().canonicalize().unwrap()));
}

// Summary: Even if the shell cannot start in one window, the other windows remain and that window
// still opens.
#[gpui::test]
fn shell_start_failure_keeps_app_and_windows(cx: &mut TestAppContext) {
    // Arrange: Prepare a folder that cannot be entered, and open one window with an ordinary
    // folder.
    let fixture = setup(cx);
    let (_dir, path) = folder("a");
    open(cx, Some(&path));
    let (pid, _) = started(&fixture, 1).remove(0);
    let (_locked_dir, locked) = locked_folder();

    // Act: Open the folder that cannot be entered.
    open(cx, Some(&locked));

    // Assert: The process does not crash, there are two windows, and the first shell keeps running.
    assert_eq!(window_count(cx), 2);
    assert!(is_alive(&pid));
}

// Summary: With several windows, a notification appears in the current window, not in the first
// one.
#[gpui::test]
fn notice_shows_in_the_active_window(cx: &mut TestAppContext) {
    // Arrange: Open two windows and make the second the current one. Set up the notification check
    // to be drawn inside the window.
    let _fixture = setup(cx);
    let (_dir, folder) = folder("second");
    open_active_window(cx, None);
    open(cx, Some(&folder));
    let (first, second) = (
        window_with_folder(cx, None),
        window_with_folder(cx, Some(folder.as_path())),
    );
    activate_window(cx, second);
    cx.update(|cx| cx.set_prompt_builder(gpui::fallback_prompt_renderer));

    // Act: Show a notification.
    cx.update(|cx| notice::show_notice(PromptLevel::Info, "題", "詳細", cx));
    cx.run_until_parked();

    // Assert: The notification check appears only in the second window.
    let shown = |cx: &mut TestAppContext, window| {
        in_window(cx, window, |_, window, _| window.has_active_prompt())
    };
    assert!(shown(cx, second));
    assert!(!shown(cx, first));
}

// Summary: Drawing of the window is still counted even after the first terminal moves to a
// background tab.
#[gpui::test]
fn frames_are_counted_when_first_terminal_is_in_background_tab(cx: &mut TestAppContext) {
    // Arrange: Enable measurement and send the first terminal to the background.
    let _fixture = setup(cx);
    enable_perf(cx);
    open_active_window(cx, None);
    dispatch(cx, NewTab);
    assert_eq!(active_tab(cx), 1);
    perf_frames_since_last_tick(cx);

    // Act: Draw the window repeatedly.
    draw_frame(cx);

    // Assert: The number of draws is counted.
    assert!(perf_frames_since_last_tick(cx) >= 1);
}

// Summary: Key input to the second pane is also recorded as a wait for the next frame.
#[gpui::test]
fn key_input_to_second_pane_is_recorded(cx: &mut TestAppContext) {
    // Arrange: Put the second pane in the focused state.
    let _fixture = setup(cx);
    enable_perf(cx);
    open_active_window(cx, None);
    let first = focused_pane_id(cx);
    dispatch(cx, SplitRight);
    assert_ne!(focused_pane_id(cx), first);
    assert!(!waiting_for_frame(cx));

    // Act: Press a key.
    let window = cx.windows()[0];
    cx.simulate_keystrokes(window, "a");

    // Assert: A record of waiting for the next frame is made and is cleared after drawing.
    assert!(waiting_for_frame(cx));
    for _ in 0..2 {
        let window = cx.windows()[0];
        cx.update_window(window, |_, window, cx| window.simulate_next_frame(cx))
            .unwrap();
    }
    assert!(!waiting_for_frame(cx));
}

// Summary: The memory of all terminals in the window is summed and their count is also counted.
#[gpui::test]
fn memory_total_covers_every_terminal_in_window(cx: &mut TestAppContext) {
    // Arrange: Enable measurement and make three terminals.
    let _fixture = setup(cx);
    enable_perf(cx);
    open_active_window(cx, None);
    dispatch(cx, SplitRight);
    dispatch(cx, NewTab);

    // Act: Sum the memory of the window.
    let total = with_workspace(cx, |workspace, _, cx| workspace.memory_total(cx));

    // Assert: The terminal count is 3 and the memory is readable.
    assert_eq!(total.terminals, 3);
    assert!(total.resident_bytes > 0);
}

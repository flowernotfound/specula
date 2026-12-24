//! Bringing the previous windows back on launch, and saving the layout of the windows while the
//! app runs.

use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use gpui::{App, AsyncApp, Global};

use crate::opening::{
    begin_restore, end_restore, open_folder, open_restored_window, open_target,
    windows_front_to_back,
};
use launch::args::Target;
use workspace::Launch;

const SAVE_INTERVAL: Duration = Duration::from_secs(5);
const MAX_WINDOWS: usize = 16;
const MAX_TERMINALS: usize = 64;

#[derive(Default)]
struct Saver {
    enabled: bool,
    restoring: bool,
    last: Option<restore::Session>,
    #[cfg(test)]
    writes: usize,
}

impl Global for Saver {}

/// Whether a launch reads and writes the session.
pub(crate) fn persists(measuring: bool, exits_by_itself: bool) -> bool {
    !measuring && !exits_by_itself
}

fn session_file(cx: &App) -> Option<PathBuf> {
    let home = cx.try_global::<Launch>()?.home.as_deref()?;
    Some(restore::session_path(home))
}

fn restoring(cx: &App) -> bool {
    cx.try_global::<Saver>()
        .is_some_and(|saver| saver.restoring)
}

fn enabled(cx: &App) -> bool {
    cx.try_global::<Saver>().is_some_and(|saver| saver.enabled)
        && ui::settings::current(cx).restore_session
}

pub(crate) fn open_initial_windows(target: Option<Target>, persist: bool, cx: &mut App) {
    cx.set_global(Saver {
        enabled: persist,
        ..Saver::default()
    });
    let windows = if enabled(cx) {
        saved_windows(cx)
    } else {
        Vec::new()
    };
    if windows.is_empty() {
        match target {
            Some(target) => open_target(target, cx),
            None => open_folder(None, cx),
        }
        if persist {
            keep_saving(cx);
        }
    } else {
        begin_restore(cx);
        cx.global_mut::<Saver>().restoring = true;
        cx.spawn(async move |cx| {
            open_in_stacking_order_then_target(windows, target, cx).await;
            cx.update(|cx| {
                cx.global_mut::<Saver>().restoring = false;
                if persist {
                    keep_saving(cx);
                }
            });
        })
        .detach();
    }
}

async fn open_in_stacking_order_then_target(
    windows: Vec<restore::Window>,
    target: Option<Target>,
    cx: &mut AsyncApp,
) {
    let mut any_opened = false;
    for window in windows.into_iter().rev() {
        any_opened |= cx.update(|cx| open_restored_window(window, cx)).await;
    }
    cx.update(|cx| end_restore(any_opened, target, cx));
}

fn saved_windows(cx: &mut App) -> Vec<restore::Window> {
    let Some(path) = session_file(cx) else {
        return Vec::new();
    };
    let session = match restore::read(&path) {
        Ok(session) => session,
        Err(restore::ReadError::Io(error)) if error.kind() == io::ErrorKind::NotFound => {
            return Vec::new();
        }
        Err(error) => {
            log::warn!("ignoring the saved session {}: {error}", path.display());
            return Vec::new();
        }
    };
    cx.global_mut::<Saver>().last = Some(session.clone());
    let mut folders = HashSet::new();
    let mut windows: Vec<_> = session
        .windows
        .into_iter()
        .filter(|window| window.folder.as_deref().is_none_or(Path::is_dir))
        .filter(|window| {
            window
                .folder
                .as_ref()
                .is_none_or(|folder| folders.insert(folder.clone()))
        })
        .collect();
    if drop_beyond_limits(&mut windows) {
        log::warn!(
            "the saved session {} holds more than {MAX_WINDOWS} windows or {MAX_TERMINALS} \
             terminals, so the rest is not restored",
            path.display()
        );
    }
    windows
}

/// Keeps the frontmost windows and the earlier tabs within the limits, and returns whether anything
/// was dropped. A window without tabs counts as one terminal, the one it starts with.
fn drop_beyond_limits(windows: &mut Vec<restore::Window>) -> bool {
    let mut dropped = windows.len() > MAX_WINDOWS;
    windows.truncate(MAX_WINDOWS);
    let mut room = MAX_TERMINALS;
    windows.retain_mut(|window| {
        if room == 0 {
            dropped = true;
            return false;
        }
        let before = room;
        dropped |= drop_tabs_beyond(&mut window.root, &mut room);
        if room == before {
            room -= 1;
        }
        true
    });
    dropped
}

fn drop_tabs_beyond(node: &mut restore::Node, room: &mut usize) -> bool {
    match node {
        restore::Node::Pane(pane) => {
            let over = pane.tabs.len() > *room;
            pane.tabs.truncate(*room);
            *room -= pane.tabs.len();
            over
        }
        restore::Node::Split(split) => {
            let mut dropped = false;
            for child in &mut split.children {
                dropped |= drop_tabs_beyond(child, room);
            }
            dropped
        }
    }
}

fn keep_saving(cx: &mut App) {
    cx.spawn(async move |cx| {
        loop {
            cx.background_executor().timer(SAVE_INTERVAL).await;
            cx.update(|cx| {
                if let Some(session) = snapshot(cx) {
                    save(session, cx);
                }
            });
        }
    })
    .detach();
}

/// The layout of all windows now, or `None` when nothing should be saved: saving is off, there is
/// no window, the saved windows are still being restored, or a window could not be read (it is in
/// the middle of an update).
pub(crate) fn snapshot(cx: &mut App) -> Option<restore::Session> {
    if !enabled(cx) || restoring(cx) {
        return None;
    }
    let handles = windows_front_to_back(cx);
    let windows: Vec<_> = handles
        .iter()
        .filter_map(|handle| {
            handle
                .update(cx, |workspace, _, cx| workspace.snapshot(cx))
                .ok()
        })
        .collect();
    (!windows.is_empty() && windows.len() == handles.len()).then_some(restore::Session { windows })
}

pub(crate) fn save(session: restore::Session, cx: &mut App) {
    let Some(path) = session_file(cx) else {
        return;
    };
    if cx.global::<Saver>().last.as_ref() == Some(&session) {
        return;
    }
    match restore::write(&path, &session) {
        Ok(()) => {
            let saver = cx.global_mut::<Saver>();
            saver.last = Some(session);
            #[cfg(test)]
            {
                saver.writes += 1;
            }
        }
        Err(error) => log::warn!("cannot save the session to {}: {error}", path.display()),
    }
}

#[cfg(test)]
pub(crate) fn write_count(cx: &App) -> usize {
    cx.global::<Saver>().writes
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use gpui::TestAppContext;

    use super::*;
    use crate::actions::request_quit;
    use crate::test_support::*;
    use restore::{Axis, Node, Pane, Session, Tab, Window};
    use workspace::test_support::{OpeningFault, OpeningFaults};
    use workspace::{NewTab, SelectTab, SplitRight};

    fn session_file_of(fixture: &Fixture) -> PathBuf {
        restore::session_path(&fixture.home.path().canonicalize().unwrap())
    }

    fn terminal(cwd: &Path) -> Tab {
        Tab::Terminal { cwd: cwd.into() }
    }

    fn pane(tabs: Vec<Tab>, active: usize) -> Node {
        Node::Pane(Pane { tabs, active })
    }

    fn put(fixture: &Fixture, windows: Vec<Window>) {
        restore::write(&session_file_of(fixture), &Session { windows }).unwrap();
    }

    fn launch(cx: &mut TestAppContext, target: Option<Target>, persist: bool) {
        cx.update(|cx| open_initial_windows(target, persist, cx));
        cx.run_until_parked();
    }

    fn layout(cx: &mut TestAppContext) -> Vec<Window> {
        cx.update(snapshot).expect("a layout").windows
    }

    fn five_seconds_pass(cx: &mut TestAppContext) {
        cx.executor().advance_clock(Duration::from_secs(5));
        cx.run_until_parked();
    }

    fn writes(cx: &mut TestAppContext) -> usize {
        cx.update(|cx| write_count(cx))
    }

    fn dirs(names: &[&str]) -> (tempfile::TempDir, Vec<PathBuf>) {
        let (dir, root) = folder("dirs");
        let paths = names
            .iter()
            .map(|name| {
                let path = root.join(name);
                fs::create_dir(&path).unwrap();
                path
            })
            .collect();
        (dir, paths)
    }

    fn started_dirs(fixture: &Fixture, count: usize) -> Vec<PathBuf> {
        let mut dirs: Vec<PathBuf> = started(fixture, count)
            .into_iter()
            .map(|(_, dir)| dir)
            .collect();
        dirs.sort();
        dirs
    }

    fn sorted(mut paths: Vec<PathBuf>) -> Vec<PathBuf> {
        paths.sort();
        paths
    }

    // Summary: A launch that measures or exits by itself neither reads nor writes the session, and
    // any other launch does.
    #[test]
    fn only_an_ordinary_launch_persists() {
        // Act & Assert: Each combination of the two conditions.
        assert!(persists(false, false));
        assert!(!persists(true, false));
        assert!(!persists(false, true));
        assert!(!persists(true, true));
    }

    // Summary: A quit that passes its checks writes every window's splits, tabs, shell directories
    // and selection.
    #[gpui::test]
    fn quit_writes_the_layout_of_every_window(cx: &mut TestAppContext) {
        // Arrange: Two windows with folders. The first is split, its divider is moved, the second
        // pane gets a second tab and keeps focus on its first tab. Each shell reports its own
        // directory.
        let fixture = setup_with_script(cx, ECHO_SCRIPT);
        let (_a_dir, a) = folder("a");
        let (_b_dir, b) = folder("b");
        let (_dirs, d) = dirs(&["w", "x", "y", "z"]);
        open(cx, Some(&a));
        open(cx, Some(&b));
        let window_a = window_with_folder(cx, Some(&a));
        let window_b = window_with_folder(cx, Some(&b));
        activate_window(cx, window_a);
        started(&fixture, 2);
        dispatch(cx, SplitRight);
        started(&fixture, 3);
        drag_first_divider_by(cx, -100.0);
        dispatch(cx, NewTab);
        started(&fixture, 4);
        dispatch(cx, SelectTab(0));
        for (window, pane, tab, dir) in [
            (window_a, 0, 0, &d[0]),
            (window_a, 1, 0, &d[1]),
            (window_a, 1, 1, &d[2]),
            (window_b, 0, 0, &d[3]),
        ] {
            report_dir(cx, window, pane, tab, dir);
            wait_for_dir(cx, window, pane, tab, dir);
        }
        launch_saving(cx);

        // Act: Quit.
        cx.update(request_quit);
        cx.run_until_parked();

        // Assert: The file holds the first window, then the second, with what was arranged. The
        // first pane is narrower than half and the shares add up to 1.
        let saved = restore::read(&session_file_of(&fixture)).unwrap();
        let Node::Split(split) = &saved.windows[0].root else {
            panic!("the first window is not split: {:?}", saved.windows[0]);
        };
        let ratios = split.ratios.clone();
        assert!(ratios[0] < 0.45, "{ratios:?}");
        assert!((ratios[0] + ratios[1] - 1.0).abs() < 1e-4, "{ratios:?}");
        assert_eq!(
            saved,
            Session {
                windows: vec![
                    Window {
                        folder: Some(a),
                        root: Node::Split(restore::Split {
                            axis: Axis::Horizontal,
                            ratios,
                            children: vec![
                                pane(vec![terminal(&d[0])], 0),
                                pane(vec![terminal(&d[1]), terminal(&d[2])], 0),
                            ],
                        }),
                        focused: 1,
                    },
                    Window {
                        folder: Some(b),
                        root: pane(vec![terminal(&d[3])], 0),
                        focused: 0,
                    },
                ],
            }
        );
    }

    fn launch_saving(cx: &mut TestAppContext) {
        cx.update(|cx| {
            cx.set_global(Saver {
                enabled: true,
                ..Saver::default()
            });
            keep_saving(cx);
        });
    }

    // Summary: Quitting after a confirmation writes the layout the windows had when the quit was
    // requested.
    #[gpui::test]
    fn quit_after_a_confirmation_writes_the_layout(cx: &mut TestAppContext) {
        // Arrange: A window with a split and a command running in the foreground.
        let fixture = setup_with_script(cx, JOB_SCRIPT);
        launch(cx, None, true);
        dispatch(cx, SplitRight);
        started(&fixture, 2);
        wait_for_foreground_job(cx, true);

        // Act: Request quit, split again while the confirmation is shown, and confirm ending the
        // process.
        cx.update(request_quit);
        cx.run_until_parked();
        assert!(cx.has_pending_prompt());
        assert!(!session_file_of(&fixture).exists());
        dispatch(cx, SplitRight);
        assert!(matches!(&layout(cx)[0].root, Node::Split(split) if split.children.len() == 3));
        cx.simulate_prompt_answer("End Process");
        cx.run_until_parked();

        // Assert: The file holds one window with the two panes it had at the request.
        let saved = restore::read(&session_file_of(&fixture)).unwrap();
        assert_eq!(saved.windows.len(), 1);
        assert!(matches!(&saved.windows[0].root, Node::Split(split) if split.children.len() == 2));
    }

    // Summary: A saved session brings back the windows in their order, with the folders, the
    // split, the ratios, the tabs and the selection, and each terminal starts in its saved
    // directory.
    #[gpui::test]
    fn launch_restores_the_saved_windows(cx: &mut TestAppContext) {
        // Arrange: A saved session with a window with a folder and a split, and a window without a
        // folder behind it.
        let fixture = setup_with_script(cx, ECHO_SCRIPT);
        let (_a_dir, a) = folder("a");
        let (_dirs, d) = dirs(&["w", "x", "y", "z"]);
        let windows = vec![
            Window {
                folder: Some(a),
                root: Node::Split(restore::Split {
                    axis: Axis::Vertical,
                    ratios: vec![0.3, 0.7],
                    children: vec![
                        pane(vec![terminal(&d[0])], 0),
                        pane(vec![terminal(&d[1]), terminal(&d[2])], 1),
                    ],
                }),
                focused: 1,
            },
            Window {
                folder: None,
                root: pane(vec![terminal(&d[3])], 0),
                focused: 0,
            },
        ];
        put(&fixture, windows.clone());

        // Act: Launch without arguments.
        launch(cx, None, true);

        // Assert: Both windows are open as saved, and the four shells started in the saved
        // directories.
        assert_eq!(window_count(cx), 2);
        assert_eq!(layout(cx), windows);
        assert_eq!(started_dirs(&fixture, 4), sorted(d));
    }

    // Summary: Launching with a folder restores the saved windows too, and a folder that is among
    // them only comes to the front.
    #[gpui::test]
    fn launch_with_a_restored_folder_brings_it_to_the_front(cx: &mut TestAppContext) {
        // Arrange: A saved session with the window of folder `b` in front of the one of `a`.
        let fixture = setup_with_script(cx, ECHO_SCRIPT);
        let (_a_dir, a) = folder("a");
        let (_b_dir, b) = folder("b");
        let (_dirs, d) = dirs(&["w", "x"]);
        let window = |folder: &Path, cwd: &Path| Window {
            folder: Some(folder.into()),
            root: pane(vec![terminal(cwd)], 0),
            focused: 0,
        };
        put(&fixture, vec![window(&b, &d[1]), window(&a, &d[0])]);

        // Act: Launch with the folder `a`.
        launch(cx, Some(Target::Folder(a.clone())), true);

        // Assert: There are still two windows, and the one of `a` is in front.
        let folders: Vec<_> = layout(cx).into_iter().map(|window| window.folder).collect();
        assert_eq!(folders, vec![Some(a), Some(b)]);
    }

    // Summary: Launching with a folder that is not among the saved windows adds a window.
    #[gpui::test]
    fn launch_with_a_new_folder_adds_a_window(cx: &mut TestAppContext) {
        // Arrange: A saved session with one window.
        let fixture = setup_with_script(cx, ECHO_SCRIPT);
        let (_a_dir, a) = folder("a");
        let (_c_dir, c) = folder("c");
        let (_dirs, d) = dirs(&["w"]);
        put(
            &fixture,
            vec![Window {
                folder: Some(a.clone()),
                root: pane(vec![terminal(&d[0])], 0),
                focused: 0,
            }],
        );

        // Act: Launch with another folder.
        launch(cx, Some(Target::Folder(c.clone())), true);

        // Assert: The new folder is in front of the restored one.
        let folders: Vec<_> = layout(cx).into_iter().map(|window| window.folder).collect();
        assert_eq!(folders, vec![Some(c), Some(a)]);
    }

    // Summary: A window whose folder is gone is not restored, and a terminal whose directory is
    // gone starts in the folder (or the home directory without one).
    #[gpui::test]
    fn missing_folders_and_directories_fall_back(cx: &mut TestAppContext) {
        // Arrange: A saved session with a window of a deleted folder, a window of a live folder
        // whose terminal directory is deleted, and a window without a folder whose terminal
        // directory is deleted.
        let fixture = setup_with_script(cx, ECHO_SCRIPT);
        let (_b_dir, b) = folder("b");
        let (gone_dir, gone) = folder("gone");
        let gone_dir_path = gone.clone();
        drop(gone_dir);
        assert!(!gone_dir_path.exists());
        let window = |folder: Option<&Path>| Window {
            folder: folder.map(Path::to_path_buf),
            root: pane(vec![terminal(&gone.join("cwd"))], 0),
            focused: 0,
        };
        put(
            &fixture,
            vec![window(Some(&gone)), window(Some(&b)), window(None)],
        );

        // Act: Launch.
        launch(cx, None, true);

        // Assert: Two windows opened, the first in `b` and the second in the home directory.
        assert_eq!(window_count(cx), 2);
        let home = fixture.home.path().canonicalize().unwrap();
        assert_eq!(started_dirs(&fixture, 2), sorted(vec![b, home]));
    }

    // Summary: A session file that cannot be read, has another version, or has the wrong shape is
    // ignored: the launch opens one window without a folder, and the file stays as it was.
    #[gpui::test]
    fn a_broken_session_file_is_ignored(cx: &mut TestAppContext) {
        // Arrange: One broken file at a time.
        let fixture = setup_with_script(cx, ECHO_SCRIPT);
        let path = session_file_of(&fixture);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let broken = [
            "{ \"version\": 1, \"windows\": [",
            "{\"version\": 2, \"windows\": []}",
            "{\"version\": 1, \"windows\": [{\"folder\": 5}]}",
        ];
        for text in broken {
            fs::write(&path, text).unwrap();

            // Act: Launch, then close the window the launch opened.
            launch(cx, None, true);

            // Assert: One window without a folder opened, and the file was not touched.
            assert_eq!(folders(cx), vec![None], "{text}");
            assert_eq!(fs::read_to_string(&path).unwrap(), text);
            close_first_window(cx);
        }

        // Arrange: A directory where the file would be, so reading it is an I/O error.
        fs::remove_file(&path).unwrap();
        fs::create_dir(&path).unwrap();

        // Act: Launch.
        launch(cx, None, true);

        // Assert: One window without a folder opened, and the directory is still there.
        assert_eq!(folders(cx), vec![None]);
        assert!(path.is_dir());
    }

    // Summary: The layout is written within 5 seconds of a change (a new directory of a shell
    // included), not again while nothing changes, and not at all once no window is left.
    #[gpui::test]
    fn the_layout_is_written_only_when_it_changes(cx: &mut TestAppContext) {
        // Arrange: One window without a folder, and nothing saved yet.
        let fixture = setup_with_script(cx, ECHO_SCRIPT);
        let (_dirs, d) = dirs(&["w"]);
        let path = session_file_of(&fixture);
        launch(cx, None, true);
        started(&fixture, 1);
        assert_eq!(writes(cx), 0);

        // Act: Split the window and let 5 seconds pass.
        dispatch(cx, SplitRight);
        started(&fixture, 2);
        five_seconds_pass(cx);

        // Assert: The layout with two panes was written once.
        assert_eq!(writes(cx), 1);
        let saved = restore::read(&path).unwrap();
        assert!(matches!(&saved.windows[0].root, Node::Split(split) if split.children.len() == 2));

        // Act: Let 5 seconds pass with no change.
        five_seconds_pass(cx);

        // Assert: Nothing was written.
        assert_eq!(writes(cx), 1);

        // Act: A shell reports another directory, and 5 seconds pass.
        let window = workspace_handle(cx);
        report_dir(cx, window, 0, 0, &d[0]);
        wait_for_dir(cx, window, 0, 0, &d[0]);
        five_seconds_pass(cx);

        // Assert: The file was written again, with the directory.
        assert_eq!(writes(cx), 2);
        let saved = restore::read(&path).unwrap();
        let Node::Split(split) = &saved.windows[0].root else {
            panic!("not split: {saved:?}");
        };
        assert_eq!(split.children[0], pane(vec![terminal(&d[0])], 0));

        // Act: Close the only window and let 5 seconds pass.
        let before = fs::read_to_string(&path).unwrap();
        close_first_window(cx);
        assert_eq!(window_count(cx), 0);
        five_seconds_pass(cx);

        // Assert: Nothing was written, and the file holds the last layout.
        assert_eq!(writes(cx), 2);
        assert_eq!(fs::read_to_string(&path).unwrap(), before);
    }

    // Summary: With `restore_session` off, a saved session is not read, and neither the timer
    // nor quitting writes it.
    #[gpui::test]
    fn the_setting_turns_restoring_and_saving_off(cx: &mut TestAppContext) {
        // Arrange: A saved session of a window with a folder, and the setting off.
        let fixture = setup_with_script(cx, ECHO_SCRIPT);
        let (_a_dir, a) = folder("a");
        let (_dirs, d) = dirs(&["w"]);
        put(
            &fixture,
            vec![Window {
                folder: Some(a),
                root: pane(vec![terminal(&d[0])], 0),
                focused: 0,
            }],
        );
        let before = fs::read_to_string(session_file_of(&fixture)).unwrap();
        cx.update(|cx| ui::test_support::use_restore_session(cx, false));

        // Act: Launch, split, let time pass and quit.
        launch(cx, None, true);
        started(&fixture, 1);
        dispatch(cx, SplitRight);
        five_seconds_pass(cx);
        cx.update(request_quit);
        cx.run_until_parked();

        // Assert: The saved window did not come back, and the file is as it was.
        assert_eq!(folders(cx), vec![None]);
        assert_eq!(
            fs::read_to_string(session_file_of(&fixture)).unwrap(),
            before
        );
    }

    // Summary: A launch that does not persist neither reads the saved session nor writes it.
    #[gpui::test]
    fn a_launch_that_does_not_persist_leaves_the_file_alone(cx: &mut TestAppContext) {
        // Arrange: A saved session of a window with a folder.
        let fixture = setup_with_script(cx, ECHO_SCRIPT);
        let (_a_dir, a) = folder("a");
        let (_dirs, d) = dirs(&["w"]);
        put(
            &fixture,
            vec![Window {
                folder: Some(a),
                root: pane(vec![terminal(&d[0])], 0),
                focused: 0,
            }],
        );
        let before = fs::read_to_string(session_file_of(&fixture)).unwrap();

        // Act: Launch without persisting, split, let time pass and quit.
        launch(cx, None, false);
        started(&fixture, 1);
        dispatch(cx, SplitRight);
        five_seconds_pass(cx);
        cx.update(request_quit);
        cx.run_until_parked();

        // Assert: The saved window did not come back, and the file is as it was.
        assert_eq!(folders(cx), vec![None]);
        assert_eq!(
            fs::read_to_string(session_file_of(&fixture)).unwrap(),
            before
        );
    }
    fn shell_window(folder: Option<&Path>, cwd: &Path) -> Window {
        Window {
            folder: folder.map(Path::to_path_buf),
            root: pane(vec![terminal(cwd)], 0),
            focused: 0,
        }
    }

    fn refuse_folderless(folder: Option<&Path>) -> Option<OpeningFault> {
        folder.is_none().then_some(OpeningFault::Fail)
    }

    fn delay_folders(folder: Option<&Path>) -> Option<OpeningFault> {
        folder.map(|_| OpeningFault::Delay(Duration::from_secs(15)))
    }

    // Summary: A restored window that fails to open is skipped, and the windows after it still open.
    #[gpui::test]
    fn a_window_that_fails_to_open_is_skipped(cx: &mut TestAppContext) {
        // Arrange: A saved session whose backmost window, opened first, is refused.
        let fixture = setup_with_script(cx, ECHO_SCRIPT);
        let (_a_dir, a) = folder("a");
        let (_dirs, d) = dirs(&["w", "x"]);
        put(
            &fixture,
            vec![shell_window(Some(&a), &d[0]), shell_window(None, &d[1])],
        );
        cx.update(|cx| cx.set_global(OpeningFaults(refuse_folderless)));

        // Act: Launch.
        launch(cx, None, true);

        // Assert: The other window is open.
        assert_eq!(folders(cx), vec![Some(a)]);
    }

    // Summary: When every restored window fails to open, the target of the launch still opens.
    #[gpui::test]
    fn the_target_opens_when_no_window_comes_back(cx: &mut TestAppContext) {
        // Arrange: A saved session whose only window is refused.
        let fixture = setup_with_script(cx, ECHO_SCRIPT);
        let (_a_dir, a) = folder("a");
        let (_dirs, d) = dirs(&["w"]);
        put(&fixture, vec![shell_window(None, &d[0])]);
        cx.update(|cx| cx.set_global(OpeningFaults(refuse_folderless)));

        // Act: Launch with a folder.
        launch(cx, Some(Target::Folder(a.clone())), true);

        // Assert: The window of the folder is open.
        assert_eq!(folders(cx), vec![Some(a)]);
    }

    // Summary: While a window is still being restored, the timer does not write the session, and
    // it writes the layout after the restore.
    #[gpui::test]
    fn the_timer_starts_after_the_restore(cx: &mut TestAppContext) {
        // Arrange: A saved session of two windows. The front one takes 15 seconds to
        // open.
        let fixture = setup_with_script(cx, ECHO_SCRIPT);
        let (_a_dir, a) = folder("a");
        let (_dirs, d) = dirs(&["w", "x"]);
        put(
            &fixture,
            vec![shell_window(Some(&a), &d[0]), shell_window(None, &d[1])],
        );
        let before = fs::read_to_string(session_file_of(&fixture)).unwrap();
        cx.update(|cx| cx.set_global(OpeningFaults(delay_folders)));
        launch(cx, None, true);

        // Act: Let 5 seconds pass while the front window is not open yet.
        five_seconds_pass(cx);

        // Assert: Only the back window is open, and the file is as it was.
        assert_eq!(folders(cx), vec![None]);
        assert_eq!(writes(cx), 0);
        assert_eq!(
            fs::read_to_string(session_file_of(&fixture)).unwrap(),
            before
        );

        // Act: Let the front window open, split it, and let 5 seconds pass.
        five_seconds_pass(cx);
        five_seconds_pass(cx);
        assert_eq!(window_count(cx), 2);
        let window = window_with_folder(cx, Some(&a));
        activate_window(cx, window);
        dispatch(cx, SplitRight);
        five_seconds_pass(cx);

        // Assert: The layout was written.
        assert_eq!(writes(cx), 1);
    }

    // Summary: Quitting while a window is still being restored leaves the session file as it was.
    #[gpui::test]
    fn quit_during_the_restore_does_not_write_the_session(cx: &mut TestAppContext) {
        // Arrange: A saved session of two windows. The front one is still being opened.
        let fixture = setup_with_script(cx, ECHO_SCRIPT);
        let (_a_dir, a) = folder("a");
        let (_dirs, d) = dirs(&["w", "x"]);
        put(
            &fixture,
            vec![shell_window(Some(&a), &d[0]), shell_window(None, &d[1])],
        );
        let before = fs::read_to_string(session_file_of(&fixture)).unwrap();
        cx.update(|cx| cx.set_global(OpeningFaults(delay_folders)));
        launch(cx, None, true);
        assert_eq!(folders(cx), vec![None]);

        // Act: Quit.
        cx.update(request_quit);
        cx.run_until_parked();

        // Assert: The file is as it was.
        assert_eq!(
            fs::read_to_string(session_file_of(&fixture)).unwrap(),
            before
        );
    }

    // Summary: A folder saved twice opens one window, and windows without a folder all open.
    #[gpui::test]
    fn a_folder_saved_twice_opens_one_window(cx: &mut TestAppContext) {
        // Arrange: A saved session with folder `a` twice and two windows without a folder.
        let fixture = setup_with_script(cx, ECHO_SCRIPT);
        let (_a_dir, a) = folder("a");
        let (_dirs, d) = dirs(&["w", "x", "y", "z"]);
        put(
            &fixture,
            vec![
                shell_window(Some(&a), &d[0]),
                shell_window(None, &d[1]),
                shell_window(Some(&a), &d[2]),
                shell_window(None, &d[3]),
            ],
        );

        // Act: Launch.
        launch(cx, None, true);

        // Assert: The first window of `a` is the one that came back.
        assert_eq!(
            layout(cx),
            vec![
                shell_window(Some(&a), &d[0]),
                shell_window(None, &d[1]),
                shell_window(None, &d[3]),
            ]
        );
    }

    // Summary: Of more than 16 saved windows, the 16 frontmost ones open.
    #[gpui::test]
    fn windows_beyond_the_limit_are_dropped(cx: &mut TestAppContext) {
        // Arrange: A saved session of 17 windows, the backmost in another directory.
        let fixture = setup_with_script(cx, ECHO_SCRIPT);
        let (_dirs, d) = dirs(&["kept", "dropped"]);
        let mut windows = vec![shell_window(None, &d[0]); 16];
        windows.push(shell_window(None, &d[1]));
        put(&fixture, windows);

        // Act: Launch.
        launch(cx, None, true);

        // Assert: 16 windows are open, all in the directory of the front ones.
        assert_eq!(window_count(cx), 16);
        assert_eq!(layout(cx), vec![shell_window(None, &d[0]); 16]);
    }

    // Summary: Of more than 64 saved terminals, the first 64 start, and a window left without one
    // does not open.
    #[gpui::test]
    fn terminals_beyond_the_limit_are_dropped(cx: &mut TestAppContext) {
        // Arrange: A window of two panes with 40 and 30 tabs, and a window behind it.
        let fixture = setup_with_script(cx, ECHO_SCRIPT);
        let (_dirs, d) = dirs(&["w"]);
        let tabs = |count: usize| pane(vec![terminal(&d[0]); count], 0);
        let split = |second: usize| Window {
            folder: None,
            root: Node::Split(restore::Split {
                axis: Axis::Horizontal,
                ratios: vec![0.5, 0.5],
                children: vec![tabs(40), tabs(second)],
            }),
            focused: 0,
        };
        put(&fixture, vec![split(30), shell_window(None, &d[0])]);

        // Act: Launch.
        launch(cx, None, true);

        // Assert: One window, whose second pane keeps 24 tabs.
        assert_eq!(layout(cx), vec![split(24)]);
        assert_eq!(started(&fixture, 64).len(), 64);
    }
}

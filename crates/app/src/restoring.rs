//! Bringing the previous windows back on launch, and saving the layout of the windows while the
//! app runs.

use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use gpui::{App, Global};

use crate::opening::{open_folder, open_restored_window, open_target, windows_front_to_back};
use launch::args::Target;
use workspace::Launch;

/// How often the layout of the windows is compared with the saved one.
const SAVE_INTERVAL: Duration = Duration::from_secs(5);

#[derive(Default)]
struct Saver {
    /// Whether this run reads and writes the session at all.
    enabled: bool,
    /// What the file holds, as far as this run knows.
    last: Option<restore::Session>,
    #[cfg(test)]
    writes: usize,
}

impl Global for Saver {}

/// Whether a launch reads and writes the session. A measurement run and a run that exits by itself
/// neither read nor write it, so that every such run starts from the same state.
pub(crate) fn persists(measuring: bool, exits_by_itself: bool) -> bool {
    !measuring && !exits_by_itself
}

fn session_file(cx: &App) -> Option<PathBuf> {
    let home = cx.try_global::<Launch>()?.home.as_deref()?;
    Some(restore::session_path(home))
}

fn enabled(cx: &App) -> bool {
    cx.try_global::<Saver>().is_some_and(|saver| saver.enabled)
        && ui::settings::current(cx).restore_session
}

/// Opens the first windows of a launch: the windows of the previous run when `persist` is set and
/// the setting allows it, then `target` (which only brings a window to the front when the folder
/// came back), or one window without a folder when neither gave a window. Starts saving the layout
/// when `persist` is set.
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
    } else {
        // The windows are opened one after the other, from the backmost to the frontmost, so that
        // the frontmost one ends up in front. `target` waits until they all exist, so that it
        // finds the one of its folder.
        cx.spawn(async move |cx| {
            for window in windows.into_iter().rev() {
                cx.update(|cx| open_restored_window(window, cx)).await;
            }
            if let Some(target) = target {
                cx.update(|cx| open_target(target, cx));
            }
        })
        .detach();
    }
    if persist {
        keep_saving(cx);
    }
}

/// The windows of the saved session that can be opened again, from the frontmost. A window whose
/// folder is gone is left out.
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
    session
        .windows
        .into_iter()
        .filter(|window| window.folder.as_deref().is_none_or(Path::is_dir))
        .collect()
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
/// no window, or a window could not be read (it is in the middle of an update).
pub(crate) fn snapshot(cx: &mut App) -> Option<restore::Session> {
    if !enabled(cx) {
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

/// Writes `session` unless the file already holds it.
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

/// How many times the session file was written in this run.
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

    /// The layout of the open windows, from the frontmost.
    fn layout(cx: &mut TestAppContext) -> Vec<Window> {
        cx.update(snapshot).expect("a layout").windows
    }

    fn five_seconds_pass(cx: &mut TestAppContext) {
        cx.executor().advance_clock(SAVE_INTERVAL);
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

    // Summary: When the quit checks pass, the windows, the split with its ratios, the terminal tabs
    // with the directory each shell is in, and the selected tab and pane are written to the
    // session file under the home directory.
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

    /// Starts the saver the way a launch does, without opening or restoring anything.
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

        // Act: Request quit and confirm ending the process.
        cx.update(request_quit);
        cx.run_until_parked();
        assert!(cx.has_pending_prompt());
        assert!(!session_file_of(&fixture).exists());
        cx.simulate_prompt_answer("End Process");
        cx.run_until_parked();

        // Assert: The file holds one window with two panes.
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
    }

    // Summary: The layout is written within five seconds of a change (a new directory of a shell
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

        // Act: Split the window and let five seconds pass.
        dispatch(cx, SplitRight);
        started(&fixture, 2);
        five_seconds_pass(cx);

        // Assert: The layout with two panes was written once.
        assert_eq!(writes(cx), 1);
        let saved = restore::read(&path).unwrap();
        assert!(matches!(&saved.windows[0].root, Node::Split(split) if split.children.len() == 2));

        // Act: Let five seconds pass with no change.
        five_seconds_pass(cx);

        // Assert: Nothing was written.
        assert_eq!(writes(cx), 1);

        // Act: A shell reports another directory, and five seconds pass.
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

        // Act: Close the only window and let five seconds pass.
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
}

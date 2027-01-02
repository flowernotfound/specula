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
use crate::update_install::announce_update;
use launch::args::Target;
use workspace::Launch;

const SAVE_INTERVAL: Duration = Duration::from_secs(5);
const MAX_WINDOWS: usize = 16;
const MAX_TERMINALS: usize = 64;
const MAX_FILE_TABS: usize = 128;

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
    if persist {
        announce_update(cx);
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
            "the saved session {} holds more than {MAX_WINDOWS} windows, {MAX_TERMINALS} \
             terminals or {MAX_FILE_TABS} file tabs, so the rest is not restored",
            path.display()
        );
    }
    windows
}

struct Room {
    terminals: usize,
    file_tabs_and_side_previews: usize,
}

/// Keeps the frontmost windows and the earlier tabs within the limits, and returns whether the
/// limits dropped anything. Tabs of files that are gone are removed first and do not count. A
/// window without tabs counts as one terminal, the one it starts with. A window that loses all its
/// tabs to the limits is dropped.
fn drop_beyond_limits(windows: &mut Vec<restore::Window>) -> bool {
    let mut dropped = windows.len() > MAX_WINDOWS;
    windows.truncate(MAX_WINDOWS);
    let mut room = Room {
        terminals: MAX_TERMINALS,
        file_tabs_and_side_previews: MAX_FILE_TABS,
    };
    windows.retain_mut(|window| {
        drop_missing_files(&mut window.root);
        if tab_count(&window.root) == 0 {
            let fits = room.terminals > 0;
            room.terminals = room.terminals.saturating_sub(1);
            dropped |= !fits;
            return fits;
        }
        dropped |= drop_tabs_beyond(&mut window.root, &mut room);
        tab_count(&window.root) > 0
    });
    dropped
}

fn tab_count(node: &restore::Node) -> usize {
    match node {
        restore::Node::Pane(pane) => pane.tabs.len(),
        restore::Node::Split(split) => split.children.iter().map(tab_count).sum(),
    }
}

fn drop_missing_files(node: &mut restore::Node) {
    match node {
        restore::Node::Pane(pane) => pane.retain_tabs(|tab| match tab {
            restore::Tab::Terminal { .. } | restore::Tab::Architecture { .. } => true,
            restore::Tab::File(file) => file.path.is_file(),
            restore::Tab::SidePreview { path } => path.is_file(),
        }),
        restore::Node::Split(split) => split.children.iter_mut().for_each(drop_missing_files),
    }
}

fn drop_tabs_beyond(node: &mut restore::Node, room: &mut Room) -> bool {
    match node {
        restore::Node::Pane(pane) => {
            let before = pane.tabs.len();
            pane.retain_tabs(|tab| {
                let left = match tab {
                    restore::Tab::Terminal { .. } => &mut room.terminals,
                    restore::Tab::File(_)
                    | restore::Tab::SidePreview { .. }
                    | restore::Tab::Architecture { .. } => &mut room.file_tabs_and_side_previews,
                };
                let fits = *left > 0;
                if fits {
                    *left -= 1;
                }
                fits
            });
            pane.tabs.len() < before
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
                .update(cx, |workspace, window, cx| workspace.snapshot(window, cx))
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

    use gpui::{
        AnyWindowHandle, AppContext as _, DisplayId, Entity, Pixels, TestAppContext, WindowBounds,
        point, px, size,
    };

    use super::*;
    use crate::actions::request_quit;
    use crate::test_support::*;
    use markdown_view::MarkdownView;
    use restore::{Axis, Cursor, FileTab, Node, Pane, Session, Showing, Tab, Window};
    use ui::test_support::{assert_eventually, draw_frame, is_drawn_in_first_window};
    use workspace::test_support::{
        OPENED_WINDOW_PLACEMENTS, OpeningFault, OpeningFaults, svg_views,
    };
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

    fn without_bounds(mut windows: Vec<Window>) -> Vec<Window> {
        windows.iter_mut().for_each(|window| window.bounds = None);
        windows
    }

    fn layout(cx: &mut TestAppContext) -> Vec<Window> {
        without_bounds(cx.update(snapshot).expect("a layout").windows)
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
            without_bounds(saved.windows),
            vec![
                Window {
                    folder: Some(a),
                    bounds: None,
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
                    bounds: None,
                    root: pane(vec![terminal(&d[3])], 0),
                    focused: 0,
                },
            ]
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
                bounds: None,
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
                bounds: None,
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
            bounds: None,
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
                bounds: None,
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
            bounds: None,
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
                bounds: None,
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
                bounds: None,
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
            bounds: None,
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
            bounds: None,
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

    fn file_tab(path: &Path) -> FileTab {
        FileTab {
            path: path.into(),
            preview: false,
            showing: is_markdown(path).then_some(Showing::Source),
            cursor: Cursor::default(),
            top_line: 0.0,
            preview_top_line: is_markdown(path).then_some(0.0),
        }
    }

    fn is_markdown(path: &Path) -> bool {
        path.extension().is_some_and(|extension| extension == "md")
    }

    fn file(tab: FileTab) -> Tab {
        Tab::File(tab)
    }

    fn side_preview(path: &Path) -> Tab {
        Tab::SidePreview { path: path.into() }
    }

    fn columns(ratios: Vec<f32>, children: Vec<Node>) -> Node {
        Node::Split(restore::Split {
            axis: Axis::Horizontal,
            ratios,
            children,
        })
    }

    fn write_file(dir: &Path, name: &str, content: &str) -> PathBuf {
        let path = dir.join(name);
        fs::write(&path, content).unwrap();
        path
    }

    fn numbered_lines(count: usize) -> String {
        (0..count)
            .map(|line| format!("日本語の行 {line}\n"))
            .collect()
    }

    fn paragraphs(count: usize) -> String {
        (0..count)
            .map(|number| format!("paragraph {number}\n\n"))
            .collect()
    }

    fn open_file_now(cx: &mut TestAppContext, path: &Path, preview: bool) {
        with_workspace(cx, |workspace, window, cx| {
            workspace.open_file(path.to_path_buf(), preview, None, None, window, cx)
        });
        cx.run_until_parked();
        wait_for_files_loaded(cx);
    }

    fn scroll_lines(cx: &mut TestAppContext, pane: usize, lines: f32) {
        let pane = pane_ids(cx)[pane];
        let rect = pane_rect(cx, pane);
        send_mouse(
            cx,
            gpui::ScrollEvent {
                position: gpui::point(
                    gpui::px(rect.x + rect.width / 2.0),
                    gpui::px(rect.y + rect.height / 2.0),
                ),
                delta: gpui::ScrollDelta::Lines(gpui::point(0.0, -lines)),
                modifiers: gpui::Modifiers::none(),
                touch_phase: gpui::TouchPhase::Moved,
                source: gpui::ScrollSource::Pointer,
            },
        );
        draw_frame(cx);
    }

    fn top_line_of(cx: &mut TestAppContext, view: &Entity<MarkdownView>) -> Option<f32> {
        cx.update(|cx| view.read(cx).top_line())
    }

    fn assert_preview_reaches(cx: &mut TestAppContext, view: &Entity<MarkdownView>, line: f32) {
        assert_eventually(cx, "the preview did not reach the line", |cx| {
            draw_frame(cx);
            top_line_of(cx, view).is_some_and(|top| (top - line).abs() < 0.1)
        });
    }

    fn positions(cx: &mut TestAppContext) -> Vec<((usize, usize), f32)> {
        let views = file_views(cx);
        cx.update(|cx| {
            views
                .iter()
                .map(|view| {
                    let view = view.read(cx);
                    (view.cursor_pos(), view.top_line())
                })
                .collect()
        })
    }

    fn tabs_of(node: &Node) -> Vec<(Vec<Tab>, usize)> {
        match node {
            Node::Pane(pane) => vec![(pane.tabs.clone(), pane.active)],
            Node::Split(split) => split.children.iter().flat_map(tabs_of).collect(),
        }
    }

    // Summary: A quit writes each file tab in its place with whether it is a preview tab, what it
    // shows, its cursor and its scroll positions, and a side preview with the path of its file.
    #[gpui::test]
    fn quit_writes_the_file_tabs(cx: &mut TestAppContext) {
        // Arrange: A terminal pane, a pane with a scrolled Markdown preview, a Markdown source with
        // a moved cursor, a preview tab and a terminal, and a side preview of the source.
        let fixture = setup_with_script(cx, ECHO_SCRIPT);
        let (_dir, root) = folder("proj");
        let note = write_file(&root, "note.md", &paragraphs(200));
        let source = write_file(&root, "source.md", &paragraphs(200));
        let code = write_file(&root, "code.rs", &numbered_lines(200));
        launch(cx, Some(Target::Folder(root.clone())), true);
        activate_first_window(cx);
        started(&fixture, 1);
        open_file_now(cx, &note, false);
        let note_view = file_tab_preview_views(cx)[0].clone();
        assert_preview_reaches(cx, &note_view, 0.0);
        type_keys(cx, "pagedown");
        let note_line = top_line_of(cx, &note_view).unwrap();
        assert!(note_line > 1.0, "{note_line}");
        open_file_now(cx, &source, false);
        let source_view = file_tab_preview_views(cx)[1].clone();
        assert_preview_reaches(cx, &source_view, 0.0);
        type_keys(cx, "cmd-shift-v down down right");
        type_keys(cx, "cmd-k v");
        type_keys(cx, "cmd-alt-left");
        scroll_lines(cx, 1, 23.0);
        open_file_now(cx, &code, true);
        let file_pane = pane_ids(cx)[1];
        focus_pane_now(cx, file_pane);
        type_keys(cx, "down down down right right");
        scroll_lines(cx, 1, 40.0);
        type_keys(cx, "cmd-t");
        started(&fixture, 2);
        type_keys(cx, "cmd-2");

        // Act: Quit.
        cx.update(request_quit);
        cx.run_until_parked();

        // Assert: The file holds the three panes with those tabs and positions.
        let saved = restore::read(&session_file_of(&fixture)).unwrap();
        assert_eq!(
            tabs_of(&saved.windows[0].root),
            vec![
                (vec![terminal(&root)], 0),
                (
                    vec![
                        file(FileTab {
                            showing: Some(Showing::Preview),
                            preview_top_line: Some(note_line),
                            ..file_tab(&note)
                        }),
                        file(FileTab {
                            cursor: Cursor { line: 2, byte: 1 },
                            top_line: 23.0,
                            ..file_tab(&source)
                        }),
                        file(FileTab {
                            preview: true,
                            cursor: Cursor { line: 3, byte: 6 },
                            top_line: 40.0,
                            ..file_tab(&code)
                        }),
                        terminal(&root),
                    ],
                    1
                ),
                (vec![side_preview(&source)], 0),
            ]
        );
        assert_eq!(saved.windows[0].focused, 1);
    }

    // Summary: A launch brings the file tabs back in their panes with the selected tabs, the
    // preview flag and what Markdown shows, and after loading each has its cursor and its scroll,
    // even with the cursor out of view.
    #[gpui::test]
    fn launch_restores_the_file_tabs(cx: &mut TestAppContext) {
        // Arrange: A saved session with a terminal and a scrolled Markdown preview in one pane, and
        // a Markdown source and a selected preview tab in another, whose cursors are far from the
        // first visible line.
        let fixture = setup_with_script(cx, ECHO_SCRIPT);
        let (_dir, root) = folder("proj");
        let (_outside, outside) = folder("outside");
        let note = write_file(&root, "note.md", &paragraphs(200));
        let source = write_file(&root, "source.md", &numbered_lines(200));
        let code = write_file(&outside, "code.rs", &numbered_lines(200));
        let windows = vec![Window {
            folder: Some(root.clone()),
            bounds: None,
            root: columns(
                vec![0.5, 0.5],
                vec![
                    pane(
                        vec![
                            terminal(&root),
                            file(FileTab {
                                showing: Some(Showing::Preview),
                                cursor: Cursor { line: 4, byte: 3 },
                                top_line: 2.0,
                                preview_top_line: Some(41.0),
                                ..file_tab(&note)
                            }),
                        ],
                        1,
                    ),
                    pane(
                        vec![
                            file(FileTab {
                                cursor: Cursor { line: 150, byte: 6 },
                                top_line: 10.0,
                                preview_top_line: Some(31.0),
                                ..file_tab(&source)
                            }),
                            file(FileTab {
                                preview: true,
                                cursor: Cursor { line: 2, byte: 9 },
                                top_line: 60.0,
                                ..file_tab(&code)
                            }),
                        ],
                        1,
                    ),
                ],
            ),
            focused: 1,
        }];
        put(&fixture, windows.clone());

        // Act: Launch, and wait for the files.
        launch(cx, None, true);
        activate_first_window(cx);
        wait_for_files_loaded(cx);

        // Assert: The tabs are as saved, and so are the positions of the views.
        assert_eq!(layout(cx), windows);
        assert_eq!(
            positions(cx),
            vec![((4, 3), 2.0), ((150, 6), 10.0), ((2, 9), 60.0)]
        );
        let note_view = file_tab_preview_views(cx)[0].clone();
        assert_preview_reaches(cx, &note_view, 41.0);
    }

    // Summary: A launch brings back an SVG tab showing its picture, one showing its source, and the
    // side preview with the picture.
    #[gpui::test]
    fn launch_restores_what_svg_tabs_show(cx: &mut TestAppContext) {
        // Arrange: A saved session with an SVG in its picture and one in its source, and the side
        // preview of the latter behind a text tab, so that no side preview is on screen.
        let fixture = setup_with_script(cx, ECHO_SCRIPT);
        let (_dir, root) = folder("proj");
        let svg = |width: u32| {
            format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="20"/>"#)
        };
        let pictured = write_file(&root, "pictured.svg", &svg(40));
        let source = write_file(&root, "source.SVG", &svg(60));
        let text = write_file(&root, "x.txt", "x\n");
        let svg_tab = |path: &Path, showing| {
            file(FileTab {
                showing: Some(showing),
                ..file_tab(path)
            })
        };
        let windows = vec![Window {
            folder: Some(root.clone()),
            bounds: None,
            root: columns(
                vec![0.5, 0.5],
                vec![
                    pane(
                        vec![
                            svg_tab(&source, Showing::Source),
                            svg_tab(&pictured, Showing::Preview),
                        ],
                        1,
                    ),
                    pane(vec![side_preview(&source), file(file_tab(&text))], 1),
                ],
            ),
            focused: 0,
        }];
        put(&fixture, windows.clone());

        // Act: Launch, and wait for the files.
        launch(cx, None, true);
        activate_first_window(cx);
        wait_for_files_loaded(cx);
        assert_eventually(cx, "the picture was not drawn", |cx| {
            draw_frame(cx);
            is_drawn_in_first_window(cx, "image-view-picture".to_string())
        });

        // Assert: The tabs are recorded as saved, and all three pictures have the texts of their
        // files.
        assert_eq!(layout(cx), windows);
        let views = svg_views(cx);
        let texts: Vec<Option<String>> = cx.update(|cx| {
            views
                .iter()
                .map(|view| view.read(cx).svg_text().map(|text| text.to_string()))
                .collect()
        });
        assert_eq!(texts, [svg(60), svg(40), svg(60)].map(Some));

        // Assert: Only the picture of the tab that showed it is drawn.
        let widths: Vec<Option<f32>> = cx.update(|cx| {
            views
                .iter()
                .map(|view| view.read(cx).original_size().map(|size| size.width))
                .collect()
        });
        assert_eq!(widths, [None, Some(40.0), None]);
    }

    // Summary: A launch brings back an SVG tab saved without what it showed in its source.
    #[gpui::test]
    fn launch_restores_an_svg_tab_without_a_record_in_its_source(cx: &mut TestAppContext) {
        // Arrange: A saved session with an SVG tab that does not say what it showed.
        let fixture = setup_with_script(cx, ECHO_SCRIPT);
        let (_dir, root) = folder("proj");
        let picture = write_file(
            &root,
            "a.svg",
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="20"/>"#,
        );
        let windows = |showing| {
            vec![Window {
                folder: Some(root.clone()),
                bounds: None,
                root: pane(
                    vec![file(FileTab {
                        showing,
                        ..file_tab(&picture)
                    })],
                    0,
                ),
                focused: 0,
            }]
        };
        put(&fixture, windows(None));

        // Act: Launch, and wait for the file.
        launch(cx, None, true);
        activate_first_window(cx);
        wait_for_files_loaded(cx);
        draw_frame(cx);

        // Assert: The tab is recorded as showing the source, and no picture is drawn.
        assert_eq!(layout(cx), windows(Some(Showing::Source)));
        assert!(!is_drawn_in_first_window(
            cx,
            "image-view-picture".to_string()
        ));
    }

    // Summary: A restored file outside the folder of its window is read again when it changes.
    #[gpui::test]
    fn launch_watches_a_restored_file_outside_the_folder(cx: &mut TestAppContext) {
        // Arrange: A saved session whose window has a file tab of a file outside its folder.
        let fixture = setup_with_script(cx, ECHO_SCRIPT);
        let (_dir, root) = folder("proj");
        let (_outside, outside) = folder("outside");
        let code = write_file(&outside, "code.rs", "before\n");
        put(
            &fixture,
            vec![Window {
                folder: Some(root),
                bounds: None,
                root: pane(vec![file(file_tab(&code))], 0),
                focused: 0,
            }],
        );
        launch(cx, None, true);
        activate_first_window(cx);
        wait_for_files_loaded(cx);

        // Act: Rewrite the file.
        fs::write(&code, "after\n").unwrap();

        // Assert: The view shows the new text.
        let view = file_views(cx)[0].clone();
        assert_eventually(cx, "the file was not read again", |cx| {
            cx.update(|cx| view.read(cx).text().as_deref() == Some("after\n"))
        });
    }

    // Summary: A restored file inside the folder of its window gets no watch of its own.
    #[gpui::test]
    fn launch_leaves_a_restored_file_inside_the_folder_to_its_watch(cx: &mut TestAppContext) {
        // Arrange: A saved session whose window has a file tab of a file inside its folder.
        let fixture = setup_with_script(cx, ECHO_SCRIPT);
        let (_dir, root) = folder("proj");
        let code = write_file(&root, "code.rs", "a\n");
        put(
            &fixture,
            vec![Window {
                folder: Some(root),
                bounds: None,
                root: pane(vec![file(file_tab(&code))], 0),
                focused: 0,
            }],
        );

        // Act: Launch.
        launch(cx, None, true);

        // Assert: No tab has a watch.
        assert!(with_workspace(cx, |workspace, _, _| no_tab_is_watched(
            workspace
        )));
    }

    // Summary: A restored side preview follows the file tab of its path: it is at the restored
    // scroll after loading, and it scrolls when that tab scrolls.
    #[gpui::test]
    fn launch_connects_the_side_preview_to_its_file_tab(cx: &mut TestAppContext) {
        // Arrange: A saved session with another Markdown tab before the source, which is scrolled
        // to line 40 (0-based), and the side preview of the source in a pane on the right.
        let fixture = setup_with_script(cx, ECHO_SCRIPT);
        let (_dir, root) = folder("proj");
        let other = write_file(&root, "other.md", &paragraphs(200));
        let source = write_file(&root, "source.md", &paragraphs(200));
        put(
            &fixture,
            vec![Window {
                folder: Some(root.clone()),
                bounds: None,
                root: columns(
                    vec![0.5, 0.5],
                    vec![
                        pane(
                            vec![
                                file(file_tab(&other)),
                                file(FileTab {
                                    top_line: 40.0,
                                    ..file_tab(&source)
                                }),
                            ],
                            1,
                        ),
                        pane(vec![side_preview(&source)], 0),
                    ],
                ),
                focused: 0,
            }],
        );

        // Act: Launch, and wait for the files.
        launch(cx, None, true);
        activate_first_window(cx);
        wait_for_files_loaded(cx);
        let preview = side_preview_views(cx)[0].clone();

        // Assert: The preview reaches line 40 (0-based).
        assert_preview_reaches(cx, &preview, 40.0);

        // Act: Scroll the source by 6 lines.
        scroll_lines(cx, 0, 6.0);

        // Assert: The preview reaches line 46 (0-based).
        assert_preview_reaches(cx, &preview, 46.0);
    }

    // Summary: When two file tabs have the same path, the restored side preview follows the one in
    // the pane further left.
    #[gpui::test]
    fn launch_connects_the_side_preview_to_the_first_file_tab_of_its_path(cx: &mut TestAppContext) {
        // Arrange: A saved session of three panes: a file tab scrolled to line 40 (0-based), a
        // file tab of the same file scrolled to line 80 (0-based), and the side preview of that
        // file.
        let fixture = setup_with_script(cx, ECHO_SCRIPT);
        let (_dir, root) = folder("proj");
        let source = write_file(&root, "source.md", &paragraphs(200));
        let scrolled_to = |top_line: f32| {
            file(FileTab {
                top_line,
                ..file_tab(&source)
            })
        };
        put(
            &fixture,
            vec![Window {
                folder: Some(root.clone()),
                bounds: None,
                root: columns(
                    vec![0.4, 0.3, 0.3],
                    vec![
                        pane(vec![scrolled_to(40.0)], 0),
                        pane(vec![scrolled_to(80.0)], 0),
                        pane(vec![side_preview(&source)], 0),
                    ],
                ),
                focused: 0,
            }],
        );

        // Act: Launch, and wait for the files.
        launch(cx, None, true);
        activate_first_window(cx);
        wait_for_files_loaded(cx);
        let preview = side_preview_views(cx)[0].clone();

        // Assert: The preview reaches line 40 (0-based).
        assert_preview_reaches(cx, &preview, 40.0);

        // Act: Scroll the left tab by 6 lines.
        scroll_lines(cx, 0, 6.0);

        // Assert: The preview reaches line 46 (0-based).
        assert_preview_reaches(cx, &preview, 46.0);
    }

    // Summary: A restored side preview of a file tab that shows its Markdown preview is at the
    // restored scroll of the source after loading.
    #[gpui::test]
    fn launch_puts_the_side_preview_of_a_previewing_tab_at_its_source_scroll(
        cx: &mut TestAppContext,
    ) {
        // Arrange: A saved session with a file tab that shows its preview and whose source is
        // scrolled to line 40 (0-based), and the side preview of its file.
        let fixture = setup_with_script(cx, ECHO_SCRIPT);
        let (_dir, root) = folder("proj");
        let source = write_file(&root, "source.md", &paragraphs(200));
        put(
            &fixture,
            vec![Window {
                folder: Some(root.clone()),
                bounds: None,
                root: columns(
                    vec![0.5, 0.5],
                    vec![
                        pane(
                            vec![file(FileTab {
                                showing: Some(Showing::Preview),
                                top_line: 40.0,
                                ..file_tab(&source)
                            })],
                            0,
                        ),
                        pane(vec![side_preview(&source)], 0),
                    ],
                ),
                focused: 0,
            }],
        );

        // Act: Launch, and wait for the files.
        launch(cx, None, true);
        activate_first_window(cx);
        wait_for_files_loaded(cx);
        let preview = side_preview_views(cx)[0].clone();

        // Assert: The side preview reaches line 40 (0-based).
        assert_preview_reaches(cx, &preview, 40.0);
    }

    // Summary: Tabs and side previews of files that are gone do not come back, a pane left without
    // tabs gives its share to the others, and the selection moves to the tab before.
    #[gpui::test]
    fn launch_leaves_out_missing_files(cx: &mut TestAppContext) {
        // Arrange: A saved session of three panes where the first holds only a missing file, the
        // second selects that file after two files that exist and holds its side preview, and the
        // third holds a file that exists.
        let fixture = setup_with_script(cx, ECHO_SCRIPT);
        let (_dir, root) = folder("proj");
        let a = write_file(&root, "a.rs", "a\n");
        let b = write_file(&root, "b.rs", "b\n");
        let gone = root.join("gone.md");
        let window = |root_node: Node| Window {
            folder: Some(root.clone()),
            bounds: None,
            root: root_node,
            focused: 0,
        };
        put(
            &fixture,
            vec![window(columns(
                vec![0.2, 0.3, 0.5],
                vec![
                    pane(vec![file(file_tab(&gone))], 0),
                    pane(
                        vec![
                            file(file_tab(&a)),
                            file(file_tab(&b)),
                            file(file_tab(&gone)),
                            side_preview(&gone),
                        ],
                        2,
                    ),
                    pane(vec![file(file_tab(&b))], 0),
                ],
            ))],
        );

        // Act: Launch.
        launch(cx, None, true);
        activate_first_window(cx);
        wait_for_files_loaded(cx);

        // Assert: Two panes with shares 3/8 and 5/8 hold the files that exist.
        assert_eq!(
            layout(cx),
            vec![window(columns(
                vec![0.375, 0.625],
                vec![
                    pane(vec![file(file_tab(&a)), file(file_tab(&b))], 1),
                    pane(vec![file(file_tab(&b))], 0),
                ],
            ))]
        );
    }

    // Summary: The layout is written within 5 seconds of opening a file, moving its cursor,
    // scrolling it, scrolling a Markdown preview or closing a tab, and not while nothing changes.
    #[gpui::test]
    fn changes_of_file_tabs_are_written(cx: &mut TestAppContext) {
        // Arrange: A window of a folder with a long file and a long Markdown file.
        let fixture = setup_with_script(cx, ECHO_SCRIPT);
        let (_dir, root) = folder("proj");
        let code = write_file(&root, "code.rs", &numbered_lines(200));
        let note = write_file(&root, "note.md", &paragraphs(200));
        launch(cx, Some(Target::Folder(root.clone())), true);
        activate_first_window(cx);
        started(&fixture, 1);
        assert_eq!(writes(cx), 0);

        // Act: Open the file, and let 5 seconds pass.
        open_file_now(cx, &code, false);
        five_seconds_pass(cx);

        // Assert: The layout was written.
        assert_eq!(writes(cx), 1);

        // Act: Move the cursor, and let 5 seconds pass.
        type_keys(cx, "right");
        five_seconds_pass(cx);

        // Assert: The layout was written again.
        assert_eq!(writes(cx), 2);

        // Act: Scroll the file, and let 5 seconds pass.
        scroll_lines(cx, 1, 30.0);
        five_seconds_pass(cx);

        // Assert: The layout was written again.
        assert_eq!(writes(cx), 3);

        // Act: Let 5 seconds pass with no change.
        five_seconds_pass(cx);

        // Assert: Nothing was written.
        assert_eq!(writes(cx), 3);

        // Act: Open the Markdown file, wait for its preview, and let 5 seconds pass.
        open_file_now(cx, &note, false);
        let preview = file_tab_preview_views(cx)[0].clone();
        assert_preview_reaches(cx, &preview, 0.0);
        five_seconds_pass(cx);

        // Assert: The layout was written again.
        assert_eq!(writes(cx), 4);

        // Act: Scroll only the preview, and let 5 seconds pass.
        let source_positions = positions(cx);
        scroll_lines(cx, 1, 30.0);
        let preview_line = top_line_of(cx, &preview).unwrap();
        five_seconds_pass(cx);

        // Assert: The preview moved, no source did, and the layout was written again.
        assert!(preview_line > 1.0, "{preview_line}");
        assert_eq!(positions(cx), source_positions);
        assert_eq!(writes(cx), 5);

        // Act: Close the file tab, and let 5 seconds pass.
        type_keys(cx, "cmd-w");
        five_seconds_pass(cx);

        // Assert: The layout was written again.
        assert_eq!(writes(cx), 6);
    }

    // Summary: Of more than 128 saved file tabs and side previews, the first 128 from the front
    // window come back, and one warning is logged.
    #[gpui::test]
    fn file_tabs_beyond_the_limit_are_dropped(cx: &mut TestAppContext) {
        // Arrange: A window of 100 file tabs, and a window behind it with 27 file tabs, a side
        // preview and one more file tab of another file.
        let fixture = setup_with_script(cx, ECHO_SCRIPT);
        let (_dir, root) = folder("proj");
        let a = write_file(&root, "a.md", "a\n");
        let b = write_file(&root, "b.md", "b\n");
        let window = |folder: Option<&Path>, tabs: Vec<Tab>| Window {
            folder: folder.map(Path::to_path_buf),
            bounds: None,
            root: pane(tabs, 0),
            focused: 0,
        };
        let front = window(Some(&root), vec![file(file_tab(&a)); 100]);
        let mut behind = vec![file(file_tab(&a)); 27];
        behind.push(side_preview(&a));
        let kept_behind = behind.clone();
        behind.push(file(file_tab(&b)));
        put(&fixture, vec![front.clone(), window(None, behind)]);
        capture_warnings_of_this_thread();

        // Act: Launch.
        launch(cx, None, true);

        // Assert: Every tab but the last is back, and there is one warning about the session.
        assert_eq!(layout(cx), vec![front, window(None, kept_behind)]);
        let warnings: Vec<_> = warnings()
            .into_iter()
            .filter(|warning| warning.contains("saved session"))
            .collect();
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].contains("128 file tabs"), "{warnings:?}");
    }

    // Summary: Saved tabs of files that are gone do not count toward the limit of file tabs, so
    // they push out no tab of a file that exists, and no warning is logged.
    #[gpui::test]
    fn missing_file_tabs_do_not_count_toward_the_limit(cx: &mut TestAppContext) {
        // Arrange: A window of 128 tabs of a missing file and one of a file that exists, and a
        // window behind it with a tab of that file.
        let fixture = setup_with_script(cx, ECHO_SCRIPT);
        let (_dir, root) = folder("proj");
        let a = write_file(&root, "a.rs", "a\n");
        let window = |folder: Option<&Path>, tabs: Vec<Tab>, active: usize| Window {
            folder: folder.map(Path::to_path_buf),
            bounds: None,
            root: pane(tabs, active),
            focused: 0,
        };
        let mut front = vec![file(file_tab(&root.join("gone.rs"))); 128];
        front.push(file(file_tab(&a)));
        put(
            &fixture,
            vec![
                window(Some(&root), front, 128),
                window(None, vec![file(file_tab(&a))], 0),
            ],
        );
        capture_warnings_of_this_thread();

        // Act: Launch.
        launch(cx, None, true);

        // Assert: Both windows hold the tab of the existing file, and nothing is warned about the
        // session.
        assert_eq!(
            layout(cx),
            vec![
                window(Some(&root), vec![file(file_tab(&a))], 0),
                window(None, vec![file(file_tab(&a))], 0),
            ]
        );
        assert!(
            !warnings()
                .iter()
                .any(|warning| warning.contains("saved session")),
            "{:?}",
            warnings()
        );
    }

    fn diagram(environment: Option<&str>, directory: Option<&str>) -> Tab {
        Tab::Architecture {
            scope: environment.map(|name| restore::Scope::Environment(Some(name.to_owned()))),
            directory: directory.map(PathBuf::from),
        }
    }

    fn diagram_window(folder: &Path, tabs: Vec<Tab>, active: usize) -> Window {
        Window {
            folder: Some(folder.to_path_buf()),
            bounds: None,
            root: pane(tabs, active),
            focused: 0,
        }
    }

    fn component_names(cx: &mut TestAppContext) -> Vec<String> {
        let view = architecture_views(cx)[0].clone();
        cx.update(|cx| view.read(cx).component_names())
    }

    fn click_on(cx: &mut TestAppContext, selector: &'static str) {
        let center = debug_bounds_of(cx, selector).center();
        click(cx, f32::from(center.x), f32::from(center.y), 1);
    }

    // Summary: The environment and the directory chosen in the diagram are written at quit.
    #[gpui::test]
    fn quit_writes_the_chosen_environment_and_directory(cx: &mut TestAppContext) {
        // Arrange: A diagram of a folder with two environments, opened by its key.
        let fixture = setup_with_script(cx, ECHO_SCRIPT);
        let (_dir, root) = architecture_project();
        launch(cx, Some(Target::Folder(root.clone())), true);
        activate_first_window(cx);
        type_keys(cx, "cmd-shift-a");
        wait_for_diagrams(cx);
        let view = architecture_views(cx)[0].clone();
        let initial = cx.update(|cx| view.read(cx).zoom()).unwrap();

        // Act: Press the zoom-out key of the diagram.
        type_keys(cx, "cmd--");

        // Assert: The diagram zooms out.
        assert!(cx.update(|cx| view.read(cx).zoom()).unwrap() < initial);

        // Act: Choose dev and then one of its directories, and quit.
        click_on(cx, "architecture-environment");
        click_on(cx, "architecture-environments-item:dev");
        wait_for_diagrams(cx);
        click_on(cx, "architecture-directory");
        click_on(cx, "architecture-directories-item:data/envs/dev (1)");
        wait_for_diagrams(cx);
        cx.update(request_quit);
        cx.run_until_parked();

        // Assert: The diagram tab is saved with both.
        let saved = restore::read(&session_file_of(&fixture)).unwrap();
        assert_eq!(
            tabs_of(&saved.windows[0].root),
            vec![(
                vec![terminal(&root), diagram(Some("dev"), Some("data/envs/dev"))],
                1
            )]
        );
    }

    // Summary: A launch brings the diagram tab back showing the saved environment and directory.
    #[gpui::test]
    fn launch_restores_the_diagram(cx: &mut TestAppContext) {
        // Arrange: A saved diagram of a directory that is not in the default environment.
        let fixture = setup_with_script(cx, ECHO_SCRIPT);
        let (_dir, root) = architecture_project();
        let windows = vec![diagram_window(
            &root,
            vec![diagram(Some("dev"), Some("data/envs/dev"))],
            0,
        )];
        put(&fixture, windows.clone());

        // Act: Launch, and wait for the diagram.
        launch(cx, None, true);
        activate_first_window(cx);
        wait_for_diagrams(cx);

        // Assert: The tab shows that directory, and the layout is as saved.
        assert_eq!(component_names(cx), ["orders"]);
        assert_eq!(layout(cx), windows);
    }

    // Summary: A saved environment that is gone becomes the default diagram with every directory.
    #[gpui::test]
    fn launch_replaces_a_gone_environment_with_the_default(cx: &mut TestAppContext) {
        // Arrange: A saved diagram of an environment that the folder does not have.
        let fixture = setup_with_script(cx, ECHO_SCRIPT);
        let (_dir, root) = architecture_project();
        put(
            &fixture,
            vec![diagram_window(
                &root,
                vec![diagram(Some("gone"), Some("data/envs/dev"))],
                0,
            )],
        );

        // Act: Launch, and wait for the diagram.
        launch(cx, None, true);
        activate_first_window(cx);
        wait_for_diagrams(cx);

        // Assert: The diagram with the most components is shown with every directory.
        assert_eq!(component_names(cx).len(), 3);
        assert_eq!(
            layout(cx),
            vec![diagram_window(&root, vec![diagram(Some("prod"), None)], 0)]
        );
    }

    // Summary: A restored diagram behind another tab is not analyzed until it is selected, and
    // keeps its saved selection until then.
    #[gpui::test]
    fn a_restored_diagram_behind_a_tab_waits(cx: &mut TestAppContext) {
        // Arrange: A saved pane whose selected tab is a terminal, with a diagram behind it.
        let fixture = setup_with_script(cx, ECHO_SCRIPT);
        let (_dir, root) = architecture_project();
        let windows = vec![diagram_window(
            &root,
            vec![diagram(Some("dev"), None), terminal(&root)],
            1,
        )];
        put(&fixture, windows.clone());

        // Act: Launch, and draw the window.
        launch(cx, None, true);
        activate_first_window(cx);
        draw_frame(cx);

        // Assert: The diagram has not started, and the layout is as saved.
        let view = architecture_views(cx)[0].clone();
        assert!(!cx.update(|cx| view.read(cx).has_started_loading()));
        assert_eq!(layout(cx), windows);

        // Act: Select the diagram.
        dispatch(cx, SelectTab(0));
        wait_for_diagrams(cx);

        // Assert: It is analyzed.
        assert_eq!(component_names(cx).len(), 2);
    }

    // Summary: A saved diagram of a window without a folder does not come back.
    #[gpui::test]
    fn launch_leaves_out_the_diagram_of_a_window_without_a_folder(cx: &mut TestAppContext) {
        // Arrange: A saved window without a folder that holds a terminal and a diagram.
        let fixture = setup_with_script(cx, ECHO_SCRIPT);
        let (_dir, cwd) = folder("proj");
        let window = |tabs| Window {
            folder: None,
            bounds: None,
            root: pane(tabs, 0),
            focused: 0,
        };
        put(
            &fixture,
            vec![window(vec![terminal(&cwd), diagram(None, None)])],
        );

        // Act: Launch.
        launch(cx, None, true);
        activate_first_window(cx);

        // Assert: Only the terminal is back.
        assert!(architecture_views(cx).is_empty());
        assert_eq!(layout(cx), vec![window(vec![terminal(&cwd)])]);
    }

    // Summary: A saved image tab comes back as an image tab that zooms by its keys, and is saved
    // again as a file tab.
    #[gpui::test]
    fn launch_restores_an_image_tab(cx: &mut TestAppContext) {
        // Arrange: A saved preview tab of an image.
        let fixture = setup_with_script(cx, ECHO_SCRIPT);
        let (_dir, root) = folder("proj");
        let path = root.join("a.png");
        fs::write(&path, image_view::test_support::png(40, 20)).unwrap();
        let windows = vec![Window {
            folder: Some(root),
            bounds: None,
            root: pane(
                vec![file(FileTab {
                    preview: true,
                    ..file_tab(&path)
                })],
                0,
            ),
            focused: 0,
        }];
        put(&fixture, windows.clone());

        // Act: Launch.
        launch(cx, None, true);
        activate_first_window(cx);
        wait_for_images(cx);

        // Assert: An image tab is back, and the layout is as saved.
        assert_eq!(image_views(cx).len(), 1);
        assert_eq!(layout(cx), windows);

        // Act: Zoom in with the key.
        type_keys(cx, "cmd-=");

        // Assert: The image is larger than its own size.
        let view = image_views(cx).remove(0);
        assert_eq!(cx.update(|cx| view.read(cx).zoom()), Some(1.2));
    }

    // Summary: A saved PDF tab comes back as an image tab of a PDF, and is saved again as a file
    // tab.
    #[gpui::test]
    fn launch_restores_a_pdf_tab(cx: &mut TestAppContext) {
        // Arrange: A saved tab of a PDF.
        let fixture = setup_with_script(cx, ECHO_SCRIPT);
        let (_dir, root) = folder("proj");
        let path = root.join("a.pdf");
        let page = image_view::test_support::Page::new(200, 100);
        fs::write(&path, image_view::test_support::pdf(&[page])).unwrap();
        let windows = vec![Window {
            folder: Some(root),
            bounds: None,
            root: pane(vec![file(file_tab(&path))], 0),
            focused: 0,
        }];
        put(&fixture, windows.clone());

        // Act: Launch.
        launch(cx, None, true);
        activate_first_window(cx);
        wait_for_images(cx);

        // Assert: A view of the PDF is back with its page, and the layout is as saved.
        let view = image_views(cx).remove(0);
        cx.update(|cx| {
            assert!(view.read(cx).shows_pdf());
            let size = view.read(cx).original_size().map(|size| size.width);
            assert_eq!(size, Some(200.0));
        });
        assert_eq!(layout(cx), windows);
    }

    // Summary: Diagram tabs count toward the limit of file tabs, not toward the limit of
    // terminals.
    #[test]
    fn a_diagram_counts_with_the_file_tabs() {
        // Arrange: A diagram, a file tab and a terminal, with room for one file tab and for one
        // terminal.
        let first_terminal = terminal(Path::new("/p"));
        let mut node = pane(
            vec![
                diagram(None, None),
                file(file_tab(Path::new("/p/a.rs"))),
                first_terminal.clone(),
            ],
            0,
        );
        let mut room = Room {
            terminals: 1,
            file_tabs_and_side_previews: 1,
        };

        // Act: Drop the tabs beyond the room.
        drop_tabs_beyond(&mut node, &mut room);

        // Assert: The diagram took the room of the file tab.
        assert_eq!(node, pane(vec![diagram(None, None), first_terminal], 0));
    }

    // Summary: When the limit drops tabs before the selected one, the selection stays on the same
    // tab.
    #[test]
    fn the_selection_stays_on_its_tab_when_the_limit_drops_an_earlier_one() {
        // Arrange: A pane of a file tab and two terminals with the first terminal selected, and no
        // room for file tabs.
        let mut node = pane(
            vec![
                file(file_tab(Path::new("/p/a.rs"))),
                terminal(Path::new("/p/first")),
                terminal(Path::new("/p/second")),
            ],
            1,
        );
        let mut room = Room {
            terminals: MAX_TERMINALS,
            file_tabs_and_side_previews: 0,
        };

        // Act: Drop the tabs beyond the room.
        drop_tabs_beyond(&mut node, &mut room);

        // Assert: The terminals are left with the first one selected.
        assert_eq!(
            node,
            pane(
                vec![
                    terminal(Path::new("/p/first")),
                    terminal(Path::new("/p/second"))
                ],
                0
            )
        );
    }

    fn test_display(cx: &mut TestAppContext) -> (String, DisplayId) {
        cx.update(|cx| {
            let display = cx.displays()[0].clone();
            (display.uuid().unwrap().to_string(), display.id())
        })
    }

    fn frame(x: f32, y: f32, width: f32, height: f32) -> gpui::Bounds<Pixels> {
        gpui::Bounds::new(point(px(x), px(y)), size(px(width), px(height)))
    }

    fn saved_at(display: &str, frame: [f32; 4], fullscreen: bool) -> restore::Bounds {
        let [x, y, width, height] = frame;
        restore::Bounds {
            display: display.to_owned(),
            x,
            y,
            width,
            height,
            fullscreen,
        }
    }

    fn placements() -> Vec<(Option<WindowBounds>, Option<DisplayId>)> {
        OPENED_WINDOW_PLACEMENTS.with(|opened| opened.borrow().clone())
    }

    fn frame_and_fullscreen(cx: &mut TestAppContext) -> (gpui::Bounds<Pixels>, bool) {
        with_workspace(cx, |_, window, _| (window.bounds(), window.is_fullscreen()))
    }

    fn resize(cx: &mut TestAppContext, window: AnyWindowHandle, width: f32, height: f32) {
        cx.simulate_window_resize(window, size(px(width), px(height)));
        cx.run_until_parked();
    }

    fn toggle_fullscreen(cx: &mut TestAppContext, window: AnyWindowHandle) {
        cx.update_window(window, |_, window, _| window.toggle_fullscreen())
            .unwrap();
        cx.run_until_parked();
    }

    // Summary: A quit writes, for every window, the UUID of its display, its position and size, and
    // whether it is fullscreen.
    #[gpui::test]
    fn quit_writes_the_bounds_of_every_window(cx: &mut TestAppContext) {
        // Arrange: Two windows with folders, both resized and the second made fullscreen.
        let fixture = setup_with_script(cx, ECHO_SCRIPT);
        let (_a_dir, a) = folder("a");
        let (_b_dir, b) = folder("b");
        open(cx, Some(&a));
        open(cx, Some(&b));
        let window_a: AnyWindowHandle = window_with_folder(cx, Some(&a)).into();
        let window_b: AnyWindowHandle = window_with_folder(cx, Some(&b)).into();
        resize(cx, window_a, 900.0, 600.0);
        resize(cx, window_b, 700.0, 500.0);
        toggle_fullscreen(cx, window_b);
        let [origin_a, origin_b] = [window_a, window_b].map(|window| {
            cx.update_window(window, |_, window, _| window.bounds().origin)
                .unwrap()
        });
        let (display, _) = test_display(cx);
        launch_saving(cx);

        // Act: Quit.
        cx.update(request_quit);
        cx.run_until_parked();

        // Assert: Each window has its bounds in the file.
        let saved = restore::read(&session_file_of(&fixture)).unwrap();
        let bounds_of = |folder: &Path| {
            saved
                .windows
                .iter()
                .find(|window| window.folder.as_deref() == Some(folder))
                .and_then(|window| window.bounds.clone())
        };
        assert_eq!(
            bounds_of(&a),
            Some(saved_at(
                &display,
                [f32::from(origin_a.x), f32::from(origin_a.y), 900.0, 600.0],
                false
            ))
        );
        assert_eq!(
            bounds_of(&b),
            Some(saved_at(
                &display,
                [f32::from(origin_b.x), f32::from(origin_b.y), 700.0, 500.0],
                true
            ))
        );
    }

    // Summary: A launch opens a saved window on its display with the saved position and size.
    #[gpui::test]
    fn launch_restores_the_bounds(cx: &mut TestAppContext) {
        // Arrange: A saved window whose frame lies in the test display.
        let fixture = setup_with_script(cx, ECHO_SCRIPT);
        let (_dirs, d) = dirs(&["w"]);
        let (display, display_id) = test_display(cx);
        let mut window = shell_window(None, &d[0]);
        window.bounds = Some(saved_at(&display, [120.0, 64.0, 1280.0, 820.0], false));
        put(&fixture, vec![window]);

        // Act: Launch.
        launch(cx, None, true);

        // Assert: The window was asked for and opened at that frame on the display.
        let expected = frame(120.0, 64.0, 1280.0, 820.0);
        assert_eq!(
            placements(),
            [(Some(WindowBounds::Windowed(expected)), Some(display_id))]
        );
        assert_eq!(frame_and_fullscreen(cx), (expected, false));
    }

    // Summary: A launch opens a window that was fullscreen in fullscreen, with its saved frame.
    #[gpui::test]
    fn launch_restores_a_fullscreen_window(cx: &mut TestAppContext) {
        // Arrange: A saved fullscreen window.
        let fixture = setup_with_script(cx, ECHO_SCRIPT);
        let (_dirs, d) = dirs(&["w"]);
        let (display, display_id) = test_display(cx);
        let mut window = shell_window(None, &d[0]);
        window.bounds = Some(saved_at(&display, [120.0, 64.0, 1280.0, 820.0], true));
        put(&fixture, vec![window]);

        // Act: Launch.
        launch(cx, None, true);

        // Assert: The window was asked for as fullscreen and is fullscreen.
        let expected = frame(120.0, 64.0, 1280.0, 820.0);
        assert_eq!(
            placements(),
            [(Some(WindowBounds::Fullscreen(expected)), Some(display_id))]
        );
        assert!(frame_and_fullscreen(cx).1);
    }

    // Summary: A saved frame that reaches past the display is moved and shrunk into it.
    #[gpui::test]
    fn launch_fits_a_frame_into_the_display(cx: &mut TestAppContext) {
        // Arrange: A saved window that is too wide and reaches past the bottom.
        let fixture = setup_with_script(cx, ECHO_SCRIPT);
        let (_dirs, d) = dirs(&["w"]);
        let (display, display_id) = test_display(cx);
        let mut window = shell_window(None, &d[0]);
        window.bounds = Some(saved_at(&display, [300.0, 900.0, 2400.0, 600.0], false));
        put(&fixture, vec![window]);

        // Act: Launch.
        launch(cx, None, true);

        // Assert: The window opened inside the display of 1920 by 1080.
        let expected = frame(0.0, 480.0, 1920.0, 600.0);
        assert_eq!(
            placements(),
            [(Some(WindowBounds::Windowed(expected)), Some(display_id))]
        );
        assert_eq!(frame_and_fullscreen(cx), (expected, false));
    }

    // Summary: A window with an unknown display, without bounds, or with an empty frame opens
    // windowed in the default frame of the primary display, and its tabs still come back.
    #[gpui::test]
    fn unusable_bounds_open_at_the_default_place(cx: &mut TestAppContext) {
        // Arrange: A saved session of four such windows.
        let fixture = setup_with_script(cx, ECHO_SCRIPT);
        let (_dirs, d) = dirs(&["w", "x", "y", "z"]);
        let (display, _) = test_display(cx);
        let (primary, default_frame) = cx.update(|cx| {
            let primary = cx.primary_display().unwrap();
            (primary.id(), primary.default_bounds())
        });
        let bounds = [
            Some(saved_at(
                "6F1A0C52-2B7E-4D0C-9E8A-3B1D2C4E5F60",
                [120.0, 64.0, 800.0, 600.0],
                true,
            )),
            None,
            Some(saved_at(&display, [120.0, 64.0, 0.0, 600.0], false)),
            Some(saved_at(&display, [120.0, 64.0, 800.0, -1.0], false)),
        ];
        let windows: Vec<_> = bounds
            .into_iter()
            .zip(&d)
            .map(|(bounds, dir)| Window {
                bounds,
                ..shell_window(None, dir)
            })
            .collect();
        put(&fixture, windows.clone());

        // Act: Launch.
        launch(cx, None, true);

        // Assert: Every window was asked for in the default frame, and holds its tab.
        let default_place = (Some(WindowBounds::Windowed(default_frame)), Some(primary));
        assert_eq!(placements(), [default_place; 4]);
        assert_eq!(layout(cx), without_bounds(windows));
    }

    // Summary: After a restore, the session is written within 5 seconds of a resize or of entering
    // fullscreen, and not while nothing changes.
    #[gpui::test]
    fn changes_of_the_bounds_are_written(cx: &mut TestAppContext) {
        // Arrange: A restored window.
        let fixture = setup_with_script(cx, ECHO_SCRIPT);
        let (_dirs, d) = dirs(&["w"]);
        let (display, _) = test_display(cx);
        let mut window = shell_window(None, &d[0]);
        window.bounds = Some(saved_at(&display, [120.0, 64.0, 1280.0, 820.0], false));
        put(&fixture, vec![window]);
        launch(cx, None, true);
        let handle: AnyWindowHandle = workspace_handle(cx).into();
        let written = |fixture: &Fixture| {
            restore::read(&session_file_of(fixture)).unwrap().windows[0]
                .bounds
                .clone()
        };

        // Act: Resize the window, and let 5 seconds pass.
        resize(cx, handle, 900.0, 600.0);
        five_seconds_pass(cx);

        // Assert: The new size was written once.
        assert_eq!(writes(cx), 1);
        assert_eq!(
            written(&fixture),
            Some(saved_at(&display, [120.0, 64.0, 900.0, 600.0], false))
        );

        // Act: Let 5 seconds pass with no change.
        five_seconds_pass(cx);

        // Assert: Nothing more was written.
        assert_eq!(writes(cx), 1);

        // Act: Enter fullscreen, and let 5 seconds pass.
        toggle_fullscreen(cx, handle);
        five_seconds_pass(cx);

        // Assert: The fullscreen state was written.
        assert_eq!(writes(cx), 2);
        assert_eq!(
            written(&fixture),
            Some(saved_at(&display, [120.0, 64.0, 900.0, 600.0], true))
        );
    }
}

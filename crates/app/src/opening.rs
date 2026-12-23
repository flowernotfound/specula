//! How app-wide windows are found, and the flow for opening folders and files.

use std::path::{Path, PathBuf};

use gpui::{App, Global, PathPromptOptions, PromptLevel, Task, WindowHandle};

use crate::texts::dialogs;
use launch::args::Target;
use project::Position;
use ui::notice;
use workspace::Workspace;

#[derive(Default)]
struct Opening {
    /// The folders of windows that are being opened (`None` for a window without a folder).
    folders: Vec<Option<PathBuf>>,
    files_for_empty_window: Vec<FileToOpen>,
    /// While set, a window that fails to open does not end the process.
    restoring: bool,
}

impl Global for Opening {}

impl Opening {
    fn start(&mut self, folder: Option<PathBuf>) {
        self.folders.push(folder);
    }

    /// Returns all waiting files only when `folder` is `None`.
    fn finish(&mut self, folder: &Option<PathBuf>) -> Vec<FileToOpen> {
        self.remove(folder);
        if folder.is_none() {
            std::mem::take(&mut self.files_for_empty_window)
        } else {
            Vec::new()
        }
    }

    /// Waiting files are dropped only when a window without a folder failed to open as the last
    /// one.
    fn fail(&mut self, folder: &Option<PathBuf>) {
        self.remove(folder);
        if folder.is_none() && !self.folders.contains(&None) {
            self.files_for_empty_window.clear();
        }
    }

    /// While a window without a folder is being opened, holds `file` and returns `None`; otherwise
    /// returns `Some(file)`.
    fn wait_for_empty_window(&mut self, file: FileToOpen) -> Option<FileToOpen> {
        if self.folders.contains(&None) {
            self.files_for_empty_window.push(file);
            None
        } else {
            Some(file)
        }
    }

    fn is_opening(&self, folder: Option<&Path>) -> bool {
        self.folders
            .iter()
            .any(|pending| pending.as_deref() == folder)
    }

    fn is_empty(&self) -> bool {
        self.folders.is_empty()
    }

    fn remove(&mut self, folder: &Option<PathBuf>) {
        if let Some(position) = self.folders.iter().position(|pending| pending == folder) {
            self.folders.remove(position);
        }
    }
}

fn find_window(folder: &Path, cx: &App) -> Option<WindowHandle<Workspace>> {
    cx.windows()
        .into_iter()
        .filter_map(|window| window.downcast::<Workspace>())
        .find(|handle| {
            handle
                .read(cx)
                .is_ok_and(|workspace| workspace.folder.as_deref() == Some(folder))
        })
}

fn focus_window(handle: WindowHandle<Workspace>, cx: &mut App) {
    let _ = handle.update(cx, |_, window, _| window.activate_window());
    cx.activate(true);
}

struct FileToOpen {
    path: PathBuf,
    position: Option<Position>,
}

fn open_new_window(folder: Option<PathBuf>, file: Option<FileToOpen>, cx: &mut App) {
    start_window(folder, file, None, cx).detach();
}

/// Opens a window the way it was saved, and yields whether it opened.
pub(crate) fn open_restored_window(saved: restore::Window, cx: &mut App) -> Task<bool> {
    start_window(saved.folder.clone(), None, Some(saved), cx)
}

fn start_window(
    folder: Option<PathBuf>,
    file: Option<FileToOpen>,
    saved: Option<restore::Window>,
    cx: &mut App,
) -> Task<bool> {
    cx.default_global::<Opening>().start(folder.clone());
    let after_open = {
        let folder = folder.clone();
        move |workspace: &mut Workspace,
              window: &mut gpui::Window,
              cx: &mut gpui::Context<Workspace>| {
            if let Some(file) = file {
                workspace.open_file(file.path, false, file.position, None, window, cx);
                window.activate_window();
            }
            let waiting = cx.default_global::<Opening>().finish(&folder);
            for file in waiting {
                workspace.open_file(file.path, false, file.position, None, window, cx);
            }
        }
    };
    let opening = match saved {
        Some(saved) => workspace::open_restored_window(saved, cx, after_open),
        None => workspace::open_window(folder.clone(), cx, after_open),
    };
    cx.spawn(async move |cx| {
        let error = match opening.await {
            Ok(_) => {
                cx.update(notice::show_waiting_notices);
                return true;
            }
            Err(error) => error,
        };
        eprintln!("error: cannot open the window: {error}");
        cx.update(|cx| {
            let opening = cx.default_global::<Opening>();
            opening.fail(&folder);
            if !opening.restoring && cx.windows().is_empty() {
                exit_with_failure();
            }
        });
        false
    })
}

fn exit_with_failure() -> ! {
    // NSApplication's terminate: exits with code 0, so cx.quit() cannot change the exit code.
    std::process::exit(1);
}

pub(crate) fn begin_restore(cx: &mut App) {
    cx.default_global::<Opening>().restoring = true;
}

/// Opens `target` after the restored windows. Ends the process when no restored window opened and
/// there is no window to show or to wait for.
pub(crate) fn end_restore(any_opened: bool, target: Option<Target>, cx: &mut App) {
    cx.default_global::<Opening>().restoring = false;
    if let Some(target) = target {
        open_target(target, cx);
    }
    if !any_opened && cx.windows().is_empty() && cx.default_global::<Opening>().is_empty() {
        exit_with_failure();
    }
}

/// When `folder` is `None`, opens a new window without a folder. When it is `Some`, brings the
/// window for the same folder to the front if one exists, does nothing if it is being opened, and
/// opens one otherwise. The `folder` in `Some` must be a normalized path.
pub fn open_folder(folder: Option<PathBuf>, cx: &mut App) {
    if let Some(folder) = folder.as_deref() {
        if let Some(handle) = find_window(folder, cx) {
            focus_window(handle, cx);
            return;
        }
        if cx.default_global::<Opening>().is_opening(Some(folder)) {
            return;
        }
    }
    open_new_window(folder, None, cx);
}

fn front_to_back<T: Copy + PartialEq>(
    stack: Option<Vec<T>>,
    active: Option<T>,
    all: &[T],
) -> Vec<T> {
    let mut ordered = stack.unwrap_or_else(|| active.into_iter().collect());
    let missing: Vec<T> = all
        .iter()
        .rev()
        .copied()
        .filter(|window| !ordered.contains(window))
        .collect();
    ordered.extend(missing);
    ordered
}

pub(crate) fn windows_front_to_back(cx: &App) -> Vec<WindowHandle<Workspace>> {
    front_to_back(cx.window_stack(), cx.active_window(), &cx.windows())
        .into_iter()
        .filter_map(|window| window.downcast::<Workspace>())
        .collect()
}

fn window_for_file(path: &Path, cx: &App) -> Option<WindowHandle<Workspace>> {
    let windows = windows_front_to_back(cx);
    let containing = windows
        .iter()
        .filter_map(|handle| {
            let workspace = handle.read(cx).ok()?;
            let folder = workspace.folder.as_deref()?;
            path.starts_with(folder)
                .then(|| (folder.components().count(), *handle))
        })
        .max_by_key(|(depth, _)| *depth)
        .map(|(_, handle)| handle);
    containing.or_else(|| {
        windows.into_iter().find(|handle| {
            handle
                .read(cx)
                .is_ok_and(|workspace| workspace.folder.is_none())
        })
    })
}

/// `Folder` brings the window for the same folder to the front if one exists, and opens one
/// otherwise. `File` opens in a normal tab and brings to the front the window of the folder that
/// contains it (the deeper one when nested), else the window without a folder that was frontmost
/// last, else a new window without a folder. The file path must be a normalized absolute path.
pub fn open_target(target: Target, cx: &mut App) {
    let (path, position) = match target {
        Target::Folder(folder) => return open_folder(Some(folder), cx),
        Target::File { path, position } => (path, position),
    };
    let opened = window_for_file(&path, cx).filter(|handle| {
        handle
            .update(cx, |workspace, window, cx| {
                workspace.open_file(path.clone(), false, position, None, window, cx)
            })
            .is_ok()
    });
    match opened {
        Some(handle) => focus_window(handle, cx),
        None => {
            let file = FileToOpen { path, position };
            if let Some(file) = cx.default_global::<Opening>().wait_for_empty_window(file) {
                open_new_window(None, Some(file), cx);
            }
        }
    }
}

/// Opens in a normal tab in the frontmost window. When there is no window, opens the same way as
/// `open_target`. `path` must be a normalized absolute path.
pub fn open_file_in_front_window(path: PathBuf, cx: &mut App) {
    let opened = windows_front_to_back(cx).first().copied().filter(|handle| {
        handle
            .update(cx, |workspace, window, cx| {
                workspace.open_file(path.clone(), false, None, None, window, cx)
            })
            .is_ok()
    });
    match opened {
        Some(handle) => focus_window(handle, cx),
        None => open_target(
            Target::File {
                path,
                position: None,
            },
            cx,
        ),
    }
}

/// Opens the settings file in a Specula tab. Creates it with explanatory text when it does not
/// exist.
pub(crate) fn open_settings_file(cx: &mut App) {
    let Some(path) = ui::settings::config_file(cx).map(Path::to_path_buf) else {
        notice::show_notice(
            PromptLevel::Critical,
            dialogs(cx).cannot_open_settings,
            dialogs(cx).no_home_detail,
            cx,
        );
        return;
    };
    if let Err(error) = settings::ensure_file(&path, ui::settings::language(cx)) {
        let texts = dialogs(cx);
        notice::show_notice(
            PromptLevel::Critical,
            texts.cannot_create_settings,
            &(texts.cannot_create_settings_detail)(&path.display().to_string(), &error.to_string()),
            cx,
        );
        return;
    }
    ui::settings::start_watching(cx);
    let path = path.canonicalize().unwrap_or(path);
    open_file_in_front_window(path, cx);
}

fn reusable_empty_window(cx: &App) -> Option<WindowHandle<Workspace>> {
    cx.active_window()
        .and_then(|window| window.downcast::<Workspace>())
        .filter(|handle| {
            handle.read(cx).is_ok_and(|workspace| {
                workspace.folder.is_none() && !workspace.has_foreground_job(cx)
            })
        })
}

fn open_selected_folder(folder: PathBuf, cx: &mut App) {
    let already_open = find_window(&folder, cx).is_some()
        || cx.default_global::<Opening>().is_opening(Some(&folder));
    match reusable_empty_window(cx).filter(|_| !already_open) {
        Some(empty_window) => {
            let _ = empty_window.update(cx, |workspace, window, cx| {
                workspace.replace_with_folder(folder, window, cx)
            });
        }
        None => open_folder(Some(folder), cx),
    }
}

pub fn prompt_and_open_folder(cx: &mut App) {
    let selection = cx.prompt_for_paths(PathPromptOptions {
        files: false,
        directories: true,
        multiple: false,
        prompt: Some(dialogs(cx).open_folder_button.into()),
    });
    cx.spawn(async move |cx| {
        let folder = match selection.await {
            Ok(Ok(Some(paths))) => paths.into_iter().next(),
            Ok(Ok(None)) | Err(_) => None,
            Ok(Err(error)) => {
                log::error!("failed to open the folder picker dialog: {error}");
                None
            }
        };
        let Some(folder) = folder else { return };
        match folder.canonicalize() {
            Ok(folder) => cx.update(|cx| open_selected_folder(folder, cx)),
            Err(error) => log::error!("failed to open {}: {error}", folder.display()),
        }
    })
    .detach();
}

pub fn install_notice_window_opener(cx: &mut App) {
    notice::set_open_window_when_none(open_empty_window_if_none, cx);
}

pub fn open_empty_window_if_none(cx: &mut App) {
    if cx.windows().is_empty() && cx.default_global::<Opening>().is_empty() {
        open_folder(None, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(name: &str) -> FileToOpen {
        FileToOpen {
            path: PathBuf::from(name),
            position: None,
        }
    }

    fn paths(files: &[FileToOpen]) -> Vec<&Path> {
        files.iter().map(|file| file.path.as_path()).collect()
    }

    fn folder(name: &str) -> Option<PathBuf> {
        Some(PathBuf::from(name))
    }

    // Summary: Even when the window with a folder fails to open, the waiting file remains.
    #[test]
    fn failing_window_with_folder_keeps_waiting_files() {
        // Arrange: Start opening a window without a folder and a window with a folder, and make one
        // file wait.
        let mut opening = Opening::default();
        opening.start(None);
        opening.start(folder("/a"));
        assert!(opening.wait_for_empty_window(file("x")).is_none());

        // Act: Treat the window with a folder as failed to open.
        opening.fail(&folder("/a"));

        // Assert: The file remains, and is returned when the window without a folder finishes
        // opening.
        assert_eq!(paths(&opening.finish(&None)), [Path::new("x")]);
    }

    // Summary: While two windows without a folder are being opened, the waiting file remains even
    // if one of them fails to open.
    #[test]
    fn failing_one_of_two_empty_windows_keeps_waiting_files() {
        // Arrange: Start opening two windows without a folder, and make one file wait.
        let mut opening = Opening::default();
        opening.start(None);
        opening.start(None);
        assert!(opening.wait_for_empty_window(file("x")).is_none());

        // Act: Treat one of them as failed to open.
        opening.fail(&None);

        // Assert: The file remains, and is returned when the other finishes opening.
        assert_eq!(paths(&opening.finish(&None)), [Path::new("x")]);
    }

    // Summary: When the last window without a folder fails to open, the waiting file is dropped.
    #[test]
    fn failing_last_empty_window_drops_waiting_files() {
        // Arrange: Start opening a window without a folder, and make one file wait.
        let mut opening = Opening::default();
        opening.start(None);
        assert!(opening.wait_for_empty_window(file("x")).is_none());

        // Act: Treat that window as failed to open.
        opening.fail(&None);

        // Assert: The file is dropped, no window is being opened any more, and nothing is returned
        // even if it finishes opening later.
        assert!(opening.is_empty());
        assert!(opening.finish(&None).is_empty());
    }

    // Summary: When a window without a folder finishes opening, all the waiting files are returned.
    #[test]
    fn finishing_empty_window_returns_waiting_files() {
        // Arrange: Start opening a window without a folder, and make two files wait.
        let mut opening = Opening::default();
        opening.start(None);
        assert!(opening.wait_for_empty_window(file("x")).is_none());
        assert!(opening.wait_for_empty_window(file("y")).is_none());

        // Act: Treat the window as finished opening.
        let waiting = opening.finish(&None);

        // Assert: Both are returned in the order they were held, and no window is being opened any
        // more.
        assert_eq!(paths(&waiting), [Path::new("x"), Path::new("y")]);
        assert!(opening.is_empty());
    }

    // Summary: Even when a window with a folder finishes opening, the waiting file is not returned.
    #[test]
    fn finishing_window_with_folder_returns_nothing() {
        // Arrange: Start opening a window without a folder and a window with a folder, and make one
        // file wait.
        let mut opening = Opening::default();
        opening.start(None);
        opening.start(folder("/a"));
        assert!(opening.wait_for_empty_window(file("x")).is_none());

        // Act: Treat the window with a folder as finished opening.
        let waiting = opening.finish(&folder("/a"));

        // Assert: Nothing is returned, and the file keeps waiting for the window without a folder.
        assert!(waiting.is_empty());
        assert_eq!(paths(&opening.finish(&None)), [Path::new("x")]);
    }

    // Summary: When no window without a folder is being opened, the file is returned without being
    // held.
    #[test]
    fn file_is_not_kept_without_empty_window_opening() {
        // Arrange: Start opening only a window with a folder.
        let mut opening = Opening::default();
        opening.start(folder("/a"));

        // Act: Make a file wait.
        let result = opening.wait_for_empty_window(file("x"));

        // Assert: The file is returned as it is, and nothing is held.
        assert_eq!(result.unwrap().path, Path::new("x"));
        assert!(opening.finish(&None).is_empty());
    }

    // Summary: Windows missing from the front-to-back list are appended to its end, newest first.
    #[test]
    fn windows_missing_from_the_stack_follow_it_newest_first() {
        // Act & Assert: Windows in the list keep the list order, and the missing windows 1 and 4
        // are appended starting with the newer 4.
        assert_eq!(
            front_to_back(Some(vec![3, 2]), Some(3), &[1, 2, 3, 4]),
            [3, 2, 4, 1]
        );

        // Act & Assert: With no list, the remaining windows follow the frontmost window (if any),
        // newest first.
        assert_eq!(front_to_back(None, Some(2), &[1, 2, 3]), [2, 3, 1]);
        assert_eq!(front_to_back(None, None, &[1, 2, 3]), [3, 2, 1]);
    }
}

#[cfg(test)]
mod window_tests {
    use std::fs;

    use gpui::{AppContext, PromptLevel, TestAppContext};

    use crate::actions::OpenFolder;
    use crate::test_support::*;
    use ui::settings::settings_errors;
    use ui::test_support::{assert_eventually, follow_theme, install_settings};
    use workspace::{NewTab, Workspace};

    use super::*;

    // Summary: The same folder collects into one window, and different folders become separate
    // windows.
    #[gpui::test]
    fn same_folder_reuses_window(cx: &mut TestAppContext) {
        // Arrange: Prepare two folders.
        let _fixture = setup(cx);
        let (_dir_a, a) = folder("a");
        let (_dir_b, b) = folder("b");

        // Act: Open a twice.
        open(cx, Some(&a));
        open(cx, Some(&a));

        // Assert: There is one window.
        assert_eq!(window_count(cx), 1);

        // Act: Open b.
        open(cx, Some(&b));

        // Assert: There are two windows.
        assert_eq!(window_count(cx), 2);
    }

    // Summary: Closing a window removes it from the list, and the same folder can be opened again.
    #[gpui::test]
    fn closed_window_can_be_reopened(cx: &mut TestAppContext) {
        // Arrange: Open a folder.
        let fixture = setup(cx);
        let (_dir, path) = folder("a");
        open(cx, Some(&path));
        started(&fixture, 1);

        // Act: Close the window.
        close_first_window(cx);

        // Assert: No window remains.
        assert_eq!(window_count(cx), 0);

        // Act: Open the same folder again.
        open(cx, Some(&path));

        // Assert: One window opens, and a shell has been started up to the second one.
        assert_eq!(window_count(cx), 1);
        started(&fixture, 2);
    }

    // Summary: Choosing a folder through the open-folder action in a window without a folder
    // replaces that window.
    #[gpui::test]
    fn open_folder_replaces_empty_window(cx: &mut TestAppContext) {
        // Arrange: Open one window without a folder.
        let fixture = setup(cx);
        let (_dir, path) = folder("proj");
        open(cx, None);
        let (old_pid, _) = started(&fixture, 1).remove(0);
        activate_first_window(cx);
        let window = cx.windows()[0];

        // Act: Send the open-folder action, and choose `path` in the dialog.
        cx.dispatch_action(window, OpenFolder);
        assert!(cx.did_prompt_for_paths());
        cx.simulate_path_prompt_response(|options| {
            assert!(options.directories && !options.files);
            Some(vec![path.clone()])
        });
        cx.run_until_parked();

        // Assert: There is still one window, it has that folder, and a shell starts there.
        assert_eq!(folders(cx), [Some(path.clone())]);
        assert!(started(&fixture, 2).iter().any(|(_, cwd)| *cwd == path));
        assert!(wait_until_dead(&old_pid));
    }

    // Summary: Opening the same folder twice in the same tick still gives one window.
    #[gpui::test]
    fn same_folder_opened_twice_in_one_tick_makes_one_window(cx: &mut TestAppContext) {
        // Arrange: Prepare a folder.
        let _fixture = setup(cx);
        let (_dir, path) = folder("a");

        // Act: Call `open_folder` twice in a row, then wait for the window to open.
        cx.update(|cx| {
            open_folder(Some(path.clone()), cx);
            open_folder(Some(path.clone()), cx);
        });
        cx.run_until_parked();

        // Assert: There is one window.
        assert_eq!(window_count(cx), 1);
    }

    // Summary: Choosing a folder through the open-folder action in a window with a folder keeps
    // that window and opens a new one.
    #[gpui::test]
    fn open_folder_keeps_window_with_folder(cx: &mut TestAppContext) {
        // Arrange: Open a window for folder a.
        let _fixture = setup(cx);
        let (_dir_a, a) = folder("a");
        let (_dir_b, b) = folder("b");
        open(cx, Some(&a));
        activate_first_window(cx);
        let window = cx.windows()[0];

        // Act: Send the open-folder action, and choose b in the dialog.
        cx.dispatch_action(window, OpenFolder);
        cx.simulate_path_prompt_response(|_| Some(vec![b.clone()]));
        cx.run_until_parked();

        // Assert: There are two windows, for a and b.
        let mut opened = folders(cx);
        opened.sort();
        let mut expected = [Some(a), Some(b)];
        expected.sort();
        assert_eq!(opened, expected);
    }

    // Summary: Even when the Dock reopen arrives twice in the same tick with no window, only one
    // window opens.
    #[gpui::test]
    fn reopen_twice_in_one_tick_makes_one_window(cx: &mut TestAppContext) {
        // Arrange: With no window, install only the settings.
        let _fixture = setup(cx);

        // Act: Call the Dock reopen handler twice in a row.
        cx.update(|cx| {
            open_empty_window_if_none(cx);
            open_empty_window_if_none(cx);
        });
        cx.run_until_parked();

        // Assert: One window without a folder opens.
        assert_eq!(folders(cx), [None]);
    }

    // Summary: When the shell for the replacement cannot be started, the old terminal and folder
    // are kept.
    #[gpui::test]
    fn failed_replacement_keeps_old_terminal(cx: &mut TestAppContext) {
        // Arrange: Open a window without a folder, and prepare a folder that cannot be entered.
        let fixture = setup(cx);
        open(cx, None);
        let (old_pid, _) = started(&fixture, 1).remove(0);
        activate_first_window(cx);
        let window = cx.windows()[0];
        let (_locked_dir, locked) = locked_folder();

        // Act: Choose the folder that cannot be entered through the open-folder action.
        cx.dispatch_action(window, OpenFolder);
        cx.simulate_path_prompt_response(|_| Some(vec![locked.clone()]));
        cx.run_until_parked();

        // Assert: The window stays one without a folder, and the old shell keeps running.
        assert_eq!(folders(cx), [None]);
        assert!(is_alive(&old_pid));
    }

    // Summary: A notice raised when no window exists is shown after a window is opened.
    #[gpui::test]
    fn notice_without_a_window_opens_one_and_shows_it(cx: &mut TestAppContext) {
        // Arrange: Make a state with no window.
        let _fixture = setup(cx);
        assert_eq!(window_count(cx), 0);

        // Act: Show a notice.
        cx.update(|cx| notice::show_notice(PromptLevel::Info, "題", "詳細", cx));
        cx.run_until_parked();

        // Assert: One window opens, and the notice dialog is shown.
        assert_eq!(window_count(cx), 1);
        assert!(cx.has_pending_prompt());
    }

    // Summary: When several windows have a folder that contains the file, it opens in a normal tab
    // in the deeper one, and that window and tab come to the front.
    #[gpui::test]
    fn file_opens_in_deepest_window_containing_it(cx: &mut TestAppContext) {
        // Arrange: Open two windows for nested folders, the deeper one first.
        let _fixture = setup(cx);
        let (_dir, outer) = folder("outer");
        let inner = outer.join("inner");
        fs::create_dir(&inner).unwrap();
        let inner = inner.canonicalize().unwrap();
        let file = inner.join("x.txt");
        fs::write(&file, "x\n").unwrap();
        open_active_window(cx, Some(&inner));
        open(cx, Some(&outer));
        let (inner_window, outer_window) = (
            window_with_folder(cx, Some(&inner)),
            window_with_folder(cx, Some(&outer)),
        );
        activate_window(cx, outer_window);

        // Act: Open a file under the inner folder.
        open_target_now(cx, file_target(&file, None, None));
        wait_for_window_files_loaded(cx, inner_window);

        // Assert: It opens in a normal tab in the inner window and not in the outer one, and the
        // inner window is at the front with focus on the tab.
        assert_eq!(
            all_file_tabs(cx, inner_window),
            [("x.txt".to_owned(), false)]
        );
        assert_eq!(all_file_tabs(cx, outer_window), []);
        assert_eq!(window_count(cx), 2);
        assert!(active_window_is(cx, inner_window));
        assert!(file_has_focus(cx, inner_window));

        // Assert: Because the window has a folder, no tab is watched.
        assert!(in_window(cx, inner_window, |workspace, _, _| {
            no_tab_is_watched(workspace)
        }));
    }

    // Summary: When only the outer window has a containing folder, it opens in the outer window.
    #[gpui::test]
    fn file_opens_in_outer_window_when_inner_one_is_absent(cx: &mut TestAppContext) {
        // Arrange: Open only the window for the outer folder.
        let _fixture = setup(cx);
        let (_dir, outer) = folder("outer");
        fs::create_dir(outer.join("inner")).unwrap();
        let file = outer.join("inner").join("x.txt");
        fs::write(&file, "x\n").unwrap();
        open_active_window(cx, Some(&outer));
        let outer_window = window_with_folder(cx, Some(&outer));

        // Act: Open a file in a folder below it.
        open_target_now(cx, file_target(&file, None, None));

        // Assert: It opens in the outer window, and the number of windows does not increase.
        assert_eq!(
            all_file_tabs(cx, outer_window),
            [("x.txt".to_owned(), false)]
        );
        assert_eq!(window_count(cx), 1);
    }

    // Summary: When no window has a containing folder, it opens in whichever window without a
    // folder was most recently at the front.
    #[gpui::test]
    fn file_opens_in_last_active_empty_window_when_no_folder_contains_it(cx: &mut TestAppContext) {
        // Arrange: Open a window for another folder and two windows without a folder.
        let _fixture = setup(cx);
        let (_dir, other) = folder("other");
        let (_file_dir, elsewhere) = folder("elsewhere");
        let file = elsewhere.join("x.txt");
        fs::write(&file, "x\n").unwrap();
        open_active_window(cx, Some(&other));
        open(cx, None);
        open(cx, None);
        let other_window = window_with_folder(cx, Some(&other));
        let empty_windows: Vec<_> = cx.update(|cx| {
            cx.windows()
                .into_iter()
                .filter_map(|window| window.downcast::<Workspace>())
                .filter(|handle| handle.read(cx).unwrap().folder.is_none())
                .collect()
        });
        assert_eq!(empty_windows.len(), 2);

        for empty in [empty_windows[0], empty_windows[1]] {
            // Act: Bring that window without a folder to the front, and open the file.
            activate_window(cx, empty);
            open_target_now(cx, file_target(&file, None, None));

            // Assert: It opens in a normal tab in the window that was at the front, and not in the
            // window with a folder.
            assert_eq!(all_file_tabs(cx, empty), [("x.txt".to_owned(), false)]);
            assert_eq!(all_file_tabs(cx, other_window), []);
            assert!(active_window_is(cx, empty));

            // Assert: It does not open in the other window without a folder either.
            let other_empty = empty_windows
                .iter()
                .find(|handle| **handle != empty)
                .unwrap();
            assert_eq!(all_file_tabs(cx, *other_empty), []);

            // Act: Close the file tab for the next round.
            in_window(cx, empty, close_first_file_tab);
        }

        // Assert: The number of windows has not increased.
        assert_eq!(window_count(cx), 3);
    }

    // Summary: When there is neither a window with a containing folder nor a window without a
    // folder, a new window without a folder is opened and the file opens there.
    #[gpui::test]
    fn file_opens_in_new_empty_window_when_there_is_none(cx: &mut TestAppContext) {
        // Arrange: Open only a window for another folder.
        let _fixture = setup(cx);
        let (_dir, other) = folder("other");
        let (_file_dir, elsewhere) = folder("elsewhere");
        let file = elsewhere.join("x.txt");
        fs::write(&file, "x\n").unwrap();
        open_active_window(cx, Some(&other));

        // Act: Open a file from another location.
        open_target_now(cx, file_target(&file, None, None));

        // Assert: One window without a folder is added and the file opens there in a normal tab. It
        // does not open in the other-folder window, and the new window is at the front with focus
        // on the tab.
        assert_eq!(window_count(cx), 2);
        let new_window = window_with_folder(cx, None);
        wait_for_window_files_loaded(cx, new_window);
        assert_eq!(all_file_tabs(cx, new_window), [("x.txt".to_owned(), false)]);
        let other_window = window_with_folder(cx, Some(&other));
        assert_eq!(all_file_tabs(cx, other_window), []);
        assert!(active_window_is(cx, new_window));
        assert!(file_has_focus(cx, new_window));
    }

    // Summary: When another file arrives while a window without a folder is being opened, no window
    // is added and both become tabs of that window.
    #[gpui::test]
    fn files_arriving_while_an_empty_window_opens_share_that_window(cx: &mut TestAppContext) {
        // Arrange: Open only a window for another folder, and prepare two files outside the folder.
        let _fixture = setup(cx);
        let (_dir, other) = folder("other");
        let (_file_dir, elsewhere) = folder("elsewhere");
        let (a, b) = (elsewhere.join("a.txt"), elsewhere.join("b.txt"));
        fs::write(&a, "a\n").unwrap();
        fs::write(&b, "b\n").unwrap();
        open_active_window(cx, Some(&other));

        // Act: Open the two files back to back, without a pause.
        cx.update(|cx| {
            open_target(file_target(&a, None, None), cx);
            open_target(file_target(&b, Some(1), None), cx);
        });
        cx.run_until_parked();

        // Assert: There is one window without a folder, it has both tabs, and the later file is at
        // the front.
        assert_eq!(window_count(cx), 2);
        let empty = window_with_folder(cx, None);
        wait_for_window_files_loaded(cx, empty);
        assert_eq!(
            all_file_tabs(cx, empty),
            [("a.txt".to_owned(), false), ("b.txt".to_owned(), false)]
        );
        assert_eq!(
            active_file_view(cx, empty).read_with(cx, |view, _| view.path().to_path_buf()),
            b
        );
        assert!(active_window_is(cx, empty));
    }

    // Summary: The settings file is created with the explanation in the language of the settings.
    #[gpui::test]
    fn open_settings_writes_the_template_in_the_language(cx: &mut TestAppContext) {
        // Arrange: Open a window with a home that has no settings file, in Japanese.
        let _fixture = setup(cx);
        let (_home, config) = install_settings(cx, None);
        open_active_window(cx, None);
        cx.update(|cx| ui::test_support::use_language(cx, ui::settings::Language::Ja));

        // Act: Open the settings file.
        cx.update(open_settings_file);

        // Assert: The file starts with the Japanese explanation and explains the language.
        let text = fs::read_to_string(&config).unwrap();
        assert!(text.starts_with("# Specula の設定。"), "{text}");
        assert!(text.contains("# 言語。"), "{text}");
    }

    // Summary: The dialog for a settings file that cannot be created follows the language.
    #[gpui::test]
    fn settings_file_failure_dialog_follows_the_language(cx: &mut TestAppContext) {
        // Arrange: Put a regular file where the folder of the settings file should be.
        let _fixture = setup(cx);
        let (_home, config) = install_settings(cx, None);
        let folder = config.parent().unwrap();
        fs::create_dir_all(folder.parent().unwrap()).unwrap();
        fs::write(folder, "x").unwrap();
        open_active_window(cx, None);

        // Act: Open the settings file in English.
        cx.update(open_settings_file);

        // Assert: The dialog is English.
        let (message, _) = cx.pending_prompt().unwrap();
        assert_eq!(message, "The settings file can't be created");
        cx.simulate_prompt_answer("Close");
        cx.run_until_parked();

        // Act: Open it again in Japanese.
        cx.update(|cx| ui::test_support::use_language(cx, ui::settings::Language::Ja));
        cx.update(open_settings_file);

        // Assert: The dialog is Japanese.
        let (message, _) = cx.pending_prompt().unwrap();
        assert_eq!(message, "設定ファイルを作れません");
        cx.simulate_prompt_answer("閉じる");
        cx.run_until_parked();
    }

    // Summary: ⌘, creates the settings file with explanatory text and opens it in a tab when it
    // does not exist, and opens it without changing the content when it does.
    #[gpui::test]
    fn open_settings_creates_a_missing_file_and_keeps_an_existing_one(cx: &mut TestAppContext) {
        // Arrange: Open a window with a home that has no settings file.
        let _fixture = setup(cx);
        let (_home, config) = install_settings(cx, None);
        open_active_window(cx, None);
        assert!(!config.exists());

        // Act: Press ⌘,.
        let window = cx.windows()[0];
        cx.simulate_keystrokes(window, "cmd-,");

        // Assert: A file with explanatory text is created and opens in a tab.
        assert_eventually(cx, "the condition was not met", |cx| {
            all_file_titles(cx) == ["config.toml"]
        });
        assert_eq!(
            fs::read_to_string(&config).unwrap(),
            "# Settings for Specula. Changes take effect as soon as you save.\n# Settings and their default values:\n\n# Theme: \"dusk\" or \"dawn\".\n# theme = \"dusk\"\n\n# Language: \"en\" (English) or \"ja\" (Japanese).\n# language = \"en\"\n\n# Automatic update check: true or false. When false, Specula does not check for a newer release\n# by itself. The menu item \"Check for Updates…\" still works.\n# auto_update = true\n\n# Restore the previous windows, splits and terminal directories on launch: true or false. When\n# false, Specula neither reads nor writes the saved session and starts with one window.\n# restore_session = true\n"
        );

        // Arrange: Rewrite the content, and open another window.
        let edited = "# 手で書いた\ntheme = \"dusk\"\n";
        fs::write(&config, edited).unwrap();
        open_active_window(cx, None);

        // Act: Press ⌘, again.
        let window = cx.windows()[0];
        cx.simulate_keystrokes(window, "cmd-,");

        // Assert: The content stays as rewritten, and it is open in a tab of some window.
        assert_eventually(cx, "the condition was not met", |cx| {
            (0..cx.windows().len()).any(|index| {
                let handle = cx.windows()[index].downcast::<Workspace>().unwrap();
                cx.update(|cx| {
                    handle
                        .read(cx)
                        .unwrap()
                        .file_titles(cx)
                        .iter()
                        .any(|title| title == "config.toml")
                })
            })
        });
        assert_eq!(fs::read_to_string(&config).unwrap(), edited);
    }

    // Summary: An error written before the watch started is also read by the Open Settings menu
    // item, and later rewrites are reflected too.
    #[gpui::test]
    fn open_settings_reads_what_was_written_before_watching(cx: &mut TestAppContext) {
        // Arrange: Install with a home that has no settings directory, open a window, then create
        // the directory and write settings that have an error.
        let _fixture = setup(cx);
        let (_home, config) = install_settings(cx, None);
        open_active_window(cx, None);
        assert_eq!(cx.update(|cx| settings_errors(cx).len()), 0);
        fs::create_dir_all(config.parent().unwrap()).unwrap();
        fs::write(&config, "colour = \"x\"\n").unwrap();

        // Act: Open the settings.
        cx.update(open_settings_file);

        // Assert: One error is read.
        assert_eq!(cx.update(|cx| settings_errors(cx).len()), 1);

        // Act: Fix the settings and save.
        fs::write(&config, "theme = \"dusk\"\n").unwrap();

        // Assert: The error disappears.
        assert_eventually(cx, "the condition was not met", |cx| {
            cx.update(|cx| settings_errors(cx).is_empty())
        });
    }

    // Summary: When a file opened by its real path is opened through the Open Settings menu item
    // with a home reached via a symbolic link, no tab is added.
    #[gpui::test]
    fn open_settings_uses_the_canonical_path(cx: &mut TestAppContext) {
        // Arrange: Open the settings file in the real-path home as a tab, and install the symbolic
        // link to that home as the home.
        let _fixture = setup(cx);
        let real = tempfile::tempdir().unwrap();
        let real_path = real.path().canonicalize().unwrap();
        let config = config_in(&real_path);
        fs::create_dir_all(config.parent().unwrap()).unwrap();
        fs::write(&config, "# 手で書いた\n").unwrap();
        let links = tempfile::tempdir().unwrap();
        let link = links.path().join("home");
        std::os::unix::fs::symlink(&real_path, &link).unwrap();
        cx.update(|cx| {
            ui::test_support::install_in_home(cx, &link);
            follow_theme(cx);
        });
        open_active_window(cx, None);
        with_workspace(cx, |workspace, window, cx| {
            workspace.open_file(config.clone(), false, None, None, window, cx)
        });
        wait_for_files_loaded(cx);
        assert_eq!(all_file_titles(cx), ["config.toml"]);

        // Act: Press ⌘,.
        let window = cx.windows()[0];
        cx.simulate_keystrokes(window, "cmd-,");

        // Assert: There is still one tab.
        assert_eq!(all_file_titles(cx), ["config.toml"]);
    }

    // Summary: ⌘, opens the settings file tab only in the frontmost window.
    #[gpui::test]
    fn open_settings_opens_in_the_front_window_only(cx: &mut TestAppContext) {
        // Arrange: Open two windows with a home that has a settings file, and bring the second to
        // the front.
        let _fixture = setup(cx);
        let (_home, config) = install_settings(cx, Some("# 手で書いた\n"));
        open(cx, None);
        open(cx, None);
        let second = cx.windows()[1];
        cx.update_window(second, |_, window, _| window.activate_window())
            .unwrap();
        assert!(config.exists());

        // Act: Press ⌘, in the second window.
        cx.simulate_keystrokes(second, "cmd-,");

        // Assert: The tab appears only in the second window.
        assert_eventually(cx, "the condition was not met", |cx| {
            titles_in(cx, 1) == ["config.toml"]
        });
        assert_eq!(titles_in(cx, 0), Vec::<String>::new());
    }

    // Summary: When the frontmost is a window for a folder that does not contain the settings file,
    // ⌘, opens the tab only in that window.
    #[gpui::test]
    fn open_settings_opens_in_the_front_folder_window_not_the_empty_one(cx: &mut TestAppContext) {
        // Arrange: With a home that has a settings file, open a window with a folder after a window
        // without a folder, and bring the former to the front.
        let _fixture = setup(cx);
        let (_home, config) = install_settings(cx, Some("# 手で書いた\n"));
        let (_dir, project) = folder("project");
        open(cx, None);
        open(cx, Some(&project));
        let front = cx.windows()[1];
        cx.update_window(front, |_, window, _| window.activate_window())
            .unwrap();
        assert_eq!(folders(cx), [None, Some(project.clone())]);
        assert!(config.exists());
        assert!(!config.starts_with(&project));

        // Act: Press ⌘, in the window with the folder.
        cx.simulate_keystrokes(front, "cmd-,");

        // Assert: The tab appears only in the window with the folder, and not in the window without
        // a folder.
        assert_eventually(cx, "the condition was not met", |cx| {
            titles_in(cx, 1) == ["config.toml"]
        });
        assert_eq!(titles_in(cx, 0), Vec::<String>::new());
    }

    // Summary: A window without a folder that has tabs with foreground processes is not replaced
    // when a folder is chosen; the folder opens in a new window.
    #[gpui::test]
    fn open_folder_keeps_empty_window_with_foreground_job(cx: &mut TestAppContext) {
        // Arrange: In a window without a folder, open two tabs where sleep runs in the foreground.
        let fixture = setup_with_script(cx, JOB_SCRIPT);
        let (_dir, path) = folder("proj");
        open_active_window(cx, None);
        dispatch(cx, NewTab);
        let shells = started(&fixture, 2);
        wait_for_foreground_job(cx, true);
        let window = cx.windows()[0];

        // Act: Send the open-folder action, and choose `path` in the dialog.
        cx.dispatch_action(window, OpenFolder);
        cx.simulate_path_prompt_response(|_| Some(vec![path.clone()]));
        cx.run_until_parked();

        // Assert: There are two windows, and the tabs and shells of the original window remain.
        assert_eq!(window_count(cx), 2);
        assert!(folders(cx).contains(&None));
        assert!(shells.iter().all(|(pid, _)| is_alive(pid)));
    }

    // Summary: Only a window with a folder shows the sidebar.
    #[gpui::test]
    fn sidebar_appears_only_for_window_with_folder(cx: &mut TestAppContext) {
        // Arrange: Prepare a folder with two files and a directory directly under it.
        let _fixture = setup(cx);
        let (_dir, path) = project_with_entries();

        // Act & Assert: A window without a folder has no sidebar.
        open(cx, None);
        assert!(!has_sidebar(cx));

        // Act: Replace that window through the open-folder action.
        activate_first_window(cx);
        let window = cx.windows()[0];
        cx.dispatch_action(window, OpenFolder);
        cx.simulate_path_prompt_response(|_| Some(vec![path.clone()]));
        cx.run_until_parked();

        // Assert: The sidebar shows the direct children, directories first.
        assert!(has_sidebar(cx));
        assert_tree_rows(cx, &["sub/", "a.txt", "b.txt"]);

        // Act: Open another one that has a folder from the start.
        let (_other_dir, other) = project_with_entries();
        open(cx, Some(&other));

        // Assert: This window has a sidebar too.
        let handles: Vec<_> = cx
            .windows()
            .into_iter()
            .filter_map(|window| window.downcast::<Workspace>())
            .collect();
        assert_eq!(handles.len(), 2);
        for handle in handles {
            let has = cx
                .update(|cx| handle.update(cx, |workspace, _, _| window_has_sidebar(workspace)))
                .unwrap();
            assert!(has);
        }
    }

    // Summary: A window that reopens a folder watches the new folder, and a window without a folder
    // does not watch.
    #[gpui::test]
    fn watching_follows_the_window_folder(cx: &mut TestAppContext) {
        // Arrange: Open a window without a folder.
        let _fixture = setup(cx);
        open_active_window(cx, None);

        // Assert: It has no watch.
        assert!(!has_folder_watch(cx));

        // Act: Choose a folder in the dialog, and replace the window.
        let (_dir, path) = folder("proj");
        let window = cx.windows()[0];
        cx.dispatch_action(window, OpenFolder);
        cx.simulate_path_prompt_response(|_| Some(vec![path.clone()]));
        cx.run_until_parked();
        assert_tree_rows(cx, &[]);

        // Assert: It has a watch, and a file created in that folder appears in a row.
        assert!(has_folder_watch(cx));
        fs::write(path.join("new.txt"), "x").unwrap();
        assert_tree_rows(cx, &["new.txt"]);
    }

    fn titles_in(cx: &mut TestAppContext, window: usize) -> Vec<String> {
        let handle = cx.windows()[window].downcast::<Workspace>().unwrap();
        cx.update(|cx| handle.read(cx).unwrap().file_titles(cx))
    }

    fn config_in(home: &Path) -> PathBuf {
        home.join(".config/specula/config.toml")
    }
}

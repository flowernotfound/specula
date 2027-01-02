use std::path::{Path, PathBuf};

use gpui::{AsyncApp, Context, Entity, Global, Task, WeakEntity};
use watch::{Changes, Watcher};

use file_view::FileView;
use image_view::ImageView;

use super::Workspace;
use super::tabs::Tab;

fn start_watcher(
    root: &Path,
    recursive: bool,
) -> Option<(Watcher, async_channel::Receiver<Changes>)> {
    let (sender, receiver) = async_channel::unbounded();
    match Watcher::new(root, recursive, move |changes| {
        sender.send_blocking(changes).ok();
    }) {
        Ok(watcher) => Some((watcher, receiver)),
        Err(error) => {
            log::warn!("cannot watch {}: {error}", root.display());
            None
        }
    }
}

pub(super) struct Watch {
    _watcher: Watcher,
    _receiver: Task<()>,
}

#[cfg(test)]
thread_local! {
    static LIVE_WATCHES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
impl Drop for Watch {
    fn drop(&mut self) {
        LIVE_WATCHES.with(|live| live.set(live.get() - 1));
    }
}

/// Passes the path of the watched file and the batch of changes that arrived.
pub(super) struct OnFileWatchBatch(pub(super) fn(&Path, &Changes));

impl Global for OnFileWatchBatch {}

impl Watch {
    /// Watches `root` and calls `on_changes` each time a batch of changes arrives. Stops when
    /// `on_changes` returns false. Returns `None` if watching could not be started.
    fn start(
        root: &Path,
        recursive: bool,
        cx: &mut Context<Workspace>,
        mut on_changes: impl FnMut(Changes, &WeakEntity<Workspace>, &mut AsyncApp) -> bool + 'static,
    ) -> Option<Watch> {
        let (watcher, receiver) = start_watcher(root, recursive)?;
        let task = cx.spawn(async move |this, cx| {
            while let Ok(changes) = receiver.recv().await {
                if !on_changes(changes, &this, cx) {
                    return;
                }
            }
        });
        #[cfg(test)]
        LIVE_WATCHES.with(|live| live.set(live.get() + 1));
        Some(Watch {
            _watcher: watcher,
            _receiver: task,
        })
    }

    pub(super) fn folder(folder: &Path, cx: &mut Context<Workspace>) -> Option<Watch> {
        Watch::start(folder, true, cx, |changes, this, cx| {
            this.update(cx, |workspace, cx| workspace.apply_changes(changes, cx))
                .is_ok()
        })
    }

    /// Watches the parent directory of `file` and reloads when `file` changes. Returns `None` if
    /// there is no parent directory.
    pub(super) fn file(file: &Entity<FileView>, cx: &mut Context<Workspace>) -> Option<Watch> {
        let path = file.read(cx).path().to_path_buf();
        let file = file.downgrade();
        Watch::single(path, cx, move |cx| {
            file.update(cx, |file, cx| file.reload(cx)).is_ok()
        })
    }

    pub(super) fn image(image: &Entity<ImageView>, cx: &mut Context<Workspace>) -> Option<Watch> {
        let path = image.read(cx).path().to_path_buf();
        let image = image.downgrade();
        Watch::single(path, cx, move |cx| {
            image.update(cx, |image, cx| image.reload(cx)).is_ok()
        })
    }

    /// Calls `reload` when the file at `path` changes. Stops when `reload` returns false.
    fn single(
        path: PathBuf,
        cx: &mut Context<Workspace>,
        mut reload: impl FnMut(&mut AsyncApp) -> bool + 'static,
    ) -> Option<Watch> {
        let parent = path.parent()?.to_path_buf();
        Watch::start(&parent, false, cx, move |changes, _, cx| {
            if let Some(observe) = cx.try_read_global(|observe: &OnFileWatchBatch, _| observe.0) {
                observe(&path, &changes);
            }
            let affected = match &changes {
                Changes::Rescan => true,
                Changes::Paths(paths) => paths.contains(&path),
            };
            !affected || reload(cx)
        })
    }
}

pub(super) fn watched_by_folder(folder: Option<&Path>, watch: Option<&Watch>, path: &Path) -> bool {
    match (folder, watch) {
        (Some(folder), Some(_)) => {
            path.starts_with(folder) && !project::is_hidden_path(folder, path)
        }
        _ => false,
    }
}

impl Workspace {
    pub(super) fn folder_watch_covers(&self, path: &Path) -> bool {
        watched_by_folder(self.folder.as_deref(), self.folder_watch.as_ref(), path)
    }

    pub(super) fn apply_changes(&mut self, changes: Changes, cx: &mut Context<Self>) {
        let (Some(folder), Some(sidebar)) = (&self.folder, &self.sidebar) else {
            return;
        };
        let files: Vec<Entity<FileView>> = self
            .panes
            .values()
            .flat_map(|pane| &pane.tabs)
            .filter_map(Tab::file)
            .cloned()
            .collect();
        let images: Vec<Entity<ImageView>> = self
            .panes
            .values()
            .flat_map(|pane| &pane.tabs)
            .filter_map(Tab::image)
            .cloned()
            .collect();
        match changes {
            Changes::Paths(mut paths) => {
                sidebar.tree.update(cx, |tree, cx| tree.refresh(&paths, cx));
                paths.retain(|path| !project::is_hidden_path(folder, path));
                self.file_list.stale |= !paths.is_empty();
                for file in files {
                    if paths
                        .iter()
                        .any(|path| file.read(cx).path().starts_with(path))
                    {
                        file.update(cx, |file, cx| file.reload(cx));
                    }
                }
                for image in images {
                    if paths
                        .iter()
                        .any(|path| image.read(cx).path().starts_with(path))
                    {
                        image.update(cx, |image, cx| image.reload(cx));
                    }
                }
            }
            Changes::Rescan => {
                self.file_list.stale = true;
                sidebar.tree.update(cx, |tree, cx| tree.refresh_all(cx));
                for file in files {
                    file.update(cx, |file, cx| file.reload(cx));
                }
                for image in images {
                    image.update(cx, |image, cx| image.reload(cx));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use gpui::TestAppContext;
    use watch::Changes;

    use sidebar::file_tree::GitCommand;
    use sidebar::git_test_support::TestRepo;
    use ui::test_support::{assert_eventually, is_drawn_in_first_window};
    use ui::theme::{Color, Theme};

    use super::super::tabs::Tab;
    use super::super::test_support::*;
    use super::super::*;
    use super::LIVE_WATCHES;

    fn file_text(cx: &mut TestAppContext, name: &str) -> Option<String> {
        with_workspace(cx, |workspace, _, cx| {
            workspace
                .panes
                .values()
                .flat_map(|pane| &pane.tabs)
                .filter_map(Tab::file)
                .find(|file| file.read(cx).path().ends_with(name))
                .and_then(|file| file.read(cx).text())
        })
    }

    // Summary: With the real watcher, creating, deleting, or renaming a file in the folder changes
    // the tree rows.
    #[gpui::test]
    fn tree_follows_real_file_changes(cx: &mut TestAppContext) {
        // Arrange: Open a folder.
        let _fixture = open_viewer_window(cx);
        let path = with_workspace(cx, |workspace, _, _| workspace.folder.clone().unwrap());

        // Act: Create a file.
        fs::write(path.join("d.txt"), "delta\n").unwrap();

        // Assert: A row appears.
        assert_tree_rows(cx, &["sub/", "a.txt", "b.txt", "c.txt", "d.txt"]);

        // Act: Rename it, then delete it.
        fs::rename(path.join("a.txt"), path.join("z.txt")).unwrap();
        fs::remove_file(path.join("c.txt")).unwrap();

        // Assert: The row changes.
        assert_tree_rows(cx, &["sub/", "b.txt", "d.txt", "z.txt"]);
    }

    // Summary: With the real watcher, rewriting an open file shows in the tab contents, deleting it
    // adds the deleted suffix, and recreating it removes that.
    #[gpui::test]
    fn open_file_follows_real_changes_and_deletion(cx: &mut TestAppContext) {
        // Arrange: Open `a.txt` in a regular tab.
        let _fixture = open_viewer_window(cx);
        let path = with_workspace(cx, |workspace, _, _| workspace.folder.clone().unwrap());
        open_pinned(cx, "a.txt");
        wait_for_files_loaded(cx);

        // Act: Rewrite it.
        fs::write(path.join("a.txt"), "rewritten\n").unwrap();

        // Assert: The contents are updated.
        assert_eventually(cx, "the condition was not met", |cx| {
            file_text(cx, "a.txt").as_deref() == Some("rewritten\n")
        });

        // Act: Delete it.
        fs::remove_file(path.join("a.txt")).unwrap();

        // Assert: The contents remain and the title gets a mark.
        assert_eventually(cx, "the condition was not met", |cx| {
            all_file_titles(cx) == ["a.txt (Deleted)"]
        });
        assert_eq!(file_text(cx, "a.txt").as_deref(), Some("rewritten\n"));

        // Act: Recreate it.
        fs::write(path.join("a.txt"), "again\n").unwrap();

        // Assert: The mark is removed and the contents are the new ones.
        assert_eventually(cx, "the condition was not met", |cx| {
            all_file_titles(cx) == ["a.txt"] && file_text(cx, "a.txt").as_deref() == Some("again\n")
        });
    }

    // Summary: Only the tabs of files at the given paths are reloaded.
    #[gpui::test]
    fn changed_paths_reload_only_the_matching_file_tabs(cx: &mut TestAppContext) {
        // Arrange: Open two files, stop the watcher, and rewrite both.
        let _fixture = open_viewer_window(cx);
        let path = with_workspace(cx, |workspace, _, _| workspace.folder.clone().unwrap());
        open_pinned(cx, "a.txt");
        open_pinned(cx, "b.txt");
        wait_for_files_loaded(cx);
        stop_watching(cx);
        fs::write(path.join("a.txt"), "new a\n").unwrap();
        fs::write(path.join("b.txt"), "new b\n").unwrap();

        // Act: Pass only the change for `a.txt`.
        apply(cx, Changes::Paths(vec![path.join("a.txt")]));

        // Assert: Only `a.txt` is updated.
        assert_eventually(cx, "the condition was not met", |cx| {
            file_text(cx, "a.txt").as_deref() == Some("new a\n")
        });
        cx.run_until_parked();
        assert_eq!(
            file_text(cx, "b.txt").as_deref(),
            Some("bravo one\nbravo two\n")
        );
    }

    // Summary: Even when only the path of a directory itself is passed, the tabs of files under it
    // are reloaded.
    #[gpui::test]
    fn changed_directory_path_reloads_file_tabs_below_it(cx: &mut TestAppContext) {
        // Arrange: Open `sub/x.txt`, stop the watcher, and rename `sub`.
        let _fixture = open_viewer_window(cx);
        let path = with_workspace(cx, |workspace, _, _| workspace.folder.clone().unwrap());
        fs::write(path.join("sub/x.txt"), "x\n").unwrap();
        let sub = row_of(cx, "sub/");
        click_tree_row(cx, sub);
        assert_tree_rows(cx, &["sub/", "  x.txt", "a.txt", "b.txt", "c.txt"]);
        open_pinned(cx, "  x.txt");
        wait_for_files_loaded(cx);
        stop_watching(cx);
        fs::rename(path.join("sub"), path.join("moved")).unwrap();

        // Act: Pass only the path of `sub`.
        apply(cx, Changes::Paths(vec![path.join("sub")]));

        // Assert: The `x.txt` tab gets the deleted suffix.
        assert_eventually(cx, "the condition was not met", |cx| {
            all_file_titles(cx) == ["x.txt (Deleted)"]
        });
    }

    // Summary: On a dropped-events notice (`Rescan`), everything in the tree and the tabs of all
    // open files are reloaded.
    #[gpui::test]
    fn rescan_reloads_tree_and_every_file_tab(cx: &mut TestAppContext) {
        // Arrange: Open two files, expand `sub/`, and stop the watcher.
        let _fixture = open_viewer_window(cx);
        let path = with_workspace(cx, |workspace, _, _| workspace.folder.clone().unwrap());
        fs::write(path.join("sub/in.txt"), "x").unwrap();
        open_pinned(cx, "a.txt");
        open_pinned(cx, "b.txt");
        wait_for_files_loaded(cx);
        let sub = row_of(cx, "sub/");
        click_tree_row(cx, sub);
        assert_tree_rows(cx, &["sub/", "  in.txt", "a.txt", "b.txt", "c.txt"]);
        stop_watching(cx);

        // Act: Change the two files and the contents of the root and `sub/` without any
        // notification, then pass `Rescan`.
        fs::write(path.join("a.txt"), "new a\n").unwrap();
        fs::write(path.join("b.txt"), "new b\n").unwrap();
        fs::write(path.join("top.txt"), "x").unwrap();
        fs::write(path.join("sub/deep.txt"), "x").unwrap();
        apply(cx, Changes::Rescan);

        // Assert: Both directories in the tree and both tabs are updated.
        assert_tree_rows(
            cx,
            &[
                "sub/",
                "  deep.txt",
                "  in.txt",
                "a.txt",
                "b.txt",
                "c.txt",
                "top.txt",
            ],
        );
        assert_eventually(cx, "the condition was not met", |cx| {
            file_text(cx, "a.txt").as_deref() == Some("new a\n")
                && file_text(cx, "b.txt").as_deref() == Some("new b\n")
        });
    }

    fn file_watch_changes() -> Vec<Changes> {
        FILE_WATCH_CHANGES.with(|recorded| {
            recorded
                .borrow()
                .iter()
                .map(|(_, changes)| changes.clone())
                .collect()
        })
    }

    fn reported_to(watched: &Path, changes: &Changes) -> bool {
        match changes {
            Changes::Paths(paths) => paths.iter().any(|reported| reported == watched),
            Changes::Rescan => false,
        }
    }

    fn file_watch_reported(path: &Path) -> bool {
        file_watch_changes()
            .iter()
            .any(|changes| reported_to(path, changes))
    }

    fn watch_of_reported(watch: &Path, path: &Path) -> bool {
        FILE_WATCH_CHANGES.with(|recorded| {
            recorded
                .borrow()
                .iter()
                .any(|(watched, changes)| watched == watch && reported_to(path, changes))
        })
    }

    fn live_watches() -> usize {
        LIVE_WATCHES.with(|live| live.get())
    }

    fn watched_file_tabs(cx: &mut TestAppContext) -> usize {
        with_workspace(cx, |workspace, _, _| {
            workspace
                .panes
                .values()
                .flat_map(|pane| &pane.tabs)
                .filter(|tab| tab.file().is_some() && tab._watch.is_some())
                .count()
        })
    }

    fn batches_seen_by(watch: &Path) -> usize {
        FILE_WATCH_CHANGES.with(|recorded| {
            recorded
                .borrow()
                .iter()
                .filter(|(watched, _)| watched == watch)
                .count()
        })
    }

    fn batches_affecting(watch: &Path) -> usize {
        FILE_WATCH_CHANGES.with(|recorded| {
            recorded
                .borrow()
                .iter()
                .filter(|(watched, changes)| {
                    watched == watch
                        && (matches!(changes, Changes::Rescan) || reported_to(watch, changes))
                })
                .count()
        })
    }

    // Summary: Watching a file opened in a window without a folder looks only directly under its
    // parent and does not receive changes inside subfolders.
    #[gpui::test]
    fn file_watch_in_empty_window_ignores_changes_in_subfolders(cx: &mut TestAppContext) {
        // Arrange: Create a deep subfolder under the parent and open a file in a window without a
        // folder.
        let _fixture = setup(cx);
        assert_eq!(file_watch_changes(), []);
        let (_dir, elsewhere) = folder("elsewhere");
        let file = elsewhere.join("x.txt");
        fs::write(&file, "x\n").unwrap();
        fs::create_dir_all(elsewhere.join("sub/deep")).unwrap();
        open_active_window(cx, None);
        let handle = window_with_folder(cx, None);
        open_file_now(cx, file_spec(&file, None, None));
        wait_for_window_files_loaded(cx, handle);

        // Act: Create a file inside the deep subfolder, then create a file directly under the
        // parent, and wait for it to arrive.
        fs::write(elsewhere.join("sub/deep/inner.txt"), "x\n").unwrap();
        fs::write(elsewhere.join("sibling.txt"), "x\n").unwrap();
        assert_eventually(cx, "the condition was not met", |_| {
            file_watch_reported(&elsewhere.join("sibling.txt"))
        });

        // Assert: The change inside the subfolder has not reached the watcher. The subfolder
        // itself is a direct child, and FSEvents may replay its creation from before the watch
        // started, so only paths strictly below it count. `Rescan` carries no path, so it says
        // nothing about where a change happened.
        let sub = elsewhere.join("sub");
        let reported_below_sub = file_watch_changes().iter().any(|changes| match changes {
            Changes::Paths(paths) => paths
                .iter()
                .any(|path| path.starts_with(&sub) && *path != sub),
            Changes::Rescan => false,
        });
        assert!(!reported_below_sub);
    }

    // Summary: A file in a window without a folder is reloaded only by its own changes, and closing
    // the tab stops the watcher.
    #[gpui::test]
    fn file_in_empty_window_follows_real_changes_until_tab_is_closed(cx: &mut TestAppContext) {
        // Arrange: In a window without a folder, open two files from the same folder at another
        // location.
        let _fixture = setup(cx);
        let (_dir, elsewhere) = folder("elsewhere");
        let file = elsewhere.join("x.txt");
        let companion = elsewhere.join("y.txt");
        fs::write(&file, "before\n").unwrap();
        fs::write(&companion, "companion\n").unwrap();
        open_active_window(cx, None);
        let handle = window_with_folder(cx, None);
        open_file_now(cx, file_spec(&companion, None, None));
        let companion_view = active_file_view(cx, handle);
        open_file_now(cx, file_spec(&file, None, None));
        wait_for_window_files_loaded(cx, handle);
        let view = active_file_view(cx, handle);
        let text = |cx: &mut TestAppContext| view.read_with(cx, |view, _| view.text());
        let reloads = |cx: &mut TestAppContext| view.read_with(cx, |view, _| view.reload_count());
        assert_eq!(text(cx).as_deref(), Some("before\n"));
        let watched_file_tabs = in_window(cx, handle, |workspace, _, _| {
            workspace
                .panes
                .values()
                .flat_map(|pane| &pane.tabs)
                .filter(|tab| tab.file().is_some() && tab._watch.is_some())
                .count()
        });
        assert_eq!(watched_file_tabs, 2);

        // Act: Rewrite it externally.
        fs::write(&file, "after\n").unwrap();

        // Assert: The tab contents are updated.
        assert_eventually(cx, "the condition was not met", |cx| {
            text(cx).as_deref() == Some("after\n")
        });

        // Act: Create another file in the same folder and wait for the `x.txt` watcher to receive
        // it.
        let other = elsewhere.join("other.txt");
        fs::write(&other, "other\n").unwrap();
        assert_eventually(cx, "the condition was not met", |_| {
            watch_of_reported(&file, &other)
        });

        // Assert: The number of reloads is the first one plus the number of changes involving
        // `x.txt`.
        assert_eq!(reloads(cx), 1 + batches_affecting(&file) as u64);

        // Act: Close the file's tab. Keep holding the view.
        let reloads_at_close = reloads(cx);
        let batches_at_close = batches_seen_by(&file);
        dispatch(cx, CloseTab);
        assert_eq!(all_file_tabs(cx, handle), [("y.txt".to_owned(), false)]);

        // Act: Rewrite the closed file and the file that stays open, and wait for the change to the
        // latter to arrive.
        fs::write(&file, "closed\n").unwrap();
        fs::write(&companion, "companion changed\n").unwrap();
        assert_eventually(cx, "the condition was not met", |_| {
            watch_of_reported(&companion, &companion)
        });
        assert_eventually(cx, "the condition was not met", |cx| {
            companion_view
                .read_with(cx, |view, _| view.text())
                .as_deref()
                == Some("companion changed\n")
        });

        // Assert: Nothing reaches the watcher of the closed `x.txt`, and the view is not reloaded.
        assert_eq!(batches_seen_by(&file), batches_at_close);
        assert_eq!(reloads(cx), reloads_at_close);
        assert_eq!(text(cx).as_deref(), Some("after\n"));
    }

    // Summary: A file outside the folder follows rewriting, deletion, and recreation.
    #[gpui::test]
    fn file_outside_folder_follows_real_changes_and_deletion(cx: &mut TestAppContext) {
        // Arrange: Open a folder and open a file at another location.
        let _fixture = open_viewer_window(cx);
        let (_dir, elsewhere) = folder("elsewhere");
        let file = elsewhere.join("x.txt");
        fs::write(&file, "before\n").unwrap();
        open_file_now(cx, file_spec(&file, None, None));
        wait_for_files_loaded(cx);
        assert_eq!(watched_file_tabs(cx), 1);

        // Act: Rewrite it.
        fs::write(&file, "after\n").unwrap();

        // Assert: The contents are updated.
        assert_eventually(cx, "the condition was not met", |cx| {
            file_text(cx, "x.txt").as_deref() == Some("after\n")
        });

        // Act: Delete it.
        fs::remove_file(&file).unwrap();

        // Assert: The contents remain and the title gets a mark.
        assert_eventually(cx, "the condition was not met", |cx| {
            all_file_titles(cx) == ["x.txt (Deleted)"]
        });
        assert_eq!(file_text(cx, "x.txt").as_deref(), Some("after\n"));

        // Act: Recreate it.
        fs::write(&file, "again\n").unwrap();

        // Assert: The mark is removed and the contents are the new ones.
        assert_eventually(cx, "the condition was not met", |cx| {
            all_file_titles(cx) == ["x.txt"] && file_text(cx, "x.txt").as_deref() == Some("again\n")
        });
    }

    // Summary: Even a file at a hidden path inside the folder follows external rewrites when
    // opened.
    #[gpui::test]
    fn hidden_file_in_folder_follows_real_changes(cx: &mut TestAppContext) {
        // Arrange: Open `.git/x` inside the folder.
        let _fixture = open_viewer_window(cx);
        let path = with_workspace(cx, |workspace, _, _| workspace.folder.clone().unwrap());
        fs::create_dir(path.join(".git")).unwrap();
        let file = path.join(".git/x");
        fs::write(&file, "before\n").unwrap();
        open_file_now(cx, file_spec(&file, None, None));
        wait_for_files_loaded(cx);
        assert_eq!(watched_file_tabs(cx), 1);

        // Act: Rewrite it.
        fs::write(&file, "after\n").unwrap();

        // Assert: The contents are updated.
        assert_eventually(cx, "the condition was not met", |cx| {
            file_text(cx, "x").as_deref() == Some("after\n")
        });
    }

    // Summary: A regular file inside the folder gets no single-file watcher.
    #[gpui::test]
    fn plain_file_in_folder_has_no_file_watch(cx: &mut TestAppContext) {
        // Arrange: Open a folder.
        let _fixture = open_viewer_window(cx);
        let watches_before = live_watches();

        // Act: Open a regular file inside the folder.
        open_pinned(cx, "a.txt");
        wait_for_files_loaded(cx);

        // Assert: The tab has no watcher, and the number of watchers does not increase.
        assert!(with_workspace(cx, |workspace, _, _| no_tab_is_watched(
            workspace
        )));
        assert_eq!(live_watches(), watches_before);
    }

    // Summary: When the folder watcher is not running, a single-file watcher is also attached to
    // files inside the folder.
    #[gpui::test]
    fn plain_file_in_folder_gets_file_watch_when_folder_watch_is_stopped(cx: &mut TestAppContext) {
        // Arrange: Open a folder and stop the folder watcher.
        let _fixture = open_viewer_window(cx);
        stop_watching(cx);

        // Act: Open a regular file inside the folder.
        open_pinned(cx, "a.txt");
        wait_for_files_loaded(cx);

        // Assert: That tab has a watcher.
        assert_eq!(watched_file_tabs(cx), 1);
    }

    // Summary: Closing the tab of a file outside the folder stops only that file's watcher.
    #[gpui::test]
    fn closing_outside_file_tab_stops_its_watch(cx: &mut TestAppContext) {
        // Arrange: Open a folder and open two files in the same location.
        let _fixture = open_viewer_window(cx);
        let (_dir, elsewhere) = folder("elsewhere");
        let file = elsewhere.join("x.txt");
        let companion = elsewhere.join("y.txt");
        fs::write(&file, "before\n").unwrap();
        fs::write(&companion, "companion\n").unwrap();
        open_file_now(cx, file_spec(&companion, None, None));
        open_file_now(cx, file_spec(&file, None, None));
        wait_for_files_loaded(cx);
        let watches_before = live_watches();
        assert_eq!(watched_file_tabs(cx), 2);

        // Act: Close the `x.txt` tab.
        dispatch(cx, CloseTab);

        // Assert: One watcher is gone, and the one that remains belongs to the `y.txt` tab.
        assert_eq!(live_watches(), watches_before - 1);
        assert_eq!(watched_file_tabs(cx), 1);
    }

    fn assert_label_color_eventually(cx: &mut TestAppContext, name: &str, color: Color) {
        let selector = format!("tree-label:{name}:{:06x}", color.hex());
        assert_eventually(cx, "the row did not get the color", |cx| {
            is_drawn_in_first_window(cx, selector.clone())
        });
    }

    // Summary: With the real watcher, the row colors follow rewriting a file, creating one,
    // removing one from the index, and committing.
    #[gpui::test]
    fn row_colors_follow_real_git_operations(cx: &mut TestAppContext) {
        // Arrange: Open a repository with one committed file.
        let _fixture = setup(cx);
        let repo = TestRepo::new();
        repo.write("a.txt", "base\n");
        repo.commit_all();
        cx.update(|cx| cx.set_global(GitCommand(repo.git())));
        open_active_window(cx, Some(&repo.root().to_path_buf()));
        assert_tree_rows(cx, &["a.txt"]);
        assert_label_color_eventually(cx, "a.txt", Theme::DUSK.text.primary);

        // Act: Rewrite the file and create another.
        repo.write("a.txt", "changed\n");
        repo.write("b.txt", "new\n");

        // Assert: Both rows get their colors.
        assert_label_color_eventually(cx, "a.txt", Theme::DUSK.git.modified);
        assert_label_color_eventually(cx, "b.txt", Theme::DUSK.git.created);

        // Act: Remove the file from the index only.
        repo.run(&["rm", "-q", "--cached", "-f", "a.txt"]);

        // Assert: The row has the deleted color.
        assert_label_color_eventually(cx, "a.txt", Theme::DUSK.git.deleted);

        // Act: Add everything and commit.
        repo.commit_all();

        // Assert: Both rows have the plain color.
        assert_label_color_eventually(cx, "a.txt", Theme::DUSK.text.primary);
        assert_label_color_eventually(cx, "b.txt", Theme::DUSK.text.primary);
    }
}

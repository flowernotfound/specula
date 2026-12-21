//! Watches a folder for changes and reports them batched over a short interval.

use std::collections::BTreeSet;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread;
use std::time::{Duration, Instant};

use notify::{Event, RecursiveMode, Watcher as _};

pub const BATCH_INTERVAL: Duration = Duration::from_millis(100);

const MAX_PENDING_PATHS: usize = 10_000;

/// A batch of changes that happened within one interval.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Changes {
    /// A path that saw a create, modify, remove, or rename. No duplicates, sorted by path.
    Paths(Vec<PathBuf>),
    /// Some changes were missed; any path may have changed.
    Rescan,
}

enum Input {
    Paths(Vec<PathBuf>),
    Rescan,
    Stop,
}

/// Batches the inputs arriving within `interval` of the first input into a single `Changes`.
struct Batcher {
    interval: Duration,
    started: Option<Instant>,
    paths: BTreeSet<PathBuf>,
    rescan: bool,
}

impl Batcher {
    fn new(interval: Duration) -> Batcher {
        Batcher {
            interval,
            started: None,
            paths: BTreeSet::new(),
            rescan: false,
        }
    }

    fn push(&mut self, paths: Vec<PathBuf>, rescan: bool, now: Instant) {
        self.started.get_or_insert(now);
        self.rescan |= rescan;
        if !self.rescan {
            self.paths.extend(paths);
            self.rescan = self.paths.len() > MAX_PENDING_PATHS;
        }
        if self.rescan {
            self.paths.clear();
        }
    }

    fn deadline(&self) -> Option<Instant> {
        self.started.map(|started| started + self.interval)
    }

    fn take_if_due(&mut self, now: Instant) -> Option<Changes> {
        if self.deadline()? > now {
            return None;
        }
        self.started = None;
        let paths = std::mem::take(&mut self.paths);
        if std::mem::take(&mut self.rescan) {
            Some(Changes::Rescan)
        } else {
            Some(Changes::Paths(paths.into_iter().collect()))
        }
    }
}

fn run(
    inputs: &Receiver<Input>,
    interval: Duration,
    stopped: &AtomicBool,
    on_changes: &impl Fn(Changes),
) {
    let mut batcher = Batcher::new(interval);
    loop {
        let received = match batcher.deadline() {
            Some(deadline) => {
                inputs.recv_timeout(deadline.saturating_duration_since(Instant::now()))
            }
            None => inputs.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        match received {
            Ok(Input::Paths(paths)) => batcher.push(paths, false, Instant::now()),
            Ok(Input::Rescan) => batcher.push(Vec::new(), true, Instant::now()),
            Ok(Input::Stop) | Err(RecvTimeoutError::Disconnected) => return,
            Err(RecvTimeoutError::Timeout) => {}
        }
        if let Some(changes) = batcher.take_if_due(Instant::now()) {
            if stopped.load(Ordering::SeqCst) {
                return;
            }
            on_changes(changes);
        }
    }
}

fn to_input(event: notify::Result<Event>, canonical_root: &Path, root: &Path) -> Option<Input> {
    let event = match event {
        Ok(event) => event,
        Err(error) => {
            log::warn!("file watching reported an error: {error}");
            return Some(Input::Rescan);
        }
    };
    if event.need_rescan() {
        return Some(Input::Rescan);
    }
    if event.kind.is_access() || event.paths.is_empty() {
        return None;
    }
    let paths = event
        .paths
        .into_iter()
        .map(|path| match path.strip_prefix(canonical_root) {
            Ok(relative) => root.join(relative),
            Err(_) => {
                log::warn!(
                    "watched path {} is not under root {}",
                    path.display(),
                    canonical_root.display()
                );
                path
            }
        })
        .collect();
    Some(Input::Paths(paths))
}

/// Watches the folder only while the value is alive; dropping it stops the notifications.
pub struct Watcher {
    _watcher: notify::RecommendedWatcher,
    inputs: Sender<Input>,
    stopped: Arc<AtomicBool>,
}

impl Watcher {
    /// Watches all of `root` when `recursive` is true, and only the direct children of `root` when
    /// false. `on_changes` is called from the watcher thread at most once per `BATCH_INTERVAL`.
    /// Paths passed to `on_changes` are prefixed with `root` exactly as given, even when `root` is
    /// a symbolic link.
    pub fn new(
        root: &Path,
        recursive: bool,
        on_changes: impl Fn(Changes) + Send + 'static,
    ) -> io::Result<Watcher> {
        Self::with_interval(root, recursive, BATCH_INTERVAL, on_changes)
    }

    fn with_interval(
        root: &Path,
        recursive: bool,
        interval: Duration,
        on_changes: impl Fn(Changes) + Send + 'static,
    ) -> io::Result<Watcher> {
        let canonical_root = root.canonicalize()?;
        let given_root = root.to_path_buf();
        let (sender, inputs) = mpsc::channel();
        let stopped = Arc::new(AtomicBool::new(false));
        let mut watcher = notify::recommended_watcher({
            let sender = sender.clone();
            let canonical_root = canonical_root.clone();
            move |event: notify::Result<Event>| {
                if let Some(input) = to_input(event, &canonical_root, &given_root) {
                    sender.send(input).ok();
                }
            }
        })
        .map_err(io::Error::other)?;
        watcher
            .watch(
                &canonical_root,
                if recursive {
                    RecursiveMode::Recursive
                } else {
                    RecursiveMode::NonRecursive
                },
            )
            .map_err(io::Error::other)?;
        let thread_stopped = Arc::clone(&stopped);
        thread::Builder::new()
            .name("watch".to_owned())
            .spawn(move || run(&inputs, interval, &thread_stopped, &on_changes))?;
        Ok(Watcher {
            _watcher: watcher,
            inputs: sender,
            stopped,
        })
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::SeqCst);
        self.inputs.send(Input::Stop).ok();
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::Mutex;

    use test_wait::assert_eventually;

    use super::*;

    fn paths(names: &[&str]) -> Vec<PathBuf> {
        names.iter().map(PathBuf::from).collect()
    }

    // Summary: Nothing is emitted until the interval passes from the first input, then one
    // deduplicated list comes out.
    #[test]
    fn batcher_merges_inputs_within_the_interval_and_removes_duplicates() {
        // Arrange: Prepare a `Batcher` with a 100ms interval and a start time.
        let start = Instant::now();
        let mut batcher = Batcher::new(Duration::from_millis(100));

        // Act: Add inputs that contain duplicates at 0ms, 30ms, and 90ms.
        batcher.push(paths(&["/r/b", "/r/a"]), false, start);
        batcher.push(paths(&["/r/a"]), false, start + Duration::from_millis(30));
        batcher.push(paths(&["/r/c"]), false, start + Duration::from_millis(90));

        // Assert: Nothing comes out at 99ms; at 100ms a deduplicated, path-sorted list comes out
        // exactly once.
        assert_eq!(batcher.take_if_due(start + Duration::from_millis(99)), None);
        assert_eq!(
            batcher.take_if_due(start + Duration::from_millis(100)),
            Some(Changes::Paths(paths(&["/r/a", "/r/b", "/r/c"])))
        );
        assert_eq!(
            batcher.take_if_due(start + Duration::from_millis(500)),
            None
        );
    }

    // Summary: The interval is counted from the first input and is not extended by further inputs.
    #[test]
    fn batcher_interval_is_not_extended_by_later_inputs() {
        // Arrange: Add an input at 0ms.
        let start = Instant::now();
        let mut batcher = Batcher::new(Duration::from_millis(100));
        batcher.push(paths(&["/r/a"]), false, start);

        // Act: Add an input at 99ms as well.
        batcher.push(paths(&["/r/b"]), false, start + Duration::from_millis(99));

        // Assert: The deadline stays at 100ms and both paths come out; the next input starts a new
        // interval.
        assert_eq!(batcher.deadline(), Some(start + Duration::from_millis(100)));
        assert_eq!(
            batcher.take_if_due(start + Duration::from_millis(100)),
            Some(Changes::Paths(paths(&["/r/a", "/r/b"])))
        );
        batcher.push(paths(&["/r/c"]), false, start + Duration::from_millis(150));
        assert_eq!(batcher.deadline(), Some(start + Duration::from_millis(250)));
    }

    // Summary: When a missed-changes input is mixed in, only `Rescan` comes out instead of the path
    // list.
    #[test]
    fn batcher_reports_only_rescan_when_events_were_missed() {
        // Arrange: Prepare a `Batcher` with a 100ms interval and a start time.
        let start = Instant::now();
        let mut batcher = Batcher::new(Duration::from_millis(100));

        // Act: Add a path input and a missed-changes input.
        batcher.push(paths(&["/r/a"]), false, start);
        batcher.push(Vec::new(), true, start + Duration::from_millis(10));

        // Assert: `Rescan` comes out once and is not carried over to the next interval.
        assert_eq!(
            batcher.take_if_due(start + Duration::from_millis(100)),
            Some(Changes::Rescan)
        );
        batcher.push(paths(&["/r/b"]), false, start + Duration::from_millis(200));
        assert_eq!(
            batcher.take_if_due(start + Duration::from_millis(300)),
            Some(Changes::Paths(paths(&["/r/b"])))
        );
    }

    // Summary: When paths exceed `MAX_PENDING_PATHS`, `Rescan` comes out instead of the path list.
    #[test]
    fn batcher_switches_to_rescan_when_paths_exceed_the_limit() {
        // Arrange: Build a `Batcher` holding exactly the limit and another holding one path over
        // it.
        let start = Instant::now();
        let numbered = |count: usize| -> Vec<PathBuf> {
            (0..count)
                .map(|index| PathBuf::from(format!("/r/{index}")))
                .collect()
        };
        let mut at_limit = Batcher::new(Duration::from_millis(100));
        at_limit.push(numbered(MAX_PENDING_PATHS), false, start);
        let mut over_limit = Batcher::new(Duration::from_millis(100));
        over_limit.push(numbered(MAX_PENDING_PATHS), false, start);
        over_limit.push(paths(&["/r/extra"]), false, start);

        // Act: Drain after the interval passes.
        let due = start + Duration::from_millis(100);
        let at_limit = at_limit.take_if_due(due);
        let over_limit = over_limit.take_if_due(due);

        // Assert: Exactly at the limit gives the path list; over it gives `Rescan`.
        assert!(
            matches!(at_limit, Some(Changes::Paths(paths)) if paths.len() == MAX_PENDING_PATHS)
        );
        assert_eq!(over_limit, Some(Changes::Rescan));
    }

    // Summary: A `notify` error may mean missed changes, so it becomes a `Rescan` input.
    #[test]
    fn notify_error_becomes_a_rescan_input() {
        // Act: Pass an error.
        let root = Path::new("/r");
        let input = to_input(Err(notify::Error::generic("x")), root, root);

        // Assert: It becomes a `Rescan` input.
        assert!(matches!(input, Some(Input::Rescan)));
    }

    // Summary: The watcher thread delivers the inputs within one interval as a single batch.
    #[test]
    fn run_delivers_one_batch_per_interval() {
        // Arrange: Run the thread with a 50ms interval and create a channel to receive the result.
        let (input_sender, inputs) = mpsc::channel();
        let (result_sender, results) = mpsc::channel();
        let stopped = Arc::new(AtomicBool::new(false));
        let thread_stopped = Arc::clone(&stopped);
        let handle = thread::spawn(move || {
            run(
                &inputs,
                Duration::from_millis(50),
                &thread_stopped,
                &|changes| {
                    result_sender.send(changes).unwrap();
                },
            );
        });

        // Act: Send three inputs in a row.
        for name in ["/r/b", "/r/a", "/r/b"] {
            input_sender.send(Input::Paths(paths(&[name]))).unwrap();
        }

        // Assert: One deduplicated list arrives.
        assert_eq!(
            results.recv_timeout(test_wait::TIMEOUT).unwrap(),
            Changes::Paths(paths(&["/r/a", "/r/b"]))
        );

        // Act: Signal the end.
        input_sender.send(Input::Stop).unwrap();

        // Assert: The thread ends and no further list arrives.
        handle.join().unwrap();
        assert!(results.try_recv().is_err());
    }

    // Summary: When the stop flag is set, the thread ends without delivering a list even after the
    // interval passes.
    #[test]
    fn run_delivers_nothing_once_stopped() {
        // Arrange: Set the stop flag and run the thread with a 50ms interval.
        let (input_sender, inputs) = mpsc::channel();
        let (result_sender, results) = mpsc::channel();
        let stopped = Arc::new(AtomicBool::new(true));
        let thread_stopped = Arc::clone(&stopped);
        let handle = thread::spawn(move || {
            run(
                &inputs,
                Duration::from_millis(50),
                &thread_stopped,
                &|changes| {
                    result_sender.send(changes).unwrap();
                },
            );
        });

        // Act: Send one input (no stop input is sent, and the sending side is kept alive).
        input_sender.send(Input::Paths(paths(&["/r/c"]))).unwrap();

        // Assert: The thread ends and no list arrives.
        assert_eventually("the thread did not finish", || handle.is_finished());
        assert!(results.try_recv().is_err());
    }

    fn collect_with(root: &Path, recursive: bool) -> (Watcher, Arc<Mutex<Vec<Changes>>>) {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&seen);
        let watcher = Watcher::new(root, recursive, move |changes| {
            sink.lock().unwrap().push(changes)
        })
        .unwrap();
        (watcher, seen)
    }

    fn collect(root: &Path) -> (Watcher, Arc<Mutex<Vec<Changes>>>) {
        collect_with(root, true)
    }

    fn seen_paths(seen: &Mutex<Vec<Changes>>) -> Vec<PathBuf> {
        seen.lock()
            .unwrap()
            .iter()
            .flat_map(|changes| match changes {
                Changes::Paths(paths) => paths.clone(),
                Changes::Rescan => Vec::new(),
            })
            .collect()
    }

    // Summary: Create, modify, remove, and rename arrive as a batched, deduplicated path list.
    #[test]
    fn real_changes_arrive_batched_without_duplicates() {
        // Arrange: Start watching.
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        fs::write(root.join("old.txt"), "x").unwrap();
        fs::write(root.join("gone.txt"), "x").unwrap();
        let (_watcher, seen) = collect(&root);

        // Act: Within a short interval, create 20 times, modify 20 times, then rename and remove.
        for index in 0..20 {
            let path = root.join(format!("new-{index}.txt"));
            fs::write(&path, "a").unwrap();
            fs::write(&path, "b").unwrap();
        }
        fs::rename(root.join("old.txt"), root.join("renamed.txt")).unwrap();
        fs::remove_file(root.join("gone.txt")).unwrap();

        // Assert: The created paths, the rename destination, and the removed paths arrive.
        assert_eventually("the change did not arrive", || {
            let paths = seen_paths(&seen);
            ["new-0.txt", "new-19.txt", "renamed.txt", "gone.txt"]
                .iter()
                .all(|name| paths.contains(&root.join(name)))
        });

        // Assert: Each list has no duplicates and the number of notifications is far smaller than
        // the number of operations.
        let batches = seen.lock().unwrap().clone();
        for changes in &batches {
            let Changes::Paths(paths) = changes else {
                continue;
            };
            let unique: BTreeSet<_> = paths.iter().collect();
            assert_eq!(unique.len(), paths.len(), "{paths:?}");
        }
        assert!(batches.len() <= 5, "split into {} batches", batches.len());
    }

    // Summary: Even when root is a symbolic link, the notified paths are prefixed with the root
    // that was passed.
    #[test]
    fn paths_keep_the_given_root_prefix_through_symlinks() {
        // Arrange: Create a real folder and a link pointing to it, and watch the link.
        let temp = tempfile::tempdir().unwrap();
        let real = temp.path().canonicalize().unwrap().join("real");
        fs::create_dir(&real).unwrap();
        let link = temp.path().canonicalize().unwrap().join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let (_watcher, seen) = collect(&link);

        // Act: Create a file inside the real folder.
        fs::write(real.join("a.txt"), "x").unwrap();

        // Assert: It arrives as a path under the link.
        assert_eventually("the change did not arrive", || {
            seen_paths(&seen).contains(&link.join("a.txt"))
        });
    }

    // Summary: Dropping the watcher sets the stop flag, ends the watcher thread, and frees the
    // handler that was passed in.
    #[test]
    fn dropping_the_watcher_sets_the_stop_flag_and_ends_the_thread() {
        // Arrange: Start watching and keep the stop flag and a reference that shows whether the
        // handler is alive.
        let temp = tempfile::tempdir().unwrap();
        let alive = Arc::new(());
        let held = Arc::clone(&alive);
        let watcher = Watcher::new(temp.path(), true, move |_| {
            let _ = &held;
        })
        .unwrap();
        let stopped = Arc::clone(&watcher.stopped);
        assert!(!stopped.load(Ordering::SeqCst));
        assert_eq!(Arc::strong_count(&alive), 2);

        // Act: Drop the watcher.
        drop(watcher);

        // Assert: The stop flag is set, the thread ends, and the handler is freed.
        assert!(stopped.load(Ordering::SeqCst));
        assert_eventually("the thread did not finish", || {
            Arc::strong_count(&alive) == 1
        });
    }

    // Summary: A nonexistent folder cannot be watched and gives an error.
    #[test]
    fn missing_root_is_an_error() {
        // Act & Assert: `new` returns an error for a nonexistent path.
        let temp = tempfile::tempdir().unwrap();
        assert!(Watcher::new(&temp.path().join("none"), true, |_| {}).is_err());
    }

    // Summary: A non-recursive watch reports only direct changes and not changes inside subfolders.
    #[test]
    fn shallow_watch_reports_only_direct_children() {
        // Arrange: Watch a folder that has a subfolder, without recursion.
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        fs::create_dir(root.join("sub")).unwrap();
        let (_watcher, seen) = collect_with(&root, false);

        // Act: Create a file inside the subfolder, then create a file directly under the folder.
        fs::write(root.join("sub/deep.txt"), "x").unwrap();
        fs::write(root.join("top.txt"), "x").unwrap();

        // Assert: The direct file arrives and the file inside the subfolder does not.
        assert_eventually("the change did not arrive", || {
            seen_paths(&seen).contains(&root.join("top.txt"))
        });
        assert!(
            !seen_paths(&seen)
                .iter()
                .any(|path| path.ends_with("deep.txt"))
        );
    }
}

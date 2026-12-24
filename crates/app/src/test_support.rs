//! Helpers used by tests of the app layer. The window helpers live in `workspace::test_support` and
//! are re-exported from here.

use std::path::{Path, PathBuf};

use gpui::TestAppContext;
use tempfile::TempDir;

use crate::actions;
use crate::opening::{install_notice_window_opener, open_folder, open_target};
use launch::args::Target;
use project::Position;
// The `setup`, `setup_with_script`, and `open` below take precedence over the glob re-export of the
// same names, and prepare through the app layer (action registration and the opening flow).
pub(crate) use workspace::test_support::*;

pub(crate) fn setup(cx: &mut TestAppContext) -> Fixture {
    setup_with_script(cx, &format!("{LOG_LINE}; exec sleep 60"))
}

pub(crate) fn setup_with_script(cx: &mut TestAppContext, script: &str) -> Fixture {
    let fixture = setup_without_keys(cx, script);
    cx.update(|cx| {
        actions::register(cx);
        install_notice_window_opener(cx);
    });
    fixture
}

pub(crate) fn open(cx: &mut TestAppContext, folder: Option<&PathBuf>) {
    cx.update(|cx| open_folder(folder.cloned(), cx));
    cx.run_until_parked();
}

pub(crate) fn open_active_window(cx: &mut TestAppContext, folder: Option<&PathBuf>) {
    open(cx, folder);
    activate_first_window(cx);
}

pub(crate) fn open_target_now(cx: &mut TestAppContext, target: Target) {
    cx.update(|cx| open_target(target, cx));
    cx.run_until_parked();
}

pub(crate) fn file_target(path: &Path, line: Option<u32>, column: Option<u32>) -> Target {
    Target::File {
        path: path.to_path_buf(),
        position: line.map(|line| Position { line, column }),
    }
}

pub(crate) fn open_viewer_window(cx: &mut TestAppContext) -> (Fixture, TempDir) {
    let fixture = setup(cx);
    let (dir, path) = viewer_project();
    open_active_window(cx, Some(&path));
    assert_tree_rows(cx, &["sub/", "a.txt", "b.txt", "c.txt"]);
    (fixture, dir)
}

pub(crate) fn open_markdown_window(cx: &mut TestAppContext) -> (Fixture, TempDir, PathBuf) {
    let fixture = setup(cx);
    let (dir, path) = markdown_project();
    open_active_window(cx, Some(&path));
    assert_tree_rows(
        cx,
        &[
            "doc.markdown",
            "main.rs",
            "note.md",
            "other.md",
            "plain.txt",
        ],
    );
    (fixture, dir, path)
}

thread_local! {
    static WARNINGS: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}

struct WarningLog;

impl log::Log for WarningLog {
    fn enabled(&self, metadata: &log::Metadata) -> bool {
        metadata.level() <= log::Level::Warn
    }

    fn log(&self, record: &log::Record) {
        if self.enabled(record.metadata()) {
            WARNINGS.with(|warnings| warnings.borrow_mut().push(record.args().to_string()));
        }
    }

    fn flush(&self) {}
}

/// Starts keeping the warnings that the current thread logs.
pub(crate) fn capture_warnings() {
    static INSTALL: std::sync::Once = std::sync::Once::new();
    INSTALL.call_once(|| {
        log::set_logger(&WarningLog).expect("no other logger is installed in tests");
        log::set_max_level(log::LevelFilter::Warn);
    });
    WARNINGS.with(|warnings| warnings.borrow_mut().clear());
}

pub(crate) fn warnings() -> Vec<String> {
    WARNINGS.with(|warnings| warnings.borrow().clone())
}

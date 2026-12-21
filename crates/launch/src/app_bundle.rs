//! Detects whether the process runs inside a `.app`, and launches the `.app` when called from a
//! terminal.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus};

use crate::args::Target;

const OPEN_COMMAND: &str = "/usr/bin/open";
const BUNDLE_EXTENSION: &str = "app";
const CONTENTS_DIR: &str = "Contents";
const EXECUTABLE_DIR: &str = "MacOS";
const LAUNCHD_PID: u32 = 1;

#[derive(Debug, PartialEq, Eq)]
pub enum LaunchPlan {
    OpenBundle(PathBuf),
    BecomeApp,
}

/// `executable` is the real path after following symbolic links.
fn bundle_of_executable(executable: &Path) -> Option<PathBuf> {
    let macos = executable.parent()?;
    let contents = macos.parent()?;
    let bundle = contents.parent()?;
    let is_bundle = macos.file_name()? == EXECUTABLE_DIR
        && contents.file_name()? == CONTENTS_DIR
        && bundle.extension()? == BUNDLE_EXTENSION;
    is_bundle.then(|| bundle.to_path_buf())
}

pub struct CurrentExecutable {
    pub path: PathBuf,
    pub bundle: Option<PathBuf>,
}

/// The real path after following symbolic links, and the `.app` that contains it.
pub fn current_executable() -> std::io::Result<CurrentExecutable> {
    let path = std::env::current_exe()?.canonicalize()?;
    let bundle = bundle_of_executable(&path);
    Ok(CurrentExecutable { path, bundle })
}

pub fn plan_launch(bundle: Option<PathBuf>, parent_pid: u32) -> LaunchPlan {
    match bundle {
        Some(bundle) if parent_pid != LAUNCHD_PID => LaunchPlan::OpenBundle(bundle),
        _ => LaunchPlan::BecomeApp,
    }
}

pub fn parent_pid() -> u32 {
    std::os::unix::process::parent_id()
}

fn target_arg(target: &Target) -> OsString {
    match target {
        Target::Folder(path) => path.as_os_str().to_owned(),
        Target::File { path, position } => {
            let mut arg = path.as_os_str().to_owned();
            if let Some(position) = position {
                arg.push(format!(":{}", position.line));
                if let Some(column) = position.column {
                    arg.push(format!(":{column}"));
                }
            }
            arg
        }
    }
}

fn open_args(bundle: &Path, target: Option<&Target>) -> Vec<OsString> {
    let mut args = vec![OsString::from("-a"), bundle.as_os_str().to_owned()];
    if let Some(target) = target {
        args.push(OsString::from("--args"));
        args.push(target_arg(target));
    }
    args
}

pub fn open_bundle(bundle: &Path, target: Option<&Target>) -> std::io::Result<()> {
    let status = Command::new(OPEN_COMMAND)
        .args(open_args(bundle, target))
        .status()?;
    open_result(status)
}

fn open_result(status: ExitStatus) -> std::io::Result<()> {
    if status.success() {
        Ok(())
    } else {
        Err(std::io::Error::other(format!(
            "{OPEN_COMMAND} failed ({status})"
        )))
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::process::ExitStatusExt;

    use project::Position;

    use super::*;

    // Summary: The `.app` path can be determined from an executable inside a `.app`.
    #[test]
    fn bundle_is_found_from_executable_inside_it() {
        // Act & Assert: An executable under `Contents/MacOS` returns its `.app`.
        assert_eq!(
            bundle_of_executable(Path::new("/A/Specula.app/Contents/MacOS/specula")),
            Some(PathBuf::from("/A/Specula.app"))
        );
    }

    // Summary: An executable that is not shaped like a `.app` is treated as outside a `.app`.
    #[test]
    fn bundle_is_not_found_outside_an_app() {
        for path in [
            "target/release/specula",
            "/A/specula/Contents/MacOS/specula",
            "/A/Specula.app/Contents/Resources/specula",
            "/A/Specula.app/MacOS/specula",
            "/A/x.app/Foo/MacOS/specula",
            "/usr/local/bin/specula",
            "specula",
            "/",
        ] {
            // Act & Assert: All of them give `None`.
            assert_eq!(bundle_of_executable(Path::new(path)), None, "{path}");
        }
    }

    fn bundle() -> Option<PathBuf> {
        Some(PathBuf::from("/A/Specula.app"))
    }

    // Summary: Inside a `.app`, the `.app` is launched and the process returns only when the parent
    // is not launchd.
    #[test]
    fn launch_plan_opens_bundle_only_when_not_started_by_launchd() {
        // Act & Assert: When the parent is not PID 1, it is `OpenBundle`.
        assert_eq!(
            plan_launch(bundle(), 4242),
            LaunchPlan::OpenBundle(PathBuf::from("/A/Specula.app"))
        );

        // Act & Assert: When the parent is PID 1 (launched from Finder or the Dock), it is
        // `BecomeApp`.
        assert_eq!(plan_launch(bundle(), 1), LaunchPlan::BecomeApp);

        // Act & Assert: Outside a `.app` (`cargo run`), it is `BecomeApp` whatever the parent is.
        assert_eq!(plan_launch(None, 4242), LaunchPlan::BecomeApp);
        assert_eq!(plan_launch(None, 1), LaunchPlan::BecomeApp);
    }

    fn file(path: &str, position: Option<Position>) -> Target {
        Target::File {
            path: PathBuf::from(path),
            position,
        }
    }

    // Summary: The target is turned back into the argument form passed on the command line
    // (`path:line:column`).
    #[test]
    fn target_arg_restores_the_command_line_form() {
        let position = |line, column| Some(Position { line, column });
        for (target, expected) in [
            (Target::Folder(PathBuf::from("/p/dir")), "/p/dir"),
            (file("/p/a.rs", None), "/p/a.rs"),
            (file("/p/a.rs", position(12, None)), "/p/a.rs:12"),
            (file("/p/a.rs", position(12, Some(3))), "/p/a.rs:12:3"),
        ] {
            // Act & Assert: After the path, `:line` or `:line:column` is appended when a position
            // exists.
            assert_eq!(target_arg(&target), OsString::from(expected));
        }
    }

    // Summary: `open` receives the `.app`, and the target after `--args` only when there is a
    // target.
    #[test]
    fn open_args_pass_the_target_after_args() {
        let bundle = Path::new("/A/my app/Specula.app");
        let target = file(
            "/p/a b.rs",
            Some(Position {
                line: 7,
                column: None,
            }),
        );

        // Act & Assert: With a target it becomes `-a <.app> --args <target>`.
        assert_eq!(
            open_args(bundle, Some(&target)),
            ["-a", "/A/my app/Specula.app", "--args", "/p/a b.rs:7"].map(OsString::from)
        );

        // Act & Assert: Without a target, `--args` is not added.
        assert_eq!(
            open_args(bundle, None),
            ["-a", "/A/my app/Specula.app"].map(OsString::from)
        );
    }

    // Summary: A failing `open` is reported in English with its exit status.
    #[test]
    fn open_failure_is_in_english() {
        // Arrange: An exit status of 1, as the wait status encodes it.
        let status = ExitStatus::from_raw(1 << 8);

        // Act: Build the result for that status.
        let error = open_result(status).unwrap_err();

        // Assert: The text names the command and the status.
        assert_eq!(error.to_string(), "/usr/bin/open failed (exit status: 1)");
    }
}

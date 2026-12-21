//! Creates a symlink to the current executable as the shell command `specula`.

use std::fs;
use std::io;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::Command;

pub const INSTALL_DIR: &str = "/usr/local/bin";
pub const COMMAND_NAME: &str = "specula";
const OSASCRIPT: &str = "/usr/bin/osascript";
const CANCEL_MARKS: [&str; 2] = ["User canceled", "(-128)"];

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    AlreadyInstalled,
    Installed,
    Cancelled,
}

#[derive(Debug)]
pub enum InstallError {
    NotASymlink(PathBuf),
    Io(io::Error),
    Elevation(String),
}

#[derive(Debug, PartialEq, Eq)]
pub enum ElevationError {
    Cancelled,
    Failed(String),
}

fn is_missing_or_unwritable(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::PermissionDenied | io::ErrorKind::NotFound
    )
}

fn create_link(link: &Path, executable: &Path) -> io::Result<()> {
    if fs::symlink_metadata(link).is_ok() {
        fs::remove_file(link)?;
    }
    symlink(executable, link)
}

/// Returns `NotASymlink` without removing anything when `link` is something other than a symlink.
/// Only when creation fails for lack of permission or a missing install location, it passes `link`
/// and `executable` to `elevate` to create it.
pub fn install(
    link: &Path,
    executable: &Path,
    elevate: impl FnOnce(&Path, &Path) -> Result<(), ElevationError>,
) -> Result<Outcome, InstallError> {
    match fs::symlink_metadata(link) {
        Ok(metadata) if !metadata.file_type().is_symlink() => {
            return Err(InstallError::NotASymlink(link.to_path_buf()));
        }
        Ok(_) if fs::read_link(link).is_ok_and(|target| target == executable) => {
            return Ok(Outcome::AlreadyInstalled);
        }
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(InstallError::Io(error)),
    }
    match create_link(link, executable) {
        Ok(()) => Ok(Outcome::Installed),
        Err(error) if is_missing_or_unwritable(&error) => match elevate(link, executable) {
            Ok(()) => Ok(Outcome::Installed),
            Err(ElevationError::Cancelled) => Ok(Outcome::Cancelled),
            Err(ElevationError::Failed(message)) => Err(InstallError::Elevation(message)),
        },
        Err(error) => Err(InstallError::Io(error)),
    }
}

fn shell_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

fn applescript_string(text: &str) -> String {
    format!("\"{}\"", text.replace('\\', r"\\").replace('"', r#"\""#))
}

fn link_shell_command(link: &Path, executable: &Path) -> String {
    let dir = link.parent().unwrap_or(Path::new("/"));
    let link = shell_quote(&link.to_string_lossy());
    format!(
        "mkdir -p {} && {{ [ -L {link} ] || [ ! -e {link} ]; }} && ln -sfn {} {link}",
        shell_quote(&dir.to_string_lossy()),
        shell_quote(&executable.to_string_lossy()),
    )
}

fn elevation_script(link: &Path, executable: &Path) -> String {
    format!(
        "do shell script {} with administrator privileges",
        applescript_string(&link_shell_command(link, executable))
    )
}

fn classify_osascript_failure(stderr: &str) -> ElevationError {
    if CANCEL_MARKS.iter().any(|mark| stderr.contains(mark)) {
        ElevationError::Cancelled
    } else {
        ElevationError::Failed(stderr.trim().to_owned())
    }
}

pub fn run_osascript(link: &Path, executable: &Path) -> Result<(), ElevationError> {
    let output = Command::new(OSASCRIPT)
        .arg("-e")
        .arg(elevation_script(link, executable))
        .output()
        .map_err(|error| ElevationError::Failed(error.to_string()))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(classify_osascript_failure(&String::from_utf8_lossy(
            &output.stderr,
        )))
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::os::unix::fs::PermissionsExt;

    use tempfile::TempDir;

    use super::*;

    struct Fixture {
        _dir: TempDir,
        bin: PathBuf,
        link: PathBuf,
        executable: PathBuf,
    }

    fn fixture() -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("bin");
        fs::create_dir(&bin).unwrap();
        let executable = dir.path().join("Specula.app/Contents/MacOS/specula");
        fs::create_dir_all(executable.parent().unwrap()).unwrap();
        fs::write(&executable, "").unwrap();
        Fixture {
            link: bin.join(COMMAND_NAME),
            bin,
            executable,
            _dir: dir,
        }
    }

    fn make_read_only(dir: &Path) {
        fs::set_permissions(dir, fs::Permissions::from_mode(0o555)).unwrap();
    }

    fn never_elevate(_: &Path, _: &Path) -> Result<(), ElevationError> {
        panic!("must not proceed to administrator authentication");
    }

    // Summary: When nothing exists at the install location, a symlink to the executable is created.
    #[test]
    fn installs_a_symlink_when_missing() {
        let f = fixture();

        // Act: Call `install` with a function that does not proceed to authentication.
        let outcome = install(&f.link, &f.executable, never_elevate).unwrap();

        // Assert: The symlink points to the executable and the result is `Installed`.
        assert_eq!(outcome, Outcome::Installed);
        assert_eq!(fs::read_link(&f.link).unwrap(), f.executable);
    }

    // Summary: When it already points to the current executable, nothing is done.
    #[test]
    fn leaves_a_link_that_already_points_to_the_executable() {
        let f = fixture();

        // Arrange: Create a symlink to the current executable and make the install location
        // unwritable.
        symlink(&f.executable, &f.link).unwrap();
        make_read_only(&f.bin);

        // Act: Call `install` with the same target at the unwritable install location.
        let outcome = install(&f.link, &f.executable, never_elevate);

        // Assert: It is `AlreadyInstalled`, with no recreation and no authentication.
        fs::set_permissions(&f.bin, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(outcome.unwrap(), Outcome::AlreadyInstalled);
    }

    // Summary: A symlink pointing elsewhere, whether dangling or live, is recreated to point to the
    // current executable.
    #[test]
    fn replaces_a_link_to_another_target() {
        let f = fixture();
        let other = f.bin.join("other");
        fs::write(&other, "").unwrap();
        for target in [f.bin.join("gone"), other] {
            // Arrange: Create a symlink pointing to a dangling target or to an existing different
            // target.
            fs::remove_file(&f.link).ok();
            symlink(&target, &f.link).unwrap();

            // Act: Call `install` where a symlink to a different target exists.
            let outcome = install(&f.link, &f.executable, never_elevate).unwrap();

            // Assert: It becomes a symlink pointing to the executable.
            assert_eq!(outcome, Outcome::Installed);
            assert_eq!(fs::read_link(&f.link).unwrap(), f.executable);
        }
    }

    // Summary: A regular file that is not a symlink is neither overwritten nor authenticated for.
    #[test]
    fn refuses_to_overwrite_a_regular_file() {
        let f = fixture();

        // Arrange: Write a regular file at the install location.
        fs::write(&f.link, "keep me").unwrap();

        // Act: Call `install` where a regular file exists.
        let result = install(&f.link, &f.executable, never_elevate);

        // Assert: It is `NotASymlink` and the file's contents are left as they are.
        assert!(matches!(result, Err(InstallError::NotASymlink(path)) if path == f.link));
        assert_eq!(fs::read_to_string(&f.link).unwrap(), "keep me");
        assert!(!fs::symlink_metadata(&f.link).unwrap().is_symlink());
    }

    // Summary: When the install location is unwritable, it proceeds to the administrator
    // authentication step exactly once.
    #[test]
    fn elevates_once_when_the_directory_is_not_writable() {
        let f = fixture();

        // Arrange: Make the install location unwritable.
        make_read_only(&f.bin);
        let calls = Cell::new(0);

        // Act: Call `install` with a function that counts calls and arguments.
        let outcome = install(&f.link, &f.executable, |link, executable| {
            calls.set(calls.get() + 1);
            assert_eq!(
                (link, executable),
                (f.link.as_path(), f.executable.as_path())
            );
            Ok(())
        });
        fs::set_permissions(&f.bin, fs::Permissions::from_mode(0o755)).unwrap();

        // Assert: The authentication function is called once and the result is `Installed`.
        assert_eq!(outcome.unwrap(), Outcome::Installed);
        assert_eq!(calls.get(), 1);
    }

    // Summary: It also proceeds to the administrator authentication step when the install
    // location's folder does not exist.
    #[test]
    fn elevates_when_the_directory_is_missing() {
        let f = fixture();

        // Arrange: Use a location under a nonexistent folder as the install location.
        let link = f.bin.join("missing").join(COMMAND_NAME);
        let calls = Cell::new(0);

        // Act: Call `install` with a function that counts calls.
        let outcome = install(&link, &f.executable, |_, _| {
            calls.set(calls.get() + 1);
            Ok(())
        });

        // Assert: The authentication function is called once.
        assert_eq!(outcome.unwrap(), Outcome::Installed);
        assert_eq!(calls.get(), 1);
    }

    // Summary: When authentication is cancelled nothing is done, and when it fails the details are
    // returned.
    #[test]
    fn maps_elevation_results() {
        let f = fixture();

        // Arrange: Make the install location unwritable.
        make_read_only(&f.bin);

        // Act: Call `install` with a function that cancels and a function that fails.
        let cancelled = install(&f.link, &f.executable, |_, _| {
            Err(ElevationError::Cancelled)
        });
        let failed = install(&f.link, &f.executable, |_, _| {
            Err(ElevationError::Failed("denied".to_owned()))
        });

        fs::set_permissions(&f.bin, fs::Permissions::from_mode(0o755)).unwrap();

        // Assert: Cancelling gives `Cancelled` and failing gives `Elevation("denied")`.
        assert_eq!(cancelled.unwrap(), Outcome::Cancelled);
        assert!(matches!(failed, Err(InstallError::Elevation(message)) if message == "denied"));
        assert!(fs::symlink_metadata(&f.link).is_err());
    }

    const AWKWARD_NAME: &str = "it's a \"dir\" \\ $HOME `x`";

    // Summary: Even with paths containing spaces, quotes, and backslashes, the shell runs the
    // intended command.
    #[test]
    fn shell_command_survives_awkward_paths() {
        let dir = tempfile::tempdir().unwrap();

        // Arrange: Create an executable inside a folder with an unusual name.
        let bin = dir.path().join(AWKWARD_NAME).join("bin dir");
        let executable = dir.path().join(AWKWARD_NAME).join("specula");
        let link = bin.join(COMMAND_NAME);
        fs::create_dir_all(executable.parent().unwrap()).unwrap();
        fs::write(&executable, "").unwrap();

        // Act: Run the generated command with `/bin/sh -c`.
        let status = run_shell(link_shell_command(&link, &executable));

        // Assert: The command succeeds, `bin dir` is created, and the symlink points to the
        // executable.
        assert!(status.success());
        assert_eq!(fs::read_link(&link).unwrap(), executable);
    }

    fn run_shell(command: String) -> std::process::ExitStatus {
        Command::new("/bin/sh")
            .arg("-c")
            .arg(command)
            .status()
            .unwrap()
    }

    // Summary: The shell command that runs with administrator privileges does not overwrite a
    // regular file that is not a symlink.
    #[test]
    fn shell_command_refuses_to_overwrite_a_regular_file() {
        let f = fixture();

        // Arrange: Write a regular file at the install location.
        fs::write(&f.link, "keep me").unwrap();

        // Act: Run the generated command with `/bin/sh -c` where a regular file exists.
        let status = run_shell(link_shell_command(&f.link, &f.executable));

        // Assert: The command fails and the file's contents remain.
        assert!(!status.success());
        assert_eq!(fs::read_to_string(&f.link).unwrap(), "keep me");
        assert!(!fs::symlink_metadata(&f.link).unwrap().is_symlink());
    }

    // Summary: The shell command that runs with administrator privileges recreates a stale symlink
    // and does not create anything inside the folder it points to.
    #[test]
    fn shell_command_replaces_a_symlink_to_a_directory() {
        let f = fixture();

        // Arrange: Create an empty folder and place a symlink pointing to it.
        let folder = f.bin.join("folder");
        fs::create_dir(&folder).unwrap();
        symlink(&folder, &f.link).unwrap();

        // Act: Run the generated command with `/bin/sh -c` where a symlink to a folder exists.
        let status = run_shell(link_shell_command(&f.link, &f.executable));

        // Assert: The symlink points to the executable and the inside of the folder stays empty.
        assert!(status.success());
        assert_eq!(fs::read_link(&f.link).unwrap(), f.executable);
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 0);
    }

    // Summary: An AppleScript string literal is read back by `osascript` as the original string.
    #[test]
    fn applescript_string_round_trips_through_osascript() {
        for text in [
            "plain",
            "with space",
            "it's",
            "say \"hi\"",
            "back\\slash",
            "mkdir -p '/a b' && ln -sf '/x'\\''y' '/z'",
            AWKWARD_NAME,
        ] {
            // Act: Have the literal returned as is, without using administrator privileges.
            let output = Command::new(OSASCRIPT)
                .arg("-e")
                .arg(format!("return {}", applescript_string(text)))
                .output()
                .unwrap();

            // Assert: The returned string matches the original string.
            assert_eq!(
                String::from_utf8_lossy(&output.stdout).trim_end_matches('\n'),
                text
            );
        }
    }

    // Summary: The authentication script puts the shell command into an AppleScript string and runs
    // it with administrator privileges.
    #[test]
    fn elevation_script_wraps_the_quoted_shell_command() {
        // Act: Build the script with a path containing a space and `'`.
        let script = elevation_script(
            Path::new("/usr/local/bin/specula"),
            Path::new("/Apps/it's here/Specula.app/Contents/MacOS/specula"),
        );

        // Assert: It contains both the shell quoting and the AppleScript quoting.
        assert_eq!(
            script,
            r#"do shell script "mkdir -p '/usr/local/bin' && { [ -L '/usr/local/bin/specula' ] || [ ! -e '/usr/local/bin/specula' ]; } && ln -sfn '/Apps/it'\\''s here/Specula.app/Contents/MacOS/specula' '/usr/local/bin/specula'" with administrator privileges"#
        );
    }

    // Summary: A failure of `osascript` is split into cancellation and everything else.
    #[test]
    fn osascript_failures_are_classified() {
        // Act & Assert: Either one of the cancellation markers alone gives `Cancelled`.
        for stderr in [
            "execution error: User canceled. (-128)\n",
            "execution error: User canceled.\n",
            "execution error: (-128)\n",
        ] {
            assert_eq!(
                classify_osascript_failure(stderr),
                ElevationError::Cancelled,
                "{stderr}"
            );
        }

        // Act & Assert: Anything else gives `Failed` with the content trimmed of surrounding
        // whitespace.
        assert_eq!(
            classify_osascript_failure("execution error: boom (1)\n"),
            ElevationError::Failed("execution error: boom (1)".to_owned())
        );
    }

    // Summary: The shell command name is the lowercase "specula", distinct from the product name
    // "Specula".
    #[test]
    fn command_name_is_lowercase_specula() {
        // Act & Assert: The constant is the lowercase `specula` as is.
        assert_eq!(COMMAND_NAME, "specula");
    }
}

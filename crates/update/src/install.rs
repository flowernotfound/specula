//! Replaces an installed `.app` with the one inside a downloaded disk image (macOS).

use std::ffi::OsStr;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const APP_NAME: &str = "Specula.app";
const STAGING_NAME: &str = ".Specula.app.installing";
const BACKUP_NAME: &str = ".Specula.app.old";

#[derive(Debug)]
pub enum InstallError {
    /// Making the mount point or `hdiutil attach` failed. The payload is the message.
    Mount(String),
    /// The disk image has no `Specula.app` at its top.
    NoApp,
    /// Copying the app next to the target failed. The payload is the message.
    Copy(String),
    /// Moving the old app aside or the new app into place failed. The old app is back in place,
    /// unless putting it back failed too: then it stays at the backup path next to the target. The
    /// payload is the message of the first failure.
    Replace(String),
    /// The target has no parent directory, or a file operation failed. The payload is the message.
    Io(String),
}

impl fmt::Display for InstallError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            InstallError::Mount(message) => write!(f, "could not open the disk image: {message}"),
            InstallError::NoApp => write!(f, "the disk image does not contain {APP_NAME}"),
            InstallError::Copy(message) => write!(f, "could not copy the app: {message}"),
            InstallError::Replace(message) => write!(f, "could not replace the app: {message}"),
            InstallError::Io(message) => write!(f, "{message}"),
        }
    }
}

impl std::error::Error for InstallError {}

/// Whether the directory that holds `target_app` can be written, so the app can be swapped.
pub fn can_install_into(target_app: &Path) -> bool {
    let Some(parent) = target_app.parent() else {
        return false;
    };
    let probe = parent.join(".specula-write-probe");
    let writable = fs::create_dir(&probe).is_ok();
    if writable {
        let _ = fs::remove_dir(&probe);
    }
    writable
}

/// Mounts `dmg` under `work_dir`, copies its `Specula.app` next to `target_app`, and swaps it in.
/// When anything fails, the mount and the copy are cleaned up and `target_app` stays as it was,
/// except when putting the old app back after a failed swap fails too (see `Replace`).
pub fn install(dmg: &Path, target_app: &Path, work_dir: &Path) -> Result<(), InstallError> {
    install_with(dmg, target_app, work_dir, copy_app)
}

fn install_with(
    dmg: &Path,
    target_app: &Path,
    work_dir: &Path,
    copy: impl Fn(&Path, &Path) -> Result<(), InstallError>,
) -> Result<(), InstallError> {
    let parent = target_app
        .parent()
        .ok_or_else(|| InstallError::Io(format!("{} has no parent", target_app.display())))?;
    let mount = Mount::attach(dmg, &work_dir.join("mount"))?;
    let source = mount.path().join(APP_NAME);
    if !source.is_dir() {
        return Err(InstallError::NoApp);
    }

    let staging = Staging(parent.join(STAGING_NAME));
    let backup = parent.join(BACKUP_NAME);
    remove_path(&staging.0).map_err(|error| InstallError::Io(error.to_string()))?;
    remove_path(&backup).map_err(|error| InstallError::Io(error.to_string()))?;
    copy(&source, &staging.0)?;
    swap(&staging.0, target_app, &backup, |from, to| {
        fs::rename(from, to)
    })
}

/// Moves `target` to `backup`, moves `staging` to `target`, and removes `backup`. When the second
/// move fails, `backup` goes back to `target`.
fn swap(
    staging: &Path,
    target: &Path,
    backup: &Path,
    rename: impl Fn(&Path, &Path) -> io::Result<()>,
) -> Result<(), InstallError> {
    let had_target = target.exists();
    if had_target {
        rename(target, backup).map_err(|error| InstallError::Replace(error.to_string()))?;
    }
    if let Err(error) = rename(staging, target) {
        if had_target {
            let _ = fs::rename(backup, target);
        }
        return Err(InstallError::Replace(error.to_string()));
    }
    let _ = remove_path(backup);
    Ok(())
}

fn remove_path(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_dir() => fs::remove_dir_all(path),
        Ok(_) => fs::remove_file(path),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

fn copy_app(source: &Path, destination: &Path) -> Result<(), InstallError> {
    let output = Command::new("ditto")
        .arg(source)
        .arg(destination)
        .stdin(Stdio::null())
        .output()
        .map_err(|error| InstallError::Copy(error.to_string()))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(InstallError::Copy(describe(&output)))
    }
}

fn describe(output: &std::process::Output) -> String {
    let stderr = String::from_utf8_lossy(&output.stderr);
    format!("{} {}", output.status, stderr.trim())
}

/// Removes the half-copied app when it goes out of scope; the swap moves it away on success.
struct Staging(PathBuf);

impl Drop for Staging {
    fn drop(&mut self) {
        let _ = remove_path(&self.0);
    }
}

/// A mounted disk image, detached when it goes out of scope.
struct Mount(PathBuf);

impl Mount {
    fn attach(dmg: &Path, mount_point: &Path) -> Result<Self, InstallError> {
        fs::create_dir_all(mount_point).map_err(|error| InstallError::Mount(error.to_string()))?;
        let output = Command::new("hdiutil")
            .args(["attach", "-nobrowse", "-readonly", "-mountpoint"])
            .arg(mount_point)
            .arg(dmg)
            .stdin(Stdio::null())
            .output()
            .map_err(|error| InstallError::Mount(error.to_string()))?;
        if output.status.success() {
            Ok(Mount(mount_point.to_owned()))
        } else {
            Err(InstallError::Mount(describe(&output)))
        }
    }

    fn path(&self) -> &Path {
        &self.0
    }

    fn detach(path: &OsStr, force: bool) -> bool {
        let mut command = Command::new("hdiutil");
        command.args(["detach", "-quiet"]);
        if force {
            command.arg("-force");
        }
        command
            .arg(path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    }
}

impl Drop for Mount {
    fn drop(&mut self) {
        if Mount::detach(self.0.as_os_str(), false) || Mount::detach(self.0.as_os_str(), true) {
            let _ = fs::remove_dir(&self.0);
        } else {
            log::warn!("could not detach {}", self.0.display());
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::os::unix::fs::PermissionsExt as _;

    use tempfile::TempDir;

    use super::*;

    const OLD_MARKER: &str = "old version";
    const NEW_MARKER: &str = "new version";

    fn write(path: &Path, content: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    fn marker(app: &Path) -> String {
        fs::read_to_string(app.join("marker")).unwrap()
    }

    fn entries(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    fn make_dmg(root: &Path, name: &str, files: &[(&str, &str)]) -> PathBuf {
        let source = root.join(format!("{name}-source"));
        for (relative, content) in files {
            write(&source.join(relative), content);
        }
        let dmg = root.join(format!("{name}.dmg"));
        // On macOS 15, parallel `hdiutil create` runs sometimes leave an APFS image attached, and
        // attaching it then fails.
        let status = Command::new("hdiutil")
            .args(["create", "-quiet", "-volname", "Specula", "-srcfolder"])
            .arg(&source)
            .args(["-fs", "HFS+", "-format", "UDZO"])
            .arg(&dmg)
            .status()
            .unwrap();
        assert!(status.success());
        dmg
    }

    fn attached_under(dir: &Path) -> bool {
        let info = Command::new("hdiutil").arg("info").output().unwrap();
        let info = String::from_utf8_lossy(&info.stdout).into_owned();
        let dir = dir.canonicalize().unwrap();
        info.contains(dir.to_str().unwrap())
    }

    struct Setup {
        _root: TempDir,
        install_dir: PathBuf,
        work_dir: PathBuf,
        target: PathBuf,
        good: PathBuf,
        empty: PathBuf,
    }

    fn setup() -> Setup {
        let root = TempDir::new().unwrap();
        let shared = root.path().join("shared");
        let good = make_dmg(&shared, "good", &[("Specula.app/marker", NEW_MARKER)]);
        let empty = make_dmg(&shared, "empty", &[("README", "no app here")]);
        let install_dir = root.path().join("Applications");
        let target = install_dir.join(APP_NAME);
        write(&target.join("marker"), OLD_MARKER);
        let work_dir = root.path().join("work");
        fs::create_dir_all(&work_dir).unwrap();
        Setup {
            install_dir,
            work_dir,
            target,
            good,
            empty,
            _root: root,
        }
    }

    fn reset_target(s: &Setup) {
        let _ = fs::remove_dir_all(&s.install_dir);
        write(&s.target.join("marker"), OLD_MARKER);
    }

    // Summary: `install` swaps in the app of the disk image, leaves no staging copy, backup, mount
    // or mount point in the work directory, and every failure leaves the installed app as it was.
    #[test]
    #[cfg_attr(not(target_os = "macos"), ignore = "needs hdiutil and ditto")]
    fn install_swaps_the_app_and_leaves_the_old_one_on_failure() {
        // Arrange: An installed old app, a disk image that holds a new one, and one that does not.
        let s = setup();

        // Act: Install the good image.
        let result = install(&s.good, &s.target, &s.work_dir);

        // Assert: The app is the new one, the install directory holds only it, and the image is
        // detached.
        result.unwrap();
        assert_eq!(marker(&s.target), NEW_MARKER);
        assert_eq!(entries(&s.install_dir), [APP_NAME]);
        assert!(!attached_under(&s.work_dir));
        assert_eq!(entries(&s.work_dir), Vec::<String>::new());

        // Arrange: No app at the target, and stale staging and backup directories.
        reset_target(&s);
        fs::remove_dir_all(&s.target).unwrap();
        write(&s.install_dir.join(STAGING_NAME).join("stale"), "x");
        write(&s.install_dir.join(BACKUP_NAME).join("stale"), "x");

        // Act: Install.
        install(&s.good, &s.target, &s.work_dir).unwrap();

        // Assert: Only the new app is there, without anything from the stale staging directory.
        assert_eq!(marker(&s.target), NEW_MARKER);
        assert!(!s.target.join("stale").exists());
        assert_eq!(entries(&s.install_dir), [APP_NAME]);

        // Act: Install an image without `Specula.app`.
        reset_target(&s);
        let result = install(&s.empty, &s.target, &s.work_dir);

        // Assert: `NoApp`, the old app, nothing else in the directory, and no mount.
        assert!(matches!(result, Err(InstallError::NoApp)), "{result:?}");
        assert_eq!(marker(&s.target), OLD_MARKER);
        assert_eq!(entries(&s.install_dir), [APP_NAME]);
        assert!(!attached_under(&s.work_dir));

        // Act: Install a file that is not an image, and a missing file.
        let bogus = s.work_dir.join("bogus.dmg");
        write(&bogus, "not a disk image");
        let result = install(&bogus, &s.target, &s.work_dir);
        let missing = install(&s.work_dir.join("missing.dmg"), &s.target, &s.work_dir);

        // Assert: Both fail with `Mount` carrying hdiutil's reason, which differs per failure, and
        // leave the old app.
        assert!(
            matches!(&result, Err(InstallError::Mount(message)) if message.contains("attach failed")),
            "{result:?}"
        );
        assert!(
            matches!(&missing, Err(InstallError::Mount(message)) if message.contains("attach failed")),
            "{missing:?}"
        );
        let (Err(InstallError::Mount(bogus_reason)), Err(InstallError::Mount(missing_reason))) =
            (&result, &missing)
        else {
            panic!("{result:?} {missing:?}");
        };
        assert!(
            bogus_reason.contains("hdiutil: attach failed - "),
            "{bogus_reason}"
        );
        assert_ne!(bogus_reason, missing_reason);
        assert_eq!(marker(&s.target), OLD_MARKER);
        assert_eq!(entries(&s.install_dir), [APP_NAME]);
    }

    // Summary: When moving the new app into place fails, the old app is put back and the staging
    // copy is not left in the target's place.
    #[test]
    fn swap_puts_the_old_app_back_when_the_move_fails() {
        // Arrange: An old app, a staged new one, and a rename that fails on the second move.
        let root = TempDir::new().unwrap();
        let target = root.path().join(APP_NAME);
        let staging = root.path().join(STAGING_NAME);
        let backup = root.path().join(BACKUP_NAME);
        write(&target.join("marker"), OLD_MARKER);
        write(&staging.join("marker"), NEW_MARKER);
        let calls = Cell::new(0);
        let failing_second = |from: &Path, to: &Path| {
            calls.set(calls.get() + 1);
            if calls.get() == 2 {
                Err(io::Error::other("injected failure"))
            } else {
                fs::rename(from, to)
            }
        };

        // Act: Swap.
        let result = swap(&staging, &target, &backup, failing_second);

        // Assert: It fails with `Replace`, the target is the old app, and no backup remains.
        assert!(
            matches!(result, Err(InstallError::Replace(_))),
            "{result:?}"
        );
        assert_eq!(marker(&target), OLD_MARKER);
        assert!(!backup.exists());
    }

    // Summary: When moving the old app aside fails, nothing else is moved and nothing changes.
    #[test]
    fn swap_changes_nothing_when_the_old_app_cannot_be_moved() {
        // Arrange: An old app, a staged new one, and a rename that fails on its first call and
        // does nothing on later ones.
        let root = TempDir::new().unwrap();
        let target = root.path().join(APP_NAME);
        let staging = root.path().join(STAGING_NAME);
        let backup = root.path().join(BACKUP_NAME);
        write(&target.join("marker"), OLD_MARKER);
        write(&staging.join("marker"), NEW_MARKER);

        let calls = Cell::new(0);
        let failing_first = |_: &Path, _: &Path| {
            calls.set(calls.get() + 1);
            if calls.get() == 1 {
                Err(io::Error::other("injected failure"))
            } else {
                Ok(())
            }
        };

        // Act: Swap.
        let result = swap(&staging, &target, &backup, failing_first);

        // Assert: It fails after that one call, and both directories are as before.
        assert!(
            matches!(result, Err(InstallError::Replace(_))),
            "{result:?}"
        );
        assert_eq!(calls.get(), 1);
        assert_eq!(marker(&target), OLD_MARKER);
        assert_eq!(marker(&staging), NEW_MARKER);
    }

    // Summary: When copying the app fails, the half-made copy is removed, the old app stays, and
    // the image is detached.
    #[test]
    #[cfg_attr(not(target_os = "macos"), ignore = "needs hdiutil")]
    fn a_failed_copy_leaves_no_staging_copy_and_the_old_app() {
        // Arrange: An installed old app, and a copy that writes part of the new app and fails.
        let s = setup();
        let half_copy = |_: &Path, destination: &Path| {
            write(&destination.join("partial"), "x");
            Err(InstallError::Copy("injected failure".to_owned()))
        };

        // Act: Install.
        let result = install_with(&s.good, &s.target, &s.work_dir, half_copy);

        // Assert: It fails with `Copy`, only the old app is in the install directory, and the
        // image is detached.
        assert!(matches!(result, Err(InstallError::Copy(_))), "{result:?}");
        assert_eq!(marker(&s.target), OLD_MARKER);
        assert_eq!(entries(&s.install_dir), [APP_NAME]);
        assert!(!attached_under(&s.work_dir));
    }

    // Summary: `can_install_into` is true only for a target whose parent directory is writable,
    // false for a read-only or missing parent and for `/`, and its probe leaves nothing behind.
    #[test]
    fn can_install_into_needs_a_writable_parent() {
        // Arrange: A writable directory, a read-only one, and a missing one.
        let root = TempDir::new().unwrap();
        let writable = root.path().join("writable");
        let read_only = root.path().join("read-only");
        fs::create_dir_all(&writable).unwrap();
        fs::create_dir_all(&read_only).unwrap();
        fs::set_permissions(&read_only, fs::Permissions::from_mode(0o555)).unwrap();

        // Act & Assert: Only the writable one qualifies, and the probe leaves nothing.
        assert!(can_install_into(&writable.join(APP_NAME)));
        assert_eq!(entries(&writable), Vec::<String>::new());
        assert!(!can_install_into(&read_only.join(APP_NAME)));
        assert!(!can_install_into(
            &root.path().join("missing").join(APP_NAME)
        ));
        assert!(!can_install_into(Path::new("/")));

        fs::set_permissions(&read_only, fs::Permissions::from_mode(0o755)).unwrap();
    }
}

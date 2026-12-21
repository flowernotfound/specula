//! Writes out and loads the integration files that make zsh send prompt marks (OSC 133).

use std::ffi::{OsStr, OsString};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::Command;

const INTEGRATION_DIR: &str = "Library/Application Support/specula/shell-integration/zsh";
const ZDOTDIR: &str = "ZDOTDIR";
const ORIGINAL_ZDOTDIR: &str = "SPECULA_ZSH_ZDOTDIR";

const FILES: [(&str, &str); 2] = [
    (".zshenv", include_str!("shell_integration/zsh/.zshenv")),
    (
        "specula-integration.zsh",
        include_str!("shell_integration/zsh/specula-integration.zsh"),
    ),
];

impl Command {
    /// When the program is zsh, adds the environment variables that make it load the integration.
    /// `original_zdotdir` is the `ZDOTDIR` at the time Specula was started, passed as the place
    /// where zsh reads the user's configuration. Adds nothing for anything other than zsh, or when
    /// the files could not be written.
    pub fn with_shell_integration(
        mut self,
        home: &Path,
        original_zdotdir: Option<OsString>,
    ) -> Command {
        if !is_zsh(&self.program) {
            return self;
        }
        match install(home) {
            Ok(dir) => {
                self.env.push((ZDOTDIR.into(), dir.into()));
                if let Some(original) = original_zdotdir {
                    self.env.push((ORIGINAL_ZDOTDIR.into(), original));
                }
            }
            Err(error) => log::warn!("failed to write out the zsh integration: {error}"),
        }
        self
    }
}

fn is_zsh(program: &OsStr) -> bool {
    Path::new(program).file_name() == Some(OsStr::new("zsh"))
}

fn install(home: &Path) -> io::Result<PathBuf> {
    let dir = home.join(INTEGRATION_DIR);
    fs::create_dir_all(&dir)?;
    for (name, content) in FILES {
        let path = dir.join(name);
        if fs::read_to_string(&path).is_ok_and(|current| current == content) {
            continue;
        }
        let temporary = dir.join(format!(".{name}.{}.tmp", std::process::id()));
        fs::write(&temporary, content)?;
        fs::rename(&temporary, &path)?;
    }
    Ok(dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env_value(command: &Command, key: &str) -> Option<OsString> {
        command
            .env
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.clone())
    }

    // Summary: Only for zsh, the integration directory is set as ZDOTDIR.
    #[test]
    fn zdotdir_is_set_only_for_zsh() {
        // Arrange: Create a temporary HOME to write to.
        let home = tempfile::tempdir().unwrap();
        let integration_dir = home.path().join(INTEGRATION_DIR);

        for (program, expected) in [
            ("/bin/zsh", Some(integration_dir.as_os_str().to_owned())),
            (
                "/usr/local/bin/zsh",
                Some(integration_dir.as_os_str().to_owned()),
            ),
            ("/bin/bash", None),
            ("fish", None),
        ] {
            // Act: Add the integration for each shell.
            let command = Command::new(program).with_shell_integration(home.path(), None);

            // Assert: Only zsh has ZDOTDIR.
            assert_eq!(env_value(&command, ZDOTDIR), expected, "{program}");
        }
    }

    // Summary: Only when there is an original ZDOTDIR, it is passed to zsh under a different name.
    #[test]
    fn original_zdotdir_is_passed_under_another_name() {
        // Arrange: Create a temporary HOME.
        let home = tempfile::tempdir().unwrap();

        // Act: Add the integration with and without an original ZDOTDIR.
        let with = Command::new("/bin/zsh")
            .with_shell_integration(home.path(), Some("/users/zdot".into()));
        let without = Command::new("/bin/zsh").with_shell_integration(home.path(), None);

        // Assert: Only in the case with one, SPECULA_ZSH_ZDOTDIR holds the original value.
        assert_eq!(
            env_value(&with, ORIGINAL_ZDOTDIR),
            Some("/users/zdot".into())
        );
        assert_eq!(env_value(&without, ORIGINAL_ZDOTDIR), None);
    }

    // Summary: When writing is not possible, it continues without adding to the environment.
    #[test]
    fn unwritable_destination_adds_no_environment() {
        // Arrange: Make Library under HOME a file instead of a directory.
        let home = tempfile::tempdir().unwrap();
        fs::write(home.path().join("Library"), "").unwrap();

        // Act: Add the integration for zsh.
        let command = Command::new("/bin/zsh")
            .with_shell_integration(home.path(), Some("/users/zdot".into()));

        // Assert: No environment variables are added.
        assert_eq!(command, Command::new("/bin/zsh"));
    }

    // Summary: The written files match the embedded contents, and when the contents are the same, a
    // second write does not change the directory.
    #[test]
    fn install_writes_embedded_files_without_touching_identical_ones() {
        // Arrange: Write once to a temporary HOME and make the directory read-only.
        let home = tempfile::tempdir().unwrap();
        let dir = install(home.path()).unwrap();
        set_mode(&dir, 0o555);

        // Act: Write again.
        let result = install(home.path());

        // Assert: It succeeds even though it is read-only, and the contents match the embedded
        // ones.
        set_mode(&dir, 0o755);
        assert_eq!(result.unwrap(), dir);
        assert_eq!(fs::read_to_string(dir.join(".zshenv")).unwrap(), FILES[0].1);
        assert_eq!(
            fs::read_to_string(dir.join("specula-integration.zsh")).unwrap(),
            FILES[1].1
        );
    }

    // Summary: An old file whose contents differ from the embedded ones is rewritten.
    #[test]
    fn install_replaces_stale_files() {
        // Arrange: Place files with old contents.
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join(INTEGRATION_DIR);
        fs::create_dir_all(&dir).unwrap();
        for (name, _) in FILES {
            fs::write(dir.join(name), "# old\n").unwrap();
        }

        // Act: Write.
        install(home.path()).unwrap();

        // Assert: Both have the embedded contents, and no temporary file remains.
        for (name, content) in FILES {
            assert_eq!(fs::read_to_string(dir.join(name)).unwrap(), content);
        }
        assert_eq!(fs::read_dir(&dir).unwrap().count(), FILES.len());
    }

    fn set_mode(path: &Path, mode: u32) {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }
}

//! Shows a file or folder in Finder, or moves it to the Trash.

use std::io;
use std::path::Path;
use std::process::Command;

const OPEN_COMMAND: &str = "/usr/bin/open";

fn reveal_command(path: &Path) -> Command {
    let mut command = Command::new(OPEN_COMMAND);
    command.arg("-R").arg(path);
    command
}

/// Opens a Finder window with `path` selected. Waits for `open` to exit.
pub fn reveal(path: &Path) -> io::Result<()> {
    let status = reveal_command(path).status()?;
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "{OPEN_COMMAND} failed ({status})"
        )))
    }
}

/// Moves `path` to the Trash. It can block.
#[cfg(target_os = "macos")]
pub fn trash(path: &Path) -> io::Result<()> {
    use objc2_foundation::{NSFileManager, NSURL};

    let url = NSURL::from_file_path(path)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "not a file path"))?;
    NSFileManager::defaultManager()
        .trashItemAtURL_resultingItemURL_error(&url, None)
        .map_err(|error| io::Error::other(error.localizedDescription().to_string()))
}

#[cfg(not(target_os = "macos"))]
pub fn trash(_path: &Path) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    // Summary: Revealing passes `-R` and then the path as a single argument to `open`.
    #[test]
    fn reveal_command_selects_the_path_in_finder() {
        // Act: Build the command for a path with a space.
        let command = reveal_command(Path::new("/a b/c.txt"));

        // Assert: It runs `open` with `-R` and the unchanged path.
        assert_eq!(command.get_program(), "/usr/bin/open");
        assert_eq!(command.get_args().collect::<Vec<_>>(), ["-R", "/a b/c.txt"]);
    }

    // Summary: Moving a path that does not exist to the Trash fails with a message that names it.
    #[cfg(target_os = "macos")]
    #[test]
    fn trashing_a_missing_path_fails_with_a_message() {
        // Arrange: Create an empty temporary folder.
        let dir = tempfile::tempdir().unwrap();

        // Act: Trash a path that does not exist.
        let error = trash(&dir.path().join("no-such-entry.txt")).unwrap_err();

        // Assert: The error is not of the path, and its message names the entry.
        assert_eq!(error.kind(), io::ErrorKind::Other);
        assert!(error.to_string().contains("no-such-entry.txt"), "{error}");
    }
}

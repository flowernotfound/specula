//! Shows a file or folder in Finder.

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
}

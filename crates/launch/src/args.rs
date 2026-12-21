use std::ffi::OsString;
use std::fmt;
use std::path::{Path, PathBuf};

use project::{Position, position_candidates, position_from};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    Folder(PathBuf),
    /// `path` is a normalized absolute path.
    File {
        path: PathBuf,
        position: Option<Position>,
    },
}

#[derive(Debug, PartialEq, Eq)]
pub enum ArgsError {
    TooMany { count: usize },
    NotFound { path: PathBuf },
    FolderWithPosition { path: PathBuf },
    InvalidPosition { arg: String },
}

impl fmt::Display for ArgsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ArgsError::TooMany { count } => write!(
                f,
                "too many arguments ({count})\nhint: give one folder or file to open, for example `specula .` or `specula src/main.rs:42`"
            ),
            ArgsError::NotFound { path } => write!(
                f,
                "\"{}\" does not exist\nhint: give the path of an existing folder or file",
                path.display()
            ),
            ArgsError::FolderWithPosition { path } => write!(
                f,
                "\"{}\" is a folder, which cannot take a line and column",
                path.display()
            ),
            ArgsError::InvalidPosition { arg } => write!(
                f,
                "the line and column in \"{arg}\" must be integers of 1 or more\nhint: for example, `specula src/main.rs:42:7`"
            ),
        }
    }
}

impl std::error::Error for ArgsError {}

fn resolve_with_position(arg: &str, base: &Path) -> Result<Option<Target>, ArgsError> {
    for (path, line, column) in position_candidates(arg) {
        if path.is_empty() {
            continue;
        }
        let Ok(canonical) = base.join(path).canonicalize() else {
            continue;
        };
        if canonical.is_dir() {
            return Err(ArgsError::FolderWithPosition { path: canonical });
        }
        return match position_from(line, column) {
            Some(position) => Ok(Some(Target::File {
                path: canonical,
                position: Some(position),
            })),
            None => Err(ArgsError::InvalidPosition {
                arg: arg.to_owned(),
            }),
        };
    }
    Ok(None)
}

/// Returns `Ok(None)` when there are no arguments. With one argument, it first looks for the whole
/// argument as a path, and if that does not exist, strips a trailing `:line` or `:line:column` and
/// looks again. The path is resolved from `base` and normalized. Two or more arguments, a
/// nonexistent path, a line attached to a folder, and a line or column that is not an integer of at
/// least 1 are `Err`.
pub fn parse_args(
    args: impl IntoIterator<Item = OsString>,
    base: &Path,
) -> Result<Option<Target>, ArgsError> {
    let args: Vec<OsString> = args.into_iter().collect();
    let [arg] = args.as_slice() else {
        return match args.len() {
            0 => Ok(None),
            count => Err(ArgsError::TooMany { count }),
        };
    };
    let path = base.join(arg);
    if let Ok(canonical) = path.canonicalize() {
        return Ok(Some(if canonical.is_dir() {
            Target::Folder(canonical)
        } else {
            Target::File {
                path: canonical,
                position: None,
            }
        }));
    }
    if let Some(arg) = arg.to_str()
        && let Some(target) = resolve_with_position(arg, base)?
    {
        return Ok(Some(target));
    }
    Err(ArgsError::NotFound { path })
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    fn args(values: &[&str]) -> Vec<OsString> {
        values.iter().map(OsString::from).collect()
    }

    // Summary: With no arguments, no folder is specified.
    #[test]
    fn no_args_means_no_folder() {
        // Act & Assert: Empty arguments give `Ok(None)`.
        assert_eq!(parse_args(args(&[]), Path::new("/")), Ok(None));
    }

    // Summary: The absolute path of an existing folder is returned normalized.
    #[test]
    fn absolute_folder_is_canonicalized() {
        // Arrange: Create, inside a temporary folder, a path that contains `..` in the middle.
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("sub")).unwrap();
        let given = dir.path().join("sub").join("..").join("sub");

        // Act: Pass that path.
        let result = parse_args([given.into_os_string()], Path::new("/"));

        // Assert: It becomes the real path with `..` resolved.
        assert_eq!(
            result,
            Ok(Some(Target::Folder(
                dir.path().join("sub").canonicalize().unwrap()
            )))
        );
    }

    // Summary: A relative path is resolved from the launch location into an absolute path.
    #[test]
    fn relative_folder_is_resolved_from_base() {
        // Arrange: Create a folder inside a temporary folder.
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("sub")).unwrap();

        // Act: Pass a relative path, with the temporary folder as the launch location.
        let result = parse_args(args(&["sub"]), dir.path());

        // Assert: It becomes the normalized path of the folder inside the temporary folder.
        assert_eq!(
            result,
            Ok(Some(Target::Folder(
                dir.path().join("sub").canonicalize().unwrap()
            )))
        );
    }

    // Summary: A nonexistent path is an error.
    #[test]
    fn missing_path_is_error() {
        // Arrange: Create an empty temporary folder.
        let dir = tempfile::tempdir().unwrap();

        // Act: Pass a nonexistent name.
        let result = parse_args(args(&["missing"]), dir.path());

        // Assert: It is `NotFound`.
        assert_eq!(
            result,
            Err(ArgsError::NotFound {
                path: dir.path().join("missing")
            })
        );
    }

    fn file_target(path: PathBuf, position: Option<Position>) -> Result<Option<Target>, ArgsError> {
        Ok(Some(Target::File { path, position }))
    }

    fn line(line: u32) -> Option<Position> {
        Some(Position { line, column: None })
    }

    // Summary: A file is read as a normalized absolute path and position, with no position, with
    // only a line, or with a line and a column.
    #[test]
    fn file_forms_are_read_with_position() {
        // Arrange: Create a file inside a temporary folder.
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a.rs"), "").unwrap();
        let canonical = dir.path().join("a.rs").canonicalize().unwrap();

        // Act & Assert: With no position, with a line, and with a line and a column, in that order,
        // it reads correctly.
        assert_eq!(
            parse_args(args(&["a.rs"]), dir.path()),
            file_target(canonical.clone(), None)
        );
        assert_eq!(
            parse_args(args(&["a.rs:42"]), dir.path()),
            file_target(canonical.clone(), line(42))
        );
        assert_eq!(
            parse_args(args(&["a.rs:42:7"]), dir.path()),
            file_target(
                canonical,
                Some(Position {
                    line: 42,
                    column: Some(7)
                })
            )
        );
    }

    // Summary: An existing file whose name contains `:digits` is opened as is, not read as a
    // position.
    #[test]
    fn existing_file_named_with_colon_number_is_read_as_is() {
        // Arrange: Create files named `a:1` and `b:2:3`.
        let dir = tempfile::tempdir().unwrap();
        for name in ["a:1", "b:2:3"] {
            fs::write(dir.path().join(name), "").unwrap();
        }
        let canonical = |name: &str| dir.path().join(name).canonicalize().unwrap();

        // Act & Assert: The file with the whole name takes priority, and no position is attached.
        assert_eq!(
            parse_args(args(&["a:1"]), dir.path()),
            file_target(canonical("a:1"), None)
        );
        assert_eq!(
            parse_args(args(&["b:2:3"]), dir.path()),
            file_target(canonical("b:2:3"), None)
        );

        // Act & Assert: If no file has the whole name, the name with the tail stripped is looked
        // up.
        assert_eq!(
            parse_args(args(&["a:1:5"]), dir.path()),
            file_target(canonical("a:1"), line(5))
        );
    }

    // Summary: A nonexistent file is an error whether or not a position is given.
    #[test]
    fn missing_file_is_error() {
        // Arrange: Create an empty temporary folder.
        let dir = tempfile::tempdir().unwrap();

        // Act & Assert: It is `NotFound` both with and without a position.
        for arg in ["missing.rs", "missing.rs:3", "missing.rs:3:4", ":3"] {
            assert_eq!(
                parse_args(args(&[arg]), dir.path()),
                Err(ArgsError::NotFound {
                    path: dir.path().join(arg)
                }),
                "{arg}"
            );
        }
    }

    // Summary: A folder with a line attached is an error.
    #[test]
    fn folder_with_position_is_error() {
        // Arrange: Create a folder inside a temporary folder.
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("sub")).unwrap();

        // Act & Assert: It is `FolderWithPosition` with only a line and with a line and a column.
        for arg in ["sub:3", "sub:3:4"] {
            assert_eq!(
                parse_args(args(&[arg]), dir.path()),
                Err(ArgsError::FolderWithPosition {
                    path: dir.path().join("sub").canonicalize().unwrap()
                }),
                "{arg}"
            );
        }
    }

    // Summary: A line or column that is 0 or not a number is an error.
    #[test]
    fn zero_or_non_numeric_position_is_error() {
        // Arrange: Create a file inside a temporary folder.
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a.rs"), "").unwrap();

        // Act & Assert: A line or column of 0, and overflow, give `InvalidPosition`; a non-numeric
        // line or column, and an empty line, cannot be read as a position and give `NotFound`.
        for arg in ["a.rs:0", "a.rs:3:0", "a.rs:0:3", "a.rs:99999999999"] {
            assert_eq!(
                parse_args(args(&[arg]), dir.path()),
                Err(ArgsError::InvalidPosition {
                    arg: arg.to_owned()
                }),
                "{arg}"
            );
        }
        for arg in ["a.rs:x", "a.rs:3:x", "a.rs:-1", "a.rs:"] {
            assert!(
                matches!(
                    parse_args(args(&[arg]), dir.path()),
                    Err(ArgsError::NotFound { .. })
                ),
                "{arg}"
            );
        }
    }

    // Summary: Forms that cannot be read as a position (`::5`, full-width digits, and `:5` on an
    // empty path) give `NotFound` without stripping a position.
    #[test]
    fn unreadable_position_forms_are_not_found() {
        // Arrange: Create a temporary folder containing only `a.rs`.
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a.rs"), "").unwrap();

        // Act & Assert: All of them give `NotFound`.
        for arg in ["a.rs::5", "a.rs:５", "a.rs:3:５", ":5", ":5:3"] {
            assert_eq!(
                parse_args(args(&[arg]), dir.path()),
                Err(ArgsError::NotFound {
                    path: dir.path().join(arg)
                }),
                "{arg}"
            );
        }
    }

    // Summary: When `a.rs` does not exist but `a.rs:5` does, `a.rs:5:3` is read as line 3 (1-based)
    // of `a.rs:5`.
    #[test]
    fn line_and_column_form_falls_back_to_the_name_with_a_number() {
        // Arrange: Create a folder containing only `a.rs:5`.
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a.rs:5"), "").unwrap();

        // Act & Assert: The candidate with the shorter stripped part is used, giving
        // line 3 (1-based) of `a.rs:5`.
        assert_eq!(
            parse_args(args(&["a.rs:5:3"]), dir.path()),
            file_target(dir.path().join("a.rs:5").canonicalize().unwrap(), line(3))
        );
    }

    // Summary: When both `a.rs` and `a.rs:5` exist, `a.rs:5:3` is read as line 5 (1-based),
    // column 3 (1-based) of `a.rs`.
    #[test]
    fn longer_suffix_is_stripped_first() {
        // Arrange: Create a folder containing both `a.rs` and `a.rs:5`.
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a.rs"), "").unwrap();
        fs::write(dir.path().join("a.rs:5"), "").unwrap();

        // Act & Assert: The candidate with the longer stripped part is chosen first, and a line and
        // a column are attached.
        assert_eq!(
            parse_args(args(&["a.rs:5:3"]), dir.path()),
            file_target(
                dir.path().join("a.rs").canonicalize().unwrap(),
                Some(Position {
                    line: 5,
                    column: Some(3)
                })
            )
        );
    }

    // Summary: Two or more arguments are an error.
    #[test]
    fn two_args_is_error() {
        // Act & Assert: Two arguments give `TooMany` before any existence check.
        assert_eq!(
            parse_args(args(&["a", "b"]), Path::new("/")),
            Err(ArgsError::TooMany { count: 2 })
        );
    }

    // Summary: Every argument error is written in English as a cause line and, where useful, a
    // hint line.
    #[test]
    fn errors_are_in_english() {
        // Act & Assert: Each text is exactly the English sentence.
        assert_eq!(
            ArgsError::TooMany { count: 2 }.to_string(),
            "too many arguments (2)\nhint: give one folder or file to open, for example `specula .` or `specula src/main.rs:42`"
        );
        assert_eq!(
            ArgsError::NotFound {
                path: PathBuf::from("/a/b")
            }
            .to_string(),
            "\"/a/b\" does not exist\nhint: give the path of an existing folder or file"
        );
        assert_eq!(
            ArgsError::FolderWithPosition {
                path: PathBuf::from("/a")
            }
            .to_string(),
            "\"/a\" is a folder, which cannot take a line and column"
        );
        assert_eq!(
            ArgsError::InvalidPosition {
                arg: "a.rs:0".to_owned()
            }
            .to_string(),
            "the line and column in \"a.rs:0\" must be integers of 1 or more\nhint: for example, `specula src/main.rs:42:7`"
        );
    }
}

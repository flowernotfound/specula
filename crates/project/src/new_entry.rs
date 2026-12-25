//! Checks the name typed for a new or renamed file or folder, and creates or renames it.

use std::ffi::OsString;
use std::fs::{self, OpenOptions};
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use crate::EntryKind;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NameCheck {
    /// The name can be created at `path`, which is the checked folder joined with the name.
    Ok {
        path: PathBuf,
        kind: EntryKind,
        warning: Option<NameWarning>,
    },
    Empty,
    /// The name is the one the renamed entry already has.
    Unchanged,
    Error(NameError),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NameError {
    Blank,
    Invalid,
    Exists,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NameWarning {
    Whitespace,
}

/// Checks `name` as typed for an entry under `dir`. Leading `/` is dropped. Other `/` separate
/// folders, and those that exist have their spelling on disk in the path. A trailing `/` makes
/// the kind `Dir` whatever `requested` is. Surrounding whitespace stays in the path and only adds
/// a warning.
pub fn check_name(dir: &Path, name: &str, requested: EntryKind) -> NameCheck {
    check(dir, name, requested, None)
}

/// Checks `name` as typed for the entry at `from`, relative to the folder that holds it, in the
/// same way as `check_name`. A trailing `/` and a place inside `from` itself are invalid. A name
/// that only changes the letter case of `from` is not taken as existing.
pub fn check_rename(from: &Path, name: &str) -> NameCheck {
    let Some(dir) = from.parent() else {
        return NameCheck::Error(NameError::Invalid);
    };
    if from.file_name().is_some_and(|old| old == name) {
        return NameCheck::Unchanged;
    }
    let kind = if from.is_dir() {
        EntryKind::Dir
    } else {
        EntryKind::File
    };
    match check(dir, name, kind, Some(from)) {
        NameCheck::Ok { .. } if name.ends_with('/') => NameCheck::Error(NameError::Invalid),
        NameCheck::Ok { path, .. } if path == from => NameCheck::Unchanged,
        NameCheck::Ok { path, .. } if path.starts_with(from) => {
            NameCheck::Error(NameError::Invalid)
        }
        check => check,
    }
}

fn check(dir: &Path, name: &str, requested: EntryKind, from: Option<&Path>) -> NameCheck {
    if name.is_empty() {
        return NameCheck::Empty;
    }
    if name.trim().is_empty() {
        return NameCheck::Error(NameError::Blank);
    }
    let relative = name.trim_start_matches('/');
    let parts: Vec<&str> = relative
        .split('/')
        .filter(|part| !part.is_empty())
        .collect();
    if parts.is_empty()
        || name.contains('\0')
        || parts.iter().any(|part| matches!(*part, "." | ".."))
    {
        return NameCheck::Error(NameError::Invalid);
    }
    let mut path = dir.to_path_buf();
    for (index, part) in parts.iter().enumerate() {
        path.push(part);
        let is_last = index + 1 == parts.len();
        let taken = path.symlink_metadata().is_ok()
            && !(is_last && from.is_some_and(|from| from == path || is_same_entry(from, &path)));
        if taken && (is_last || !path.is_dir()) {
            return NameCheck::Error(NameError::Exists);
        }
        if !is_last && let Some(spelled) = spelling_on_disk(&path) {
            path.set_file_name(spelled);
        }
    }
    let kind = if relative.ends_with('/') {
        EntryKind::Dir
    } else {
        requested
    };
    let warning = (name.trim() != name).then_some(NameWarning::Whitespace);
    NameCheck::Ok {
        path,
        kind,
        warning,
    }
}

fn spelling_on_disk(path: &Path) -> Option<OsString> {
    let typed = path.file_name()?;
    let found = path.symlink_metadata().ok()?;
    let mut same_file = None;
    for entry in fs::read_dir(path.parent()?).ok()?.flatten() {
        if entry.file_name() == typed {
            return Some(entry.file_name());
        }
        if entry
            .metadata()
            .is_ok_and(|other| (other.dev(), other.ino()) == (found.dev(), found.ino()))
        {
            same_file = Some(entry.file_name());
        }
    }
    same_file
}

/// Whether `to` spells the directory entry `from` in another way, as a change of letter case does
/// on a volume that ignores it. A hard link to `from` is another entry.
fn is_same_entry(from: &Path, to: &Path) -> bool {
    let id = |path: &Path| {
        let found = path.symlink_metadata().ok()?;
        Some((found.dev(), found.ino()))
    };
    let (Some(typed), Some(dir)) = (to.file_name(), to.parent()) else {
        return false;
    };
    id(from).is_some()
        && id(from) == id(to)
        && from.parent().and_then(id) == id(dir)
        && fs::read_dir(dir)
            .is_ok_and(|entries| entries.flatten().all(|entry| entry.file_name() != typed))
}

/// Creates the missing parent folders, then moves the entry at `from` to `to`. Returns
/// `AlreadyExists` when something else is at `to`, and leaves both as they are. Something put at
/// `to` by another process between that check and the move is overwritten.
pub fn rename_entry(from: &Path, to: &Path) -> io::Result<()> {
    from.symlink_metadata()?;
    if let Some(parent) = to.parent() {
        fs::create_dir_all(parent)?;
    }
    if to.symlink_metadata().is_ok() && !is_same_entry(from, to) {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    fs::rename(from, to)
}

/// Where `path` is after the entry at `from` moved to `to`, or `None` when `path` is neither
/// `from` nor under it.
pub fn moved_path(path: &Path, from: &Path, to: &Path) -> Option<PathBuf> {
    let below = path.strip_prefix(from).ok()?;
    Some(if below.as_os_str().is_empty() {
        to.to_path_buf()
    } else {
        to.join(below)
    })
}

/// Creates the missing parent folders, then an empty file or a folder at `path`. Returns
/// `AlreadyExists` when something is at `path`, and leaves it as it is.
pub fn create_entry(path: &Path, kind: EntryKind) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    match kind {
        EntryKind::File => OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
            .map(drop),
        EntryKind::Dir => fs::create_dir(path),
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;

    use tempfile::TempDir;

    use super::*;

    fn folder() -> (TempDir, PathBuf) {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        fs::create_dir(root.join("sub")).unwrap();
        fs::write(root.join("a.txt"), "kept").unwrap();
        (temp, root)
    }

    fn ok(path: PathBuf, kind: EntryKind, warning: Option<NameWarning>) -> NameCheck {
        NameCheck::Ok {
            path,
            kind,
            warning,
        }
    }

    // Summary: Only an empty name is `Empty`, and a name of only whitespace is the `Blank` error.
    #[test]
    fn empty_and_blank_names_are_told_apart() {
        // Arrange: Make a folder.
        let (_temp, root) = folder();

        // Act & Assert: Check the empty name and names of whitespace.
        assert_eq!(check_name(&root, "", EntryKind::File), NameCheck::Empty);
        for name in [" ", "   ", "\t", "\u{3000}"] {
            assert_eq!(
                check_name(&root, name, EntryKind::File),
                NameCheck::Error(NameError::Blank),
                "{name:?}"
            );
        }
    }

    // Summary: Whitespace around a name adds a warning and stays in the path.
    #[test]
    fn surrounding_whitespace_is_warned_and_kept() {
        // Arrange: Make a folder.
        let (_temp, root) = folder();

        for name in [" b.txt", "b.txt ", " b.txt "] {
            // Act: Check the name.
            let check = check_name(&root, name, EntryKind::File);

            // Assert: The path has the name as typed, with the warning.
            assert_eq!(
                check,
                ok(
                    root.join(name),
                    EntryKind::File,
                    Some(NameWarning::Whitespace)
                ),
                "{name:?}"
            );
        }
    }

    // Summary: Leading slashes are dropped, so the path stays under the folder.
    #[test]
    fn leading_slashes_are_dropped() {
        // Arrange: Make a folder.
        let (_temp, root) = folder();

        // Act: Check a name that starts with slashes.
        let check = check_name(&root, "//b.txt", EntryKind::File);

        // Assert: The path is under the folder.
        assert_eq!(check, ok(root.join("b.txt"), EntryKind::File, None));
    }

    // Summary: A name with a `.` or `..` part, a NUL, or nothing but slashes is invalid.
    #[test]
    fn dot_parts_and_nul_are_invalid() {
        // Arrange: Make a folder.
        let (_temp, root) = folder();

        for name in [".", "..", "../x", "a/../x", "sub/.", "a\0b", "/"] {
            // Act: Check the name.
            let check = check_name(&root, name, EntryKind::File);

            // Assert: It is invalid.
            assert_eq!(check, NameCheck::Error(NameError::Invalid), "{name:?}");
        }
    }

    // Summary: A slash in the middle names folders on the way, and a trailing slash or a requested
    // folder makes a folder.
    #[test]
    fn slashes_name_folders() {
        // Arrange: Make a folder.
        let (_temp, root) = folder();

        // Act & Assert: Nested names give nested files, and `new/` or a requested folder gives a
        // folder.
        assert_eq!(
            check_name(&root, "a/b.txt", EntryKind::File),
            ok(root.join("a/b.txt"), EntryKind::File, None)
        );
        assert_eq!(
            check_name(&root, "sub/b.txt", EntryKind::File),
            ok(root.join("sub/b.txt"), EntryKind::File, None)
        );
        assert_eq!(
            check_name(&root, "new/", EntryKind::File),
            ok(root.join("new"), EntryKind::Dir, None)
        );
        assert_eq!(
            check_name(&root, "new", EntryKind::Dir),
            ok(root.join("new"), EntryKind::Dir, None)
        );
    }

    // Summary: A folder on the way typed in another case has its spelling on disk, where the
    // volume ignores case.
    #[test]
    fn folders_on_the_way_keep_their_spelling() {
        // Arrange: Make a folder, and see whether the volume ignores case.
        let (_temp, root) = folder();
        let spelled = if root.join("SUB").is_dir() {
            "sub/b.txt"
        } else {
            "SUB/b.txt"
        };

        // Act: Check a name under the folder in upper case.
        let check = check_name(&root, "SUB/b.txt", EntryKind::File);

        // Assert: The path has the folder as it is on disk.
        assert_eq!(check, ok(root.join(spelled), EntryKind::File, None));
    }

    // Summary: A name is taken when its path exists, or when a part on the way is not a folder.
    #[test]
    fn taken_paths_are_reported() {
        // Arrange: A folder, a file, and a link that points nowhere.
        let (_temp, root) = folder();
        symlink(root.join("nowhere"), root.join("broken")).unwrap();

        for name in ["a.txt", "sub", "sub/", "a.txt/b", "broken", "broken/b"] {
            // Act: Check the name.
            let check = check_name(&root, name, EntryKind::File);

            // Assert: It already exists.
            assert_eq!(check, NameCheck::Error(NameError::Exists), "{name:?}");
        }
    }

    // Summary: Creating makes the folders on the way and then the file or the folder.
    #[test]
    fn create_entry_makes_parents() {
        // Arrange: Make a folder.
        let (_temp, root) = folder();

        // Act: Create a nested file and a nested folder.
        create_entry(&root.join("x/y.txt"), EntryKind::File).unwrap();
        create_entry(&root.join("z/w"), EntryKind::Dir).unwrap();

        // Assert: Both exist with their kinds, and the file is empty.
        assert_eq!(fs::read_to_string(root.join("x/y.txt")).unwrap(), "");
        assert!(root.join("z/w").is_dir());
    }

    // Summary: Creating over an existing file or folder fails and keeps what is there.
    #[test]
    fn create_entry_does_not_overwrite() {
        // Arrange: A file that appears after its name was checked as free.
        let (_temp, root) = folder();
        let path = root.join("late.txt");
        assert!(matches!(
            check_name(&root, "late.txt", EntryKind::File),
            NameCheck::Ok { .. }
        ));
        fs::write(&path, "someone else's").unwrap();

        // Act: Create the file, and create a folder that exists.
        let file = create_entry(&path, EntryKind::File);
        let dir = create_entry(&root.join("sub"), EntryKind::Dir);

        // Assert: Both fail as existing, and the content stays.
        assert_eq!(file.unwrap_err().kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(dir.unwrap_err().kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read_to_string(&path).unwrap(), "someone else's");
    }

    fn names_in(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    // Summary: The name the entry already has is `Unchanged`, also with a leading slash.
    #[test]
    fn the_same_name_is_unchanged() {
        // Arrange: Make a folder.
        let (_temp, root) = folder();

        for (from, name) in [("a.txt", "a.txt"), ("a.txt", "/a.txt"), ("sub", "sub")] {
            // Act: Check the name for that entry.
            let check = check_rename(&root.join(from), name);

            // Assert: Nothing is to be done.
            assert_eq!(check, NameCheck::Unchanged, "{name:?}");
        }
    }

    // Summary: A new name is checked in the folder that holds the entry, and gets its kind.
    #[test]
    fn a_new_name_is_checked_beside_the_entry() {
        // Arrange: Make a folder with a file in a sub folder.
        let (_temp, root) = folder();
        fs::write(root.join("sub/in.txt"), "").unwrap();

        // Act & Assert: A free name is fine for a file and for a folder.
        assert_eq!(
            check_rename(&root.join("sub/in.txt"), "out.txt"),
            ok(root.join("sub/out.txt"), EntryKind::File, None)
        );
        assert_eq!(
            check_rename(&root.join("sub"), "new/dir"),
            ok(root.join("new/dir"), EntryKind::Dir, None)
        );

        // Assert: A taken name is an error.
        assert_eq!(
            check_rename(&root.join("sub"), "a.txt"),
            NameCheck::Error(NameError::Exists)
        );
    }

    // Summary: A trailing slash and a place inside the renamed folder are invalid.
    #[test]
    fn a_trailing_slash_and_the_inside_of_itself_are_invalid() {
        // Arrange: Make a folder.
        let (_temp, root) = folder();

        for (from, name) in [("a.txt", "b/"), ("sub", "sub/"), ("sub", "sub/in")] {
            // Act: Check the name for that entry.
            let check = check_rename(&root.join(from), name);

            // Assert: The name can't be used.
            assert_eq!(check, NameCheck::Error(NameError::Invalid), "{name:?}");
        }
    }

    // Summary: A change of letter case only is allowed and renames the entry.
    #[test]
    fn a_change_of_case_only_renames() {
        // Arrange: Make a folder.
        let (_temp, root) = folder();

        // Act: Check the name in other letter case, then rename.
        let check = check_rename(&root.join("a.txt"), "A.txt");
        rename_entry(&root.join("a.txt"), &root.join("A.txt")).unwrap();

        // Assert: The name is fine, and the entry now has it.
        assert_eq!(check, ok(root.join("A.txt"), EntryKind::File, None));
        assert_eq!(names_in(&root), ["A.txt", "sub"]);
    }

    // Summary: A hard link to the renamed file is another entry, so its name is taken.
    #[test]
    fn a_hard_link_to_the_file_is_taken() {
        // Arrange: Link `b.txt` to `a.txt`.
        let (_temp, root) = folder();
        fs::hard_link(root.join("a.txt"), root.join("b.txt")).unwrap();

        // Act: Check the link's name, and rename onto it.
        let check = check_rename(&root.join("a.txt"), "b.txt");
        let renamed = rename_entry(&root.join("a.txt"), &root.join("b.txt"));

        // Assert: Both refuse.
        assert_eq!(check, NameCheck::Error(NameError::Exists));
        assert_eq!(renamed.unwrap_err().kind(), io::ErrorKind::AlreadyExists);
    }

    // Summary: Renaming moves the entry and makes the missing folders.
    #[test]
    fn renaming_makes_the_missing_folders() {
        // Arrange: Make a folder.
        let (_temp, root) = folder();

        // Act: Rename into folders that are not there.
        rename_entry(&root.join("a.txt"), &root.join("x/y/b.txt")).unwrap();

        // Assert: The contents moved there.
        assert_eq!(fs::read_to_string(root.join("x/y/b.txt")).unwrap(), "kept");
        assert_eq!(names_in(&root), ["sub", "x"]);
    }

    // Summary: A file put at the new name after the check is not overwritten.
    #[test]
    fn renaming_does_not_overwrite_what_appeared_after_the_check() {
        // Arrange: Check a free name, then put a file there.
        let (_temp, root) = folder();
        let check = check_rename(&root.join("a.txt"), "b.txt");
        fs::write(root.join("b.txt"), "theirs").unwrap();

        // Act: Rename to the checked name.
        let renamed = rename_entry(&root.join("a.txt"), &root.join("b.txt"));

        // Assert: It fails, and both files are as they were.
        assert_eq!(check, ok(root.join("b.txt"), EntryKind::File, None));
        assert_eq!(renamed.unwrap_err().kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read_to_string(root.join("a.txt")).unwrap(), "kept");
        assert_eq!(fs::read_to_string(root.join("b.txt")).unwrap(), "theirs");
    }

    // Summary: Only the moved entry and what is under it get a new path.
    #[test]
    fn moved_paths_follow_the_entry() {
        // Act & Assert: Move a folder and ask where paths are.
        let moved = |path| moved_path(Path::new(path), Path::new("/r/a"), Path::new("/r/b"));
        assert_eq!(moved("/r/a"), Some(PathBuf::from("/r/b")));
        assert_eq!(moved("/r/a/c"), Some(PathBuf::from("/r/b/c")));
        assert_eq!(moved("/r/ab"), None);
        assert_eq!(moved("/r/a").unwrap().as_os_str(), "/r/b");
    }
}

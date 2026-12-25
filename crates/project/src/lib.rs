//! Reads the contents of the project folder, and handles line and column positions and path
//! display.

use std::collections::HashSet;
use std::ffi::OsString;
use std::fmt;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use ignore::WalkBuilder;

pub mod display;
mod name_entry;
mod position;
mod search;
mod text;
pub use name_entry::{
    NameCheck, NameError, NameWarning, check_name, check_rename, create_entry, moved_path,
    rename_entry,
};
pub use position::{Position, position_candidates, position_from, split_position};
pub use search::{
    FileMatches, LineMatch, Matcher, SearchError, SearchQuery, clip_line, compile, find_all, search,
};
pub use text::{Edit, Indent, LineEnding, TextFile, detect_indent, utf16_len, utf16_to_byte};

const HIDDEN_NAMES: [&str; 2] = [".git", ".DS_Store"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntryKind {
    File,
    Dir,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub name: OsString,
    pub path: PathBuf,
    pub kind: EntryKind,
    pub ignored: bool,
}

/// True when the components of `path` relative to `root` include a name in `HIDDEN_NAMES`.
/// Returns false for a path outside `root`.
pub fn is_hidden_path(root: &Path, path: &Path) -> bool {
    path.strip_prefix(root).is_ok_and(|relative| {
        relative.components().any(|part| {
            HIDDEN_NAMES
                .iter()
                .any(|hidden| part.as_os_str() == *hidden)
        })
    })
}

/// Returns the direct children of `dir`, directories first, then by name ignoring case. Returns
/// `InvalidInput` when `dir` is outside `root`, and `Err` when it cannot be read. `.git` and
/// `.DS_Store` are not returned. When `dir_ignored` is true, everything is returned as excluded.
pub fn read_dir(root: &Path, dir: &Path, dir_ignored: bool) -> io::Result<Vec<Entry>> {
    if !dir.starts_with(root) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "dir must be a directory inside root",
        ));
    }
    let mut entries = Vec::new();
    for item in std::fs::read_dir(dir)? {
        let item = item?;
        let name = item.file_name();
        if HIDDEN_NAMES.iter().any(|hidden| name == *hidden) {
            continue;
        }
        let path = item.path();
        let kind = if path.is_dir() {
            EntryKind::Dir
        } else {
            EntryKind::File
        };
        entries.push(Entry {
            name,
            path,
            kind,
            ignored: dir_ignored,
        });
    }
    if !dir_ignored {
        let kept = names_not_ignored(dir);
        for entry in &mut entries {
            entry.ignored = !kept.contains(&entry.name);
        }
    }
    entries.sort_by_cached_key(|entry| {
        (
            entry.kind == EntryKind::File,
            entry.name.to_string_lossy().to_lowercase(),
            entry.name.clone(),
        )
    });
    Ok(entries)
}

fn names_not_ignored(dir: &Path) -> HashSet<OsString> {
    WalkBuilder::new(dir)
        .max_depth(Some(1))
        .hidden(false)
        .build()
        .filter_map(Result::ok)
        .filter(|entry| entry.depth() == 1)
        .map(|entry| entry.file_name().to_owned())
        .collect()
}

/// Returns the files under `root` as paths relative to `root` (the order is not fixed). Files
/// excluded by `.gitignore` and similar, and `.git` and `.DS_Store`, are not included. In a folder
/// without `.git`, `.gitignore` has no effect and the handling matches `read_dir`. Files starting
/// with a dot are included, links are not followed, and a link that points to a file counts as one
/// entry.
pub fn list_files(root: &Path) -> Vec<PathBuf> {
    let (sender, receiver) = std::sync::mpsc::channel();
    WalkBuilder::new(root)
        .hidden(false)
        .follow_links(false)
        .filter_entry(|entry| {
            !HIDDEN_NAMES
                .iter()
                .any(|hidden| entry.file_name() == *hidden)
        })
        .build_parallel()
        .run(|| {
            let sender = sender.clone();
            Box::new(move |entry| {
                if let Ok(entry) = entry
                    && entry.depth() > 0
                    && is_file_like(&entry)
                    && let Ok(relative) = entry.path().strip_prefix(root)
                {
                    sender.send(relative.to_path_buf()).ok();
                }
                ignore::WalkState::Continue
            })
        });
    drop(sender);
    receiver.into_iter().collect()
}

fn is_file_like(entry: &ignore::DirEntry) -> bool {
    match entry.file_type() {
        Some(kind) if kind.is_symlink() => entry.path().is_file(),
        Some(kind) => kind.is_file(),
        None => false,
    }
}

pub const MAX_FILE_BYTES: u64 = 20 * 1024 * 1024;
const BINARY_PROBE_BYTES: usize = 8_000;
const WRITE_BUFFER_BYTES: usize = 64 * 1024;

#[derive(Debug)]
pub enum ReadFileError {
    TooLarge { bytes: u64 },
    Binary,
    Io(io::Error),
}

impl fmt::Display for ReadFileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ReadFileError::TooLarge { bytes } => write!(f, "{bytes} bytes is too large"),
            ReadFileError::Binary => write!(f, "file is binary"),
            ReadFileError::Io(error) => error.fmt(f),
        }
    }
}

impl From<io::Error> for ReadFileError {
    fn from(error: io::Error) -> Self {
        ReadFileError::Io(error)
    }
}

/// Reads as UTF-8. Invalid bytes are replaced with U+FFFD.
/// Returns `Err` when the size exceeds `MAX_FILE_BYTES` or there is a NUL in the first 8,000 bytes.
pub fn read_text_file(path: &Path) -> Result<TextFile, ReadFileError> {
    let mut file = File::open(path)?;
    let bytes = file.metadata()?.len();
    if bytes > MAX_FILE_BYTES {
        return Err(ReadFileError::TooLarge { bytes });
    }
    let mut buffer = Vec::with_capacity(bytes as usize);
    Read::by_ref(&mut file)
        .take(MAX_FILE_BYTES + 1)
        .read_to_end(&mut buffer)?;
    if buffer.len() as u64 > MAX_FILE_BYTES {
        return Err(ReadFileError::TooLarge {
            bytes: buffer.len() as u64,
        });
    }
    if buffer[..buffer.len().min(BINARY_PROBE_BYTES)].contains(&0) {
        return Err(ReadFileError::Binary);
    }
    let (text, utf8) = match String::from_utf8(buffer) {
        Ok(text) => (text, true),
        Err(error) => (
            String::from_utf8_lossy(error.as_bytes()).into_owned(),
            false,
        ),
    };
    Ok(TextFile::new(text).with_utf8(utf8))
}

/// Opens `path` (creating it if missing, truncating it to length 0 if present) and writes the
/// content of the document as it is. Line endings are left unchanged. Returns the metadata of the
/// written file.
pub fn write_text_file(path: &Path, file: &TextFile) -> io::Result<fs::Metadata> {
    let mut out = io::BufWriter::with_capacity(WRITE_BUFFER_BYTES, File::create(path)?);
    for chunk in file.chunks() {
        out.write_all(chunk.as_bytes())?;
    }
    out.into_inner()?.metadata()
}

/// Removes the file at `left` when it is the file `written` describes and `kept` is another one,
/// as after a write to the old path of a file that was moved to `kept`.
pub fn remove_left_behind(left: &Path, kept: &Path, written: &fs::Metadata) -> io::Result<()> {
    let is_written = |path: &Path| {
        path.symlink_metadata()
            .is_ok_and(|found| (found.dev(), found.ino()) == (written.dev(), written.ino()))
    };
    if is_written(left) && !is_written(kept) {
        fs::remove_file(left)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::{PermissionsExt, symlink};

    use tempfile::TempDir;

    use super::*;

    fn repo() -> (TempDir, PathBuf) {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        fs::create_dir(root.join(".git")).unwrap();
        (temp, root)
    }

    // Summary: Only a path whose components include `.git` or `.DS_Store` is a hidden path.
    #[test]
    fn hidden_paths_contain_git_or_ds_store_below_root() {
        // Act & Assert: Check whether the components under root include a hidden name.
        let root = Path::new("/r");
        assert!(is_hidden_path(root, Path::new("/r/.git")));
        assert!(is_hidden_path(root, Path::new("/r/.git/objects/ab")));
        assert!(is_hidden_path(root, Path::new("/r/a/.DS_Store")));
        assert!(!is_hidden_path(root, Path::new("/r/a/.gitignore")));
        assert!(!is_hidden_path(root, Path::new("/r/src/main.rs")));

        // Assert: A path outside root is not hidden, whatever its name.
        assert!(!is_hidden_path(root, Path::new("/other/.git/x")));

        // Assert: The name of root itself does not count.
        assert!(!is_hidden_path(
            Path::new("/r/.git"),
            Path::new("/r/.git/x")
        ));
    }

    fn names(entries: &[Entry]) -> Vec<String> {
        entries
            .iter()
            .map(|entry| entry.name.to_string_lossy().into_owned())
            .collect()
    }

    fn ignored_names(entries: &[Entry]) -> Vec<String> {
        entries
            .iter()
            .filter(|entry| entry.ignored)
            .map(|entry| entry.name.to_string_lossy().into_owned())
            .collect()
    }

    // Summary: Directories come first, and names are ordered ignoring case.
    #[test]
    fn entries_list_directories_first_then_names_case_insensitively() {
        // Arrange: Create files and directories with mixed upper and lower case.
        let (_temp, root) = repo();
        for dir in ["beta", "Alpha", "_under"] {
            fs::create_dir(root.join(dir)).unwrap();
        }
        for file in ["b.txt", "A.txt", "c.txt", ".hidden"] {
            fs::write(root.join(file), "").unwrap();
        }

        // Act: Read the direct children of root.
        let entries = read_dir(&root, &root, false).unwrap();

        // Assert: Three directories come first, followed by four files.
        assert_eq!(
            names(&entries),
            [
                "_under", "Alpha", "beta", ".hidden", "A.txt", "b.txt", "c.txt"
            ]
        );
        assert_eq!(entries[0].kind, EntryKind::Dir);
        assert_eq!(entries[3].kind, EntryKind::File);
        assert_eq!(entries[1].path, root.join("Alpha"));
    }

    // Summary: `.git` and `.DS_Store` are not returned, and other dot-prefixed entries are.
    #[test]
    fn git_directory_and_ds_store_are_not_listed() {
        // Arrange: `.git`, `.DS_Store`, `.github`, and `.env` exist.
        let (_temp, root) = repo();
        fs::create_dir(root.join(".github")).unwrap();
        fs::write(root.join(".DS_Store"), "").unwrap();
        fs::write(root.join(".env"), "").unwrap();

        // Act: Read the direct children of root.
        let entries = read_dir(&root, &root, false).unwrap();

        // Assert: Only `.github` and `.env` are returned.
        assert_eq!(names(&entries), [".github", ".env"]);
    }

    // Summary: Files and directories matching the root `.gitignore` are marked as excluded.
    #[test]
    fn root_gitignore_marks_files_and_directories() {
        // Arrange: Exclude `target/` and `*.log`.
        let (_temp, root) = repo();
        fs::write(root.join(".gitignore"), "target/\n*.log\n").unwrap();
        fs::create_dir(root.join("target")).unwrap();
        fs::create_dir(root.join("src")).unwrap();
        fs::write(root.join("a.log"), "").unwrap();
        fs::write(root.join("a.rs"), "").unwrap();

        // Act: Read the direct children of root.
        let entries = read_dir(&root, &root, false).unwrap();

        // Assert: Only `target` and `a.log` are excluded.
        assert_eq!(ignored_names(&entries), ["target", "a.log"]);
    }

    // Summary: A nested `.gitignore` affects only the inside of its own directory.
    #[test]
    fn nested_gitignore_applies_inside_its_directory() {
        // Arrange: Exclude `secret.txt` in the `.gitignore` of sub, and put a file with the same
        // name in root.
        let (_temp, root) = repo();
        let sub = root.join("sub");
        fs::create_dir(&sub).unwrap();
        fs::write(sub.join(".gitignore"), "secret.txt\n").unwrap();
        fs::write(sub.join("secret.txt"), "").unwrap();
        fs::write(sub.join("open.txt"), "").unwrap();
        fs::write(root.join("secret.txt"), "").unwrap();

        // Act: Read the direct children of sub and of root.
        let in_sub = read_dir(&root, &sub, false).unwrap();
        let in_root = read_dir(&root, &root, false).unwrap();

        // Assert: Only `secret.txt` in sub is excluded, and the one in root is not.
        assert_eq!(ignored_names(&in_sub), ["secret.txt"]);
        assert_eq!(ignored_names(&in_root), Vec::<String>::new());
    }

    // Summary: The `.gitignore` of a parent directory also affects the child directories that are
    // opened.
    #[test]
    fn parent_gitignore_applies_in_child_directory() {
        // Arrange: Exclude `*.tmp` in the `.gitignore` of root, and put `x.tmp` and `x.rs` deep
        // inside.
        let (_temp, root) = repo();
        fs::write(root.join(".gitignore"), "*.tmp\n").unwrap();
        let deep = root.join("a").join("b");
        fs::create_dir_all(&deep).unwrap();
        fs::write(deep.join("x.tmp"), "").unwrap();
        fs::write(deep.join("x.rs"), "").unwrap();

        // Act: Read the direct children of the deep directory.
        let entries = read_dir(&root, &deep, false).unwrap();

        // Assert: Only `x.tmp` is excluded.
        assert_eq!(ignored_names(&entries), ["x.tmp"]);
    }

    // Summary: The contents of an excluded directory are all returned as excluded.
    #[test]
    fn contents_of_ignored_directory_are_all_ignored() {
        // Arrange: Put a file and a directory inside the excluded `target`.
        let (_temp, root) = repo();
        fs::write(root.join(".gitignore"), "target/\n").unwrap();
        let target = root.join("target");
        fs::create_dir_all(target.join("debug")).unwrap();
        fs::write(target.join("out.bin"), "").unwrap();

        // Act: Read `target` as excluded.
        let entries = read_dir(&root, &target, true).unwrap();

        // Assert: Both are excluded.
        assert_eq!(names(&entries), ["debug", "out.bin"]);
        assert_eq!(ignored_names(&entries), ["debug", "out.bin"]);
    }

    // Summary: A directory that cannot be read gives an error rather than an empty list.
    #[test]
    fn unreadable_directory_is_an_error() {
        // Arrange: Create a directory with its permissions removed.
        let (_temp, root) = repo();
        let locked = root.join("locked");
        fs::create_dir(&locked).unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();

        // Act: Read that directory.
        let result = read_dir(&root, &locked, false);
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();

        // Assert: A permission error is returned.
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
    }

    // Summary: A symbolic link whose target is a directory is returned as a directory.
    #[test]
    fn symlink_to_directory_is_a_directory() {
        // Arrange: Create a link to a directory, a link to a file, and a broken link.
        let (_temp, root) = repo();
        fs::create_dir(root.join("real")).unwrap();
        fs::write(root.join("file"), "").unwrap();
        symlink(root.join("real"), root.join("dir-link")).unwrap();
        symlink(root.join("file"), root.join("file-link")).unwrap();
        symlink(root.join("missing"), root.join("broken")).unwrap();

        // Act: Read the direct children of root.
        let entries = read_dir(&root, &root, false).unwrap();

        // Assert: Only the link to the directory becomes Dir.
        let kinds: Vec<(String, EntryKind)> = entries
            .iter()
            .map(|entry| (entry.name.to_string_lossy().into_owned(), entry.kind))
            .collect();
        assert_eq!(
            kinds,
            [
                ("dir-link".to_owned(), EntryKind::Dir),
                ("real".to_owned(), EntryKind::Dir),
                ("broken".to_owned(), EntryKind::File),
                ("file".to_owned(), EntryKind::File),
                ("file-link".to_owned(), EntryKind::File),
            ]
        );
    }

    // Summary: A directory outside root is not read.
    #[test]
    fn directory_outside_root_is_rejected() {
        // Arrange: Create two separate folders.
        let (_temp_a, root) = repo();
        let (_temp_b, other) = repo();

        // Act: Read a folder other than root.
        let result = read_dir(&root, &other, false);

        // Assert: It is returned as an input error.
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::InvalidInput);
    }

    fn write_file(bytes: &[u8]) -> (TempDir, PathBuf) {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("file");
        fs::write(&path, bytes).unwrap();
        (temp, path)
    }

    // Summary: The start offset of each line and each line's string split the same way for both
    // `\n` and `\r\n` line endings.
    #[test]
    fn lines_split_on_lf_and_crlf() {
        // Arrange: Create an LF file and a CRLF file (with no line ending on the last line).
        let (_lf, lf_path) = write_file(b"ab\ncd\n");
        let (_crlf, crlf_path) = write_file(b"ab\r\ncd\r\nef");

        // Act: Read them.
        let lf = read_text_file(&lf_path).unwrap();
        let crlf = read_text_file(&crlf_path).unwrap();

        // Assert: The LF file has an empty last line, and in the CRLF file `\r` does not remain in
        // the lines.
        assert_eq!(
            (0..3).map(|line| lf.line_start(line)).collect::<Vec<_>>(),
            [0, 3, 6]
        );
        assert_eq!(
            (0..4).map(|line| lf.line(line)).collect::<Vec<_>>(),
            ["ab", "cd", "", ""]
        );
        assert_eq!(
            (0..3).map(|line| crlf.line_start(line)).collect::<Vec<_>>(),
            [0, 4, 8]
        );
        assert_eq!(
            (0..3).map(|line| crlf.line(line)).collect::<Vec<_>>(),
            ["ab", "cd", "ef"]
        );
        assert_eq!(crlf.to_string(), "ab\r\ncd\r\nef");
    }

    // Summary: An empty file becomes a single empty line.
    #[test]
    fn empty_file_has_one_empty_line() {
        // Arrange: Create an empty file.
        let (_temp, path) = write_file(b"");

        // Act: Read the empty file.
        let file = read_text_file(&path).unwrap();

        // Assert: There is one line, its start is 0, and it is empty.
        assert_eq!((file.line_count(), file.line_start(0)), (1, 0));
        assert_eq!(file.line(0), "");
    }

    // Summary: Cloning a `TextFile` and editing one of them leaves the other unchanged.
    #[test]
    fn editing_a_clone_does_not_change_the_original() {
        // Arrange: A `TextFile` with content, and its clone.
        let file = TextFile::new("abc\n".to_owned());
        let mut copy = file.clone();

        // Act: Insert text at the start of the clone.
        copy.edit(0..0, "x");

        // Assert: Only the clone changes.
        assert_eq!(file.to_string(), "abc\n");
        assert_eq!(copy.to_string(), "xabc\n");
    }

    // Summary: Invalid UTF-8 bytes are replaced with U+FFFD, and Japanese text is read as it is.
    #[test]
    fn invalid_utf8_becomes_replacement_character() {
        // Arrange: Create a Japanese file with the invalid byte 0xff in between.
        let mut bytes = "あ".as_bytes().to_vec();
        bytes.push(0xff);
        bytes.extend_from_slice("い".as_bytes());
        let (_temp, path) = write_file(&bytes);

        // Act: Read it.
        let file = read_text_file(&path).unwrap();

        // Assert: The position of 0xff becomes U+FFFD.
        assert_eq!(file.to_string(), "あ\u{fffd}い");
    }

    // Summary: Only a NUL in the first 8,000 bytes makes the file be rejected as binary.
    #[test]
    fn nul_in_first_8000_bytes_is_binary() {
        // Arrange: Create a file with a NUL at index 7,999 and a file with a NUL at index 8,000.
        let mut inside = vec![b'a'; 8_000];
        inside[7_999] = 0;
        let mut outside = vec![b'a'; 8_001];
        outside[8_000] = 0;
        let (_a, inside_path) = write_file(&inside);
        let (_b, outside_path) = write_file(&outside);

        // Act & Assert: Only the NUL within the 8,000 bytes makes it binary.
        assert!(matches!(
            read_text_file(&inside_path),
            Err(ReadFileError::Binary)
        ));
        assert_eq!(read_text_file(&outside_path).unwrap().len(), 8_001);
    }

    // Summary: Exactly 20MB can be read, and even one byte over is rejected with the size attached.
    #[test]
    fn size_limit_is_twenty_megabytes() {
        // Arrange: Create a file of exactly 20MB and a file of 20MB plus one byte.
        let (_a, exact) = write_file(&vec![b'a'; 20 * 1024 * 1024]);
        let (_b, over) = write_file(&vec![b'a'; 20 * 1024 * 1024 + 1]);

        // Act & Assert: The 20MB file can be read, and the larger one gives TooLarge.
        assert_eq!(read_text_file(&exact).unwrap().len(), 20 * 1024 * 1024);
        match read_text_file(&over) {
            Err(ReadFileError::TooLarge { bytes }) => assert_eq!(bytes, 20 * 1024 * 1024 + 1),
            other => panic!("expected TooLarge: {other:?}"),
        }
    }

    // Summary: A missing file and a directory give an Io error.
    #[test]
    fn missing_file_and_directory_are_io_errors() {
        // Arrange: Prepare a temporary directory.
        let temp = tempfile::tempdir().unwrap();

        // Act & Assert: A missing path and a directory both give Io.
        assert!(matches!(
            read_text_file(&temp.path().join("none")),
            Err(ReadFileError::Io(_))
        ));
        assert!(matches!(
            read_text_file(temp.path()),
            Err(ReadFileError::Io(_))
        ));
    }

    // Summary: A file without read permission gives an Io error.
    #[test]
    fn unreadable_file_is_io_error() {
        // Arrange: Create a file with permission 000.
        let (_temp, path) = write_file(b"secret");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).unwrap();

        // Act & Assert: It gives an Io error (when running as root it can be read, so this is not
        // checked).
        let result = read_text_file(&path);
        if File::open(&path).is_err() {
            assert!(matches!(result, Err(ReadFileError::Io(_))));
        }
    }

    // Summary: A file that is opened and written back keeps its line endings (LF, CRLF), BOM, and
    // missing final newline byte for byte, and its inode does not change.
    #[test]
    fn written_file_keeps_bytes_and_inode() {
        // Arrange: Prepare files with LF, with CRLF, with a BOM, and without a final newline.
        let contents: [&[u8]; 4] = [b"a\nb\n", b"a\r\nb\r\n", b"\xEF\xBB\xBFa\nb\n", b"a\nb"];
        for content in contents {
            let (_temp, path) = write_file(content);
            let inode = fs::metadata(&path).unwrap().ino();
            let mut file = read_text_file(&path).unwrap();
            file.edit(0..0, "");

            // Act: Write it back.
            write_text_file(&path, &file).unwrap();

            // Assert: Neither the bytes nor the inode change.
            assert_eq!(fs::read(&path).unwrap(), content);
            assert_eq!(fs::metadata(&path).unwrap().ino(), inode);
        }
    }

    // Summary: When the written content is shorter than the original, the file is truncated to the
    // length of the new content.
    #[test]
    fn written_file_is_truncated_to_the_new_content() {
        // Arrange: Read a long file and shorten its content.
        let (_temp, path) = write_file(b"0123456789\n");
        let mut file = read_text_file(&path).unwrap();
        file.edit(2..10, "");

        // Act: Write.
        write_text_file(&path, &file).unwrap();

        // Assert: Only the new content remains.
        assert_eq!(fs::read(&path).unwrap(), b"01\n");
    }

    // Summary: A read-only file cannot be written and gives an error, leaving the original content
    // (where writing succeeds anyway, such as root, the check is skipped).
    #[test]
    fn unwritable_file_is_an_error_and_keeps_its_content() {
        // Arrange: Prepare a file made read-only.
        let (_temp, path) = write_file(b"keep\n");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o444)).unwrap();

        // Act: Write.
        let result = write_text_file(&path, &TextFile::new("lost\n".to_owned()));

        // Assert: Unless running as root, it gives an error and the content is as it was.
        if File::options().write(true).open(&path).is_err() {
            assert!(result.is_err());
            assert_eq!(fs::read(&path).unwrap(), b"keep\n");
        }
    }

    // Summary: A file that is valid UTF-8 reads as valid, and a file with invalid bytes reads as
    // invalid.
    #[test]
    fn reading_remembers_whether_the_bytes_were_utf8() {
        // Arrange: Prepare a UTF-8 file and a file with Shift_JIS bytes.
        let (_ok_temp, ok_path) = write_file("あい\n".as_bytes());
        let (_bad_temp, bad_path) = write_file(b"\x82\xa0\n");

        // Act & Assert: The former is UTF-8, and the latter is not UTF-8 and contains replacement
        // characters.
        assert!(read_text_file(&ok_path).unwrap().is_utf8());
        let bad = read_text_file(&bad_path).unwrap();
        assert!(!bad.is_utf8());
        assert!(bad.to_string().contains('\u{FFFD}'));
    }

    fn sorted_files(root: &Path) -> Vec<String> {
        let mut files: Vec<String> = list_files(root)
            .iter()
            .map(|path| path.to_string_lossy().into_owned())
            .collect();
        files.sort();
        files
    }

    // Summary: The listing excludes excluded files and `.git`, includes dot-prefixed files, and
    // returns relative paths.
    #[test]
    fn list_files_skips_ignored_and_git_but_keeps_dotfiles() {
        // Arrange: Put files in a git repository that excludes `target/` and `*.log`.
        let (_temp, root) = repo();
        fs::write(root.join(".gitignore"), "target/\n*.log\n").unwrap();
        fs::create_dir_all(root.join("target/debug")).unwrap();
        fs::write(root.join("target/debug/app"), "").unwrap();
        fs::create_dir_all(root.join("src/deep")).unwrap();
        fs::write(root.join("src/main.rs"), "").unwrap();
        fs::write(root.join("src/deep/mod.rs"), "").unwrap();
        fs::write(root.join("build.log"), "").unwrap();
        fs::write(root.join(".env"), "").unwrap();
        fs::create_dir(root.join(".github")).unwrap();
        fs::write(root.join(".github/ci.yml"), "").unwrap();
        fs::write(root.join(".git/config"), "").unwrap();
        fs::write(root.join(".DS_Store"), "").unwrap();

        // Act: Build the listing.
        let files = sorted_files(&root);

        // Assert: The excluded `target/debug/app` and `build.log`, the inside of `.git`, and
        // `.DS_Store` are absent, and the others are listed as relative paths.
        assert_eq!(
            files,
            [
                ".env",
                ".github/ci.yml",
                ".gitignore",
                "src/deep/mod.rs",
                "src/main.rs"
            ]
        );
    }

    // Summary: In a folder without `.git`, `.gitignore` has no effect (as in the tree), and the
    // listing also includes excluded files.
    #[test]
    fn list_files_matches_tree_when_folder_has_no_git() {
        // Arrange: In a folder without `.git`, put a `.gitignore` and a file that would be
        // excluded.
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        fs::write(root.join(".gitignore"), "skipped.txt\n").unwrap();
        fs::write(root.join("skipped.txt"), "").unwrap();
        fs::write(root.join("kept.txt"), "").unwrap();

        // Act: Build the listing, and check the exclusion marks of the direct children that the
        // tree reads.
        let files = sorted_files(&root);
        let tree_ignored: Vec<(String, bool)> = read_dir(&root, &root, false)
            .unwrap()
            .into_iter()
            .map(|entry| (entry.name.to_string_lossy().into_owned(), entry.ignored))
            .collect();

        // Assert: The listing includes the excluded file too, and the tree does not treat it as
        // excluded either.
        assert_eq!(files, [".gitignore", "kept.txt", "skipped.txt"]);
        assert!(tree_ignored.iter().all(|(_, ignored)| !ignored));
    }

    // Summary: The listing does not follow into symbolic-link directories, and returns a link that
    // points to a file as a file.
    #[test]
    fn list_files_does_not_follow_symlinked_directories() {
        // Arrange: Create `link_out` to a directory containing `secret.txt` outside root, `link_in`
        // to `real`, and `link_file` to `real/a.txt`.
        let (_temp, root) = repo();
        let outside = tempfile::tempdir().unwrap();
        fs::write(outside.path().join("secret.txt"), "").unwrap();
        fs::create_dir(root.join("real")).unwrap();
        fs::write(root.join("real/a.txt"), "").unwrap();
        symlink(outside.path(), root.join("link_out")).unwrap();
        symlink(root.join("real"), root.join("link_in")).unwrap();
        symlink(root.join("real/a.txt"), root.join("link_file")).unwrap();

        // Act: Build the listing.
        let files = sorted_files(&root);

        // Assert: Nothing under `link_out` or `link_in` appears, and only `link_file` and
        // `real/a.txt` do.
        assert_eq!(files, ["link_file", "real/a.txt"]);
    }
}

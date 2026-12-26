//! The status of the files in a git work tree, read by running the git command.

use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::OnceLock;

#[cfg(any(test, feature = "test-support"))]
pub mod test_support;

const XCODE_SELECT: &str = "/usr/bin/xcode-select";
const FALLBACK_PROGRAMS: [&str; 2] = ["/opt/homebrew/bin/git", "/usr/local/bin/git"];
// Without the developer tools, this macOS stub opens a dialog that asks to install them.
const STUB_PROGRAM: &str = "/usr/bin/git";

// git takes the repository from these variables instead of from the directory given with `-C`.
const REPOSITORY_VARIABLES: [&str; 4] = [
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_COMMON_DIR",
];

/// Ordered from the weakest to the strongest.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum GitStatus {
    Created,
    Modified,
    Deleted,
    Conflict,
}

impl GitStatus {
    fn from_porcelain(index: u8, work_tree: u8) -> GitStatus {
        match (index, work_tree) {
            (b'D', b'D')
            | (b'A', b'U')
            | (b'U', b'D')
            | (b'U', b'A')
            | (b'D', b'U')
            | (b'A', b'A')
            | (b'U', b'U') => GitStatus::Conflict,
            (b'D', _) | (_, b'D') => GitStatus::Deleted,
            (b'?', b'?') | (b'A', _) => GitStatus::Created,
            _ => GitStatus::Modified,
        }
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct StatusMap {
    entries: HashMap<PathBuf, GitStatus>,
}

impl StatusMap {
    /// `relative` is a file or a folder, relative to the root given to `status`. A folder has the
    /// strongest status of everything below it. `None` means unchanged.
    pub fn get(&self, relative: &Path) -> Option<GitStatus> {
        self.entries.get(relative).copied()
    }

    fn insert(&mut self, relative: &Path, status: GitStatus) {
        for path in relative.ancestors() {
            if path.as_os_str().is_empty() {
                break;
            }
            self.entries
                .entry(path.to_path_buf())
                .and_modify(|current| *current = status.max(*current))
                .or_insert(status);
        }
    }

    fn parse(porcelain: &[u8], prefix: &[u8]) -> StatusMap {
        let mut map = StatusMap::default();
        for entry in porcelain.split(|byte| *byte == 0) {
            let [index, work_tree, b' ', path @ ..] = entry else {
                continue;
            };
            let Some(relative) = path.strip_prefix(prefix) else {
                continue;
            };
            map.insert(
                Path::new(OsStr::from_bytes(relative)),
                GitStatus::from_porcelain(*index, *work_tree),
            );
        }
        map
    }
}

#[derive(Debug)]
pub enum GitError {
    Spawn(io::Error),
    Failed { code: Option<i32>, stderr: String },
}

impl fmt::Display for GitError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            GitError::Spawn(error) => write!(formatter, "cannot run git: {error}"),
            GitError::Failed { code, stderr } => {
                match code {
                    Some(code) => write!(formatter, "git exited with code {code}")?,
                    None => write!(formatter, "git was killed by a signal")?,
                }
                write!(formatter, ": {}", stderr.trim_end())
            }
        }
    }
}

impl std::error::Error for GitError {}

struct Search {
    xcode_select: PathBuf,
    fallbacks: Vec<PathBuf>,
}

impl Search {
    fn system() -> Search {
        Search {
            xcode_select: PathBuf::from(XCODE_SELECT),
            fallbacks: FALLBACK_PROGRAMS.iter().map(PathBuf::from).collect(),
        }
    }

    fn find(&self) -> Option<PathBuf> {
        self.developer_tools_program()
            .into_iter()
            .chain(self.fallbacks.iter().cloned())
            .find(|program| program != Path::new(STUB_PROGRAM) && program.is_file())
    }

    fn developer_tools_program(&self) -> Option<PathBuf> {
        let output = Command::new(&self.xcode_select)
            .arg("-p")
            .stdin(Stdio::null())
            .output()
            .ok()
            .filter(|output| output.status.success())?;
        let directory = output.stdout.strip_suffix(b"\n").unwrap_or(&output.stdout);
        Some(Path::new(OsStr::from_bytes(directory)).join("usr/bin/git"))
    }
}

/// The git program to run and the environment variables added for it.
#[derive(Clone, Debug)]
pub struct Git {
    program: Option<PathBuf>,
    env: Vec<(OsString, OsString)>,
}

impl Git {
    /// With `None`, `status` runs nothing and returns `Ok(None)`.
    pub fn new(program: Option<PathBuf>) -> Git {
        Git {
            program,
            env: Vec::new(),
        }
    }

    pub fn env(mut self, key: impl Into<OsString>, value: impl Into<OsString>) -> Git {
        self.env.push((key.into(), value.into()));
        self
    }

    /// The git of the developer tools or of Homebrew. It is searched for once per process, and the
    /// search blocks.
    pub fn system() -> &'static Git {
        static SYSTEM: OnceLock<Git> = OnceLock::new();
        SYSTEM.get_or_init(|| {
            let program = Search::system().find();
            if program.is_none() {
                log::info!("git not found; files are not colored by their git status");
            }
            Git::new(program)
        })
    }

    /// Blocks until git exits. Returns `Ok(None)` when `root` is not inside a work tree or there is
    /// no git, and `Err` when git cannot be started or fails inside a work tree.
    pub fn status(&self, root: &Path) -> Result<Option<StatusMap>, GitError> {
        let Some(program) = &self.program else {
            return Ok(None);
        };
        let position = self.run(
            program,
            root,
            &["rev-parse", "--is-inside-work-tree", "--show-prefix"],
        )?;
        if !position.status.success() {
            return Ok(None);
        }
        let Some(prefix) = position.stdout.strip_prefix(b"true\n") else {
            return Ok(None);
        };
        let prefix = prefix.strip_suffix(b"\n").unwrap_or(prefix);
        let status = self.run(
            program,
            root,
            &[
                "status",
                "--porcelain=v1",
                "-z",
                "--untracked-files=all",
                "--no-renames",
                "--",
                ".",
            ],
        )?;
        if !status.status.success() {
            return Err(GitError::Failed {
                code: status.status.code(),
                stderr: String::from_utf8_lossy(&status.stderr).into_owned(),
            });
        }
        Ok(Some(StatusMap::parse(&status.stdout, prefix)))
    }

    fn run(&self, program: &Path, root: &Path, args: &[&str]) -> Result<Output, GitError> {
        let mut command = Command::new(program);
        // `git status` rewrites `.git/index` unless optional locks are turned off.
        command
            .arg("--no-optional-locks")
            .arg("-C")
            .arg(root)
            .args(args)
            .stdin(Stdio::null());
        for name in REPOSITORY_VARIABLES {
            command.env_remove(name);
        }
        command.envs(self.env.iter().map(|(key, value)| (key, value)));
        command.output().map_err(GitError::Spawn)
    }
}

/// `Git::status` with `Git::system`.
pub fn status(root: &Path) -> Result<Option<StatusMap>, GitError> {
    Git::system().status(root)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::fs::File;
    use std::time::{Duration, SystemTime};

    use super::test_support::{FakeGit, TestRepo, write_program};
    use super::*;

    fn statuses(map: &StatusMap, paths: &[&str]) -> Vec<Option<GitStatus>> {
        paths.iter().map(|path| map.get(Path::new(path))).collect()
    }

    fn read(git: &Git, root: &Path) -> StatusMap {
        git.status(root).unwrap().unwrap()
    }

    // Summary: Each pair of porcelain characters maps to its status.
    #[test]
    fn porcelain_characters_map_to_a_status() {
        use GitStatus::{Conflict, Created, Deleted, Modified};

        for (pair, expected) in [
            (b"DD", Conflict),
            (b"AU", Conflict),
            (b"UD", Conflict),
            (b"UA", Conflict),
            (b"DU", Conflict),
            (b"AA", Conflict),
            (b"UU", Conflict),
            (b"D ", Deleted),
            (b" D", Deleted),
            (b"MD", Deleted),
            (b"AD", Deleted),
            (b"??", Created),
            (b"A ", Created),
            (b"AM", Created),
            (b" M", Modified),
            (b"M ", Modified),
            (b"MM", Modified),
            (b" T", Modified),
            (b"T ", Modified),
            (b"R ", Modified),
            (b"C ", Modified),
        ] {
            // Act: Map the pair.
            let status = GitStatus::from_porcelain(pair[0], pair[1]);

            // Assert: It is the expected status.
            assert_eq!(status, expected, "{}", String::from_utf8_lossy(pair));
        }
    }

    // Summary: A folder has the strongest status below it, in whichever order the files are listed.
    #[test]
    fn folders_take_the_strongest_status_below_them() {
        for porcelain in [&b"?? d/new\0 D d/gone\0"[..], &b" D d/gone\0?? d/new\0"[..]] {
            // Act: Parse the two entries.
            let map = StatusMap::parse(porcelain, b"");

            // Assert: The folder is deleted and each file keeps its own status.
            assert_eq!(
                statuses(&map, &["d", "d/new", "d/gone"]),
                [
                    Some(GitStatus::Deleted),
                    Some(GitStatus::Created),
                    Some(GitStatus::Deleted)
                ]
            );
        }
    }

    // Summary: Every folder above a deep file has its status.
    #[test]
    fn every_ancestor_of_a_deep_file_has_its_status() {
        // Act: Parse one entry three folders deep.
        let map = StatusMap::parse(b" M a/b/c/f\0", b"");

        // Assert: All three folders and the file are modified, and a sibling is not.
        assert_eq!(
            statuses(&map, &["a", "a/b", "a/b/c", "a/b/c/f"]),
            [Some(GitStatus::Modified); 4]
        );
        assert_eq!(map.get(Path::new("a/other")), None);
    }

    // Summary: In a work tree, each changed file has its status and other files have none.
    #[test]
    fn status_reads_every_kind_of_change() {
        // Arrange: Commit some files, then change, delete, add, and ignore.
        let repo = TestRepo::new();
        repo.write(".gitignore", "ignored.txt\n");
        for name in ["clean.txt", "modified.txt", "deleted.txt", "staged_del.txt"] {
            repo.write(name, "before\n");
        }
        repo.commit_all();
        repo.write("modified.txt", "after\n");
        fs::remove_file(repo.root().join("deleted.txt")).unwrap();
        repo.run(&["rm", "-q", "staged_del.txt"]);
        repo.write("added.txt", "x\n");
        repo.run(&["add", "added.txt"]);
        repo.write("dir/untracked.txt", "x\n");
        repo.write("日本語.txt", "x\n");
        repo.write("ignored.txt", "x\n");

        // Act: Read the status.
        let map = read(&repo.git(), repo.root());

        // Assert: Each file has its status.
        assert_eq!(
            statuses(
                &map,
                &[
                    "modified.txt",
                    "deleted.txt",
                    "staged_del.txt",
                    "added.txt",
                    "dir/untracked.txt",
                    "dir",
                    "日本語.txt",
                    "clean.txt",
                    "ignored.txt",
                ]
            ),
            [
                Some(GitStatus::Modified),
                Some(GitStatus::Deleted),
                Some(GitStatus::Deleted),
                Some(GitStatus::Created),
                Some(GitStatus::Created),
                Some(GitStatus::Created),
                Some(GitStatus::Created),
                None,
                None,
            ]
        );
    }

    // Summary: A file left unmerged has the conflict status.
    #[test]
    fn status_reads_a_merge_conflict() {
        // Arrange: Change the same line on two branches and merge them.
        let repo = TestRepo::new();
        repo.write("a.txt", "base\n");
        repo.commit_all();
        repo.run(&["checkout", "-q", "-b", "other"]);
        repo.write("a.txt", "other\n");
        repo.commit_all();
        repo.run(&["checkout", "-q", "main"]);
        repo.write("a.txt", "main\n");
        repo.commit_all();
        repo.run_failing(&["merge", "-q", "other"]);

        // Act: Read the status.
        let map = read(&repo.git(), repo.root());

        // Assert: The file is in conflict.
        assert_eq!(map.get(Path::new("a.txt")), Some(GitStatus::Conflict));
    }

    // Summary: With a root below the top of the work tree, only changes inside the root are listed,
    // relative to the root.
    #[test]
    fn status_of_a_subfolder_is_relative_to_it() {
        // Arrange: Make a change inside `sub/` and one outside it.
        let repo = TestRepo::new();
        repo.write("sub/in.txt", "before\n");
        repo.write("out.txt", "before\n");
        repo.commit_all();
        repo.write("sub/in.txt", "after\n");
        repo.write("out.txt", "after\n");

        // Act: Read the status of `sub/`.
        let map = read(&repo.git(), &repo.root().join("sub"));

        // Assert: Only the inner file is listed.
        let mut expected = StatusMap::default();
        expected.insert(Path::new("in.txt"), GitStatus::Modified);
        assert_eq!(map, expected);
    }

    // Summary: A folder outside any work tree has no status and is not an error.
    #[test]
    fn status_outside_a_work_tree_is_none() {
        // Arrange: Make a folder without a repository.
        let folder = TestRepo::without_repository();
        folder.write("a.txt", "x\n");

        // Act: Read the status.
        let result = folder.git().status(folder.root());

        // Assert: There is no map.
        assert!(matches!(result, Ok(None)), "{result:?}");
    }

    // Summary: The folder that holds the repository data is not a work tree and is not an error.
    #[test]
    fn status_of_the_git_folder_is_none() {
        // Arrange: Make a repository.
        let repo = TestRepo::new();

        // Act: Read the status of `.git`.
        let result = repo.git().status(&repo.root().join(".git"));

        // Assert: There is no map.
        assert!(matches!(result, Ok(None)), "{result:?}");
    }

    // Summary: Reading the status leaves `.git/index` as it was, even when its file times are stale.
    #[test]
    fn status_does_not_rewrite_the_index() {
        // Arrange: Commit a file and move its modification time away from the one in the index.
        let repo = TestRepo::new();
        repo.write("a.txt", "x\n");
        repo.commit_all();
        File::options()
            .write(true)
            .open(repo.root().join("a.txt"))
            .unwrap()
            .set_modified(SystemTime::now() - Duration::from_secs(3600))
            .unwrap();
        let index = repo.root().join(".git/index");
        let state = || {
            (
                fs::read(&index).unwrap(),
                fs::metadata(&index).unwrap().modified().unwrap(),
            )
        };
        let before = state();

        // Act: Read the status.
        read(&repo.git(), repo.root());

        // Assert: The contents and the modification time are unchanged.
        assert_eq!(state(), before);
    }

    // Summary: A git that fails inside a work tree is an error with its exit code and stderr.
    #[test]
    fn a_failing_git_is_an_error() {
        // Arrange: Make a git whose `status` fails.
        let fake = FakeGit::new();
        fake.fail_status();

        // Act: Read the status.
        let result = fake.git().status(Path::new("/"));

        // Assert: The error has the exit code and the message.
        let Err(GitError::Failed { code, stderr }) = result else {
            panic!("unexpected result: {result:?}");
        };
        assert_eq!((code, stderr.as_str()), (Some(128), "fatal: broken\n"));
    }

    // Summary: Without any git, the search finds nothing and the status is none.
    #[test]
    fn without_a_git_there_is_no_status() {
        // Arrange: Point every candidate at a missing file.
        let dir = tempfile::tempdir().unwrap();
        let search = Search {
            xcode_select: dir.path().join("xcode-select"),
            fallbacks: vec![dir.path().join("git")],
        };

        // Act: Search and read the status with the result.
        let program = search.find();
        let result = Git::new(program.clone()).status(dir.path());

        // Assert: There is no program and no map.
        assert_eq!(program, None);
        assert!(matches!(result, Ok(None)), "{result:?}");
    }

    // Summary: The git of the developer tools comes before the fallbacks, which are tried in order.
    #[test]
    fn the_search_tries_the_developer_tools_then_the_fallbacks() {
        // Arrange: Make a developer folder with a git, two fallbacks, and an `xcode-select`.
        let dir = tempfile::tempdir().unwrap();
        let developer = dir.path().join("developer");
        let developer_git = developer.join("usr/bin/git");
        let first = dir.path().join("first");
        let second = dir.path().join("second");
        fs::create_dir_all(developer_git.parent().unwrap()).unwrap();
        for program in [&developer_git, &first, &second] {
            fs::write(program, "").unwrap();
        }
        let xcode_select = dir.path().join("xcode-select");
        write_program(
            &xcode_select,
            &format!("#!/bin/sh\necho '{}'\n", developer.display()),
        );
        let search = Search {
            xcode_select,
            fallbacks: vec![first.clone(), second],
        };

        // Act: Search, then remove the developer git and search again.
        let with_developer_tools = search.find();
        fs::remove_file(&developer_git).unwrap();
        let without = search.find();

        // Assert: The developer git comes first and then the first fallback.
        assert_eq!(with_developer_tools, Some(developer_git));
        assert_eq!(without, Some(first));
    }

    // Summary: The stub in `/usr/bin` is neither a candidate nor taken from `xcode-select`.
    #[test]
    fn the_search_never_takes_the_stub() {
        // Arrange: Make an `xcode-select` that points at the root folder.
        let dir = tempfile::tempdir().unwrap();
        let xcode_select = dir.path().join("xcode-select");
        write_program(&xcode_select, "#!/bin/sh\necho /\n");
        let search = Search {
            xcode_select,
            fallbacks: Vec::new(),
        };

        // Act: Search.
        let program = search.find();

        // Assert: Nothing is found, and the fallbacks of the system are the two Homebrew places.
        assert_eq!(program, None);
        assert_eq!(
            Search::system().fallbacks,
            [
                PathBuf::from("/opt/homebrew/bin/git"),
                PathBuf::from("/usr/local/bin/git")
            ]
        );
    }
}

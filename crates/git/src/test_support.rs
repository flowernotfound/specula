use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use tempfile::TempDir;

use crate::{Git, REPOSITORY_VARIABLES, Search};

/// Writes `script` to `path` and makes it executable.
pub fn write_program(path: &Path, script: &str) {
    fs::write(path, script).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

/// A temporary work tree whose git reads no configuration of the user.
pub struct TestRepo {
    root: PathBuf,
    git: Git,
    _dir: TempDir,
}

impl TestRepo {
    /// A repository on the branch `main` without commits.
    pub fn new() -> TestRepo {
        let repo = TestRepo::without_repository();
        repo.run(&["init", "-q", "-b", "main"]);
        repo
    }

    pub fn without_repository() -> TestRepo {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let root = base.join("work");
        fs::create_dir(&root).unwrap();
        let config = base.join("gitconfig");
        fs::write(&config, "").unwrap();
        // git reads the ignore file under `XDG_CONFIG_HOME` whatever `GIT_CONFIG_GLOBAL` is.
        let git = Git::new(Search::system().find())
            .env("GIT_CONFIG_GLOBAL", config)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("XDG_CONFIG_HOME", base.join("xdg"))
            .env("GIT_AUTHOR_NAME", "test")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "test")
            .env("GIT_COMMITTER_EMAIL", "test@example.com");
        TestRepo {
            root,
            git,
            _dir: dir,
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn git(&self) -> Git {
        self.git.clone()
    }

    pub fn write(&self, name: &str, content: &str) {
        let path = self.root.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    pub fn run(&self, args: &[&str]) {
        assert!(self.succeeds(args), "git {args:?} failed");
    }

    pub fn run_failing(&self, args: &[&str]) {
        assert!(!self.succeeds(args), "git {args:?} succeeded");
    }

    pub fn commit_all(&self) {
        self.run(&["add", "-A"]);
        self.run(&["commit", "-q", "-m", "commit"]);
    }

    fn succeeds(&self, args: &[&str]) -> bool {
        let program = self.git.program.as_ref().expect("git is not installed");
        let mut command = Command::new(program);
        command.arg("-C").arg(&self.root).args(args);
        for name in REPOSITORY_VARIABLES {
            command.env_remove(name);
        }
        command.envs(self.git.env.iter().map(|(key, value)| (key, value)));
        command.output().unwrap().status.success()
    }
}

impl Default for TestRepo {
    fn default() -> TestRepo {
        TestRepo::new()
    }
}

/// A script that answers as git at the top of a work tree, with the status the test sets.
pub struct FakeGit {
    dir: TempDir,
}

impl FakeGit {
    const SCRIPT: &str = r#"#!/bin/sh
dir=$(dirname "$0")
for argument; do
    case $argument in
    rev-parse)
        printf 'true\n\n'
        exit 0
        ;;
    status)
        echo run >>"$dir/runs"
        if [ -f "$dir/fail" ]; then
            echo 'fatal: broken' >&2
            exit 128
        fi
        cat "$dir/status"
        if [ -f "$dir/next" ]; then
            mv "$dir/next" "$dir/status"
        fi
        exit 0
        ;;
    esac
done
exit 1
"#;

    pub fn new() -> FakeGit {
        let dir = tempfile::tempdir().unwrap();
        write_program(&dir.path().join("git"), FakeGit::SCRIPT);
        fs::write(dir.path().join("status"), "").unwrap();
        FakeGit { dir }
    }

    pub fn git(&self) -> Git {
        Git::new(Some(self.dir.path().join("git")))
    }

    /// `porcelain` is the output of the next run.
    pub fn set_status(&self, porcelain: &str) {
        fs::write(self.dir.path().join("status"), porcelain).unwrap();
    }

    /// `porcelain` is the output of the runs after the next one.
    pub fn set_status_after_next_run(&self, porcelain: &str) {
        fs::write(self.dir.path().join("next"), porcelain).unwrap();
    }

    pub fn fail_status(&self) {
        fs::write(self.dir.path().join("fail"), "").unwrap();
    }

    /// The number of times `status` has run.
    pub fn runs(&self) -> usize {
        fs::read_to_string(self.dir.path().join("runs")).map_or(0, |runs| runs.lines().count())
    }
}

impl Default for FakeGit {
    fn default() -> FakeGit {
        FakeGit::new()
    }
}

import json
import os
import stat
import subprocess
import sys
import tempfile
import unittest

sys.dont_write_bytecode = True

SCRIPT = os.path.join(os.path.dirname(__file__), "..", "check-changed.py")
GIT_ENV = {
    "GIT_CONFIG_GLOBAL": os.devnull,
    "GIT_CONFIG_NOSYSTEM": "1",
    "GIT_AUTHOR_NAME": "t",
    "GIT_AUTHOR_EMAIL": "t@example.com",
    "GIT_COMMITTER_NAME": "t",
    "GIT_COMMITTER_EMAIL": "t@example.com",
}
FAKE = """#!/bin/sh
echo "{name} $*" >> "{log}"
if [ "{name}" = cargo ] && [ "$1" = metadata ]; then cat "{metadata}"; exit 0; fi
if [ -f "{fail}" ] && echo "$*" | grep -q -F -- "$(cat "{fail}")"; then exit 1; fi
exit 0
"""
DEPENDENCIES = {
    "a": [],
    "b": [("a", None)],
    "c": [("b", None)],
    "d": [],
    "e": [("a", "dev")],
    "f": [("a", "build")],
}
ALL_TASKS = [
    "mise run check:comments",
    "mise run check:arch",
    "mise run check:test-waits",
]


def write(path, text, executable=False):
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "w", encoding="utf-8") as file:
        file.write(text)
    if executable:
        os.chmod(path, os.stat(path).st_mode | stat.S_IXUSR)


def rust_commands(*crates):
    selected = " ".join(f"-p {name}" for name in crates)
    return [
        f"cargo fmt --check {selected}",
        f"cargo clippy {selected} --all-targets -- -D warnings",
        f"cargo clippy {selected} --lib --bins -- -D warnings",
        f"cargo nextest run {selected}",
    ]


class CheckChangedTest(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory()
        self.addCleanup(self.directory.cleanup)
        root = os.path.realpath(self.directory.name)
        self.repo = os.path.join(root, "repo")
        self.log = os.path.join(root, "calls.log")
        self.fail_file = os.path.join(root, "fail")
        self.bin = os.path.join(root, "bin")
        self.metadata = os.path.join(root, "metadata.json")
        for name in ("cargo", "mise"):
            write(
                os.path.join(self.bin, name),
                FAKE.format(name=name, log=self.log, metadata=self.metadata, fail=self.fail_file),
                executable=True,
            )
        self.write_metadata()
        os.makedirs(self.repo)

    def write_metadata(self):
        def dependency(target, kind):
            return {"name": target, "kind": kind, "path": os.path.join(self.repo, "crates", target)}

        packages = [
            {
                "name": name,
                "manifest_path": os.path.join(self.repo, "crates", name, "Cargo.toml"),
                "dependencies": [dependency(*edge) for edge in edges],
            }
            for name, edges in DEPENDENCIES.items()
        ]
        write(self.metadata, json.dumps({"packages": packages}))

    def git(self, *args):
        subprocess.run(
            ["git", *args], cwd=self.repo, check=True, capture_output=True,
            env=dict(os.environ, **GIT_ENV),
        )

    def init_repo(self, branch="main"):
        self.git("init", "-q", "-b", branch)
        for name in DEPENDENCIES:
            write(os.path.join(self.repo, "crates", name, "src", "lib.rs"), "pub fn f() {}\n" * 20)
            write(os.path.join(self.repo, "crates", name, "Cargo.toml"), "")
        write(os.path.join(self.repo, "Cargo.toml"), "")
        write(os.path.join(self.repo, "Cargo.lock"), "")
        write(os.path.join(self.repo, "scripts", "x.py"), "")
        write(os.path.join(self.repo, "notes.md"), "")
        self.git("add", ".")
        self.git("commit", "-q", "-m", "init")
        if branch == "main":
            self.git("checkout", "-q", "-b", "feature")

    def touch(self, relative):
        write(os.path.join(self.repo, relative), "changed")

    def run_script(self, *args):
        env = dict(os.environ, PATH=self.bin + os.pathsep + os.environ["PATH"])
        result = subprocess.run(
            [sys.executable, SCRIPT, *args], cwd=self.repo, capture_output=True, text=True, env=env,
        )
        return result

    def calls(self):
        if not os.path.exists(self.log):
            return []
        with open(self.log, encoding="utf-8") as file:
            return [line for line in file.read().splitlines() if not line.startswith("cargo metadata")]

    # Summary: Changing only a markdown file runs only the three common checks.
    def test_runs_only_common_checks_for_documents(self):
        # Arrange: Change one markdown file without committing.
        self.init_repo()
        self.touch("notes.md")

        # Act: Run check-changed.
        result = self.run_script()

        # Assert: Exits 0 and calls only the three common mise tasks.
        self.assertEqual(result.returncode, 0)
        self.assertEqual(self.calls(), ALL_TASKS)

    # Summary: Changing a .py file under scripts runs check:scripts in addition to the common checks.
    def test_runs_scripts_check_for_python_files(self):
        # Arrange: Change a .py file in scripts.
        self.init_repo()
        self.touch("scripts/x.py")

        # Act: Run check-changed.
        self.run_script()

        # Assert: Calls check:scripts in addition to the three common tasks, and no cargo check.
        self.assertEqual(self.calls(), [*ALL_TASKS, "mise run check:scripts"])

    # Summary: Changing a .py file under .claude/hooks does not run check:scripts.
    def test_skips_scripts_check_for_hook_python_files(self):
        # Arrange: Add a .py file in .claude/hooks.
        self.init_repo()
        self.touch(".claude/hooks/new.py")

        # Act: Run check-changed.
        self.run_script()

        # Assert: Calls only the three common tasks.
        self.assertEqual(self.calls(), ALL_TASKS)

    # Summary: Changing only non-.py files under scripts does not run check:scripts.
    def test_skips_scripts_check_for_non_python_files(self):
        # Arrange: Add a .sh file under scripts.
        self.init_repo()
        self.touch("scripts/run.sh")

        # Act: Run check-changed.
        self.run_script()

        # Assert: Calls only the three common tasks.
        self.assertEqual(self.calls(), ALL_TASKS)

    # Summary: Changing a file inside a crate runs the Rust checks for that crate and its dependents.
    def test_runs_rust_checks_for_changed_crate_and_transitive_dependents(self):
        # Arrange: Add a testdata file (not .rs) to a.
        self.init_repo()
        self.touch("crates/a/testdata/input.txt")

        # Act: Run check-changed.
        result = self.run_script()

        # Assert: Runs for a and for b, c, e and f, which depend on a directly or transitively, but not for the unrelated d.
        self.assertEqual(result.returncode, 0)
        self.assertEqual(self.calls(), [*ALL_TASKS, *rust_commands("a", "b", "c", "e", "f")])
        self.assertIn("target crates: a, b, c, e, f", result.stdout)

    # Summary: When a crate contains another crate, a file inside the inner one belongs to the inner crate.
    def test_file_in_nested_crate_selects_innermost_crate(self):
        # Arrange: Add a crate (inner) inside a and change its src.
        with open(self.metadata, encoding="utf-8") as file:
            metadata = json.load(file)
        manifest = os.path.join(self.repo, "crates", "a", "inner", "Cargo.toml")
        metadata["packages"].append({"name": "inner", "manifest_path": manifest, "dependencies": []})
        write(self.metadata, json.dumps(metadata))
        self.init_repo()
        write(manifest, "")
        self.git("add", ".")
        self.git("commit", "-q", "-m", "inner")
        self.touch("crates/a/inner/src/lib.rs")

        # Act: Run check-changed.
        self.run_script()

        # Assert: Runs only for inner, not for the outer a or its dependents.
        self.assertEqual(self.calls(), [*ALL_TASKS, *rust_commands("inner")])

    # Summary: Changing a crate that depends on others (c) runs only for c.
    def test_does_not_run_dependencies_of_changed_crate(self):
        # Arrange: Change the Cargo.toml of c.
        self.init_repo()
        self.touch("crates/c/Cargo.toml")

        # Act: Run check-changed.
        self.run_script()

        # Assert: Runs only for c.
        self.assertEqual(self.calls(), [*ALL_TASKS, *rust_commands("c")])

    # Summary: A deleted file still selects its crate.
    def test_deleted_file_selects_its_crate(self):
        # Arrange: Delete a file of d.
        self.init_repo()
        os.remove(os.path.join(self.repo, "crates", "d", "src", "lib.rs"))

        # Act: Run check-changed.
        self.run_script()

        # Assert: Runs only for d.
        self.assertEqual(self.calls(), [*ALL_TASKS, *rust_commands("d")])

    # Summary: Changing the root Cargo.lock runs the Rust checks for all crates.
    def test_root_cargo_lock_selects_all_crates(self):
        # Arrange: Change Cargo.lock.
        self.init_repo()
        self.touch("Cargo.lock")

        # Act: Run check-changed.
        self.run_script()

        # Assert: Runs for all six crates.
        self.assertEqual(self.calls(), [*ALL_TASKS, *rust_commands("a", "b", "c", "d", "e", "f")])

    # Summary: Changing the root Cargo.toml also runs the Rust checks for all crates.
    def test_root_cargo_toml_selects_all_crates(self):
        # Arrange: Change the root Cargo.toml.
        self.init_repo()
        self.touch("Cargo.toml")

        # Act: Run check-changed.
        self.run_script()

        # Assert: Runs for all six crates.
        self.assertEqual(self.calls(), [*ALL_TASKS, *rust_commands("a", "b", "c", "d", "e", "f")])

    # Summary: Committed changes are included in the diff from the merge-base with main.
    def test_includes_committed_changes_since_merge_base(self):
        # Arrange: Commit a change to d on the feature branch.
        self.init_repo()
        self.touch("crates/d/src/lib.rs")
        self.git("add", ".")
        self.git("commit", "-q", "-m", "change d")

        # Act: Run check-changed.
        result = self.run_script()

        # Assert: Runs for d and says it compares against the merge-base with main.
        self.assertEqual(self.calls(), [*ALL_TASKS, *rust_commands("d")])
        self.assertIn("check-changed: comparing against the merge-base with main", result.stdout)

    # Summary: Without main and origin/main, it compares against HEAD.
    def test_falls_back_to_head_without_main(self):
        # Arrange: In a repository whose branch is named trunk, change b.
        self.init_repo(branch="trunk")
        self.touch("crates/b/src/lib.rs")

        # Act: Run check-changed.
        result = self.run_script()

        # Assert: Runs for b and its dependent c and says it compares against HEAD.
        self.assertEqual(self.calls(), [*ALL_TASKS, *rust_commands("b", "c")])
        self.assertIn("check-changed: neither main nor origin/main exists, so comparing against HEAD", result.stdout)

    # Summary: Without changes, it runs nothing and prints "no changes".
    def test_does_nothing_without_changes(self):
        # Arrange: Create a repository without changes.
        self.init_repo()

        # Act: Run check-changed.
        result = self.run_script()

        # Assert: Exits 0, prints "no changes", and calls neither cargo nor mise.
        self.assertEqual(result.returncode, 0)
        self.assertIn("no changes", result.stdout)
        self.assertFalse(os.path.exists(self.log))

    # Summary: If a cargo check fails, it exits 1.
    def test_fails_when_any_check_fails(self):
        # Arrange: Make cargo nextest fail and change d.
        self.init_repo()
        write(self.fail_file, "test")
        self.touch("crates/d/src/lib.rs")

        # Act: Run check-changed.
        result = self.run_script()

        # Assert: Exits 1, prints the failed command to standard error, and calls only the four commands for d.
        self.assertEqual(result.returncode, 1)
        self.assertIn("failed: cargo nextest run -p d", result.stderr)
        self.assertEqual(self.calls(), [*ALL_TASKS, *rust_commands("d")])

    # Summary: If a mise task fails, it also exits 1.
    def test_fails_when_mise_task_fails(self):
        # Arrange: Make check:comments fail.
        self.init_repo()
        write(self.fail_file, "check:comments")
        self.touch("notes.md")

        # Act: Run check-changed.
        result = self.run_script()

        # Assert: Exits 1 and still calls the two tasks after the failed one.
        self.assertEqual(result.returncode, 1)
        self.assertEqual(self.calls(), ALL_TASKS)

    # Summary: Passing an argument prints the usage and exits 2.
    def test_rejects_arguments(self):
        # Arrange: Create a repository without changes.
        self.init_repo()

        # Act: Run with an argument.
        result = self.run_script("x")

        # Assert: Exits 2 and prints the usage to standard error.
        self.assertEqual(result.returncode, 2)
        self.assertIn("Usage: check-changed.py", result.stderr)

    # Summary: Moving a file between crates selects both the source and the destination crate.
    def test_renamed_file_selects_source_and_destination_crates(self):
        # Arrange: git mv a file from d into c.
        self.init_repo()
        self.git("mv", "crates/d/src/lib.rs", "crates/c/src/moved.rs")

        # Act: Run check-changed.
        self.run_script()

        # Assert: Runs for both the source d and the destination c.
        self.assertEqual(self.calls(), [*ALL_TASKS, *rust_commands("c", "d")])


if __name__ == "__main__":
    unittest.main()

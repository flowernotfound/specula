#!/usr/bin/env python3
"""Run only the checks needed for the changes since the merge-base with main."""

import importlib.util
import os
import subprocess
import sys

sys.dont_write_bytecode = True

USAGE = "Usage: check-changed.py (takes no arguments)"
BASE_BRANCHES = ("main", "origin/main")
ALWAYS_TASKS = ("check:comments", "check:arch", "check:test-waits")
SCRIPTS_TASK = "check:scripts"
SCRIPT_DIRECTORIES = ("scripts/",)
ROOT_CARGO_FILES = ("Cargo.toml", "Cargo.lock")
CLIPPY_ARGS = ["--all-targets", "--", "-D", "warnings"]
CLIPPY_PRODUCTION_ARGS = ["--lib", "--bins", "--", "-D", "warnings"]


def load_check_arch():
    path = os.path.join(os.path.dirname(os.path.abspath(__file__)), "check-arch.py")
    spec = importlib.util.spec_from_file_location("check_arch", path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def git(args, binary=False):
    result = subprocess.run(["git", *args], capture_output=True, text=not binary)
    if result.returncode != 0:
        stderr = result.stderr.decode(errors="replace") if binary else result.stderr
        raise RuntimeError(f"git {' '.join(args)} failed: {stderr.strip()}")
    return result.stdout


def find_base():
    for branch in BASE_BRANCHES:
        result = subprocess.run(
            ["git", "merge-base", "HEAD", branch], capture_output=True, text=True
        )
        if result.returncode == 0:
            return result.stdout.strip(), f"comparing against the merge-base with {branch}"
    return "HEAD", f"neither {' nor '.join(BASE_BRANCHES)} exists, so comparing against HEAD"


def changed_files(base):
    tracked = git(["diff", "--no-renames", "--name-only", "-z", base], binary=True)
    untracked = git(["ls-files", "--others", "--exclude-standard", "-z"], binary=True)
    names = (tracked + untracked).decode("utf-8", "replace").split("\0")
    return sorted({name for name in names if name})


def crate_directories(metadata, root):
    directories = {}
    for package in metadata["packages"]:
        manifest = os.path.realpath(package["manifest_path"])
        directory = os.path.relpath(os.path.dirname(manifest), root)
        directories[package["name"]] = directory
    return directories


def owning_crate(path, directories):
    best = None
    for name, directory in directories.items():
        if directory != "." and path.startswith(directory + "/"):
            if best is None or len(directory) > len(directories[best]):
                best = name
    return best


def dependents(check_arch, metadata, start):
    names, edges = check_arch.workspace_edges(metadata)
    reverse = {}
    for source, target, _kind, in_workspace in edges:
        if in_workspace:
            reverse.setdefault(target, set()).add(source)
    found = set(start)
    pending = list(start)
    while pending:
        for source in reverse.get(pending.pop(), ()):
            if source not in found:
                found.add(source)
                pending.append(source)
    return found & names


def target_crates(check_arch, metadata, files, root):
    if any(path in ROOT_CARGO_FILES for path in files):
        return sorted(package["name"] for package in metadata["packages"])
    directories = crate_directories(metadata, root)
    changed = {owning_crate(path, directories) for path in files} - {None}
    return sorted(dependents(check_arch, metadata, changed))


def plan(files, crates):
    commands = []
    tasks = list(ALWAYS_TASKS)
    if any(path.endswith(".py") and path.startswith(SCRIPT_DIRECTORIES) for path in files):
        tasks.append(SCRIPTS_TASK)
    for task in tasks:
        commands.append(["mise", "run", task])
    if crates:
        selected = [arg for name in crates for arg in ("-p", name)]
        commands.append(["cargo", "fmt", "--check", *selected])
        commands.append(["cargo", "clippy", *selected, *CLIPPY_ARGS])
        commands.append(["cargo", "clippy", *selected, *CLIPPY_PRODUCTION_ARGS])
        commands.append(["cargo", "nextest", "run", *selected])
    return commands


def say(text):
    print(text, flush=True)


def main(argv):
    if len(argv) > 1:
        print(USAGE, file=sys.stderr)
        return 2
    try:
        root = os.path.realpath(git(["rev-parse", "--show-toplevel"]).strip())
        os.chdir(root)
        base, label = find_base()
        say(f"check-changed: {label}")
        files = changed_files(base)
        if not files:
            say("check-changed: no changes")
            return 0
        check_arch = load_check_arch()
        metadata = check_arch.load_metadata(["check-changed"])
    except (OSError, ValueError, RuntimeError) as error:
        print(f"check-changed: cannot inspect the changes: {error}", file=sys.stderr)
        return 1
    crates = target_crates(check_arch, metadata, files, root)
    say(f"check-changed: target crates: {', '.join(crates) if crates else 'none'}")
    failed = []
    for command in plan(files, crates):
        text = " ".join(command)
        say(f"check-changed: {text}")
        if subprocess.run(command).returncode != 0:
            failed.append(text)
    for text in failed:
        print(f"check-changed: failed: {text}", file=sys.stderr, flush=True)
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))

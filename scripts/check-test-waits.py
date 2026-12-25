#!/usr/bin/env python3
"""Reject fixed-duration sleeps (sleep, park_timeout) in Rust code unless they are in the allowed list (docs/development/testing.md).

It scans .rs files under crates/ (tracked by git, or untracked and not ignored), except crates/test_wait/.
Only places where the duration itself is the input are listed in ALLOWED as (file, function name, sleep count, reason).
"""

import importlib.util
import os
import re
import subprocess
import sys

sys.dont_write_bytecode = True

SCOPE = "crates/"
EXCLUDED = ("crates/test_wait/",)
ALLOWED = [
    ("crates/http/src/lib.rs", "slow_response_is_cut_off_by_the_timeout", 1,
     "Builds a server that answers late. The delay is the input"),
    ("crates/pty/src/lib.rs", "output_of_an_exited_child_reaches_a_late_reader", 1,
     "The delay before reading is the input. It is longer than the time the OS keeps unread output after the last close"),
    ("crates/session/src/lib.rs", "rapid_resizes_are_coalesced_and_end_with_last_size", 1,
     "Keeps sending resizes at 5 ms intervals, shorter than the coalesce period. The interval is the input"),
    ("crates/session/src/lib.rs", "child_resize_waits_for_terminal_lock", 1,
     "The time the lock is held is the input. Checks that nothing arrives while it is held"),
    ("crates/session/src/lib.rs", "terminal_is_not_resized_before_pty", 1,
     "The time the lock is held is the input. Checks that nothing changes while it is held"),
    ("crates/session/src/lib.rs", "resize_reaches_terminal_and_child_together_after_coalesce_period", 1,
     "The length of the coalesce period is the input. Measures the slept time itself"),
    ("crates/session/src/lib.rs", "resize_to_same_size_does_nothing", 1,
     "The length of the coalesce period is the input. Checks that a resize to the same size joins the batch and still does nothing after the period ends"),
]
SLEEP = re.compile(rb"\b(?:sleep|park_timeout)\b")
FN = re.compile(rb"\bfn\s+([A-Za-z_]\w*)")
USE = re.compile(rb"\b(?:pub(?:\s*\([^)]*\))?\s+)?use\b[^;]*;")
OUTSIDE = "(outside fn)"
MESSAGE = (
    "check-test-waits: do not sleep for a fixed time and then check. Change the test to wait for a condition "
    "or a later event (the section on how to wait in docs/development/testing.md). Only places where the "
    "duration itself is the input go in ALLOWED in scripts/check-test-waits.py, with a reason"
)


def load_check_comments():
    path = os.path.join(os.path.dirname(os.path.abspath(__file__)), "check-comments.py")
    spec = importlib.util.spec_from_file_location("check_comments", path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


check_comments = load_check_comments()


def fn_spans(code):
    spans = []
    for found in FN.finditer(code):
        depth = 0
        for k in range(found.end(), len(code)):
            c = code[k]
            if c in b"([":
                depth += 1
            elif c in b")]":
                depth -= 1
            elif c == 0x3B and depth <= 0:
                break
            elif c == 0x7B and depth <= 0:
                end = check_comments.matching_brace(code, k)
                if end >= 0:
                    spans.append((found.group(1).decode(), k, end))
                break
    return spans


def sleeps(data):
    code, _ = check_comments.lex_rust(data)
    spans = fn_spans(code)
    uses = [(found.start(), found.end()) for found in USE.finditer(code)]
    lines = data.split(b"\n")
    code_lines = code.split(b"\n")
    found = []
    for hit in SLEEP.finditer(code):
        if any(start <= hit.start() < end for start, end in uses):
            continue
        line = code.count(b"\n", 0, hit.start())
        inside = [span for span in spans if span[1] < hit.start() < span[2]]
        name = min(inside, key=lambda span: span[2] - span[1])[0] if inside else OUTSIDE
        found.append((line + 1, lines[line].strip().decode("utf-8", "replace"), name))
    return found


def is_target(path):
    return path.startswith(SCOPE) and path.endswith(".rs") and not path.startswith(EXCLUDED)


def findings(files, allowed=ALLOWED):
    """files maps a path to its bytes. Returns the violation lines."""
    messages = []
    counts = {}
    for path in sorted(files):
        if not is_target(path):
            continue
        for line, text, name in sleeps(files[path]):
            counts[(path, name)] = counts.get((path, name), 0) + 1
            if not any(path == a[0] and name == a[1] for a in allowed):
                messages.append(f"{path}:{line}: sleep not in the allowed list ({name}): {text}")
    for path, name, expected, _reason in allowed:
        actual = counts.get((path, name), 0)
        if actual != expected:
            messages.append(f"{path}: {name}: the list has {expected}, found {actual}")
    return messages


def tracked_files(root):
    out = subprocess.run(
        ["git", "-C", root, "ls-files", "-z", "--cached", "--others", "--exclude-standard"],
        capture_output=True, check=True,
    )
    return [path.decode("utf-8", "surrogateescape") for path in out.stdout.split(b"\0") if path]


def read_files(root):
    files = {}
    for path in tracked_files(root):
        if is_target(path):
            try:
                with open(os.path.join(root, path), "rb") as file:
                    files[path] = file.read()
            except (FileNotFoundError, IsADirectoryError):
                pass
    return files


def main(args):
    if args:
        sys.stderr.write("Usage: check-test-waits.py (takes no arguments)\n")
        return 2
    top = subprocess.run(["git", "rev-parse", "--show-toplevel"], capture_output=True, check=True)
    messages = findings(read_files(top.stdout.decode().strip()))
    if not messages:
        return 0
    sys.stderr.write("\n".join(messages) + "\n" + MESSAGE + "\n")
    return 1


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))

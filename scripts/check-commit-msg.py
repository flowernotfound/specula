#!/usr/bin/env python3
"""Check the shape of the first line of a commit message, and that neither it nor the body contains Japanese (the commit message section of docs/development/git.md).

Usage: check-commit-msg.py <message file>
It prints nothing and exits 0 when the message passes. When it rejects the message or cannot read
the file, it prints the reason to standard error and exits 1.
With the wrong number of arguments, it prints the usage and exits 2.
"""

import re
import sys

sys.dont_write_bytecode = True

TYPES = ("feat", "fix", "chore", "docs", "refactor", "remove", "test")
HEADER = re.compile(
    r"^(" + "|".join(TYPES) + r")(\([A-Za-z0-9][A-Za-z0-9_-]*\))?: (.+)$"
)
HIRAGANA = "\u3040-\u309f"
KATAKANA = "\u30a0-\u30ff"
CJK_UNIFIED = "\u4e00-\u9fff"
CJK_EXTENSION_A = "\u3400-\u4dbf"
CJK_SYMBOLS = "\u3000-\u303f"
HALFWIDTH_FULLWIDTH = "\uff00-\uffef"
JAPANESE = re.compile(
    f"[{HIRAGANA}{KATAKANA}{CJK_UNIFIED}{CJK_EXTENSION_A}{CJK_SYMBOLS}{HALFWIDTH_FULLWIDTH}]"
)
# The line that git commit -v adds. After it come diff lines that do not start with #.
SCISSORS = "# ------------------------ >8 ------------------------"
EXEMPT_PREFIXES = ("Merge ", 'Revert "', "fixup! ", "squash! ", "amend! ")
EXAMPLE = "feat(file_view): notify about conflicts"
SHAPE_MESSAGE = (
    "check-commit-msg: the first line has the wrong shape. Use `<type>: summary` or `<type>(<scope>): summary` "
    f"(type is one of {' / '.join(TYPES)}). Example: {EXAMPLE}"
)
LANGUAGE_MESSAGE = (
    "check-commit-msg: the message contains Japanese. Write both the first line and the body in English. "
    f"Example: {EXAMPLE}"
)


def message_lines(text):
    lines = []
    for line in text.splitlines():
        if line == SCISSORS:
            break
        if line.startswith("#"):
            continue
        lines.append(line)
    return lines


def first_line(lines):
    for line in lines:
        if line.strip():
            return line
    return ""


def problem(text):
    lines = message_lines(text)
    line = first_line(lines)
    if line.startswith(EXEMPT_PREFIXES):
        return None
    if HEADER.match(line) is None:
        return SHAPE_MESSAGE
    for candidate in lines:
        if JAPANESE.search(candidate):
            return f"{LANGUAGE_MESSAGE}\nFirst line containing Japanese: {candidate}"
    return None


def main(argv):
    if len(argv) != 2:
        print("Usage: check-commit-msg.py <message file>", file=sys.stderr)
        return 2
    try:
        with open(argv[1], encoding="utf-8") as file:
            text = file.read()
    except (OSError, UnicodeDecodeError) as error:
        print(f"check-commit-msg: cannot read the message: {error}", file=sys.stderr)
        return 1
    message = problem(text)
    if message is None:
        return 0
    print(message, file=sys.stderr)
    return 1


if __name__ == "__main__":
    sys.exit(main(sys.argv))

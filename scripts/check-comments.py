#!/usr/bin/env python3
"""Check the parts of the comment rules that a machine can enforce (section 11 of docs/development/code-comments.md).

The comment content checks (task IDs, PR numbers, ADR numbers, emphasis, references to another place,
constraint claims, position origins) reject both Japanese and English wording, and apply to comments outside crates/ too.
Comments in Rust files under crates/ must be in English, so comments containing Japanese characters are rejected too (string contents are not checked).
Messages for logs, panic!, expect and similar must also be in English, so Japanese characters in string literals at those positions are rejected too.
Test input files whose path contains /tests/fixtures/ are exempt from these two Japanese checks only.
English positions do not count hexadecimal values (byte 0xff), and accept one origin written once after a list of positions (lines 5, 100, and 150).
The shape of Rust test headings (Summary, Arrange, Act, Assert, Act & Assert) is checked too (section 7).

With no arguments: check every tracked file and every untracked file that is not ignored.
With arguments: check only the given files (files that are not targets are ignored).
"""

import bisect
import functools
import os
import re
import subprocess
import sys

sys.dont_write_bytecode = True

SUFFIXES = (
    ".rs", ".py", ".sh", ".toml", ".yml", ".yaml", ".gitignore", ".editorconfig",
)
SUFFIX_BYTES = tuple(suffix.encode() for suffix in SUFFIXES)
EXCLUDED = re.compile(rb"(?:^|/)vendor/|(?:^|/)target/|/generated/|_generated\.rs$|(?:^|/)Cargo\.lock$")
SLASH_STYLE = re.compile(r"\.rs$")
SLASH_LEAD = re.compile(rb"\s*(?://|/\*|\*)(.*)")
SLASH_TRAIL = re.compile(rb"\s//\s(.*)$")
HASH_LEAD = re.compile(rb"\s*#(.*)")
HASH_TRAIL = re.compile(rb"\s#\s(.*)$")
HIRAGANA = "\u3040-\u309f"
KATAKANA = "\u30a0-\u30ff"
CJK_UNIFIED = "\u4e00-\u9fff"
CJK_EXTENSION_A = "\u3400-\u4dbf"
CJK_SYMBOLS = "\u3000-\u303f"
HALFWIDTH_FULLWIDTH = "\uff00-\uffef"
# Covers the same range as JAPANESE in check-commit-msg.py.
JAPANESE = re.compile(
    f"[{HIRAGANA}{KATAKANA}{CJK_UNIFIED}{CJK_EXTENSION_A}{CJK_SYMBOLS}{HALFWIDTH_FULLWIDTH}]"
)
NON_ASCII = re.compile(rb"[\x80-\xff]")
RUST_COMMENT_ROOT = "crates/"
# Macros whose arguments are messages. A name that ends another identifier (my_warn!) is not matched.
MESSAGE_MACRO = re.compile(
    rb"(?<!\w)(?:trace|debug|info|warn|error|panic|unreachable|todo|unimplemented)\s*!\s*[(\[{]"
)
EXPECT_CALL = re.compile(rb"\.\s*expect\s*\(")
IGNORE_ATTRIBUTE = re.compile(rb"#\s*\[\s*ignore\s*=")
# The file name of the text table, where Japanese strings are allowed, and the file names and directory of test code.
TEXT_TABLE_FILE = "texts.rs"
TEST_FILE_NAMES = ("tests.rs", "test_support.rs")
TEST_FILE_SUFFIX = "_tests.rs"
TEST_DIRECTORY = "/tests/"
CFG_ATTRIBUTE = re.compile(rb"#\s*(!?)\s*\[\s*cfg\s*\(")
TEST_WORD = re.compile(rb"\btest\b")
NOT_TEST = re.compile(rb"\bnot\s*\(\s*test\s*\)")
# Files read as test input are exempt from the Japanese checks, because their comments with multibyte characters are part of the data.
TEST_INPUT_DIRECTORY = "/tests/fixtures/"
SEE = "を参照".encode()
MD_SEE = b".md" + SEE
NON_SPACE = re.compile(rb"[^ \t\n\r\f\v]+")
BLANKS = re.compile(rb"[ \t\n\r\f\v]*")
POSITION_UNIT = "行|列|バイト|文字|桁"
DIGIT = rb"(?:[0-9]|\xef\xbc[\x90-\x99])"
SUSPECT = re.compile(
    rb"E\d\d-[a-z0-9]|#\d\d|ADR-\d|\*\*|IMPORTANT|NOTE:|"
    + "消すな|変えるな|⚠|同じ理由|理由は|参照".encode()
    + b"|"
    + DIGIT
    + f" ?(?:{POSITION_UNIT})目".encode()
    + rb"|(?i:\b(?:lines?|rows?|columns?|cols?|bytes?|chars?|characters?|cells?)\s+[0-9]"
    + rb"|same\s+reason|see\s+(?:above|below|the\s+comment)"
    + rb"|(?:do\s+not|don.{1,3}t|never)\s+(?:remove|change))"
)
POSITION_NUMBER = rb"[0-9]+(?![0-9])"
# The rest of a range (3-5, 3 to 5) or a list (5, 100, and 150; 3 and 4; 2 or 3) that follows a position.
POSITION_TAIL = (
    rb"(?:\s*(?:-|\xe2\x80\x93|to)\s*" + POSITION_NUMBER + rb"|"
    rb"(?:\s*,\s*(?:(?:and|or)\s+)?|\s+(?:and|or)\s+)" + POSITION_NUMBER + rb")*"
)
# A hexadecimal value (0xff), where the digits are followed by x, is not a position.
POSITION_EN = re.compile(
    rb"\b(?:lines?|rows?|columns?|cols?|bytes?|chars?|characters?|cells?)\s+[0-9]+(?![0-9xX])"
    rb"(?!" + POSITION_TAIL + rb" \([01]-based\))",
    re.I,
)
CONSTRAINT_EN = re.compile(rb"\b(?:do\s+not|don(?:'|\xe2\x80\x99)t)\s+(?:remove|change)\b|\bnever\s+change\b", re.I)
REFERENCE_EN = re.compile(rb"\bsame\s+reason\s+as\b|\bfor\s+the\s+same\s+reason\b|\bsee\s+(?:above|below|the\s+comment)\b", re.I)
REASONS = [
    ("task ID", re.compile(rb"\bE\d{2}-[a-z0-9]+(?:-[a-z0-9]+)*\b")),
    ("PR number", re.compile(rb"(?:PR\s?#|\(#|\s#)\d{2,4}\b")),
    ("ADR number", re.compile(rb"\bADR-\d+")),
    ("emphasis (**)", re.compile(rb"(?<!\*)\*\*[^*\s][^*]*\*\*(?!\*)")),
    ("constraint claim", re.compile(rb"\bIMPORTANT\b|\bNOTE:|" + "消すな|変えるな|⚠".encode())),
    ("constraint claim", CONSTRAINT_EN),
    ("position origin", POSITION_EN),
    ("position origin", re.compile(DIGIT + b"+" + f" ?(?:{POSITION_UNIT})目(?!（[01] 始まり）)".encode())),
]
REFERENCE = re.compile(
    "同じ理由|理由は.{0,80}?と同じ|(?:コメント|を|上記)参照(?:。|$|の(?:こと|上)|\\s*(?:\\)|）|\"))".encode()
)
IDENT_TAIL = re.compile(rb"\w")
RAW_OPEN = re.compile(rb"b?r(#*)\"")
TEST_ATTRIBUTE = re.compile(rb"\s*#\[\s*(?:[A-Za-z_]\w*::)*test\s*(?:\(.*\))?\s*\]\s*$")
SUMMARY = re.compile(rb"\s*//+\s?Summary:")
TEST_HEADING = re.compile(rb"\s*// (Arrange|Act & Assert|Act|Assert):")
SENTENCE_END = re.compile(r"\.(?=[)\]\"'\u2019\u201d]*(?:\s|$))")
ABBREVIATIONS = {"e.g.", "i.e.", "vs.", "etc.", "cf.", "approx."}
ASSERT_CALL = re.compile(rb"\bassert\w*\s*!?\s*[(\[{]")
TEST_MESSAGE = (
    "check-comments: A Rust test needs a one-sentence \"// Summary:\" right before it, and \"// Act:\" and \"// Assert:\" "
    "headings in its body (or \"// Act & Assert:\" to combine them). Put the Assert heading right before the assert, "
    "and leave a blank line before each heading "
    "(section 7 of docs/development/code-comments.md)"
)
MESSAGE_LANGUAGE = (
    "check-comments: Messages in Rust code under crates/ must be in English: logs (trace!, debug!, info!, warn!, error!), "
    "panic!, unreachable!, todo!, unimplemented!, .expect() and #[ignore = \"...\"] "
    "(a string here contains Japanese characters). "
    "Text shown on screen is not covered, so fix only the messages "
    "(docs/development/code-comments.md)"
)
JAPANESE_MESSAGE = (
    "check-comments: Comments in Rust code under crates/ must be in English (a comment contains Japanese characters). "
    "Japanese inside strings is not covered (docs/development/code-comments.md)"
)
JAPANESE_STRING = (
    "check-comments: In production Rust code under crates/, strings with Japanese characters can only be written inside the text table (texts.rs). "
    "Write the Japanese for on-screen text in the JA side of texts.rs, and write all other strings (logs, error sentences, terminal output, and so on) in English "
    "(test code is not covered. docs/development/code-comments.md)"
)
MESSAGE = (
    "check-comments: Do not write task IDs, PR numbers, ADR numbers, or emphasis in comments (history belongs in Git history and PRs, "
    "rules belong in checks and tests). Do not point to another place with \"同じ理由\", \"〜参照\", \"same reason as\", \"see above\" and the like; state the reason briefly. "
    "Do not claim a constraint with \"IMPORTANT\", \"消すな\", \"do not remove\" and the like; enforce it with a check or a test. "
    "Write whether a position is 0-based or 1-based on the same line, as in `row 2 (1-based)`, `lines 3-5 (1-based)`, or in Japanese \"2 行目（1 始まり）\" "
    "(docs/development/code-comments.md)"
)


def is_target(path):
    if not path.endswith(SUFFIX_BYTES) or EXCLUDED.search(path):
        return False
    return not any(byte < 0x20 or byte >= 0x7F or byte in (0x22, 0x5C) for byte in path)


def terminated_lines(data):
    pieces = data.split(b"\n")
    last = pieces.pop()
    lines = [(piece, b"\n") for piece in pieces]
    return lines + [(last, b"")] if last else lines


def comment_of(relative, line):
    lead, trail = (SLASH_LEAD, SLASH_TRAIL) if SLASH_STYLE.search(relative) else (HASH_LEAD, HASH_TRAIL)
    found = lead.match(line) or trail.search(line)
    return found.group(1) if found else None


def see_target_in_run(comment, start, end, tailed):
    if tailed and end - start > 3 and comment[end - 3:end] == b".md":
        return start, end
    found = comment.rfind(MD_SEE, start + 1, end)
    if found >= 0:
        return start, found + 3
    http, https = comment.find(b"http://", start, end), comment.find(b"https://", start, end)
    heads = [(at, length) for at, length in ((http, 7), (https, 8)) if at >= 0]
    if not heads:
        return None
    first, length = min(heads)
    body = first + length + 1
    if tailed and end >= body:
        return first, end
    last = comment.rfind(SEE, body, end)
    return (first, last) if last >= 0 else None


def tail_see_end(comment, end):
    blanks = BLANKS.match(comment, end)
    after = blanks.end() if blanks else end
    return after + len(SEE) if comment.startswith(SEE, after) else -1


def without_see(comment):
    pieces = []
    copied = 0
    position = 0
    while True:
        run = NON_SPACE.search(comment, position)
        if run is None:
            break
        start, end = run.span()
        tail_end = tail_see_end(comment, end)
        target = see_target_in_run(comment, start, end, tail_end >= 0)
        if target is None:
            position = end
            continue
        pieces.append(comment[copied:target[1]])
        copied = position = tail_end if target[1] == end else target[1] + len(SEE)
    pieces.append(comment[copied:])
    return b"".join(pieces)


def reason_of(comment):
    for reason, pattern in REASONS:
        if pattern.search(comment):
            return reason
    has_target = b".md" in comment or b"://" in comment
    plain = without_see(comment) if SEE in comment and has_target else comment
    return "reference to another place" if REFERENCE.search(plain) or REFERENCE_EN.search(comment) else ""


def file_findings(relative, data):
    found = []
    if not SUSPECT.search(data):
        return found
    for number, (line, terminator) in enumerate(terminated_lines(data), 1):
        comment = comment_of(relative, line)
        reason = reason_of(comment) if comment is not None else ""
        if reason:
            found.append(f"{relative}:{number}: {reason}: ".encode("utf-8", "surrogateescape") + line + terminator)
    return found


def japanese_findings(relative, data):
    if not (relative.startswith(RUST_COMMENT_ROOT) and relative.endswith(".rs")) or not NON_ASCII.search(data):
        return []
    if TEST_INPUT_DIRECTORY in relative:
        return []
    _, comments, _ = lexed(data)
    found = []
    for number, (line, comment) in enumerate(zip(data.split(b"\n"), comments.split(b"\n")), 1):
        if JAPANESE.search(comment.decode("utf-8", "replace")):
            found.append(f"{relative}:{number}: Japanese comment: ".encode("utf-8", "surrogateescape") + line + b"\n")
    return found


def message_findings(relative, data):
    if not (relative.startswith(RUST_COMMENT_ROOT) and relative.endswith(".rs")) or not NON_ASCII.search(data):
        return []
    if TEST_INPUT_DIRECTORY in relative:
        return []
    code, _, strings = lexed(data)
    starts = [start for start, _ in strings]
    lines = data.split(b"\n")
    hits = set()

    def strings_in(begin, end):
        first = bisect.bisect_left(starts, begin)
        return strings[first:bisect.bisect_left(starts, end)]

    def collect(spans):
        for start, end in spans:
            if JAPANESE.search(data[start:end].decode("utf-8", "replace")):
                hits.add(code.count(b"\n", 0, start))

    for opened in MESSAGE_MACRO.finditer(code):
        collect(strings_in(opened.end(), closing_bracket(code, opened.end() - 1)))
    for opened in EXPECT_CALL.finditer(code):
        first = strings_in(opened.end(), closing_bracket(code, opened.end() - 1))[:1]
        collect(first)
    for opened in IGNORE_ATTRIBUTE.finditer(code):
        first = strings_in(opened.end(), len(code))[:1]
        if first and not code[opened.end():first[0][0]].strip():
            collect(first)
    return [
        f"{relative}:{index + 1}: Japanese message: ".encode("utf-8", "surrogateescape") + lines[index] + b"\n"
        for index in sorted(hits)
    ]


def is_test_file(relative):
    name = relative.rsplit("/", 1)[-1]
    return name in TEST_FILE_NAMES or name.endswith(TEST_FILE_SUFFIX) or TEST_DIRECTORY in "/" + relative


def test_item_spans(code):
    """Return the (start, end) spans of items marked #[cfg(test)], including cfg(any(test, ..)) and cfg(all(test, ..)) but not cfg(not(test)). A span runs from the start of the attribute to the closing `}` of the item body or its trailing `;`."""
    spans = []
    for attribute in CFG_ATTRIBUTE.finditer(code):
        close = closing_bracket(code, code.index(b"[", attribute.start()))
        inside = code[attribute.end():close]
        if not TEST_WORD.search(NOT_TEST.sub(b"", inside)):
            continue
        if attribute.group(1):
            return [(0, len(code))]
        k = close + 1
        depth = 0
        end = len(code)
        while k < len(code):
            c = code[k]
            if c in b"([":
                depth += 1
            elif c in b")]":
                depth -= 1
            elif c == 0x7B and depth == 0:
                end = matching_brace(code, k) + 1 or len(code)
                break
            elif c == 0x3B and depth == 0:
                end = k + 1
                break
            k += 1
        spans.append((attribute.start(), end))
    return spans


def string_findings(relative, data):
    if not (relative.startswith(RUST_COMMENT_ROOT) and relative.endswith(".rs")) or not NON_ASCII.search(data):
        return []
    if relative.rsplit("/", 1)[-1] == TEXT_TABLE_FILE or is_test_file(relative):
        return []
    code, _, strings = lexed(data)
    japanese = [start for start, end in strings if JAPANESE.search(data[start:end].decode("utf-8", "replace"))]
    if not japanese:
        return []
    spans = test_item_spans(code)
    lines = data.split(b"\n")
    hits = set()
    for start in japanese:
        if not any(a <= start < b for a, b in spans):
            hits.add(code.count(b"\n", 0, start))
    return [
        f"{relative}:{index + 1}: Japanese string: ".encode("utf-8", "surrogateescape") + lines[index] + b"\n"
        for index in sorted(hits)
    ]


def without_reported_lines(strings, messages):
    """Drop the strings findings on lines that messages already reports. Japanese in a log or panic! gets only the message finding."""
    reported = {line.split(b": ", 1)[0] for line in messages}
    return [line for line in strings if line.split(b": ", 1)[0] not in reported]


def closing_bracket(code, open_at):
    """Return the position of the closing bracket that matches the opening bracket at open_at, or the end if there is none. Strings and comments in code are blanked, so counting brackets is enough."""
    depth = 0
    for k in range(open_at, len(code)):
        if code[k] in b"([{":
            depth += 1
        elif code[k] in b")]}":
            depth -= 1
            if depth == 0:
                return k
    return len(code)


@functools.lru_cache(maxsize=2)
def lexed(data):
    """Return the lex_rust result (code, comments, string spans). The two most recent results are cached so that a file is not lexed again for every check."""
    strings = []
    code, comments = lex_rust(data, strings)
    return code, comments, strings


def lex_rust(data, strings=None):
    """Return the Rust source with comments, strings and characters replaced by spaces, and a text that keeps only the comments (newlines and length are kept).

    If a list is passed as strings, the (start, end) spans of string literals (normal, raw, byte) are appended to it in order of appearance. A normal or byte literal spans from the opening quote to just after the closing quote, and a raw literal from the r.
    """
    out = bytearray(data)
    comments = bytearray(0x0A if byte == 0x0A else 0x20 for byte in data)
    n = len(data)
    i = 0

    def blank(start, end):
        for k in range(start, min(end, n)):
            if out[k] != 0x0A:
                out[k] = 0x20

    while i < n:
        c = data[i]
        if data.startswith(b"//", i):
            end = data.find(b"\n", i)
            end = n if end < 0 else end
            blank(i, end)
            comments[i:end] = data[i:end]
            i = end
        elif data.startswith(b"/*", i):
            depth, j = 1, i + 2
            while j < n and depth:
                if data.startswith(b"/*", j):
                    depth, j = depth + 1, j + 2
                elif data.startswith(b"*/", j):
                    depth, j = depth - 1, j + 2
                else:
                    j += 1
            blank(i, j)
            comments[i:j] = data[i:j]
            i = j
        elif c in (0x72, 0x62) and RAW_OPEN.match(data, i) and not IDENT_TAIL.match(data, i - 1 if i else 0, i):
            opened = RAW_OPEN.match(data, i)
            close = b'"' + opened.group(1)
            end = data.find(close, opened.end())
            end = n if end < 0 else end + len(close)
            blank(opened.start(1) - 1, end)
            if strings is not None:
                strings.append((opened.start(1) - 1, end))
            i = end
        elif c == 0x22:
            j = i + 1
            while j < n and data[j] != 0x22:
                j += 2 if data[j] == 0x5C else 1
            blank(i, j + 1)
            if strings is not None:
                strings.append((i, min(j + 1, n)))
            i = j + 1
        elif c == 0x27:
            end = char_literal_end(data, i)
            if end > 0:
                blank(i, end)
                i = end
            else:
                i += 1
        else:
            i += 1
    return bytes(out), bytes(comments)


def char_literal_end(data, start):
    """If the ' at start opens a character literal, return the position just after its close. Return -1 for a lifetime."""
    n = len(data)
    if start + 1 >= n:
        return -1
    if data[start + 1] == 0x5C:
        end = data.find(b"'", start + 3)
        return -1 if end < 0 else end + 1
    lead = data[start + 1]
    length = 1 if lead < 0x80 else 2 if lead < 0xE0 else 3 if lead < 0xF0 else 4
    close = start + 1 + length
    return close + 1 if close < n and data[close] == 0x27 else -1


def matching_brace(code, open_at):
    depth = 0
    for k in range(open_at, len(code)):
        if code[k] == 0x7B:
            depth += 1
        elif code[k] == 0x7D:
            depth -= 1
            if depth == 0:
                return k
    return -1


def attribute_spans(code, code_lines, starts):
    spans = {}
    index = 0
    while index < len(code_lines):
        stripped = code_lines[index].lstrip()
        if not stripped.startswith(b"#["):
            index += 1
            continue
        at = starts[index] + len(code_lines[index]) - len(stripped)
        depth = 0
        end = len(code)
        for k in range(at + 1, len(code)):
            if code[k] == 0x5B:
                depth += 1
            elif code[k] == 0x5D:
                depth -= 1
                if depth == 0:
                    end = k
                    break
        last = code.count(b"\n", 0, end)
        for k in range(index, last + 1):
            spans[k] = (index, last)
        index = last + 1
    return spans


def test_findings(relative, data):
    if not relative.endswith(".rs") or b"test" not in data:
        return []
    code, comments = lex_rust(data)
    lines = data.split(b"\n")
    code_lines = code.split(b"\n")
    comment_lines = comments.split(b"\n")
    starts = [0]
    for line in lines:
        starts.append(starts[-1] + len(line) + 1)
    spans = attribute_spans(code, code_lines, starts)
    found = []

    def report(index, reason):
        text = lines[index] + b"\n"
        found.append(f"{relative}:{index + 1}: {reason}: ".encode("utf-8", "surrogateescape") + text)

    def is_comment(index):
        return comment_lines[index].lstrip().startswith(b"//")

    for index, code_line in enumerate(code_lines):
        if not TEST_ATTRIBUTE.match(code_line):
            continue
        top = index
        while top > 0 and top - 1 in spans:
            top = spans[top - 1][0]
        bottom = index
        while bottom + 1 in spans:
            bottom = spans[bottom + 1][1]
        should_panic = any(b"should_panic" in code_lines[k] for k in range(top, bottom + 1))
        open_at = code.find(b"{", starts[bottom + 1]) if bottom + 1 < len(lines) else -1
        close_at = matching_brace(code, open_at) if open_at >= 0 else -1
        if close_at < 0:
            continue
        first, last = code.count(b"\n", 0, open_at), code.count(b"\n", 0, close_at)
        check_summary(lines, top, is_comment, report)
        headings = [
            (k, TEST_HEADING.match(comment_lines[k]).group(1).decode())
            for k in range(first + 1, last + 1)
            if TEST_HEADING.match(comment_lines[k])
        ]
        check_body(lines, code_lines, is_comment, first, last, headings, should_panic, report)
    return found


def check_summary(lines, top, is_comment, report):
    block = top
    while block > 0 and is_comment(block - 1):
        block -= 1
    summary_at = next(
        (k for k in range(top - 1, block - 1, -1) if SUMMARY.match(lines[k])), None
    )
    if summary_at is None:
        report(top, "the test has no summary (put \"// Summary:\" right before it)")
        return
    text = b" ".join(re.sub(rb"^\s*//+\s?", b"", line).strip() for line in lines[summary_at:top]).decode(
        "utf-8", "surrogateescape"
    )
    text = text[len("Summary:"):].strip()
    if not text.endswith(".") or any(at != len(text) - 1 for at in sentence_ends(text)):
        report(summary_at, "the test summary is not one sentence (make it one sentence ending in \".\" and do not follow it with another comment)")


def sentence_ends(text):
    """Return the positions of sentence-ending periods. Only a `.` followed by whitespace or the end of the line counts, and abbreviations such as `e.g.` are skipped."""
    for found in SENTENCE_END.finditer(text):
        token = re.search(r"[\w.]*$", text[:found.end()]).group().lower()
        if token not in ABBREVIATIONS:
            yield found.start()


def check_body(lines, code_lines, is_comment, first, last, headings, should_panic, report):
    kinds = {kind for _, kind in headings}
    if not kinds & {"Act", "Act & Assert"}:
        report(first, "the test has no \"// Act:\"")
    if not kinds & {"Assert", "Act & Assert"}:
        report(first, "the test has no \"// Assert:\"")
    for position, (line, kind) in enumerate(headings):
        before = lines[line - 1].strip()
        before_code = code_lines[line - 1].strip()
        if before and not before_code.endswith(b"{") and not is_comment(line - 1):
            report(line, "no blank line before the test heading")
        if kind in ("Assert", "Act & Assert") and not should_panic:
            end = headings[position + 1][0] if position + 1 < len(headings) else last + 1
            if not ASSERT_CALL.search(b"\n".join(code_lines[line + 1:end])):
                report(line, "no assert after the test Assert heading (put the heading right before the assert)")


def repository_root():
    out = subprocess.run(["git", "rev-parse", "--show-toplevel"], capture_output=True, check=True)
    return out.stdout.decode().strip()


def tracked_files(root):
    out = subprocess.run(
        ["git", "-C", root, "ls-files", "-z", "--cached", "--others", "--exclude-standard"],
        capture_output=True, check=True,
    )
    return [path for path in out.stdout.split(b"\0") if path]


def relative_targets(root, args):
    if not args:
        return [path for path in tracked_files(root) if is_target(path)]
    targets = []
    for arg in args:
        relative = os.fsencode(os.path.relpath(os.path.realpath(arg), os.path.realpath(root)))
        if not relative.startswith(b"..") and is_target(relative):
            targets.append(relative)
    return targets


def read_bytes(path):
    try:
        with open(path, "rb") as file:
            return file.read()
    except (FileNotFoundError, IsADirectoryError):
        return None


def main(args):
    root = repository_root()
    found = []
    shape = []
    language = []
    messages = []
    strings = []
    for relative in relative_targets(root, args):
        data = read_bytes(os.path.join(os.fsencode(root), relative))
        if data is not None:
            name = relative.decode("utf-8", "surrogateescape")
            found.extend(file_findings(name, data))
            shape.extend(test_findings(name, data))
            language.extend(japanese_findings(name, data))
            reported = message_findings(name, data)
            messages.extend(reported)
            strings.extend(without_reported_lines(string_findings(name, data), reported))
    output = b"".join(found + language + messages + strings + shape).replace(b"\0", b"").rstrip(b"\n")
    if not output:
        return 0
    notices = ([MESSAGE] if found else []) + ([JAPANESE_MESSAGE] if language else []) + ([MESSAGE_LANGUAGE] if messages else []) + ([JAPANESE_STRING] if strings else []) + ([TEST_MESSAGE] if shape else [])
    sys.stderr.buffer.write(output + b"\n" + "\n".join(notices).encode() + b"\n")
    return 1


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))

import importlib.util
import os
import subprocess
import sys
import tempfile
import unittest

sys.dont_write_bytecode = True

SCRIPT = os.path.join(os.path.dirname(__file__), "..", "check-comments.py")
spec = importlib.util.spec_from_file_location("check_comments", SCRIPT)
assert spec is not None and spec.loader is not None
check_comments = importlib.util.module_from_spec(spec)
spec.loader.exec_module(check_comments)


def reasons(relative, text):
    return [line.split(b": ")[1].decode() for line in check_comments.file_findings(relative, text.encode())]


class FileFindingsTest(unittest.TestCase):
    # Summary: Rust comments with forbidden wording are reported with a reason.
    def test_rejects_forbidden_rust_comments(self):
        cases = [
            ("// E01-ime で追加した。\n", "task ID"),
            ("let x = 1; // (#12) の対応\n", "PR number"),
            ("/// ADR-0003 に従う。\n", "ADR number"),
            ("//! **重要** な crate。\n", "emphasis (**)"),
            ("// IMPORTANT: 順序を変えない。\n", "constraint claim"),
            ("    // この行は消すな。\n", "constraint claim"),
            ("// 上と同じ理由で閉じる。\n", "reference to another place"),
            (" * 詳しくは上記参照。\n", "reference to another place"),
        ]
        for text, expected in cases:
            with self.subTest(text=text):
                # Act & Assert: Exactly the expected reason is reported.
                self.assertEqual(reasons("crates/app/src/main.rs", text), [expected])

    # Summary: Comments with a Japanese position that has no origin (a number followed by 行目, 列目, バイト目, 文字目 or 桁目) are reported with a reason.
    def test_rejects_positions_without_origin(self):
        cases = [
            "// 2 行目の先頭に置く。\n",
            "// 3 バイト目に動く。\n",
            "// 5 列目を選ぶ。\n",
            "// 1 文字目の後ろ。\n",
            "// 4 桁目から始まる。\n",
            "// 12行目（空白なし）。\n",
            "// ３行目の先頭。\n",
            "// １２ 行目に動く。\n",
            "// 2 行目（1始まり）の先頭。\n",
            "// 2 行目（1 始まり）と 3 行目の間。\n",
            "// 2 行目（2 始まり）の先頭。\n",
            "// 2 行目(1 始まり)の先頭。\n",
        ]
        for text in cases:
            with self.subTest(text=text):
                # Act & Assert: Exactly one position origin reason is reported.
                self.assertEqual(reasons("crates/app/src/main.rs", text), ["position origin"])

    # Summary: Positions with an origin, and wording that is not a position, are not reported.
    def test_accepts_positions_with_origin(self):
        cases = [
            "// 2 行目（1 始まり）の先頭に置く。\n",
            "// 0 行目（0 始まり）を読む。\n",
            "// 3 バイト目（0 始まり）に動く。\n",
            "// 3〜5 行目（1 始まり）が選ばれる。\n",
            "// 12行目（1 始まり）。\n",
            "// ３行目（1 始まり）の先頭。\n",
            "// 2 番目の合った所。\n",
            "// `x` = 5 の列に置く。\n",
            'let message = "2 行目";\n',
        ]
        for text in cases:
            with self.subTest(text=text):
                # Act & Assert: Nothing is reported.
                self.assertEqual(reasons("crates/app/src/lib.rs", text), [])

    # Summary: Comments with an English position (a number right after line, row, column, col, byte, char, character or cell) and no origin are reported with a reason.
    def test_rejects_english_positions_without_origin(self):
        cases = [
            "// Moves to line 3.\n",
            "// Skips row 2 of the grid.\n",
            "// Starts at column 10.\n",
            "// Reads col 4.\n",
            "// Jumps to byte 7.\n",
            "// Copies char 1.\n",
            "// Takes character 9.\n",
            "// Selects cell 0.\n",
            "// Selects lines 3 and 4.\n",
            "// Reads bytes 3-5.\n",
            "// Moves to LINE 3.\n",
            "// Moves to line 3 (2-based).\n",
            "// Moves to line 3 (1-based.\n",
            "// Moves to line 12 (1-based) and line 3.\n",
            "// Reads byte 3 of the invalid byte 0xff.\n",
            "// Selects lines 5, 100, and 150.\n",
            "// Selects lines 5, 100, and 150 (2-based).\n",
            "// Selects lines 3 and 4 and line 7.\n",
            "let x = 1; // Row 2 is special\n",
        ]
        for text in cases:
            with self.subTest(text=text):
                # Act & Assert: Exactly one position origin reason is reported.
                self.assertEqual(reasons("crates/app/src/main.rs", text), ["position origin"])

    # Summary: English positions with an origin, and English that is not a position, are not reported.
    def test_accepts_english_positions_with_origin(self):
        cases = [
            "// Moves to line 3 (1-based).\n",
            "// Reads byte 7 (0-based).\n",
            "// Selects row 2 (1-based) and row 12 (1-based).\n",
            "// Selects lines 3-5 (1-based).\n",
            "// Selects lines 3 to 5 (1-based).\n",
            "// Selects cells 0 (0-based).\n",
            "// Rejects the invalid byte 0xff.\n",
            "// Reads byte 0XFF and byte 0x1f.\n",
            "// Selects lines 5, 100, and 150 (0-based).\n",
            "// Selects lines 5, 100 and 150 (1-based).\n",
            "// Selects lines 5, 100, or 150 (1-based).\n",
            "// Selects lines 3 and 4 (1-based).\n",
            "// Selects rows 2 or 3 (0-based).\n",
            "// Selects lines 3 to 5 (0-based).\n",
            "// Reads the line after the cursor.\n",
            "// Splits each line at the first tab.\n",
            "// Adds `x` = 5 to the column.\n",
            "// The pipeline 3 times slower is fine.\n",
            'let message = "line 3";\n',
        ]
        for text in cases:
            with self.subTest(text=text):
                # Act & Assert: Nothing is reported.
                self.assertEqual(reasons("crates/app/src/lib.rs", text), [])

    # Summary: English references to another place are reported with a reason, regardless of case.
    def test_rejects_english_references(self):
        cases = [
            "// Closes for the same reason as above.\n",
            "// This is closed for the same reason.\n",
            "// Same reason as the previous branch.\n",
            "// Details: see above.\n",
            "// Details are see below.\n",
            "// See the comment on `open`.\n",
            "// SEE ABOVE\n",
        ]
        for text in cases:
            with self.subTest(text=text):
                # Act & Assert: Exactly one reference reason is reported.
                self.assertEqual(reasons("crates/app/src/main.rs", text), ["reference to another place"])

    # Summary: A "see" pointing to a URL or document, and plain uses of "reason", are not reported.
    def test_accepts_english_see_targets_and_plain_reasons(self):
        cases = [
            "// For details, see https://lib.ghostty.org/vt/.\n",
            "// For details, see docs/development/code-comments.md.\n",
            "// The reason is that the pty is closed.\n",
            "// We see a comment marker here.\n",
        ]
        for text in cases:
            with self.subTest(text=text):
                # Act & Assert: Nothing is reported.
                self.assertEqual(reasons("crates/app/src/lib.rs", text), [])

    # Summary: English constraint claims are reported with a reason, regardless of case.
    def test_rejects_english_constraints(self):
        cases = [
            "// Do not remove this line.\n",
            "// don't remove this line.\n",
            "// do not change the order.\n",
            "// Don't change the order.\n",
            "// Never change this value.\n",
            "// DO NOT REMOVE\n",
            "// Don\u2019t remove this.\n",
        ]
        for text in cases:
            with self.subTest(text=text):
                # Act & Assert: Exactly one constraint claim reason is reported.
                self.assertEqual(reasons("crates/app/src/main.rs", text), ["constraint claim"])

    # Summary: English that does not claim a constraint is not reported.
    def test_accepts_english_non_constraints(self):
        cases = [
            "// Removes the entry when the pty closes.\n",
            "// The order may change at any time.\n",
            "// Callers must not remove entries.\n",
            "// We never changed the layout.\n",
        ]
        for text in cases:
            with self.subTest(text=text):
                # Act & Assert: Nothing is reported.
                self.assertEqual(reasons("crates/app/src/lib.rs", text), [])

    # Summary: The English rules also apply to Python comments outside crates/.
    def test_english_rules_apply_outside_crates(self):
        hash_mark = "#"
        text = f"{hash_mark} Closes for the same reason as above.\nx = 1 {hash_mark} Do not remove\n{hash_mark} Moves to line 3.\n"

        # Act: Checks the Python comments.
        found = reasons("scripts/x.py", text)

        # Assert: All three lines are reported, each with its own reason.
        self.assertEqual(found, ["reference to another place", "constraint claim", "position origin"])

    # Summary: Constraint claims and references to another place written in Japanese are reported with a reason.
    def test_rejects_japanese_constraints_and_references(self):
        hash_mark = "#"
        cases = [
            (f"{hash_mark} 順序は変えるな。\n", "constraint claim"),
            (f"{hash_mark} ⚠ 順序がある。\n", "constraint claim"),
            (f"{hash_mark} 理由は上の分岐と同じ。\n", "reference to another place"),
        ]
        for text, expected in cases:
            with self.subTest(text=text):
                # Act & Assert: Exactly the expected reason is reported.
                self.assertEqual(reasons("scripts/x.py", text), [expected])

    # Summary: Comments the rules allow, and lines that are not comments, are not reported.
    def test_accepts_allowed_lines(self):
        cases = [
            "// PTY の master を閉じると、子プロセスは SIGHUP を受け取る。\n",
            "// SAFETY: ptr は ghostty_terminal_new が返した有効なポインタである。\n",
            "// 詳しくは https://lib.ghostty.org/vt/ を参照\n",
            'let url = "https://example.com/E01-x";\n',
            "let markdown = 2 ** 3;\n",
        ]
        for text in cases:
            with self.subTest(text=text):
                # Act & Assert: Nothing is reported.
                self.assertEqual(reasons("crates/app/src/lib.rs", text), [])

    # Summary: Config files and scripts have their comments that start with # checked.
    def test_checks_hash_comments(self):
        # Arrange: Builds a TOML text with comments at the start and end of lines.
        hash_mark = "#"
        toml = f"{hash_mark} E00-ci で使う\nzig = \"0.17\" {hash_mark} ADR-0004\nname = \"E01-x\"\n"

        # Act: Checks the TOML comments.
        found = reasons("mise.toml", toml)

        # Assert: Only the two commented lines are reported.
        self.assertEqual(found, ["task ID", "ADR number"])


def japanese_reasons(relative, text):
    return [line.split(b": ")[1].decode() for line in check_comments.japanese_findings(relative, text.encode())]


COMMIT_MSG_SCRIPT = os.path.join(os.path.dirname(__file__), "..", "check-commit-msg.py")
commit_spec = importlib.util.spec_from_file_location("check_commit_msg", COMMIT_MSG_SCRIPT)
assert commit_spec is not None and commit_spec.loader is not None
check_commit_msg = importlib.util.module_from_spec(commit_spec)
commit_spec.loader.exec_module(check_commit_msg)


class JapaneseRangeSyncTest(unittest.TestCase):
    # Summary: The comment check and the commit message check count the same set of characters as Japanese.
    def test_both_scripts_count_the_same_characters_as_japanese(self):
        # Act: Runs every character from U+0000 to U+FFFF through both regular expressions.
        only_one = [
            hex(code)
            for code in range(0x10000)
            if bool(check_comments.JAPANESE.search(chr(code)))
            != bool(check_commit_msg.JAPANESE.search(chr(code)))
        ]

        # Assert: No character matches only one of them.
        self.assertEqual(only_one, [])

    # Summary: The violation message for positions includes the range form.
    def test_message_shows_the_range_form(self):
        # Assert: The range example is included.
        self.assertIn("`lines 3-5 (1-based)`", check_comments.MESSAGE)


class JapaneseCommentsTest(unittest.TestCase):
    # Summary: Japanese characters in Rust comments under crates/ are reported per line, whatever the comment kind.
    def test_rejects_japanese_in_rust_comments(self):
        cases = [
            "// 日本語のコメント\n",
            "/// ドキュメント\n",
            "//! crate の説明\n",
            "let x = 1; // 行末のコメント\n",
            "/* ブロック */\n",
            "/*\n * 複数行の\n */\n",
            "// ひらがなだけ: あ\n",
            "// 句読点だけ。\n",
            "// 全角の記号：Ａ\n",
            "// 拡張 A の漢字: \u3400\n",
            "// \u3400\n",
            "// \u3002\n",
            "// \uff21\n",
            "// \uff71\n",
            "// Summary: 概要\n",
        ]
        for text in cases:
            with self.subTest(text=text):
                # Act & Assert: The Japanese comment reason is reported for each comment line.
                found = japanese_reasons("crates/app/src/main.rs", text)
                self.assertTrue(found)
                self.assertEqual(set(found), {"Japanese comment"})

    # Summary: A Japanese comment finding includes the line number and the original line.
    def test_reports_line_number_and_text(self):
        # Act: Checks a snippet whose second line has a Japanese comment.
        found = check_comments.japanese_findings("crates/app/src/lib.rs", "fn a() {}\n// 説明\nfn b() {}\n".encode())

        # Assert: Only the second line is reported, together with the original line.
        self.assertEqual(found, ["crates/app/src/lib.rs:2: Japanese comment: // 説明\n".encode()])

    # Summary: A finding for a trailing Japanese comment includes the whole original line, not just the comment.
    def test_reports_whole_line_for_trailing_comment(self):
        # Act: Checks a snippet with a Japanese comment at the end of a line.
        found = check_comments.japanese_findings("crates/app/src/lib.rs", "let x = 1; // 説明\n".encode())

        # Assert: The whole original line is reported.
        self.assertEqual(found, ["crates/app/src/lib.rs:1: Japanese comment: let x = 1; // 説明\n".encode()])

    # Summary: Japanese inside strings, characters and raw strings, and English comments, are not reported.
    def test_accepts_japanese_in_literals_and_english_comments(self):
        cases = [
            'let s = "日本語";\n',
            'let s = "日本語 // 文字列の中のコメントの形";\n',
            'let s = "x /* 日本語 */";\n',
            "let c = 'あ';\n",
            'let r = r#"日本語 // こう"#;\n',
            'let b = b"ascii"; // English comment\n',
            'let s = "\\"日本語";\n',
            "// English only.\n",
            "// Quotes “like these” and an em dash \u2014 are fine.\n",
            'let s = "日本語"; // English after a string\n',
        ]
        for text in cases:
            with self.subTest(text=text):
                # Act & Assert: Nothing is reported.
                self.assertEqual(japanese_reasons("crates/app/src/lib.rs", text), [])

    # Summary: Japanese in comments of files outside crates/ and of non-Rust files is not reported.
    def test_ignores_japanese_outside_crates_rust(self):
        cases = [
            ("scripts/check.py", "# 日本語のコメント\n"),
            ("mise.toml", "# 日本語のコメント\n"),
            ("build.rs", "// 日本語のコメント\n"),
            ("vendor/x/src/lib.rs", "// 日本語のコメント\n"),
            ("mycrates/app/src/lib.rs", "// 日本語のコメント\n"),
            ("crates/app/build.sh", "# 日本語のコメント\n"),
            ("crates/app/build.sh", "// 日本語のコメント\n"),
            ("crates/app/tool.py", "// 日本語のコメント\n"),
            ("crates/app/Cargo.toml", "// 日本語のコメント\n"),
        ]
        for relative, text in cases:
            with self.subTest(relative=relative):
                # Act & Assert: Nothing is reported.
                self.assertEqual(japanese_reasons(relative, text), [])

    # Summary: Files whose path contains /tests/fixtures/ are read as test input, so they are exempt from the Japanese check.
    def test_ignores_japanese_in_test_fixtures(self):
        cases = [
            "crates/highlight/tests/fixtures/sample.rs",
            "crates/app/tests/fixtures/nested/data.rs",
        ]
        for relative in cases:
            with self.subTest(relative=relative):
                # Act & Assert: Nothing is reported.
                self.assertEqual(japanese_reasons(relative, "// 日本語のコメント\n"), [])

    # Summary: Japanese comments are reported in files whose path contains fixtures but not /tests/fixtures/.
    def test_rejects_japanese_in_other_fixtures_paths(self):
        cases = [
            "crates/x/src/fixtures.rs",
            "crates/x/src/fixtures/mod.rs",
            "crates/x/tests/fixtures.rs",
            "crates/x/tests_fixtures/a.rs",
        ]
        for relative in cases:
            with self.subTest(relative=relative):
                # Act & Assert: The Japanese comment reason is reported.
                self.assertEqual(set(japanese_reasons(relative, "// 日本語のコメント\n")), {"Japanese comment"})

    # Summary: Test input files still follow the non-Japanese rules.
    def test_fixtures_still_follow_other_rules(self):
        # Act & Assert: The task ID and the position origin are reported.
        self.assertEqual(
            reasons("crates/highlight/tests/fixtures/sample.rs", "// E00-foo のため\n// Moves to line 3.\n"),
            ["task ID", "position origin"],
        )

    # Summary: Japanese headings (概要, 準備, 実行, 結果) are reported as Japanese and not counted as English headings.
    def test_japanese_headings_are_rejected(self):
        text = rust_test("        // 実行・結果: 2 になる。\n        assert_eq!(1 + 1, 2);\n", head="    // 概要: 足す。\n    #[test]\n")

        # Act: Checks the test with Japanese headings for Japanese comments and for heading shape.
        language = japanese_reasons("crates/app/src/lib.rs", text)
        shape = findings_reasons(text)

        # Assert: Two lines are reported as Japanese comments, and the shape check reports the missing summary, Act and Assert.
        self.assertEqual(language, ["Japanese comment", "Japanese comment"])
        self.assertEqual(
            [reason.split(" (")[0] for reason in shape],
            [NO_SUMMARY, NO_RUN, NO_RESULT],
        )


def findings_reasons(text):
    return [line.split(b": ")[1].decode() for line in check_comments.test_findings("src/lib.rs", text.encode())]


def number_of(finding):
    return int(finding.split(b":")[1])


def reason_of(finding):
    return finding.split(b": ")[1].decode().split(" (")[0]


def rust_test(body, head="    // Summary: Adds values.\n    #[test]\n"):
    return f"mod tests {{\n{head}    fn adds() {{\n{body}    }}\n}}\n"


NO_SUMMARY = "the test has no summary"
TWO_SENTENCES = "the test summary is not one sentence"
NO_RUN = 'the test has no "// Act:"'
NO_RESULT = 'the test has no "// Assert:"'
NO_ASSERT = "no assert after the test Assert heading"
NO_BLANK = "no blank line before the test heading"
NO_ASSERT_BODY = "        // Act & Assert: Equals 2.\n        let _ = 1 + 1;\n"


def message_lines(relative, text):
    return [
        int(line.split(b":")[1])
        for line in check_comments.message_findings(relative, text.encode())
        if line.split(b": ")[1] == "Japanese message".encode()
    ]


class JapaneseMessagesTest(unittest.TestCase):
    # Summary: A string at a log, panic-family macro, expect or ignore position that contains Japanese is reported on its line.
    def test_rejects_japanese_in_message_positions(self):
        cases = [
            'log::warn!("失敗: {error}");\n',
            'warn!("失敗");\n',
            'trace!("失敗");\n',
            'debug!("失敗");\n',
            'info!("失敗");\n',
            'error!("失敗");\n',
            'tracing::error ! ("失敗");\n',
            'warn!("{}", "失敗");\n',
            'warn!(target: "x", "失敗");\n',
            'warn!(\n    "失敗"\n);\n',
            'warn!("{}", format!("{}", "失敗"));\n',
            'warn!(r#"失敗"#);\n',
            'warn!(b"\\xe5", "失敗");\n',
            'panic!("失敗");\n',
            'unreachable!("失敗");\n',
            'todo!("失敗");\n',
            'unimplemented!("失敗");\n',
            'panic!["失敗"];\n',
            'let x = y.expect("失敗");\n',
            'let x = y.expect(r#"失敗"#);\n',
            'let x = y . expect ( "失敗" );\n',
            'let x = y\n    .expect(\n        "失敗",\n    );\n',
            'let x = y.expect(&format!("失敗 {}", 1));\n',
            '#[ignore = "失敗"]\n',
            '#[ ignore = "失敗" ]\n',
        ]
        for text in cases:
            with self.subTest(text=text):
                # Act & Assert: It is reported as a Japanese message.
                self.assertTrue(message_lines("crates/app/src/lib.rs", text))

    # Summary: A finding includes the number of the line with the Japanese string and the original line.
    def test_reports_line_of_the_string(self):
        # Act: Checks a multi-line macro whose Japanese string is on line 3 (1-based).
        found = check_comments.message_findings(
            "crates/app/src/lib.rs", 'fn a() {\n    warn!(\n        "失敗"\n    );\n}\n'.encode()
        )

        # Assert: One finding on line 3 (1-based) is reported, together with the original line.
        self.assertEqual(found, ['crates/app/src/lib.rs:3: Japanese message:         "失敗"\n'.encode()])

    # Summary: Several Japanese strings on one line give a single finding.
    def test_reports_once_per_line(self):
        # Act: Checks a line with two Japanese strings.
        found = check_comments.message_findings("crates/app/src/lib.rs", 'warn!("失敗", "二つ");\n'.encode())

        # Assert: Exactly one finding is reported.
        self.assertEqual(len(found), 1)

    # Summary: English messages, and Japanese at positions that are not covered, are not reported.
    def test_accepts_english_and_other_positions(self):
        cases = [
            'warn!("failed");\n',
            'let x = y.expect("failed");\n',
            '#[ignore = "slow"]\n',
            '// y.expect("失敗")\n',
            '// warn!("失敗");\n',
            '/* panic!("失敗") */\n',
            'assert_eq!(label, "保存");\n',
            'assert!(ok, "失敗");\n',
            'eprintln!("失敗");\n',
            'println!("失敗");\n',
            'let s = format!("失敗");\n',
            'write!(f, "失敗")?;\n',
            'let s = "失敗";\n',
            'let x = y.expect("failed").unwrap_or("日本");\n',
            'let x = y.expect("failed");\nlet z = w.unwrap_or("日本");\n',
            'my_warn!("失敗");\n',
            'let x = y.expected("失敗");\n',
            'let x = y.expect_err("失敗");\n',
            'warn!("failed"); let s = "失敗";\n',
            'warn!("failed");\nlet s = "失敗";\n',
            'warn!("a ) b", "c");\nlet s = "失敗";\n',
            '#[ignore]\nfn t() { let s = "失敗"; }\n',
            'let x = y.expect(&format!("failed {}", "失敗"));\n',
            'y.expect("ok"); let s = "失敗";\n',
            'y.expect(msg); let s = "失敗";\n',
            '#[ignore = CONST]\nfn t() { let s = "失敗"; }\n',
            '#[ignore = "slow"]\nfn t() { let s = "失敗"; }\n',
            '#[ignore = "slow"] fn t() { let s = "失敗"; }\n',
            '// y.expect("a")\nlet s = "失敗";\n',
            '// warn!("a")\nlet s = "失敗";\n',
            'warn!["a"];\nlet s = "失敗";\n',
            'warn!{"a"}\nlet s = "失敗";\n',
        ]
        for text in cases:
            with self.subTest(text=text):
                # Act & Assert: Nothing is reported.
                self.assertEqual(message_lines("crates/app/src/lib.rs", text), [])

    # Summary: Files outside crates/ and test input files are not checked.
    def test_skips_outside_crates_and_fixtures(self):
        for relative in ("scripts/tool.rs", "src/lib.rs", "crates/highlight/tests/fixtures/sample.rs", "crates/app/src/lib.py"):
            with self.subTest(relative=relative):
                # Act & Assert: A Japanese log is not reported.
                self.assertEqual(message_lines(relative, 'warn!("失敗");\n'), [])

    # Summary: A macro with no closing bracket does not crash the check, and strings after it are still examined.
    def test_handles_unclosed_macro(self):
        # Act & Assert: The Japanese string after the unclosed warn! is reported.
        self.assertEqual(message_lines("crates/app/src/lib.rs", 'warn!("a"\n"失敗"\n'), [2])

    # Summary: String literal spans cover normal, raw and byte strings (a raw string starts at its r).
    def test_lex_rust_reports_string_spans(self):
        # Act: Lexes code with three kinds of strings, a string inside a comment, and a character literal.
        data = b'a "x" r#"y"# b"z" // "no"\n\'"\''
        strings = []
        check_comments.lex_rust(data, strings)

        # Assert: Only the three string spans are recorded, in order of appearance.
        self.assertEqual([data[start:end] for start, end in strings], [b'"x"', b'r#"y"#', b'"z"'])


def string_lines(relative, text):
    return [
        int(line.split(b":")[1])
        for line in check_comments.string_findings(relative, text.encode())
        if line.split(b": ")[1] == "Japanese string".encode()
    ]


PRODUCTION = "crates/app/src/lib.rs"


class JapaneseStringsTest(unittest.TestCase):
    # Summary: Japanese strings in production functions, constants, impls, raw strings and items marked cfg(not(test)) are reported on their lines.
    def test_rejects_japanese_strings_in_production_code(self):
        cases = [
            ('fn f() {\n    let s = "日本語";\n}\n', [2]),
            ('const LABEL: &str = "日本語";\n', [1]),
            ('impl A {\n    fn f(&self) -> &str {\n        "日本語"\n    }\n}\n', [3]),
            ('fn f() {\n    let s = r#"日本語"#;\n    let b = "ok";\n}\n', [2]),
            ('#[cfg(not(test))]\nfn f() -> &\'static str {\n    "日本語"\n}\n', [3]),
        ]
        for text, expected in cases:
            with self.subTest(text=text):
                # Act & Assert: Only the lines with Japanese strings are reported.
                self.assertEqual(string_lines(PRODUCTION, text), expected)

    # Summary: Japanese in texts.rs, test code, test input, comments, and files outside crates/ is not reported.
    def test_allows_japanese_outside_production_code(self):
        text = 'const LABEL: &str = "日本語";\n'
        for relative in [
            "crates/app/src/texts.rs",
            "crates/app/src/ui/texts.rs",
            "crates/app/src/tests.rs",
            "crates/app/src/menu_tests.rs",
            "crates/app/tests/ime.rs",
            "crates/app/src/test_support.rs",
            "crates/app/tests/fixtures/sample.rs",
            "tool/src/lib.rs",
            "scripts/check.rs",
        ]:
            with self.subTest(relative=relative):
                # Act & Assert: Nothing is reported.
                self.assertEqual(string_lines(relative, text), [])
        # Act & Assert: Japanese inside a comment is not reported by this check.
        self.assertEqual(string_lines(PRODUCTION, "// \"日本語\"\nfn f() {}\n"), [])

    # Summary: Japanese inside items with a test attribute (cfg(test), cfg(any(test, ..))) is not reported, and Japanese outside such items is.
    def test_allows_japanese_in_cfg_test_items_only(self):
        cases = [
            ('#[cfg(test)]\nmod tests {\n    fn f() {\n        let s = "日本語";\n    }\n}\nconst A: &str = "日本語";\n', [7]),
            ('#[cfg(test)]\nfn f() {\n    let s = "日本語";\n}\nfn g() {\n    let s = "日本語";\n}\n', [6]),
            ('#[cfg(any(test, feature = "x"))]\nfn f() {\n    let s = "日本語";\n}\nfn g() {\n    "日本語";\n}\n', [6]),
            ('#[cfg(test)]\n#[allow(dead_code)]\nfn f() {\n    "日本語";\n}\n', []),
            ('#[cfg(test)]\nconst A: [&str; 1] = ["日本語"];\nconst B: &str = "日本語";\n', [3]),
            ('fn f() {\n    "日本語";\n}\n#[cfg(test)]\nmod tests {}\nfn g() {\n    "日本語";\n}\n', [2, 7]),
            ('#![cfg(test)]\nconst A: &str = "日本語";\n', []),
            ('#![cfg(test)]\nfn f() {}\nconst A: &str = "日本語";\n', []),
            ('#[cfg(all(test, not(target_os = "linux")))]\nfn f() {\n    "日本語";\n}\n', []),
            ('#[cfg(all(unix, not(test)))]\nfn f() {\n    "日本語";\n}\n', [3]),
            ('#[cfg(\n    test\n)]\nfn f() {\n    "日本語";\n}\nfn g() {\n    "日本語";\n}\n', [8]),
            ('impl A {\n    #[cfg(test)]\n    fn f() {\n        "日本語";\n    }\n    fn g() {\n        "日本語";\n    }\n}\n', [7]),
            ('#[cfg_attr(test, derive(Debug))]\nstruct S {\n    a: &\'static str,\n}\nconst A: &str = "日本語";\n', [5]),
        ]
        for text, expected in cases:
            with self.subTest(text=text):
                # Act & Assert: Only lines outside test items are reported.
                self.assertEqual(string_lines(PRODUCTION, text), expected)

    # Summary: A line reported as a message, such as a log, is not reported again as a Japanese string.
    def test_does_not_report_message_lines_twice(self):
        # Arrange: Code with a line that matches both the message and string checks and a line that matches only the string check.
        text = 'fn f() {\n    panic!("失敗");\n    let s = "日本語";\n}\n'.encode()
        messages = check_comments.message_findings(PRODUCTION, text)
        strings = check_comments.string_findings(PRODUCTION, text)

        # Act: Drops the string findings on lines that have a message finding.
        remaining = check_comments.without_reported_lines(strings, messages)

        # Assert: The panic! line is reported once, as a message, and the string finding remains on the string-only line.
        self.assertEqual([line.split(b":")[1] for line in messages], [b"2"])
        self.assertEqual([line.split(b":")[1] for line in remaining], [b"3"])

    # Summary: An output line has the form file, line, reason, and the offending line.
    def test_reports_file_line_and_reason(self):
        # Act: Checks a Japanese string in production code.
        found = check_comments.string_findings(PRODUCTION, 'fn f() {\n    "日本語";\n}\n'.encode())

        # Assert: The result is one "file:line: reason: offending line" line.
        self.assertEqual(found, ['crates/app/src/lib.rs:2: Japanese string:     "日本語";\n'.encode()])


class TestFindingsTest(unittest.TestCase):
    # Summary: Each violation of the test heading shape is reported with its line and reason.
    def test_reports_each_violation(self):
        run_and_result = "        // Act & Assert: Adds.\n        assert_eq!(1 + 1, 2);\n"
        cases = [
            ("no summary", rust_test(run_and_result, head="    #[test]\n"), [(2, NO_SUMMARY)]),
            (
                "summary separated by a blank line",
                rust_test(run_and_result, head="    // Summary: Adds.\n\n    #[test]\n"),
                [(4, NO_SUMMARY)],
            ),
            (
                "summary with two sentences",
                rust_test(run_and_result, head="    // Summary: Adds. Subtracts.\n    #[test]\n"),
                [(2, TWO_SENTENCES)],
            ),
            (
                "summary with a period inside parentheses",
                rust_test(run_and_result, head="    // Summary: Adds (subtracts. Then stops).\n    #[test]\n"),
                [(2, TWO_SENTENCES)],
            ),
            (
                "summary that does not end with a period",
                rust_test(run_and_result, head="    // Summary: Adds\n    #[test]\n"),
                [(2, TWO_SENTENCES)],
            ),
            (
                "no Act",
                rust_test("        // Assert: Equals 2.\n        assert_eq!(1 + 1, 2);\n"),
                [(4, NO_RUN)],
            ),
            (
                "no Assert",
                rust_test("        // Act: Adds.\n        let _ = 1 + 1;\n"),
                [(4, NO_RESULT)],
            ),
            (
                "no assert after Assert",
                rust_test("        // Act: Adds.\n        let x = 1 + 1;\n\n        // Assert: Equals 2.\n        let _ = x;\n"),
                [(8, NO_ASSERT)],
            ),
            (
                "no assert after Act & Assert",
                rust_test("        // Act & Assert: Equals 2.\n        let _ = 1 + 1;\n"),
                [(5, NO_ASSERT)],
            ),
            (
                "asserts are counted per Assert heading",
                rust_test(
                    "        // Act: Adds.\n        let x = 1 + 1;\n\n        // Assert: Equals 2.\n"
                    "        assert_eq!(x, 2);\n\n        // Act: Subtracts.\n        let y = 1 - 1;\n\n"
                    "        // Assert: Equals 0.\n        let _ = y;\n"
                ),
                [(14, NO_ASSERT)],
            ),
            (
                "an assert inside a comment is not counted",
                rust_test(
                    "        // Act: Adds.\n        let x = 1 + 1;\n\n        // Assert: Equals 2.\n"
                    "        // assert_eq!(x, 2);\n        let _ = \"assert_eq!(x, 2)\";\n"
                ),
                [(8, NO_ASSERT)],
            ),
            (
                "gpui::test violation",
                rust_test(NO_ASSERT_BODY, head="    // Summary: Adds.\n    #[gpui::test]\n"),
                [(5, NO_ASSERT)],
            ),
            (
                "gpui::test violation with arguments",
                rust_test(NO_ASSERT_BODY, head="    // Summary: Adds.\n    #[gpui::test(iterations = 3)]\n"),
                [(5, NO_ASSERT)],
            ),
            (
                "brace inside a raw string",
                rust_test("        let a = r#\"x\"}y\"#;\n\n" + NO_ASSERT_BODY),
                [(7, NO_ASSERT)],
            ),
            (
                "brace inside a raw string with two #",
                rust_test("        let a = r##\"x\"#}y\"##;\n\n" + NO_ASSERT_BODY),
                [(7, NO_ASSERT)],
            ),
            (
                "character after a lifetime",
                rust_test("        let r: &'a str = s; let c = '}';\n\n" + NO_ASSERT_BODY),
                [(7, NO_ASSERT)],
            ),
            (
                "summary with a sentence after parentheses",
                rust_test(run_and_result, head="    // Summary: Adds (twice.) Then stops.\n    #[test]\n"),
                [(2, TWO_SENTENCES)],
            ),
            (
                "summary with two sentences over several lines",
                rust_test(run_and_result, head="    // Summary: Adds the values.\n    // Then subtracts.\n    #[test]\n"),
                [(2, TWO_SENTENCES)],
            ),
            (
                "summary ending with a question mark",
                rust_test(run_and_result, head="    // Summary: Does it add?\n    #[test]\n"),
                [(2, TWO_SENTENCES)],
            ),
            (
                "empty summary",
                rust_test(run_and_result, head="    // Summary:\n    #[test]\n"),
                [(2, TWO_SENTENCES)],
            ),
            (
                "sentence ending after an abbreviation inside the summary",
                rust_test(run_and_result, head="    // Summary: Adds, e.g. twice. Then stops.\n    #[test]\n"),
                [(2, TWO_SENTENCES)],
            ),
            (
                "summary heading with different case",
                rust_test(run_and_result, head="    // summary: Adds.\n    #[test]\n"),
                [(3, NO_SUMMARY)],
            ),
            (
                "summary with a Japanese heading",
                rust_test(run_and_result, head="    // 概要: 足す。\n    #[test]\n"),
                [(3, NO_SUMMARY)],
            ),
            (
                "summary that starts with a period and does not end with one",
                rust_test(NO_ASSERT_BODY.replace("let _ = 1 + 1;", "assert!(true);"), head="    // Summary: .Adds\n    #[test]\n"),
                [(2, TWO_SENTENCES)],
            ),
            (
                "a heading at the start of a line inside a string is not counted",
                rust_test("        // Act: Builds a string.\n        let s = \"\n// Assert: Inside a string.\n\";\n        let _ = s;\n"),
                [(4, NO_RESULT)],
            ),
            (
                "a // at the start of a line inside a string does not count as a preceding comment line",
                rust_test(
                    "        // Act: Adds.\n        let s = \"\n// Inside a string\";\n"
                    "        // Assert: The string is not empty.\n        assert!(!s.is_empty());\n"
                ),
                [(8, NO_BLANK)],
            ),
            (
                "no blank line before a heading",
                rust_test("        // Act: Adds.\n        let x = 1 + 1;\n        // Assert: Equals 2.\n        assert_eq!(x, 2);\n"),
                [(7, NO_BLANK)],
            ),
        ]
        for name, text, expected in cases:
            with self.subTest(name=name):
                # Act: Checks the snippet.
                found = check_comments.test_findings("src/lib.rs", text.encode())

                # Assert: Each expected line number and reason is reported, once each.
                self.assertEqual([(number_of(line), reason_of(line)) for line in found], expected)

    # Summary: Tests that follow the rules are not reported.
    def test_accepts_conventional_tests(self):
        staged = (
            "        // Arrange: Builds a value.\n        let x = 1;\n\n"
            "        // Act: Adds.\n        let y = x + 1;\n\n"
            "        // Assert: Equals 2.\n        assert_eq!(y, 2);\n\n"
            "        // Act: Subtracts.\n        let z = y - 1;\n\n"
            "        // Assert: Back to 1.\n        assert_eq!(z, 1);\n"
        )
        table = (
            "        for (a, b) in [(1, 2)] {\n"
            "            // Act & Assert: The sums match.\n"
            "            assert_eq!(a + 1, b);\n"
            "        }\n"
        )
        cases = [
            ("combined into Act & Assert", rust_test("        // Act & Assert: Equals 2.\n        assert_eq!(1 + 1, 2);\n")),
            ("Arrange, Act and Assert repeated", rust_test(staged)),
            ("table-driven", rust_test(table)),
            (
                "should_panic needs no assert",
                rust_test(
                    "        // Act & Assert: Panics.\n        let _ = Some(1).unwrap();\n",
                    head="    // Summary: Panics.\n    #[test]\n    #[should_panic]\n",
                ),
            ),
            (
                "a comment about an external spec before the summary",
                rust_test(
                    "        // Act & Assert: Equals 2.\n        assert_eq!(1 + 1, 2);\n",
                    head="    // Explains the external spec.\n    // Summary: Adds.\n    #[test]\n",
                ),
            ),
            (
                "gpui::test and an attribute with arguments",
                rust_test(
                    "        // Act & Assert: Equals 2.\n        assert_eq!(1 + 1, 2);\n",
                    head="    // Summary: Adds.\n    #[gpui::test(iterations = 3)]\n",
                ),
            ),
            (
                "a helper whose name starts with assert",
                rust_test("        // Act & Assert: Equals 2.\n        assert_eventually(|| 1 + 1 == 2);\n"),
            ),
            (
                "another comment line right before a heading",
                rust_test(
                    "        // Act: Adds.\n        let x = 1 + 1;\n\n"
                    "        // Extra note.\n        // Assert: Equals 2.\n        assert_eq!(x, 2);\n"
                ),
            ),
            (
                "a multi-line attribute above the summary",
                rust_test(
                    "        // Act & Assert: Equals 2.\n        assert_eq!(1 + 1, 2);\n",
                    head="    // Summary: Adds.\n    #[cfg_attr(\n        feature = \"x\",\n        ignore\n    )]\n    #[test]\n",
                ),
            ),
            (
                "a `.` in an abbreviation does not end a sentence",
                rust_test(
                    "        // Act & Assert: Equals 2.\n        assert_eq!(1 + 1, 2);\n",
                    head="    // Summary: Adds, e.g. twice, i.e. 2 times, vs. once, etc. and stops.\n    #[test]\n",
                ),
            ),
            (
                "a `.` inside an identifier or number does not end a sentence",
                rust_test(
                    "        // Act & Assert: Equals 2.\n        assert_eq!(1 + 1, 2);\n",
                    head="    // Summary: Reads foo.rs and 1.5 via a.b() and stops.\n    #[test]\n",
                ),
            ),
            (
                "summary ending with an abbreviation",
                rust_test(
                    "        // Act & Assert: Equals 2.\n        assert_eq!(1 + 1, 2);\n",
                    head="    // Summary: Adds, subtracts, etc.\n    #[test]\n",
                ),
            ),
            (
                "a period right after parentheses in the summary does not end a sentence",
                rust_test(
                    "        // Act & Assert: Equals 2.\n        assert_eq!(1 + 1, 2);\n",
                    head="    // Summary: Adds (twice.).\n    #[test]\n",
                ),
            ),
            (
                "one-sentence summary over several lines",
                rust_test(
                    "        // Act & Assert: Equals 2.\n        assert_eq!(1 + 1, 2);\n",
                    head="    // Summary: The sum is\n    // 2.\n    #[test]\n",
                ),
            ),
        ]
        for name, text in cases:
            with self.subTest(name=name):
                # Act & Assert: Nothing is reported.
                self.assertEqual(findings_reasons(text), [])

    # Summary: A call with assert in the middle of its name does not count as an assert.
    def test_assert_inside_longer_name_is_not_an_assert(self):
        text = rust_test("        // Act & Assert: Equals 2.\n        reassert(1 + 1);\n")

        # Act: Checks a test whose only call has assert in the middle of its name.
        found = findings_reasons(text)

        # Assert: A missing assert is reported.
        self.assertEqual(len(found), 1)
        self.assertIn(NO_ASSERT, found[0])

    # Summary: Functions that are not tests, and non-Rust files, are not checked for headings.
    def test_ignores_helpers_and_other_files(self):
        helper = (
            "#[cfg(test)]\nmod tests {\n    use super::*;\n\n"
            "    fn helper() {\n        let _ = 1;\n    }\n\n"
            "    #[derive(Debug)]\n    fn fixture() {}\n}\n"
        )
        bare = "#[test]\nfn t() {\n    let _ = 1;\n}\n"

        # Act: Checks a helper snippet and a snippet placed in a Python file.
        helper_found = findings_reasons(helper)
        python_found = check_comments.test_findings("scripts/x.py", bare.encode())

        # Assert: Neither reports anything.
        self.assertEqual(helper_found, [])
        self.assertEqual(python_found, [])

    # Summary: Braces inside strings, raw strings, characters and comments do not make the test body span wrong.
    def test_braces_in_strings_and_comments_do_not_end_the_body(self):
        prefix = (
            "        // Arrange: Builds values with braces.\n"
            "        let a = \"}\";\n"
            "        let b = '}';\n"
            "        let c = r#\"}\"#;\n"
            "        let d = \"\\\"}\";\n"
            "        let e = b'{';\n"
            "        let f: &'static str = \"{\";\n"
            "        // }\n"
            "        /* } */\n\n"
        )
        passing = rust_test(prefix + "        // Act & Assert: The value exists.\n        assert_eq!(a, \"}\");\n")
        failing = rust_test(prefix + "        // Act & Assert: The value exists.\n        let _ = (a, b, c, d, e, f);\n")

        # Act: Checks tests with a heading after the braces, one snippet with an assert and one without.
        passing_found = findings_reasons(passing)
        failing_found = findings_reasons(failing)

        # Assert: The body is read up to the heading after the braces, and the presence of an assert is judged.
        self.assertEqual(passing_found, [])
        self.assertEqual(len(failing_found), 1)
        self.assertIn(NO_ASSERT, failing_found[0])

    # Summary: A test with no summary is reported without borrowing the summary of the test before it.
    def test_checks_each_test_separately(self):
        good = "    // Summary: Adds.\n    #[test]\n    fn a() {\n        // Act & Assert: Equals 2.\n        assert_eq!(1 + 1, 2);\n    }\n\n"
        bad = "    #[test]\n    fn b() {\n        // Act & Assert: Equals 2.\n        assert_eq!(1 + 1, 2);\n    }\n"

        # Act: Checks a test with no summary placed after a conforming test.
        found = check_comments.test_findings("src/lib.rs", (good + bad).encode())

        # Assert: Only the later test with no summary is reported, on its attribute line.
        self.assertEqual(len(found), 1)
        self.assertTrue(found[0].startswith(b"src/lib.rs:8: "))


class IsTargetTest(unittest.TestCase):
    # Summary: Vendor code, generated files and other suffixes are not checked.
    def test_excludes_vendor_generated_and_other_suffixes(self):
        cases = [
            (b"crates/app/src/main.rs", True),
            (b"scripts/check-comments.py", True),
            (b".gitignore", True),
            (b"vendor/ghostty/src/main.rs", False),
            (b"crates/ghostty-vt-sys/src/bindings_generated.rs", False),
            (b"docs/README.md", False),
            (b"Cargo.lock", False),
        ]
        for path, expected in cases:
            with self.subTest(path=path):
                # Act & Assert: Whether the path is a target matches the expectation.
                self.assertEqual(check_comments.is_target(path), expected)


class CommandTest(unittest.TestCase):
    # Summary: A violation in a file passed as an argument gives exit code 1 and a reason.
    def test_exit_code_with_file_arguments(self):
        # Arrange: Creates a repository with a Rust file that has a violation and one that does not.
        with tempfile.TemporaryDirectory() as root:
            subprocess.run(["git", "init", "-q", root], check=True)
            bad = os.path.join(root, "bad.rs")
            good = os.path.join(root, "good.rs")
            with open(bad, "w") as file:
                file.write("// E01-pty で足した。\nfn main() {}\n")
            with open(good, "w") as file:
                file.write("fn main() {}\n")

            # Act: Passes each file to the check.
            bad_run = subprocess.run([sys.executable, SCRIPT, bad], cwd=root, capture_output=True)
            good_run = subprocess.run([sys.executable, SCRIPT, good], cwd=root, capture_output=True)

        # Assert: Only the file with a violation fails, with its line number and reason.
        self.assertEqual(bad_run.returncode, 1)
        self.assertIn("bad.rs:1: task ID", bad_run.stderr.decode())
        self.assertEqual(good_run.returncode, 0)

    # Summary: Japanese in a Rust comment under crates/ gives exit code 1, a reason, and a notice to write in English.
    def test_exit_code_for_japanese_comments(self):
        # Arrange: Creates a Rust file under crates/ with a Japanese comment and a Japanese string, and a file with the same content outside it.
        with tempfile.TemporaryDirectory() as root:
            subprocess.run(["git", "init", "-q", root], check=True)
            os.makedirs(os.path.join(root, "crates", "app", "src"))
            inside = os.path.join(root, "crates", "app", "src", "texts.rs")
            outside = os.path.join(root, "tool.rs")
            for path in (inside, outside):
                with open(path, "w") as file:
                    file.write('let s = "日本語";\n// 日本語のコメント\n')

            # Act: Passes each file to the check.
            inside_run = subprocess.run([sys.executable, SCRIPT, inside], cwd=root, capture_output=True)
            outside_run = subprocess.run([sys.executable, SCRIPT, outside], cwd=root, capture_output=True)

        # Assert: Only the file inside crates/ fails, with the comment line and the notice.
        self.assertEqual(inside_run.returncode, 1)
        self.assertIn("crates/app/src/texts.rs:2: Japanese comment", inside_run.stderr.decode())
        self.assertNotIn("texts.rs:1:", inside_run.stderr.decode())
        self.assertIn("Comments in Rust code under crates/ must be in English", inside_run.stderr.decode())
        self.assertEqual(outside_run.returncode, 0)

    # Summary: Japanese in a Rust log under crates/ gives exit code 1, a reason, and a notice to write in English.
    def test_exit_code_for_japanese_messages(self):
        # Arrange: Creates a Rust file under crates/ with a Japanese log and a Japanese assert, and a file with the same content outside it.
        with tempfile.TemporaryDirectory() as root:
            subprocess.run(["git", "init", "-q", root], check=True)
            os.makedirs(os.path.join(root, "crates", "app", "src"))
            inside = os.path.join(root, "crates", "app", "src", "texts.rs")
            outside = os.path.join(root, "tool.rs")
            for path in (inside, outside):
                with open(path, "w") as file:
                    file.write('assert_eq!(a, "日本語");\nwarn!("日本語");\n')

            # Act: Passes each file to the check.
            inside_run = subprocess.run([sys.executable, SCRIPT, inside], cwd=root, capture_output=True)
            outside_run = subprocess.run([sys.executable, SCRIPT, outside], cwd=root, capture_output=True)

        # Assert: Only the file inside crates/ fails, with the log line and the notice.
        self.assertEqual(inside_run.returncode, 1)
        self.assertIn("crates/app/src/texts.rs:2: Japanese message", inside_run.stderr.decode())
        self.assertNotIn("texts.rs:1:", inside_run.stderr.decode())
        self.assertIn("Messages in Rust code under crates/ must be in English", inside_run.stderr.decode())
        self.assertEqual(outside_run.returncode, 0)

    # Summary: A Japanese string in production code under crates/ gives exit code 1, a reason, and a notice to write it in texts.rs.
    def test_exit_code_for_japanese_strings(self):
        # Arrange: Puts a Japanese string in production code and in texts.rs under crates/, and in a file outside it.
        with tempfile.TemporaryDirectory() as root:
            subprocess.run(["git", "init", "-q", root], check=True)
            os.makedirs(os.path.join(root, "crates", "app", "src"))
            paths = {
                "production": os.path.join(root, "crates", "app", "src", "lib.rs"),
                "table": os.path.join(root, "crates", "app", "src", "texts.rs"),
                "outside": os.path.join(root, "tool.rs"),
            }
            for path in paths.values():
                with open(path, "w") as file:
                    file.write('const A: &str = "日本語";\n')

            # Act: Passes each file to the check.
            runs = {
                name: subprocess.run([sys.executable, SCRIPT, path], cwd=root, capture_output=True)
                for name, path in paths.items()
            }

        # Assert: Only the production code fails, with the line and the notice.
        self.assertEqual(runs["production"].returncode, 1)
        self.assertIn("crates/app/src/lib.rs:1: Japanese string", runs["production"].stderr.decode())
        self.assertIn("can only be written inside the text table (texts.rs)", runs["production"].stderr.decode())
        self.assertEqual(runs["table"].returncode, 0)
        self.assertEqual(runs["outside"].returncode, 0)

    # Summary: With no arguments, untracked files are checked and ignored files are not.
    def test_without_arguments_checks_untracked_but_not_ignored(self):
        # Arrange: Creates a repository with an untracked file that has a violation and a file with a violation that .gitignore ignores.
        with tempfile.TemporaryDirectory() as root:
            subprocess.run(["git", "init", "-q", root], check=True)
            with open(os.path.join(root, ".gitignore"), "w") as file:
                file.write("ignored.rs\n")
            for name in ("untracked.rs", "ignored.rs"):
                with open(os.path.join(root, name), "w") as file:
                    file.write("// ADR-0001 に従う。\n")

            # Act: Runs the check with no arguments.
            run = subprocess.run([sys.executable, SCRIPT], cwd=root, capture_output=True)

        # Assert: Only the untracked file is reported.
        self.assertEqual(run.returncode, 1)
        self.assertIn("untracked.rs:1:", run.stderr.decode())
        self.assertNotIn("ignored.rs", run.stderr.decode())

    # Summary: A test heading violation gives exit code 1, the line, the reason, and how to fix it.
    def test_exit_code_for_test_headings(self):
        # Arrange: Creates a repository with a Rust file that has a test with no summary.
        with tempfile.TemporaryDirectory() as root:
            subprocess.run(["git", "init", "-q", root], check=True)
            bad = os.path.join(root, "bad.rs")
            with open(bad, "w") as file:
                file.write("#[test]\nfn t() {\n    // Act & Assert: Passes.\n    assert!(true);\n}\n")

            # Act: Passes that file to the check.
            run = subprocess.run([sys.executable, SCRIPT, bad], cwd=root, capture_output=True)

        # Assert: The exit code is 1, and the line, the reason, and a notice about the heading shape are shown.
        self.assertEqual(run.returncode, 1)
        self.assertIn("bad.rs:1: the test has no summary", run.stderr.decode())
        self.assertIn("section 7", run.stderr.decode())
        self.assertIn('one-sentence "// Summary:" right before it', run.stderr.decode())
        self.assertIn("leave a blank line before each heading", run.stderr.decode())


if __name__ == "__main__":
    unittest.main()

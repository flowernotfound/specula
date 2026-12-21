import os
import subprocess
import sys
import tempfile
import unittest

sys.dont_write_bytecode = True

SCRIPT = os.path.join(os.path.dirname(__file__), "..", "check-commit-msg.py")
SHAPE = "the first line has the wrong shape"
LANGUAGE = "the message contains Japanese"
SCISSORS = "# ------------------------ >8 ------------------------"


def run_with_args(args):
    result = subprocess.run(
        [sys.executable, SCRIPT, *args], capture_output=True, text=True
    )
    return result.returncode, result.stderr


def run_bytes(content):
    with tempfile.TemporaryDirectory() as directory:
        path = os.path.join(directory, "COMMIT_EDITMSG")
        with open(path, "wb") as file:
            file.write(content)
        return run_with_args([path])


def run(message):
    return run_bytes(message.encode("utf-8"))


class CheckCommitMsgTest(unittest.TestCase):
    # Summary: An English first line and English body in the required shape pass for all 7 types, with or without a scope.
    def test_accepts_valid_headers(self):
        types = ["feat", "fix", "chore", "docs", "refactor", "remove", "test"]
        scopes = ["", "(file_view)", "(E05-conflict)", "(05-x)", "(1a)"]
        for type_ in types:
            for scope in scopes:
                message = f"{type_}{scope}: notify about conflicts\n\nexplain why.\n"
                with self.subTest(message=message):
                    # Act & Assert: Exits 0 and prints nothing.
                    self.assertEqual(run(message), (0, ""))

    # Summary: A correct first line passes even with CRLF line endings.
    def test_accepts_crlf(self):
        # Act & Assert: Exits 0 and prints nothing.
        self.assertEqual(run("feat: add a thing\r\n\r\nbody\r\n"), (0, ""))

    # Summary: A first line that does not match the required shape is rejected for its shape.
    def test_rejects_wrong_shape(self):
        cases = [
            "ci: fix\n",
            "feat:fix\n",
            "feat(scope: fix\n",
            "feat: \n",
            "feat:\n",
            "feat()： fix\n",
            "feat(): fix\n",
            "fix\n",
            "Feat: fix\n",
            "feat(_x): fix\n",
        ]
        for message in cases:
            with self.subTest(message=message):
                # Act & Assert: Exits 1 with the shape message.
                code, stderr = run(message)
                self.assertEqual(code, 1)
                self.assertIn(SHAPE, stderr)

    # Summary: A single Japanese character of each script in the summary is rejected as Japanese.
    def test_rejects_each_script_in_summary(self):
        scripts = {
            "hiragana": "あ",
            "katakana": "ア",
            "kanji": "修",
            "extension A": "㐀",
            "full stop": "。",
            "corner bracket": "「",
            "ideographic space": "\u3000",
            "halfwidth katakana": "ｱ",
            "fullwidth Latin": "Ａ",
        }
        for name, char in scripts.items():
            with self.subTest(script=name):
                # Act & Assert: Exits 1 with the Japanese message.
                code, stderr = run(f"fix: add{char}\n")
                self.assertEqual(code, 1)
                self.assertIn(LANGUAGE, stderr)

    # Summary: A message with Japanese only in the body is rejected, and only the first line containing Japanese is shown.
    def test_rejects_japanese_in_body(self):
        # Act & Assert: Exits 1 with the Japanese message and that first line. The second Japanese line is not shown.
        code, stderr = run("feat: add\n\nenglish\n本文です\nあと\n")
        self.assertEqual(code, 1)
        self.assertIn(LANGUAGE, stderr)
        self.assertIn("First line containing Japanese: 本文です", stderr)
        self.assertNotIn("あと", stderr)

    # Summary: When the summary contains Japanese, the first line is shown as the first offending line.
    def test_reports_summary_line_first(self):
        # Act & Assert: Exits 1 with a message that includes the first line.
        code, stderr = run("feat: 追加\n\n本文\n")
        self.assertEqual(code, 1)
        self.assertIn("First line containing Japanese: feat: 追加", stderr)

    # Summary: When both the shape and the language are wrong, only the shape message is shown.
    def test_shape_takes_precedence_over_language(self):
        # Act & Assert: Exits 1 with the shape message. The Japanese message is not shown.
        code, stderr = run("直す\n\n本文\n")
        self.assertEqual(code, 1)
        self.assertIn(SHAPE, stderr)
        self.assertNotIn(LANGUAGE, stderr)

    # Summary: Messages that git generates are checked for neither shape nor language.
    def test_exempts_git_generated_messages(self):
        cases = [
            "Merge branch 'main' into feature/x\n\n日本語の本文\n",
            'Revert "feat: add"\n',
            "fixup! feat: add\n",
            "squash! feat: add\n",
            "amend! feat: add\n",
        ]
        for message in cases:
            with self.subTest(message=message):
                # Act & Assert: Exits 0 and prints nothing.
                self.assertEqual(run(message), (0, ""))

    # Summary: An exempt prefix counts only on an exact match, including the space or quote, and only on the first line.
    def test_exemption_is_exact_and_first_line_only(self):
        cases = [
            "Revert foo\n",
            "Merged x\n",
            "fixup!x\n",
            "bad\nMerge x\n",
        ]
        for message in cases:
            with self.subTest(message=message):
                # Act & Assert: Exits 1 with the shape message.
                code, stderr = run(message)
                self.assertEqual(code, 1)
                self.assertIn(SHAPE, stderr)

    # Summary: Lines starting with # are ignored, and the first non-empty line after them is treated as the first line.
    def test_ignores_comment_lines(self):
        # Act & Assert: Even with Japanese in a comment line, a correct first line after it passes with exit code 0.
        self.assertEqual(run("# 説明\n\nfeat: add a thing\n# 末尾\n"), (0, ""))
        # Act & Assert: Even if a comment line has the correct shape, a bad actual first line is rejected.
        code, stderr = run("# feat: add a thing\nbad message\n")
        self.assertEqual(code, 1)
        self.assertIn(SHAPE, stderr)

    # Summary: Everything after the scissors line is ignored, including lines that do not start with #.
    def test_ignores_everything_after_scissors(self):
        message = (
            "feat: add a thing\n\nbody\n"
            f"{SCISSORS}\n"
            "# Do not modify or remove the line above.\n"
            "# Everything below it will be ignored.\n"
            "diff --git a/a.rs b/a.rs\n"
            "+あ\n"
        )
        # Act & Assert: Exits 0 and prints nothing.
        self.assertEqual(run(message), (0, ""))
        # Act & Assert: Japanese before the scissors line is rejected.
        code, stderr = run(f"feat: add\n\nあ\n{SCISSORS}\n+x\n")
        self.assertEqual(code, 1)
        self.assertIn(LANGUAGE, stderr)

    # Summary: An empty message is rejected, and an English body passes.
    def test_empty_and_body(self):
        # Act & Assert: An empty message is rejected for its shape.
        code, stderr = run("# だけ\n\n")
        self.assertEqual(code, 1)
        self.assertIn(SHAPE, stderr)
        # Act & Assert: An English body passes with exit code 0.
        self.assertEqual(run("feat: add a thing\n\nenglish body\n"), (0, ""))

    # Summary: Unless the argument is exactly one file, it prints the usage and exits 2.
    def test_rejects_wrong_argument_count(self):
        for args in [[], ["a", "b"]]:
            with self.subTest(args=args):
                # Act & Assert: Exits 2 with the usage message.
                code, stderr = run_with_args(args)
                self.assertEqual(code, 2)
                self.assertIn("Usage", stderr)

    # Summary: An unreadable file prints a one-line reason, not a traceback, and exits 1.
    def test_reports_unreadable_file(self):
        # Act & Assert: A missing file exits 1 with a one-line reason.
        code, stderr = run_with_args(["/nonexistent/COMMIT_EDITMSG"])
        self.assertEqual(code, 1)
        self.assertNotIn("Traceback", stderr)
        self.assertEqual(len(stderr.strip().splitlines()), 1)

    # Summary: A file that is not UTF-8 prints a one-line reason, not a traceback, and exits 1.
    def test_reports_non_utf8_file(self):
        # Act & Assert: Exits 1 with a one-line reason.
        code, stderr = run_bytes(b"feat: \xff\xfe\n")
        self.assertEqual(code, 1)
        self.assertNotIn("Traceback", stderr)
        self.assertEqual(len(stderr.strip().splitlines()), 1)


if __name__ == "__main__":
    unittest.main()

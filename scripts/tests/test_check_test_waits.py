import importlib.util
import os
import subprocess
import sys
import tempfile
import unittest

sys.dont_write_bytecode = True

SCRIPT = os.path.join(os.path.dirname(__file__), "..", "check-test-waits.py")
spec = importlib.util.spec_from_file_location("check_test_waits", SCRIPT)
assert spec is not None and spec.loader is not None
check_test_waits = importlib.util.module_from_spec(spec)
spec.loader.exec_module(check_test_waits)

PATH = "crates/app/src/lib.rs"
GIT_ENV = {
    "GIT_CONFIG_GLOBAL": os.devnull,
    "GIT_CONFIG_NOSYSTEM": "1",
    "GIT_AUTHOR_NAME": "t",
    "GIT_AUTHOR_EMAIL": "t@example.com",
    "GIT_COMMITTER_NAME": "t",
    "GIT_COMMITTER_EMAIL": "t@example.com",
}


def found(text, path=PATH, allowed=()):
    return check_test_waits.findings({path: text.encode()}, allowed)


class SleepFormsTest(unittest.TestCase):
    # Summary: Every way of calling sleep and park_timeout is reported as a violation unless it is in the allowed list.
    def test_reports_each_form_of_waiting(self):
        cases = [
            "fn t() { thread::sleep(D); }\n",
            "fn t() { std::thread::sleep(D); }\n",
            "use std::thread::sleep;\nfn t() { sleep(D); }\n",
            "pub(crate) use std::thread::sleep;\nfn t() { sleep(D); }\n",
            "fn t() { thread::park_timeout(D); }\n",
            "fn t() { let run = || { thread::sleep(D) }; run(); }\n",
            "fn t() { [D].into_iter().for_each(thread::sleep); }\n",
            "fn settle() { thread::sleep(D); }\n",
        ]
        for text in cases:
            with self.subTest(text=text):
                # Act & Assert: Exactly one sleep line is reported.
                messages = found(text)
                self.assertEqual(len(messages), 1)
                self.assertIn("sleep not in the allowed list", messages[0])

    # Summary: A report contains the path, the line number, the name of the innermost enclosing fn, and the line text.
    def test_report_names_path_line_function_and_text(self):
        # Arrange: Prepare source with a sleep inside a helper fn.
        text = "fn outer() {\n    fn helper() {\n        thread::sleep(D);\n    }\n}\n"

        # Act: Run the check.
        messages = found(text)

        # Assert: The sleep line is reported as inside helper.
        self.assertEqual(messages, [f"{PATH}:3: sleep not in the allowed list (helper): thread::sleep(D);"])

    # Summary: A sleep inside a closure is counted for the fn that contains the closure.
    def test_counts_closure_sleep_for_enclosing_function(self):
        # Arrange: List a fn with one sleep inside a closure and one outside, with a count of 2.
        text = "fn t() {\n    let f = || thread::sleep(D);\n    f();\n    thread::sleep(D);\n}\n"
        allowed = [(PATH, "t", 2, "reason")]

        # Act: Run the check.
        messages = found(text, allowed=allowed)

        # Assert: Nothing is reported.
        self.assertEqual(messages, [])

    # Summary: A sleep inside a comment, a string or a character literal is ignored.
    def test_ignores_comments_and_strings(self):
        # Arrange: sleep appears only in comments, strings, raw strings and parts of words.
        text = (
            "// thread::sleep(D)\n"
            "/* thread::sleep(D) */\n"
            'fn t() { let a = "sleep 60"; let b = r#"sleep"#; let c = sleep_for(); }\n'
            "fn sleeper() {}\n"
        )

        # Act & Assert: Nothing is reported.
        self.assertEqual(found(text), [])

    # Summary: .rs files outside crates/ and under crates/test_wait/ are not scanned.
    def test_scopes_to_crates_except_test_wait(self):
        text = "fn t() { thread::sleep(D); }\n"
        cases = [
            ("crates/test_wait/src/lib.rs", 0),
            ("tools/x.rs", 0),
            ("crates/test_waiter/src/lib.rs", 1),
            ("crates/app/tests/it.rs", 1),
        ]
        for path, count in cases:
            with self.subTest(path=path):
                # Act & Assert: A sleep is reported only inside the scope.
                self.assertEqual(len(found(text, path=path)), count)


class UseDeclarationTest(unittest.TestCase):
    # Summary: A sleep inside a use declaration is not counted, whatever its visibility or line count.
    def test_ignores_sleep_in_use_declarations(self):
        cases = [
            "pub(crate) use std::thread::sleep;\n",
            "pub use std::thread::sleep;\n",
            "use std::thread::{\n    self,\n    sleep,\n};\n",
            "use std::{time::Duration, thread::{sleep, park_timeout}};\n",
        ]
        for text in cases:
            with self.subTest(text=text):
                # Act & Assert: Nothing is reported.
                self.assertEqual(found(text), [])


class FnSpansTest(unittest.TestCase):
    def spans(self, text):
        code, _ = check_test_waits.check_comments.lex_rust(text.encode())
        return [name for name, _, _ in check_test_waits.fn_spans(code)]

    # Summary: A fn without a body, such as a trait declaration, does not take the body of a later fn.
    def test_declaration_without_body_is_not_a_span(self):
        # Act: Inspect source where a fn with a body follows a fn without one.
        names = self.spans("trait T {\n    fn a();\n    fn b() { thread::sleep(D); }\n}\n")

        # Assert: Only b, which has a body, becomes a span.
        self.assertEqual(names, ["b"])

    # Summary: When one file has two fns with the same name, their sleeps are counted together per name.
    def test_same_named_functions_are_counted_together(self):
        # Arrange: Fns with the same name in different mods each have one sleep.
        text = "mod a { fn t() { thread::sleep(D); } }\nmod b { fn t() { thread::sleep(D); } }\n"

        # Act & Assert: Listing a count of 2 reports nothing, and listing 1 reports a count mismatch.
        self.assertEqual(found(text, allowed=[(PATH, "t", 2, "reason")]), [])
        self.assertEqual(found(text, allowed=[(PATH, "t", 1, "reason")]), [f"{PATH}: t: the list has 1, found 2"])


class AllowedTest(unittest.TestCase):
    TEXT = "fn slow() {\n    thread::sleep(D);\n}\n"

    # Summary: A sleep in a listed (file, function) with a matching count is not reported.
    def test_listed_sleep_is_not_reported(self):
        # Act & Assert: Nothing is reported.
        self.assertEqual(found(self.TEXT, allowed=[(PATH, "slow", 1, "reason")]), [])

    # Summary: A sleep in an unlisted function, or in a same-named function in another file, is reported.
    def test_other_function_or_file_is_reported(self):
        cases = [
            [(PATH, "other", 1, "reason")],
            [("crates/app/src/other.rs", "slow", 1, "reason")],
        ]
        for allowed in cases:
            with self.subTest(allowed=allowed):
                # Act & Assert: A sleep violation is reported.
                self.assertTrue(any("sleep not in the allowed list" in m for m in found(self.TEXT, allowed=allowed)))

    # Summary: When the listed count is higher or lower than the actual count, or the function is missing, a mismatch is reported.
    def test_reports_count_mismatch(self):
        cases = [
            (self.TEXT, [(PATH, "slow", 2, "reason")], f"{PATH}: slow: the list has 2, found 1"),
            ("fn slow() {\n    thread::sleep(D);\n    thread::sleep(D);\n}\n", [(PATH, "slow", 1, "reason")],
             f"{PATH}: slow: the list has 1, found 2"),
            ("fn slow() {}\n", [(PATH, "slow", 1, "reason")], f"{PATH}: slow: the list has 1, found 0"),
            ("", [(PATH, "gone", 1, "reason")], f"{PATH}: gone: the list has 1, found 0"),
        ]
        for text, allowed, expected in cases:
            with self.subTest(text=text, allowed=allowed):
                # Act & Assert: The expected mismatch line is among the violations.
                self.assertIn(expected, found(text, allowed=allowed))

    # Summary: Every entry in the real list has a reason, and no (file, function) is listed twice.
    def test_real_allowed_list_is_well_formed(self):
        # Arrange: Read the real list.
        allowed = check_test_waits.ALLOWED

        # Act & Assert: No reason is empty and there are no duplicates.
        self.assertTrue(all(reason.strip() for *_, reason in allowed))
        keys = [(path, name) for path, name, _, _ in allowed]
        self.assertEqual(len(keys), len(set(keys)))


class CommandLineTest(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory()
        self.addCleanup(self.directory.cleanup)
        self.root = self.directory.name
        subprocess.run(["git", "init", "-q"], cwd=self.root, check=True, env={**os.environ, **GIT_ENV})

    def write(self, relative, text):
        path = os.path.join(self.root, relative)
        os.makedirs(os.path.dirname(path), exist_ok=True)
        with open(path, "w", encoding="utf-8") as file:
            file.write(text)

    def run_script(self, *args):
        return subprocess.run(
            [sys.executable, SCRIPT, *args], cwd=self.root, capture_output=True, text=True, env={**os.environ, **GIT_ENV}
        )

    # Summary: A sleep in an untracked (and not ignored) .rs file is also reported with exit code 1 unless it is listed.
    def test_untracked_sleep_fails_with_exit_code_1(self):
        # Arrange: Put an untracked file that contains a sleep.
        self.write("crates/app/src/lib.rs", "fn t() { thread::sleep(D); }\n")

        # Act: Run the check.
        result = self.run_script()

        # Assert: Exits 1 and prints the violation line to standard error.
        self.assertEqual(result.returncode, 1)
        self.assertIn("crates/app/src/lib.rs:1: sleep not in the allowed list (t)", result.stderr)

    # Summary: A sleep in a tracked .rs file is also reported with exit code 1 unless it is listed.
    def test_tracked_sleep_fails_with_exit_code_1(self):
        # Arrange: Put a file that contains a sleep and git add it so it is no longer untracked.
        self.write("crates/app/src/lib.rs", "fn t() { thread::sleep(D); }\n")
        subprocess.run(["git", "add", "."], cwd=self.root, check=True, env={**os.environ, **GIT_ENV})

        # Act: Run the check.
        result = self.run_script()

        # Assert: Exits 1 and prints the violation line to standard error.
        self.assertEqual(result.returncode, 1)
        self.assertIn("crates/app/src/lib.rs:1: sleep not in the allowed list (t)", result.stderr)

    # Summary: A sleep in a file that git ignores is not scanned.
    def test_ignored_files_are_skipped(self):
        # Arrange: Put a file that contains a sleep and ignore it in .gitignore.
        self.write(".gitignore", "crates/app/src/lib.rs\n")
        self.write("crates/app/src/lib.rs", "fn t() { thread::sleep(D); }\n")

        # Act: Run the check.
        result = self.run_script()

        # Assert: Only the reports of ALLOWED entries not matching the real code appear, and no line for the ignored file.
        self.assertNotIn("crates/app/src/lib.rs:1", result.stderr)

    # Summary: Passing an argument prints the usage and exits 2.
    def test_rejects_arguments(self):
        # Act: Run with an argument.
        result = self.run_script("x")

        # Assert: Exits 2 and prints the usage.
        self.assertEqual(result.returncode, 2)
        self.assertIn("Usage", result.stderr)


if __name__ == "__main__":
    unittest.main()

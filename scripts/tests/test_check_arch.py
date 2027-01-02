import json
import os
import subprocess
import sys
import tempfile
import unittest

sys.dont_write_bytecode = True

SCRIPT = os.path.join(os.path.dirname(__file__), "..", "check-arch.py")

DEPENDENCIES = {
    "ghostty-vt-sys": [],
    "ghostty-vt": [("ghostty-vt-sys", None)],
    "test_wait": [],
    "pty": [("libc", None), ("test_wait", "dev")],
    "session": [("ghostty-vt", None), ("pty", None)],
    "highlight": [],
    "markdown": [],
    "project": [],
    "watch": [("notify", None)],
    "git": [],
    "locale": [("libc", None)],
    "specula-http": [("gpui_http_client", None)],
    "settings": [],
    "launch": [("project", None), ("session", None)],
    "update": [],
    "restore": [],
    "architecture": [("project", "dev")],
    "ui": [
        ("gpui", None),
        ("project", None),
        ("gpui", "dev"),
        ("test_wait", None, False, True),
        ("test_wait", "dev"),
    ],
    "terminal_view": [("ui", None), ("session", None), ("ui", "dev")],
    "file_view": [("ui", None), ("project", None)],
    "markdown_view": [("file_view", None), ("file_view", "dev"), ("ui", None)],
    "architecture_view": [("architecture", None), ("project", None), ("ui", None)],
    "image_view": [("ui", None), ("pdf", None)],
    "pdf": [("objc2-core-graphics", None)],
    "sidebar": [("ui", None), ("project", None)],
    "workspace": [("terminal_view", None), ("sidebar", None), ("ui", None), ("restore", None)],
    "app": [("workspace", None), ("ui", None), ("ui", "dev"), ("restore", None)],
}


def metadata(dependencies):
    def dependency(target, kind, registry=False, optional=False):
        entry = {"name": target, "kind": kind, "optional": optional}
        if target in dependencies and not registry:
            entry["path"] = f"/workspace/crates/{target}"
        return entry

    return {
        "packages": [
            {
                "name": name,
                "dependencies": [dependency(*edge) for edge in edges],
            }
            for name, edges in dependencies.items()
        ]
    }


def copy_dependencies():
    return {name: list(edges) for name, edges in DEPENDENCIES.items()}


def with_edge(source, target, kind=None, registry=False, optional=False):
    dependencies = copy_dependencies()
    dependencies[source].append((target, kind, registry, optional))
    return metadata(dependencies)


def run_json(data, extra_args=()):
    with tempfile.TemporaryDirectory() as directory:
        path = os.path.join(directory, "metadata.json")
        with open(path, "w", encoding="utf-8") as file:
            json.dump(data, file)
        result = subprocess.run(
            [sys.executable, SCRIPT, path, *extra_args],
            capture_output=True,
            text=True,
        )
    return result.returncode, result.stderr


class CheckArchTest(unittest.TestCase):
    # Summary: Dependencies that follow the layer table pass, both normal and dev.
    def test_accepts_table_conforming_graph(self):
        # Act & Assert: Exits 0 and prints nothing.
        self.assertEqual(run_json(metadata(DEPENDENCIES)), (0, ""))

    # Summary: A dependency against the layer direction is rejected, for normal, dev and build alike, and the offending edge is printed.
    def test_rejects_upward_edges_of_every_kind(self):
        cases = [
            ("ui", "workspace", None, "ui → workspace: the foundation layer cannot depend on the window layer"),
            ("ui", "workspace", "dev", "ui → workspace (dev): the foundation layer cannot depend on the window layer"),
            ("ui", "workspace", "build", "ui → workspace (build): the foundation layer cannot depend on the window layer"),
            ("workspace", "app", None, "workspace → app: the window layer cannot depend on the app layer"),
            ("project", "ui", None, "project → ui: the leaf layer cannot depend on the foundation layer"),
            ("file_view", "workspace", "dev", "file_view → workspace (dev): the view layer cannot depend on the window layer"),
        ]
        for source, target, kind, expected in cases:
            with self.subTest(expected=expected):
                # Act: Check metadata with one added dependency.
                code, stderr = run_json(with_edge(source, target, kind))

                # Assert: Exits 1 and prints that edge.
                self.assertEqual(code, 1)
                self.assertIn(expected, stderr)

    # Summary: A view-to-view dependency is rejected except the one from markdown_view to file_view.
    def test_rejects_view_to_view_except_allowed_edge(self):
        # Act: Add a dependency from file_view to sidebar and check.
        code, stderr = run_json(with_edge("file_view", "sidebar"))

        # Assert: Exits 1 and reports it as a view-to-view dependency.
        self.assertEqual(code, 1)
        self.assertIn("file_view → sidebar: a view cannot depend on another view. Remove the dependency or write an ADR that revises the layers", stderr)

    # Summary: The reverse of the allowed edge (file_view to markdown_view) is rejected.
    def test_rejects_reverse_of_allowed_view_edge(self):
        # Act: Add a dependency from file_view to markdown_view and check.
        code, stderr = run_json(with_edge("file_view", "markdown_view", "dev"))

        # Assert: Exits 1 and prints that edge.
        self.assertEqual(code, 1)
        self.assertIn("file_view → markdown_view (dev)", stderr)

    # Summary: A leaf depending on a gpui-family crate is rejected, except for the specula-http exception.
    def test_rejects_leaf_depending_on_gpui_family(self):
        for target in ["gpui", "gpui_platform", "gpui_http_client"]:
            with self.subTest(target=target):
                # Act: Add a dependency from project to a gpui-family crate and check.
                code, stderr = run_json(with_edge("project", target, "dev"))

                # Assert: Exits 1 and prints that edge.
                self.assertEqual(code, 1)
                self.assertIn(f"project → {target} (dev): a leaf cannot depend on a gpui", stderr)
                self.assertIn("move the GPUI code to a foundation or a view", stderr)

    # Summary: A crate that is not a leaf may depend on gpui.
    def test_accepts_non_leaf_depending_on_gpui(self):
        # Act & Assert: Exits 0 and prints nothing.
        self.assertEqual(
            run_json(with_edge("sidebar", "gpui_platform")), (0, "")
        )

    # Summary: A non-leaf crate depending on an external OS-dependent crate is rejected.
    def test_rejects_non_leaf_depending_on_os_crate(self):
        targets = [
            "libc",
            "notify",
            "objc2",
            "objc2-core-foundation",
            "objc2-core-graphics",
            "objc2-foundation",
        ]
        for target in targets:
            with self.subTest(target=target):
                # Act: Add a dependency from ui to an OS-dependent crate and check.
                code, stderr = run_json(with_edge("ui", target))

                # Assert: Exits 1 and prints that edge.
                self.assertEqual(code, 1)
                self.assertIn(f"ui → {target}: only a leaf may depend on an OS-dependent crate", stderr)
                self.assertIn("Wrap it in a leaf crate and depend on that leaf", stderr)

    # Summary: A cycle between leaves through a dev dependency is rejected.
    def test_rejects_leaf_cycle_through_dev_dependency(self):
        # Act: Add a dev dependency from ghostty-vt-sys to ghostty-vt and check.
        code, stderr = run_json(with_edge("ghostty-vt-sys", "ghostty-vt", "dev"))

        # Assert: Exits 1 and prints the cycle.
        self.assertEqual(code, 1)
        self.assertIn("dependency cycle:", stderr)
        self.assertIn("Remove a dependency to break the cycle", stderr)

    # Summary: A required normal dependency and a build dependency on test_wait are rejected.
    def test_rejects_required_dependency_on_test_wait(self):
        cases = [
            ("session", None, "session → test_wait: a test-only crate"),
            ("workspace", "build", "workspace → test_wait (build): a test-only crate"),
        ]
        for source, kind, expected in cases:
            with self.subTest(expected=expected):
                # Act: Check metadata with one added required dependency on test_wait.
                code, stderr = run_json(with_edge(source, "test_wait", kind))

                # Assert: Exits 1 and prints that dependency.
                self.assertEqual(code, 1)
                self.assertIn(expected, stderr)

    # Summary: A dev dependency and an optional dependency on test_wait pass.
    def test_accepts_dev_and_optional_dependency_on_test_wait(self):
        # Act: Add a dev dependency and an optional dependency and check.
        dev = run_json(with_edge("session", "test_wait", "dev"))
        optional = run_json(with_edge("workspace", "test_wait", optional=True))

        # Assert: Both exit 0 and print nothing.
        self.assertEqual(dev, (0, ""))
        self.assertEqual(optional, (0, ""))

    # Summary: A dependency of the same name without a path (a crates.io crate) does not count as an edge to a workspace crate.
    def test_ignores_registry_dependency_with_workspace_name(self):
        cases = [
            ("project", "app"),
            ("session", "markdown"),
            ("ui", "markdown_view"),
            ("ui", "workspace"),
        ]
        for source, target in cases:
            with self.subTest(source=source, target=target):
                # Act & Assert: Adding a dependency on a crates.io crate of the same name still exits 0 and prints nothing.
                self.assertEqual(
                    run_json(with_edge(source, target, registry=True)), (0, "")
                )

    # Summary: The gpui and OS-dependency rules also apply to a dependency of the same name without a path.
    def test_applies_external_rules_to_registry_dependency(self):
        # Act: Add a dependency from a leaf to crates.io gpui and from a foundation to crates.io notify, and check.
        gpui = run_json(with_edge("project", "gpui", registry=True))
        notify = run_json(with_edge("ui", "notify", registry=True))

        # Assert: Both exit 1.
        self.assertEqual(gpui[0], 1)
        self.assertIn("project → gpui: a leaf cannot depend on a gpui", gpui[1])
        self.assertEqual(notify[0], 1)
        self.assertIn("ui → notify: only a leaf may depend on an OS-dependent crate", notify[1])

    # Summary: A crate missing from the layer table and a table crate missing from the workspace are both rejected.
    def test_rejects_table_mismatch(self):
        extra = copy_dependencies()
        extra["newcomer"] = []
        missing = copy_dependencies()
        del missing["locale"]
        missing["launch"] = [("project", None), ("session", None)]

        # Act: Check the case with an extra crate not in the table and the case with a table crate removed.
        extra_result = run_json(metadata(extra))
        missing_result = run_json(metadata(missing))

        # Assert: Both exit 1 and print the crate name.
        self.assertEqual(extra_result[0], 1)
        self.assertIn("newcomer: crate is not in the layer table", extra_result[1])
        self.assertEqual(missing_result[0], 1)
        self.assertIn("locale: listed in the layer table", missing_result[1])

    # Summary: With several violations, every edge is printed.
    def test_reports_all_violations(self):
        dependencies = copy_dependencies()
        dependencies["ui"] += [("workspace", "dev"), ("notify", None)]
        data = metadata(dependencies)

        # Act: Check metadata with two violations.
        code, stderr = run_json(data)

        # Assert: Exits 1 and prints both.
        self.assertEqual(code, 1)
        self.assertIn("ui → notify", stderr)
        self.assertIn("ui → workspace (dev)", stderr)

    # Summary: The metadata can also be read from standard input.
    def test_reads_stdin(self):
        # Act: Pass - as the argument and feed table-conforming metadata on standard input.
        result = subprocess.run(
            [sys.executable, SCRIPT, "-"],
            input=json.dumps(metadata(DEPENDENCIES)),
            capture_output=True,
            text=True,
        )

        # Assert: Exits 0 and prints nothing.
        self.assertEqual((result.returncode, result.stderr), (0, ""))

    # Summary: An unreadable file exits 1, and too many arguments exit 2.
    def test_reports_unreadable_input_and_usage(self):
        # Act: Run with a missing file, and with two arguments.
        missing = subprocess.run(
            [sys.executable, SCRIPT, "/nonexistent/metadata.json"],
            capture_output=True,
            text=True,
        )
        extra = subprocess.run(
            [sys.executable, SCRIPT, "a", "b"], capture_output=True, text=True
        )

        # Assert: The first exits 1 with a reason, and the second exits 2 with the usage.
        self.assertEqual(missing.returncode, 1)
        self.assertIn("cannot read the metadata", missing.stderr)
        self.assertEqual(extra.returncode, 2)
        self.assertIn("Usage", extra.stderr)

    # Summary: Without cargo, it prints a reason and exits 1.
    def test_reports_missing_cargo(self):
        # Act: Run with no arguments and an empty PATH.
        result = subprocess.run(
            [sys.executable, SCRIPT],
            capture_output=True,
            text=True,
            env={"PATH": ""},
        )

        # Assert: Exits 1 and prints a reason.
        self.assertEqual(result.returncode, 1)
        self.assertIn("cannot read the metadata", result.stderr)


if __name__ == "__main__":
    unittest.main()

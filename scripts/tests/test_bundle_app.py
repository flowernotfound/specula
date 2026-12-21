import importlib.util
import os
import tempfile
import unittest
from unittest import mock

import sys

sys.dont_write_bytecode = True

SCRIPT = os.path.join(os.path.dirname(__file__), "..", "bundle-app.py")
spec = importlib.util.spec_from_file_location("bundle_app", SCRIPT)
assert spec is not None and spec.loader is not None
bundle_script = importlib.util.module_from_spec(spec)
spec.loader.exec_module(bundle_script)


def write_cargo_toml(directory, content):
    path = os.path.join(directory, "Cargo.toml")
    with open(path, "w", encoding="utf-8") as cargo_toml:
        cargo_toml.write(content)
    return path


class InfoPlistTest(unittest.TestCase):
    # Summary: Info.plist has 10 keys, including `CFBundleExecutable`.
    def test_contains_the_required_keys_and_values(self):
        # Act: Build the Info.plist contents for version 1.2.3.
        plist = bundle_script.info_plist("1.2.3")

        # Assert: Every key and value equals the expected dictionary.
        self.assertEqual(
            plist,
            {
                "CFBundleName": "Specula",
                "CFBundleDisplayName": "Specula",
                "CFBundleExecutable": "specula",
                "CFBundleIdentifier": "io.github.flowernotfound.specula",
                "CFBundleIconFile": "specula",
                "CFBundlePackageType": "APPL",
                "CFBundleShortVersionString": "1.2.3",
                "CFBundleVersion": "1.2.3",
                "LSMinimumSystemVersion": "11.0",
                "NSHighResolutionCapable": True,
            },
        )


class IconsetEntriesTest(unittest.TestCase):
    # Summary: The iconset has 10 files: 16, 32, 128, 256 and 512, and their 2x variants.
    def test_lists_ten_files_with_their_pixel_sizes(self):
        # Act: Build the iconset list.
        entries = bundle_script.iconset_entries()

        # Assert: The pairs of file name and size match the iconutil convention.
        self.assertEqual(
            sorted(entries),
            sorted(
                [
                    ("icon_16x16.png", 16),
                    ("icon_16x16@2x.png", 32),
                    ("icon_32x32.png", 32),
                    ("icon_32x32@2x.png", 64),
                    ("icon_128x128.png", 128),
                    ("icon_128x128@2x.png", 256),
                    ("icon_256x256.png", 256),
                    ("icon_256x256@2x.png", 512),
                    ("icon_512x512.png", 512),
                    ("icon_512x512@2x.png", 1024),
                ]
            ),
        )


class ReadVersionTest(unittest.TestCase):
    # Summary: The version is read from `version` in `[workspace.package]` of Cargo.toml.
    def test_reads_workspace_package_version(self):
        with tempfile.TemporaryDirectory() as directory:
            # Arrange: Write a Cargo.toml with version 4.5.6.
            path = write_cargo_toml(
                directory,
                '[workspace]\nmembers = ["crates/*"]\n\n[workspace.package]\nversion = "4.5.6"\n',
            )

            # Act & Assert: Reading the version gives 4.5.6.
            self.assertEqual(bundle_script.read_version(path), "4.5.6")

    # Summary: A Cargo.toml without a version is rejected with BundleError.
    def test_missing_version_raises_bundle_error(self):
        with tempfile.TemporaryDirectory() as directory:
            # Arrange: Write a Cargo.toml without a version.
            path = write_cargo_toml(directory, '[workspace]\nmembers = ["crates/*"]\n')

            # Act & Assert: Reading it raises BundleError.
            with self.assertRaises(bundle_script.BundleError):
                bundle_script.read_version(path)

    # Summary: The version can be read from the repository's Cargo.toml.
    def test_reads_the_repository_version(self):
        # Act: Read the repository's Cargo.toml.
        version = bundle_script.read_version(os.path.join(bundle_script.ROOT, "Cargo.toml"))

        # Assert: A version that starts with digits and dots is returned.
        self.assertRegex(version, r"^\d+\.\d+\.\d+")


class OutputPathTest(unittest.TestCase):
    # Summary: The target directory is CARGO_TARGET_DIR if set, otherwise the repository's target/.
    def test_target_dir_follows_cargo_target_dir(self):
        # Act: Resolve the directory with and without the environment variable.
        configured = bundle_script.target_dir({"CARGO_TARGET_DIR": "/abs/target"})
        default = bundle_script.target_dir({})

        # Assert: The setting is used if present, otherwise ROOT/target.
        self.assertEqual(configured, "/abs/target")
        self.assertEqual(default, os.path.join(bundle_script.ROOT, "target"))

    # Summary: A relative CARGO_TARGET_DIR is resolved against the repository root, as cargo does.
    def test_relative_target_dir_is_based_on_the_repository_root(self):
        with tempfile.TemporaryDirectory() as elsewhere:
            # Arrange: Call from outside the repository.
            previous = os.getcwd()
            self.addCleanup(os.chdir, previous)
            os.chdir(elsewhere)

            # Act: Pass a relative path and resolve the directory.
            resolved = bundle_script.target_dir({"CARGO_TARGET_DIR": "out"})

            # Assert: The result is ROOT/out, not a path under the caller's directory.
            self.assertEqual(resolved, os.path.join(bundle_script.ROOT, "out"))

    # Summary: Specula.app is placed in bundle/ under target.
    def test_bundle_path_is_under_bundle_directory(self):
        # Act & Assert: With target /abs/target, the path is /abs/target/bundle/Specula.app.
        self.assertEqual(bundle_script.bundle_path("/abs/target"), "/abs/target/bundle/Specula.app")


class AssembleTest(unittest.TestCase):
    # Summary: Rebuilding with a leftover lowercase specula.app leaves only Specula.app in bundle/, with the inner names in the expected case.
    def test_replaces_a_lowercase_previous_app_with_the_display_name(self):
        with tempfile.TemporaryDirectory() as target:
            # Arrange: Create a lowercase specula.app and the release executable.
            old_app = os.path.join(target, "bundle", "specula.app")
            os.makedirs(old_app)
            release = os.path.join(target, "release")
            os.makedirs(release)
            with open(os.path.join(release, "specula"), "wb") as executable:
                executable.write(b"binary")

            # Act: Assemble with the icon step replaced by one that creates an empty file at the given path, and signing replaced by a no-op.
            def fake_icns(_source, destination):
                open(destination, "wb").close()

            with mock.patch.object(bundle_script, "build_icns", fake_icns), mock.patch.object(bundle_script, "run"):
                bundle_script.assemble(target)

            # Assert: The only entry in bundle/ is Specula.app, and the executable and icon have lowercase names (Resources also holds licenses/).
            contents = os.path.join(target, "bundle", "Specula.app", "Contents")
            self.assertEqual(os.listdir(os.path.join(target, "bundle")), ["Specula.app"])
            self.assertEqual(os.listdir(os.path.join(contents, "MacOS")), ["specula"])
            self.assertEqual(sorted(os.listdir(os.path.join(contents, "Resources"))), ["licenses", "specula.icns"])

    # Summary: Resources/licenses/ in Specula.app holds the bundled JetBrains Mono OFL and Lucide licenses, with their original text.
    def test_bundles_the_font_and_icon_licenses(self):
        with tempfile.TemporaryDirectory() as target:
            # Arrange: Create the release executable.
            release = os.path.join(target, "release")
            os.makedirs(release)
            with open(os.path.join(release, "specula"), "wb") as executable:
                executable.write(b"binary")

            # Act: Assemble with the icon and signing steps replaced.
            def fake_icns(_source, destination):
                open(destination, "wb").close()

            with mock.patch.object(bundle_script, "build_icns", fake_icns), mock.patch.object(bundle_script, "run"):
                bundle_script.assemble(target)

            # Assert: The OFL and Lucide licenses have the same text as the asset files.
            licenses = os.path.join(bundle_script.bundle_path(target), "Contents", "Resources", "licenses")
            self.assertEqual(sorted(os.listdir(licenses)), ["JetBrainsMono-OFL.txt", "Lucide-LICENSE.txt"])
            for name, source in bundle_script.LICENSES:
                with open(source, "rb") as expected, open(os.path.join(licenses, name), "rb") as actual:
                    self.assertEqual(actual.read(), expected.read())

            # Assert: The OFL file identifies itself as SIL OFL 1.1.
            with open(os.path.join(licenses, "JetBrainsMono-OFL.txt"), encoding="utf-8") as ofl:
                self.assertIn("SIL OPEN FONT LICENSE Version 1.1", ofl.read())

    def previous_app(self, target):
        app = bundle_script.bundle_path(target)
        os.makedirs(app)
        marker = os.path.join(app, "marker")
        with open(marker, "w", encoding="utf-8") as file:
            file.write("previous")
        return marker

    # Summary: Without the executable, assembling stops with BundleError and keeps the previous .app.
    def test_missing_executable_keeps_the_previous_app(self):
        with tempfile.TemporaryDirectory() as target:
            # Arrange: A previous .app exists and the release executable does not.
            marker = self.previous_app(target)

            # Act: Assemble.
            with self.assertRaises(bundle_script.BundleError):
                bundle_script.assemble(target)

            # Assert: The previous .app is kept.
            self.assertTrue(os.path.exists(marker))

    # Summary: If the version cannot be read, assembling stops with BundleError and keeps the previous .app.
    def test_unreadable_version_keeps_the_previous_app(self):
        with tempfile.TemporaryDirectory() as target, tempfile.TemporaryDirectory() as source:
            # Arrange: A previous .app and the executable exist, and Cargo.toml has no version.
            marker = self.previous_app(target)
            release = os.path.join(target, "release")
            os.makedirs(release)
            with open(os.path.join(release, "specula"), "wb") as executable:
                executable.write(b"binary")
            cargo_toml = write_cargo_toml(source, "[workspace]\n")

            # Act: Assemble with that Cargo.toml.
            with self.assertRaises(bundle_script.BundleError):
                bundle_script.assemble(target, cargo_toml)

            # Assert: The previous .app is kept.
            self.assertTrue(os.path.exists(marker))


if __name__ == "__main__":
    unittest.main()

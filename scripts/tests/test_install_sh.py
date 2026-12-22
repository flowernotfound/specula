import json
import os
import shutil
import subprocess
import sys
import tempfile
import unittest

sys.dont_write_bytecode = True

INSTALL_SH = os.path.join(os.path.dirname(__file__), "..", "..", "script", "install.sh")
NEW_MARKER = "new build\n"
OLD_MARKER = "old build\n"


def write_file(path, content):
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "w", encoding="utf-8") as file:
        file.write(content)


def read_file(path):
    with open(path, encoding="utf-8") as file:
        return file.read()


def make_dmg(root, name, files):
    """Builds a small dmg whose volume holds the given {relative path: content} files."""
    source = os.path.join(root, name + "-src")
    for relative, content in files.items():
        write_file(os.path.join(source, relative), content)
    dmg = os.path.join(root, name + ".dmg")
    subprocess.run(
        ["hdiutil", "create", "-quiet", "-volname", "Specula", "-srcfolder", source, "-format", "UDZO", dmg],
        check=True,
    )
    return dmg


@unittest.skipUnless(sys.platform == "darwin", "install.sh needs macOS tools (hdiutil, plutil, ditto)")
class InstallShTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.shared = tempfile.mkdtemp(prefix="install-sh-shared-")
        cls.good_dmg = make_dmg(cls.shared, "good", {"Specula.app/marker": NEW_MARKER})
        cls.empty_dmg = make_dmg(cls.shared, "empty", {"README": "no app here\n"})

    @classmethod
    def tearDownClass(cls):
        shutil.rmtree(cls.shared, ignore_errors=True)

    def setUp(self):
        self.root = tempfile.mkdtemp(prefix="install-sh-test-")
        self.addCleanup(shutil.rmtree, self.root, ignore_errors=True)
        self.install_dir = os.path.join(self.root, "apps")
        self.tmp_dir = os.path.join(self.root, "tmp")
        os.makedirs(self.install_dir)
        os.makedirs(self.tmp_dir)

    def manifest(self, dmg_url):
        path = os.path.join(self.root, "latest.json")
        write_file(path, json.dumps({"version": "1.2.3", "platforms": {"darwin-aarch64": {"url": dmg_url}}}))
        return "file://" + path

    def run_install(self, manifest_url, path_prefix=None):
        env = dict(os.environ)
        env["SPECULA_INSTALL_DIR"] = self.install_dir
        env["SPECULA_MANIFEST_URL"] = manifest_url
        env["TMPDIR"] = self.tmp_dir
        if path_prefix:
            env["PATH"] = path_prefix + os.pathsep + env["PATH"]
        return subprocess.run(["sh", INSTALL_SH], env=env, capture_output=True, text=True)

    def installed_marker(self):
        return read_file(os.path.join(self.install_dir, "Specula.app", "marker"))

    def assert_failed_cleanly(self, result):
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertTrue(result.stderr.strip(), "an error message is expected on stderr")
        self.assertEqual(os.listdir(self.tmp_dir), [], "temporary files were left behind")

    def put_old_app(self):
        write_file(os.path.join(self.install_dir, "Specula.app", "marker"), OLD_MARKER)

    # Summary: A fresh install copies Specula.app into the install directory and prints the version.
    def test_fresh_install_puts_the_app_in_place(self):
        # Act: Run the installer against a manifest that points at the good dmg.
        result = self.run_install(self.manifest("file://" + self.good_dmg))

        # Assert: It exits 0, names the version, installs the new build and leaves no temporary files.
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("1.2.3", result.stdout)
        self.assertEqual(self.installed_marker(), NEW_MARKER)
        self.assertEqual(os.listdir(self.install_dir), ["Specula.app"])
        self.assertEqual(os.listdir(self.tmp_dir), [])

    # Summary: An existing install is replaced, and the staging and backup directories are removed.
    def test_existing_install_is_replaced_without_leftovers(self):
        # Arrange: Put an old build in the install directory.
        self.put_old_app()

        # Act: Run the installer.
        result = self.run_install(self.manifest("file://" + self.good_dmg))

        # Assert: The app holds the new build and no hidden entries remain.
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.installed_marker(), NEW_MARKER)
        self.assertEqual(os.listdir(self.install_dir), ["Specula.app"])

    # Summary: A dmg that cannot be downloaded stops with exit code 1 and keeps the existing install.
    def test_missing_dmg_keeps_the_existing_install(self):
        # Arrange: Put an old build in place and point the manifest at a dmg that does not exist.
        self.put_old_app()
        missing = os.path.join(self.root, "missing.dmg")

        # Act: Run the installer.
        result = self.run_install(self.manifest("file://" + missing))

        # Assert: It fails cleanly and the old build is untouched.
        self.assert_failed_cleanly(result)
        self.assertEqual(self.installed_marker(), OLD_MARKER)
        self.assertEqual(os.listdir(self.install_dir), ["Specula.app"])

    # Summary: A manifest without the darwin-aarch64 URL stops with exit code 1 and keeps the existing install.
    def test_manifest_without_url_keeps_the_existing_install(self):
        # Arrange: Put an old build in place and write a manifest with no platforms.
        self.put_old_app()
        path = os.path.join(self.root, "latest.json")
        write_file(path, json.dumps({"version": "1.2.3", "platforms": {}}))

        # Act: Run the installer.
        result = self.run_install("file://" + path)

        # Assert: It fails cleanly and the old build is untouched.
        self.assert_failed_cleanly(result)
        self.assertEqual(self.installed_marker(), OLD_MARKER)

    # Summary: A dmg without Specula.app stops with exit code 1, keeps the existing install and detaches the volume.
    def test_dmg_without_the_app_keeps_the_existing_install(self):
        # Arrange: Put an old build in place and point the manifest at the empty dmg.
        self.put_old_app()

        # Act: Run the installer.
        result = self.run_install(self.manifest("file://" + self.empty_dmg))

        # Assert: It fails cleanly, the old build is untouched and nothing stays attached under the test directory.
        self.assert_failed_cleanly(result)
        self.assertEqual(self.installed_marker(), OLD_MARKER)
        self.assertEqual(os.listdir(self.install_dir), ["Specula.app"])
        attached = subprocess.run(["hdiutil", "info"], capture_output=True, text=True).stdout
        self.assertNotIn(self.tmp_dir, attached)

    # Summary: A machine that is not arm64 stops with exit code 1 before anything is installed.
    def test_non_arm64_machine_is_rejected(self):
        # Arrange: Put a fake uname first on PATH that reports x86_64.
        fake_bin = os.path.join(self.root, "bin")
        fake_uname = os.path.join(fake_bin, "uname")
        write_file(fake_uname, '#!/bin/sh\ncase "$1" in -m) echo x86_64 ;; *) echo Darwin ;; esac\n')
        os.chmod(fake_uname, 0o755)

        # Act: Run the installer.
        result = self.run_install(self.manifest("file://" + self.good_dmg), path_prefix=fake_bin)

        # Assert: It fails cleanly and installs nothing.
        self.assert_failed_cleanly(result)
        self.assertIn("arm64", result.stderr)
        self.assertEqual(os.listdir(self.install_dir), [])


if __name__ == "__main__":
    unittest.main()

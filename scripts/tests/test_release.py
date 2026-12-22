import contextlib
import importlib.util
import io
import json
import os
import tempfile
import unittest

import sys

sys.dont_write_bytecode = True

SCRIPT = os.path.join(os.path.dirname(__file__), "..", "release.py")
spec = importlib.util.spec_from_file_location("release", SCRIPT)
assert spec is not None and spec.loader is not None
release_script = importlib.util.module_from_spec(spec)
spec.loader.exec_module(release_script)

# A signature file as minisign writes it: 4 lines, ending in a newline.
MINISIG = (
    "untrusted comment: signature from minisign secret key\n"
    "RUSN1sAwTxERwnRyMqHxHF6UdMZF3Pbxj0C9pGc+wRKYVFOvFGxgbbz5iKeRVKXqXLGdn2rp8usnvYWy385R11k5H2EVL34hYAc=\n"
    "trusted comment: specula 0.1.0 darwin-aarch64\n"
    "L3CVQubYmOKYYVNRaEZsar9rkbVqgBXOKMzfU7JHnXZe0nnWze/QD7rJwOx6VwXIeNySA2bnxRrpUxoeC1+pDw==\n"
)

CARGO_TOML_1_2_3 = '[workspace]\nmembers = ["crates/*"]\n\n[workspace.package]\nversion = "1.2.3"\n'


def write_file(directory, name, content):
    path = os.path.join(directory, name)
    with open(path, "w", encoding="utf-8") as file:
        file.write(content)
    return path


def run_main(argv, cargo_toml_path):
    stderr = io.StringIO()
    with contextlib.redirect_stderr(stderr), contextlib.redirect_stdout(io.StringIO()):
        code = release_script.main(argv, cargo_toml_path)
    return code, stderr.getvalue()


class CheckVersionTest(unittest.TestCase):
    # Summary: A tag equal to v plus the workspace version passes.
    def test_matching_tag_passes(self):
        # Act & Assert: Checking v1.2.3 against 1.2.3 raises nothing.
        release_script.check_version("v1.2.3", "1.2.3")

    # Summary: A tag without the leading v is rejected.
    def test_tag_without_v_is_rejected(self):
        # Act & Assert: Checking 1.2.3 against 1.2.3 raises ReleaseError.
        with self.assertRaises(release_script.ReleaseError):
            release_script.check_version("1.2.3", "1.2.3")

    # Summary: A tag for another version is rejected, and the message names both versions.
    def test_different_version_is_rejected_with_both_values(self):
        # Act: Check v1.2.4 against 1.2.3.
        with self.assertRaises(release_script.ReleaseError) as raised:
            release_script.check_version("v1.2.4", "1.2.3")

        # Assert: The message contains the tag and the workspace version.
        self.assertIn("v1.2.4", str(raised.exception))
        self.assertIn("1.2.3", str(raised.exception))

    # Summary: The check-version command exits 0 for a matching tag and 1 for a mismatch, reading Cargo.toml.
    def test_command_exit_codes_follow_cargo_toml(self):
        with tempfile.TemporaryDirectory() as directory:
            # Arrange: Write a Cargo.toml with version 1.2.3.
            cargo_toml = write_file(directory, "Cargo.toml", CARGO_TOML_1_2_3)

            # Act: Run the command with a matching tag, a different version, and a tag without v.
            matching, _ = run_main(["check-version", "v1.2.3"], cargo_toml)
            different, message = run_main(["check-version", "v1.2.4"], cargo_toml)
            without_v, _ = run_main(["check-version", "1.2.3"], cargo_toml)

            # Assert: Only the matching tag exits 0, and the mismatch message shows both values.
            self.assertEqual((matching, different, without_v), (0, 1, 1))
            self.assertIn("v1.2.4", message)
            self.assertIn("1.2.3", message)

    # Summary: The check-version command accepts the repository's own version.
    def test_command_accepts_the_repository_version(self):
        # Act & Assert: The tag built from the repository's Cargo.toml exits 0.
        version = release_script.bundle.read_version(release_script.CARGO_TOML)
        self.assertEqual(run_main(["check-version", f"v{version}"], release_script.CARGO_TOML)[0], 0)


class NamesTest(unittest.TestCase):
    # Summary: The dmg is named Specula-{version}-aarch64.dmg and its signature adds .minisig.
    def test_dmg_and_signature_names(self):
        # Act & Assert: Version 0.2.0 gives the literal names.
        self.assertEqual(release_script.dmg_name("0.2.0"), "Specula-0.2.0-aarch64.dmg")
        self.assertEqual(
            release_script.signature_path("/out/Specula-0.2.0-aarch64.dmg"),
            "/out/Specula-0.2.0-aarch64.dmg.minisig",
        )

    # Summary: The trusted comment is "specula {version} darwin-aarch64".
    def test_trusted_comment(self):
        # Act & Assert: Version 1.2.3 gives the literal comment.
        self.assertEqual(release_script.trusted_comment("1.2.3"), "specula 1.2.3 darwin-aarch64")

    # Summary: Artifacts go to release-artifacts/ under the target directory, which follows CARGO_TARGET_DIR.
    def test_artifacts_dir_follows_the_target_directory(self):
        # Act & Assert: The directory is under the resolved target.
        target = release_script.bundle.target_dir({"CARGO_TARGET_DIR": "/abs/target"})
        self.assertEqual(release_script.artifacts_dir(target), "/abs/target/release-artifacts")


class ManifestTest(unittest.TestCase):
    # Summary: latest.json for tag v0.2.0 has the literal shape the updater reads, with the whole .minisig as the signature.
    def test_builds_the_expected_manifest(self):
        # Act: Build the manifest for v0.2.0 with a signature text.
        manifest = release_script.build_manifest("v0.2.0", "line1\nline2\n")

        # Assert: Every field equals the literal expected JSON.
        self.assertEqual(
            manifest,
            json.loads(
                """
                {
                  "version": "0.2.0",
                  "notes_url": "https://github.com/flowernotfound/specula/releases/tag/v0.2.0",
                  "platforms": {
                    "darwin-aarch64": {
                      "url": "https://github.com/flowernotfound/specula/releases/download/v0.2.0/Specula-0.2.0-aarch64.dmg",
                      "signature": "line1\\nline2\\n"
                    }
                  }
                }
                """
            ),
        )

    # Summary: A tag without the leading v cannot make a manifest.
    def test_tag_without_v_is_rejected(self):
        # Act & Assert: Building for 0.2.0 raises ReleaseError.
        with self.assertRaises(release_script.ReleaseError):
            release_script.build_manifest("0.2.0", "sig")

    # Summary: The manifest command writes latest.json next to the dmg with the full .minisig text as the signature.
    def test_command_writes_latest_json_next_to_the_dmg(self):
        with tempfile.TemporaryDirectory() as directory:
            # Arrange: Write a dmg placeholder and a .minisig with the real minisign layout.
            dmg = write_file(directory, "Specula-1.2.3-aarch64.dmg", "dmg")
            minisig = write_file(directory, "Specula-1.2.3-aarch64.dmg.minisig", MINISIG)

            # Act: Run the manifest command for v1.2.3.
            code, _ = run_main(["manifest", dmg, minisig, "v1.2.3"], release_script.CARGO_TOML)

            # Assert: latest.json holds the literal expected JSON.
            self.assertEqual(code, 0)
            with open(os.path.join(directory, "latest.json"), encoding="utf-8") as manifest_file:
                written = json.load(manifest_file)
            self.assertEqual(
                written,
                {
                    "version": "1.2.3",
                    "notes_url": "https://github.com/flowernotfound/specula/releases/tag/v1.2.3",
                    "platforms": {
                        "darwin-aarch64": {
                            "url": "https://github.com/flowernotfound/specula/releases/download/v1.2.3/Specula-1.2.3-aarch64.dmg",
                            "signature": MINISIG,
                        }
                    },
                },
            )

    # Summary: A dmg whose name does not match the tag is rejected and no latest.json is written.
    def test_command_rejects_a_dmg_that_does_not_match_the_tag(self):
        with tempfile.TemporaryDirectory() as directory:
            # Arrange: A dmg for 1.2.3 and its signature.
            dmg = write_file(directory, "Specula-1.2.3-aarch64.dmg", "dmg")
            minisig = write_file(directory, "Specula-1.2.3-aarch64.dmg.minisig", MINISIG)

            # Act: Run the manifest command for v1.2.4.
            code, _ = run_main(["manifest", dmg, minisig, "v1.2.4"], release_script.CARGO_TOML)

            # Assert: It exits 1 and the directory has no latest.json.
            self.assertEqual(code, 1)
            self.assertEqual(sorted(os.listdir(directory)), sorted(os.path.basename(path) for path in (dmg, minisig)))


class StageDmgSourceTest(unittest.TestCase):
    # Summary: The dmg source holds the app with its internal symlinks kept and an Applications symlink to /Applications.
    def test_holds_the_app_and_the_applications_symlink(self):
        with tempfile.TemporaryDirectory() as directory:
            # Arrange: A fake app with a file and a relative symlink inside.
            app = os.path.join(directory, "Specula.app")
            os.makedirs(os.path.join(app, "Contents"))
            write_file(app, "Contents/Info.plist", "plist")
            os.symlink("Info.plist", os.path.join(app, "Contents", "link"))
            staging = os.path.join(directory, "staging")
            os.mkdir(staging)

            # Act: Stage the dmg source.
            release_script.stage_dmg_source(app, staging)

            # Assert: Staging has exactly Specula.app and Applications, and the symlinks are intact.
            self.assertEqual(sorted(os.listdir(staging)), ["Applications", "Specula.app"])
            self.assertEqual(os.readlink(os.path.join(staging, "Applications")), "/Applications")
            self.assertEqual(os.readlink(os.path.join(staging, "Specula.app", "Contents", "link")), "Info.plist")


class UsageTest(unittest.TestCase):
    # Summary: An unknown command and a wrong argument count exit 1.
    def test_bad_arguments_exit_with_one(self):
        # Act & Assert: No command, an unknown command and a missing argument all exit 1.
        for argv in ([], ["publish"], ["sign", "only-one"]):
            with self.subTest(argv=argv):
                self.assertEqual(run_main(argv, release_script.CARGO_TOML)[0], 1)


if __name__ == "__main__":
    unittest.main()

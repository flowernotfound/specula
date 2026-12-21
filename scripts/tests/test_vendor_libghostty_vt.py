import contextlib
import hashlib
import importlib.util
import io
import os
import tarfile
import tempfile
import unittest

import sys

sys.dont_write_bytecode = True

SCRIPT = os.path.join(os.path.dirname(__file__), "..", "vendor-libghostty-vt.py")
spec = importlib.util.spec_from_file_location("vendor_libghostty_vt", SCRIPT)
assert spec is not None and spec.loader is not None
vendor_script = importlib.util.module_from_spec(spec)
spec.loader.exec_module(vendor_script)

VERSION = "9.9.9"
BASE_URL = "https://example.invalid/libghostty-vt"
SOURCE_NAME = f"libghostty-vt-{VERSION}"
DEPS_NAME = f"{SOURCE_NAME}-deps"
SOURCE_URL = f"{BASE_URL}/{VERSION}/{SOURCE_NAME}.tar.gz"
DEPS_URL = f"{BASE_URL}/{VERSION}/{DEPS_NAME}.tar.gz"


def make_tarball(directory_name, file_name, content):
    buffer = io.BytesIO()
    with tarfile.open(fileobj=buffer, mode="w:gz") as tar:
        data = content.encode()
        info = tarfile.TarInfo(f"{directory_name}/{file_name}")
        info.size = len(data)
        tar.addfile(info, io.BytesIO(data))
    return buffer.getvalue()


SOURCE_TARBALL = make_tarball(SOURCE_NAME, "build.zig", "source")
DEPS_TARBALL = make_tarball(DEPS_NAME, "dep.txt", "deps")


def sha256(data):
    return hashlib.sha256(data).hexdigest()


class FakeDownloader:
    def __init__(self, bodies):
        self.bodies = bodies
        self.urls = []

    def __call__(self, url, destination):
        self.urls.append(url)
        with open(destination, "wb") as file:
            file.write(self.bodies[url])


class VendorTest(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        silence = contextlib.redirect_stdout(io.StringIO())
        silence.__enter__()
        self.addCleanup(silence.__exit__, None, None, None)
        self.vendor_dir = os.path.join(temp.name, "vendor")
        self.lock_path = os.path.join(temp.name, "libghostty-vt.lock")
        self.write_lock(sha256(SOURCE_TARBALL), sha256(DEPS_TARBALL))
        self.downloader = FakeDownloader({SOURCE_URL: SOURCE_TARBALL, DEPS_URL: DEPS_TARBALL})

    def write_lock(self, source_sha256, deps_sha256):
        with open(self.lock_path, "w", encoding="utf-8") as lock:
            lock.write(f'version = "{VERSION}"\n')
            lock.write(f'source_sha256 = "{source_sha256}"\n')
            lock.write(f'deps_sha256 = "{deps_sha256}"\n')

    def run_vendor(self):
        return vendor_script.vendor(self.lock_path, self.vendor_dir, BASE_URL, self.downloader)

    def read(self, *parts):
        with open(os.path.join(self.vendor_dir, *parts), encoding="utf-8") as file:
            return file.read()

    # Summary: On the first run, it downloads the two tarballs from the URLs for the locked version, extracts them and writes the completion marker.
    def test_first_run_downloads_and_extracts(self):
        # Act: Call vendor on an empty vendor directory.
        downloaded = self.run_vendor()

        # Assert: Each of the two URLs is fetched once, and only the two directories and the marker remain.
        self.assertTrue(downloaded)
        self.assertEqual(self.downloader.urls, [SOURCE_URL, DEPS_URL])
        self.assertEqual(self.read(SOURCE_NAME, "build.zig"), "source")
        self.assertEqual(self.read(DEPS_NAME, "dep.txt"), "deps")
        self.assertEqual(sorted(os.listdir(self.vendor_dir)), sorted([DEPS_NAME, SOURCE_NAME, f"{SOURCE_NAME}.ok"]))

    # Summary: When already vendored, the second run does not download.
    def test_second_run_does_not_download(self):
        # Arrange: Complete the first run.
        self.run_vendor()
        calls_after_first = len(self.downloader.urls)

        # Act: Call vendor again.
        downloaded = self.run_vendor()

        # Assert: The number of download calls does not grow, and vendor returns False.
        self.assertEqual(calls_after_first, 2)
        self.assertEqual(len(self.downloader.urls), 2)
        self.assertFalse(downloaded)

    # Summary: Without the completion marker, the extraction is treated as interrupted and everything is fetched again.
    def test_missing_marker_downloads_again(self):
        # Arrange: Complete a run, then corrupt the marker and the contents of one directory.
        self.run_vendor()
        os.remove(os.path.join(self.vendor_dir, f"{SOURCE_NAME}.ok"))
        os.remove(os.path.join(self.vendor_dir, DEPS_NAME, "dep.txt"))

        # Act: Call vendor again.
        downloaded = self.run_vendor()

        # Assert: Both are fetched again, the corrupted contents are restored and the marker is written.
        self.assertTrue(downloaded)
        self.assertEqual(len(self.downloader.urls), 4)
        self.assertEqual(self.read(DEPS_NAME, "dep.txt"), "deps")
        self.assertTrue(os.path.isfile(os.path.join(self.vendor_dir, f"{SOURCE_NAME}.ok")))

    # Summary: If the marker's sha256 differs from the lock, it is not treated as vendored and everything is fetched again.
    def test_marker_with_other_sha256_downloads_again(self):
        # Arrange: Complete a run, then rewrite the lock with the sha256 of a source tarball with different contents.
        self.run_vendor()
        new_source = make_tarball(SOURCE_NAME, "build.zig", "source v2")
        self.downloader.bodies[SOURCE_URL] = new_source
        self.write_lock(sha256(new_source), sha256(DEPS_TARBALL))

        # Act: Call vendor again.
        downloaded = self.run_vendor()

        # Assert: The contents are fetched again and are new, and the marker has the new sha256.
        self.assertTrue(downloaded)
        self.assertEqual(len(self.downloader.urls), 4)
        self.assertEqual(self.read(SOURCE_NAME, "build.zig"), "source v2")
        self.assertEqual(self.read(f"{SOURCE_NAME}.ok"), f"{sha256(new_source)}\n{sha256(DEPS_TARBALL)}\n")

    # Summary: A tarball whose sha256 differs from the lock fails with the tarball, the expected value and the actual value, and leaves nothing in vendor.
    def test_checksum_mismatch_fails_and_leaves_nothing(self):
        wrong = "0" * 64
        cases = [
            ("source", wrong, sha256(DEPS_TARBALL), SOURCE_URL, sha256(SOURCE_TARBALL)),
            ("deps", sha256(SOURCE_TARBALL), wrong, DEPS_URL, sha256(DEPS_TARBALL)),
        ]
        for name, source_sha256, deps_sha256, bad_url, actual in cases:
            with self.subTest(name=name):
                # Arrange: Write a lock in which only one sha256 is wrong.
                self.write_lock(source_sha256, deps_sha256)
                self.downloader.urls.clear()

                # Act: Call vendor.
                with self.assertRaises(vendor_script.VendorError) as raised:
                    self.run_vendor()

                # Assert: The message has the URL, the expected value and the actual value, and vendor stays empty.
                message = str(raised.exception)
                self.assertIn(bad_url, message)
                self.assertIn(wrong, message)
                self.assertIn(actual, message)
                self.assertEqual(os.listdir(self.vendor_dir), [])

    # Summary: Even if verification fails, previously vendored contents are kept.
    def test_failure_keeps_previous_vendor(self):
        # Arrange: Complete a run, then delete the marker and use a lock with a different sha256.
        self.run_vendor()
        os.remove(os.path.join(self.vendor_dir, f"{SOURCE_NAME}.ok"))
        self.write_lock("0" * 64, sha256(DEPS_TARBALL))

        # Act: Call vendor.
        with self.assertRaises(vendor_script.VendorError):
            self.run_vendor()

        # Assert: The two earlier directories remain and the marker is not written.
        self.assertEqual(sorted(os.listdir(self.vendor_dir)), sorted([DEPS_NAME, SOURCE_NAME]))
        self.assertEqual(self.read(SOURCE_NAME, "build.zig"), "source")

    # Summary: When already vendored, main prints that it does not download and exits with 0.
    def test_main_reports_when_nothing_to_download(self):
        # Arrange: Complete a run, then replace vendor with a version that passes the lock, vendor_dir and downloader.
        self.run_vendor()
        original = vendor_script.vendor
        vendor_script.vendor = lambda: original(self.lock_path, self.vendor_dir, BASE_URL, self.downloader)
        self.addCleanup(setattr, vendor_script, "vendor", original)

        # Act: Call main.
        output = io.StringIO()
        with contextlib.redirect_stdout(output):
            status = vendor_script.main()

        # Assert: It exits with 0, reports that nothing is downloaded, and the number of calls does not grow.
        self.assertEqual(status, 0)
        self.assertIn("Nothing to download", output.getvalue())
        self.assertEqual(len(self.downloader.urls), 2)


class ReadLockTest(unittest.TestCase):
    # Summary: The bundled lock has a version and two sha256 values.
    def test_repository_lock_has_pinned_values(self):
        # Act: Read the repository's lock.
        lock = vendor_script.read_lock(vendor_script.LOCK_PATH)

        # Assert: The version is digits and dots, and each sha256 is 64 hex digits.
        self.assertRegex(lock["version"], r"^\d+\.\d+\.\d+$")
        self.assertRegex(lock["source_sha256"], r"^[0-9a-f]{64}$")
        self.assertRegex(lock["deps_sha256"], r"^[0-9a-f]{64}$")

    # Summary: A lock with missing keys fails and names the missing keys.
    def test_missing_key_fails(self):
        with tempfile.TemporaryDirectory() as temp:
            # Arrange: Write a lock with only version.
            path = os.path.join(temp, "libghostty-vt.lock")
            with open(path, "w", encoding="utf-8") as lock:
                lock.write('version = "1.0.0"\n')

            # Act & Assert: It fails naming source_sha256 and deps_sha256.
            with self.assertRaises(vendor_script.VendorError) as raised:
                vendor_script.read_lock(path)
            self.assertIn("source_sha256, deps_sha256", str(raised.exception))


if __name__ == "__main__":
    unittest.main()

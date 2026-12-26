import contextlib
import hashlib
import http.server
import importlib.util
import io
import os
import pathlib
import sys
import tarfile
import tempfile
import threading
import unittest
import unittest.mock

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
NOT_FOUND_BODY = b"no such file"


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
        self.temp_dir = temp.name
        self.vendor_dir = os.path.join(temp.name, "vendor")
        self.cache_dir = os.path.join(temp.name, "cache", "specula-vendor")
        self.lock_path = os.path.join(temp.name, "libghostty-vt.lock")
        self.write_lock(sha256(SOURCE_TARBALL), sha256(DEPS_TARBALL))
        self.downloader = FakeDownloader({SOURCE_URL: SOURCE_TARBALL, DEPS_URL: DEPS_TARBALL})

    def write_lock(self, source_sha256, deps_sha256):
        with open(self.lock_path, "w", encoding="utf-8") as lock:
            lock.write(f'version = "{VERSION}"\n')
            lock.write(f'source_sha256 = "{source_sha256}"\n')
            lock.write(f'deps_sha256 = "{deps_sha256}"\n')

    def run_vendor(self, fetch=None):
        return vendor_script.vendor(
            self.lock_path, self.vendor_dir, BASE_URL, fetch or self.downloader, cache_dir=self.cache_dir
        )

    def cache_path(self, data):
        return os.path.join(self.cache_dir, f"{sha256(data)}.tar.gz")

    def write_cache(self, data, content):
        os.makedirs(self.cache_dir, exist_ok=True)
        with open(self.cache_path(data), "wb") as file:
            file.write(content)

    def read_cache(self, data):
        with open(self.cache_path(data), "rb") as file:
            return file.read()

    def clear_cache(self):
        for name in os.listdir(self.cache_dir):
            os.remove(os.path.join(self.cache_dir, name))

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
        # Arrange: Complete the first run, then empty the cache.
        self.run_vendor()
        self.clear_cache()
        calls_after_first = len(self.downloader.urls)

        # Act: Call vendor again.
        downloaded = self.run_vendor()

        # Assert: The number of download calls does not grow, and vendor returns False.
        self.assertEqual(calls_after_first, 2)
        self.assertEqual(len(self.downloader.urls), 2)
        self.assertFalse(downloaded)

    # Summary: Without the completion marker, the extraction is treated as interrupted and everything is extracted again.
    def test_missing_marker_extracts_again(self):
        # Arrange: Complete a run, then remove the marker and corrupt the contents of both directories.
        self.run_vendor()
        os.remove(os.path.join(self.vendor_dir, f"{SOURCE_NAME}.ok"))
        os.remove(os.path.join(self.vendor_dir, DEPS_NAME, "dep.txt"))
        pathlib.Path(self.vendor_dir, SOURCE_NAME, "build.zig").write_text("corrupted", encoding="utf-8")

        # Act: Call vendor again.
        downloaded = self.run_vendor()

        # Assert: The contents are restored from the cache, the download count does not grow and the marker is written.
        self.assertTrue(downloaded)
        self.assertEqual(len(self.downloader.urls), 2)
        self.assertEqual(self.read(SOURCE_NAME, "build.zig"), "source")
        self.assertEqual(self.read(DEPS_NAME, "dep.txt"), "deps")
        self.assertTrue(os.path.isfile(os.path.join(self.vendor_dir, f"{SOURCE_NAME}.ok")))

    # Summary: If the marker's sha256 differs from the lock, it is not treated as vendored and the changed tarball is fetched.
    def test_marker_with_other_sha256_downloads_again(self):
        # Arrange: Complete a run, then rewrite the lock with the sha256 of a source tarball with different contents.
        self.run_vendor()
        new_source = make_tarball(SOURCE_NAME, "build.zig", "source v2")
        self.downloader.bodies[SOURCE_URL] = new_source
        self.write_lock(sha256(new_source), sha256(DEPS_TARBALL))

        # Act: Call vendor again.
        downloaded = self.run_vendor()

        # Assert: Only the source is fetched again, its contents are new, and the marker has the new sha256.
        self.assertTrue(downloaded)
        self.assertEqual(self.downloader.urls, [SOURCE_URL, DEPS_URL, SOURCE_URL])
        self.assertEqual(self.read(SOURCE_NAME, "build.zig"), "source v2")
        self.assertEqual(self.read(f"{SOURCE_NAME}.ok"), f"{sha256(new_source)}\n{sha256(DEPS_TARBALL)}\n")

    # Summary: A tarball whose sha256 differs from the lock fails with the tarball, the expected value and the actual value, and leaves nothing in vendor.
    def test_checksum_mismatch_fails_and_leaves_nothing(self):
        wrong = "0" * 64
        cases = [
            (SOURCE_NAME, wrong, sha256(DEPS_TARBALL), SOURCE_URL, sha256(SOURCE_TARBALL)),
            (DEPS_NAME, sha256(SOURCE_TARBALL), wrong, DEPS_URL, sha256(DEPS_TARBALL)),
        ]
        for name, source_sha256, deps_sha256, bad_url, actual in cases:
            with self.subTest(name=name):
                # Arrange: Write a lock in which only one sha256 is wrong.
                self.write_lock(source_sha256, deps_sha256)
                self.downloader.urls.clear()

                # Act: Call vendor.
                with self.assertRaises(vendor_script.VendorError) as raised:
                    self.run_vendor()

                # Assert: The message names the tarball, the URL and both values, and vendor stays empty.
                message = str(raised.exception)
                self.assertIn(f"of the {name} tarball", message)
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
        # Arrange: Complete a run, then replace vendor with one that records cache_dir and uses the temporary paths.
        self.run_vendor()
        original = vendor_script.vendor
        cache_dirs = []

        def vendor_in_temp(cache_dir):
            cache_dirs.append(cache_dir)
            return original(self.lock_path, self.vendor_dir, BASE_URL, self.downloader, cache_dir=self.cache_dir)

        vendor_script.vendor = vendor_in_temp
        self.addCleanup(setattr, vendor_script, "vendor", original)

        # Act: Call main.
        output = io.StringIO()
        with contextlib.redirect_stdout(output):
            status = vendor_script.main()

        # Assert: main passes the default cache directory, exits with 0 and reports that nothing is downloaded.
        self.assertEqual(cache_dirs, [vendor_script.default_cache_dir()])
        self.assertEqual(status, 0)
        self.assertIn("Nothing to download", output.getvalue())
        self.assertEqual(len(self.downloader.urls), 2)

    # Summary: A tarball missing from the cache is downloaded and stored in the cache under its sha256.
    def test_download_is_stored_in_cache(self):
        # Act: Call vendor with a cache directory that does not exist yet.
        self.run_vendor()

        # Assert: Both are downloaded once, and the cache holds only the two tarballs.
        self.assertEqual(self.downloader.urls, [SOURCE_URL, DEPS_URL])
        self.assertEqual(
            sorted(os.listdir(self.cache_dir)),
            sorted([f"{sha256(SOURCE_TARBALL)}.tar.gz", f"{sha256(DEPS_TARBALL)}.tar.gz"]),
        )
        self.assertEqual(self.read_cache(SOURCE_TARBALL), SOURCE_TARBALL)
        self.assertEqual(self.read_cache(DEPS_TARBALL), DEPS_TARBALL)
        self.assertEqual(self.read(SOURCE_NAME, "build.zig"), "source")

    # Summary: Tarballs in the cache are extracted without downloading.
    def test_cached_tarballs_are_not_downloaded(self):
        # Arrange: Put both tarballs in the cache and prepare a downloader that fails when called.
        self.write_cache(SOURCE_TARBALL, SOURCE_TARBALL)
        self.write_cache(DEPS_TARBALL, DEPS_TARBALL)

        def refuse(url, destination):
            self.fail(f"downloaded {url}")

        # Act: Call vendor.
        output = io.StringIO()
        with contextlib.redirect_stdout(output):
            self.run_vendor(refuse)

        # Assert: Both are extracted, and the output names the cached files.
        self.assertEqual(self.read(SOURCE_NAME, "build.zig"), "source")
        self.assertEqual(self.read(DEPS_NAME, "dep.txt"), "deps")
        self.assertIn(f"Using cached: {self.cache_path(SOURCE_TARBALL)}", output.getvalue())
        self.assertIn(f"Using cached: {self.cache_path(DEPS_TARBALL)}", output.getvalue())
        self.assertNotIn("Downloading", output.getvalue())

    # Summary: A cached file whose sha256 differs from its name is downloaded again and replaced.
    def test_broken_cache_is_downloaded_again(self):
        # Arrange: Put other contents under the source name and the right tarball under the deps name.
        self.write_cache(SOURCE_TARBALL, b"broken")
        self.write_cache(DEPS_TARBALL, DEPS_TARBALL)

        # Act: Call vendor.
        self.run_vendor()

        # Assert: Only the source is downloaded, and the cache and vendor have the right contents.
        self.assertEqual(self.downloader.urls, [SOURCE_URL])
        self.assertEqual(self.read_cache(SOURCE_TARBALL), SOURCE_TARBALL)
        self.assertEqual(self.read(SOURCE_NAME, "build.zig"), "source")

    # Summary: A cache file replaced with the right tarball while it is being checked is not removed.
    def test_cache_file_replaced_during_check_is_kept(self):
        # Arrange: Cache a broken source tarball, replace it right after it is hashed, and make downloads fail.
        self.write_cache(SOURCE_TARBALL, b"broken")
        original = vendor_script.sha256_of

        def hash_then_replace(path):
            digest = original(path)
            if path == self.cache_path(SOURCE_TARBALL):
                self.write_cache(SOURCE_TARBALL, SOURCE_TARBALL)
            return digest

        def fail(url, destination):
            raise vendor_script.VendorError("offline")

        # Act: Call vendor.
        with unittest.mock.patch.object(vendor_script, "sha256_of", hash_then_replace):
            with self.assertRaises(vendor_script.VendorError):
                self.run_vendor(fail)

        # Assert: The replaced file is still in the cache.
        self.assertEqual(self.read_cache(SOURCE_TARBALL), SOURCE_TARBALL)

    # Summary: A download whose sha256 differs from the lock is not stored in the cache.
    def test_checksum_mismatch_is_not_cached(self):
        # Arrange: Make the downloader return other contents for the source.
        self.downloader.bodies[SOURCE_URL] = b"tampered"

        # Act: Call vendor.
        with self.assertRaises(vendor_script.VendorError):
            self.run_vendor()

        # Assert: The cache is empty.
        self.assertEqual(os.listdir(self.cache_dir), [])

    # Summary: A failed download leaves nothing in the cache.
    def test_failed_download_leaves_no_cache_file(self):
        # Arrange: Prepare a downloader that writes a part of the file and fails.
        def fail_halfway(url, destination):
            with open(destination, "wb") as file:
                file.write(b"part")
            raise vendor_script.VendorError("interrupted")

        # Act: Call vendor.
        with self.assertRaises(vendor_script.VendorError):
            self.run_vendor(fail_halfway)

        # Assert: The cache is empty.
        self.assertEqual(os.listdir(self.cache_dir), [])

    # Summary: With a cache directory that cannot store the tarballs, it warns and vendors without the cache.
    def test_unwritable_cache_is_skipped(self):
        # Arrange: Make cache paths that cannot store the tarballs.
        read_only = os.path.join(self.temp_dir, "read-only")
        os.mkdir(read_only, 0o500)
        self.addCleanup(os.chmod, read_only, 0o700)
        regular_file = os.path.join(self.temp_dir, "regular-file")
        pathlib.Path(regular_file).touch()
        broken = os.path.join(self.temp_dir, "broken")
        os.mkdir(broken)
        pathlib.Path(broken, f"{sha256(SOURCE_TARBALL)}.tar.gz").write_bytes(b"broken")
        os.chmod(broken, 0o500)
        self.addCleanup(os.chmod, broken, 0o700)
        occupied = os.path.join(self.temp_dir, "occupied")
        for data in (SOURCE_TARBALL, DEPS_TARBALL):
            os.makedirs(os.path.join(occupied, f"{sha256(data)}.tar.gz"))
        cases = [
            ("read-only directory", read_only),
            ("cannot be created", os.path.join(regular_file, "specula-vendor")),
            ("read-only directory with a broken file", broken),
            ("directories at the tarball names", occupied),
        ]
        for name, cache_dir in cases:
            with self.subTest(name=name):
                # Arrange: Point the cache at the case's path and use an empty vendor directory.
                self.cache_dir = cache_dir
                self.vendor_dir = os.path.join(self.temp_dir, f"vendor {name}")
                self.downloader.urls.clear()

                # Act: Call vendor.
                errors = io.StringIO()
                with contextlib.redirect_stderr(errors):
                    self.run_vendor()

                # Assert: It warns with the cache path, and both are downloaded and extracted.
                self.assertIn("Warning", errors.getvalue())
                self.assertIn(cache_dir, errors.getvalue())
                self.assertEqual(self.downloader.urls, [SOURCE_URL, DEPS_URL])
                self.assertEqual(self.read(SOURCE_NAME, "build.zig"), "source")
                self.assertEqual(self.read(DEPS_NAME, "dep.txt"), "deps")


class NotFoundHandler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(404)
        self.send_header("Content-Length", str(len(NOT_FOUND_BODY)))
        self.end_headers()
        self.wfile.write(NOT_FOUND_BODY)

    def log_message(self, format, *args):
        pass


class RedirectHandler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path == "/moved.tar.gz":
            self.send_response(302)
            self.send_header("Location", "/target.tar.gz")
            self.send_header("Content-Length", "0")
            self.end_headers()
            return
        self.send_response(200)
        self.send_header("Content-Length", str(len(SOURCE_TARBALL)))
        self.end_headers()
        self.wfile.write(SOURCE_TARBALL)

    def log_message(self, format, *args):
        pass


class DownloadTest(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.temp_dir = temp.name
        self.destination = os.path.join(temp.name, "downloaded")
        # curl reads the first config file found under CURL_HOME, XDG_CONFIG_HOME, HOME and the account's home directory.
        # curl sends requests to the proxy that the proxy variables name, except for hosts in no_proxy.
        pathlib.Path(temp.name, ".curlrc").touch()
        environment = unittest.mock.patch.dict(
            os.environ,
            {"CURL_HOME": temp.name, "XDG_CONFIG_HOME": temp.name, "HOME": temp.name, "no_proxy": "*"},
        )
        environment.start()
        self.addCleanup(environment.stop)

    def file_url(self, name):
        return pathlib.Path(self.temp_dir, name).as_uri()

    def start_server(self, handler):
        """Returns the base URL of a local server that runs until the test ends."""
        server = http.server.HTTPServer(("127.0.0.1", 0), handler)
        self.addCleanup(server.server_close)
        thread = threading.Thread(target=server.serve_forever)
        thread.start()
        self.addCleanup(thread.join)
        self.addCleanup(server.shutdown)
        return f"http://127.0.0.1:{server.server_port}"

    # Summary: It copies the contents of the URL to the destination with curl.
    def test_downloads_url_to_destination(self):
        # Arrange: Write a source file.
        pathlib.Path(self.temp_dir, "source").write_bytes(b"contents")

        # Act: Download its file URL.
        vendor_script.download(self.file_url("source"), self.destination)

        # Assert: The destination has the contents.
        self.assertEqual(pathlib.Path(self.destination).read_bytes(), b"contents")

    # Summary: A URL that curl cannot read fails with the URL, curl's message and a hint about the network.
    def test_missing_file_fails(self):
        url = self.file_url("missing")

        # Act: Download a file URL that does not exist.
        with self.assertRaises(vendor_script.VendorError) as raised:
            vendor_script.download(url, self.destination)

        # Assert: The message has the URL, curl's error number and the hint.
        message = str(raised.exception)
        self.assertIn(url, message)
        self.assertIn("curl: (37)", message)
        self.assertIn("Check the network", message)

    # Summary: An HTTP error status fails the download.
    def test_http_error_fails(self):
        # Arrange: Start a local server that answers every request with 404.
        url = f"{self.start_server(NotFoundHandler)}/missing.tar.gz"

        # Act: Download from the server.
        with self.assertRaises(vendor_script.VendorError) as raised:
            vendor_script.download(url, self.destination)

        # Assert: The message has the URL and the status, and the error body is not saved.
        self.assertIn(url, str(raised.exception))
        self.assertIn("404", str(raised.exception))
        self.assertFalse(os.path.exists(self.destination))

    # Summary: A redirect is followed and the contents of its target are saved.
    def test_redirect_is_followed(self):
        # Arrange: Start a local server that redirects one path to another.
        url = f"{self.start_server(RedirectHandler)}/moved.tar.gz"

        # Act: Download the redirected path.
        vendor_script.download(url, self.destination)

        # Assert: The destination has the contents of the target.
        self.assertEqual(pathlib.Path(self.destination).read_bytes(), SOURCE_TARBALL)

    # Summary: Without curl, a readable URL is not downloaded in another way, and it fails and asks to install curl.
    def test_missing_curl_fails(self):
        # Arrange: Write a source file and set PATH to a directory without curl.
        pathlib.Path(self.temp_dir, "source").write_bytes(b"contents")
        with unittest.mock.patch.dict(os.environ, {"PATH": self.temp_dir}):
            # Act: Download its file URL.
            with self.assertRaises(vendor_script.VendorError) as raised:
                vendor_script.download(self.file_url("source"), self.destination)

        # Assert: The message says curl was not found and asks to install it, and nothing is written.
        self.assertIn("curl was not found", str(raised.exception))
        self.assertIn("Install curl", str(raised.exception))
        self.assertFalse(os.path.exists(self.destination))


class DefaultCacheDirTest(unittest.TestCase):
    # Summary: The default cache directory follows the cache location of each OS.
    def test_follows_os_convention(self):
        home = os.path.expanduser("~")
        cases = [
            ("macOS", "darwin", {"XDG_CACHE_HOME": "/xdg"}, f"{home}/Library/Caches/specula-vendor"),
            ("XDG_CACHE_HOME", "linux", {"XDG_CACHE_HOME": "/xdg"}, "/xdg/specula-vendor"),
            ("no XDG_CACHE_HOME", "linux", {}, f"{home}/.cache/specula-vendor"),
            ("empty XDG_CACHE_HOME", "linux", {"XDG_CACHE_HOME": ""}, f"{home}/.cache/specula-vendor"),
        ]
        for name, platform, environ, expected in cases:
            with self.subTest(name=name):
                # Act: Compute the directory.
                cache_dir = vendor_script.default_cache_dir(platform, environ)

                # Assert: It is the expected path.
                self.assertEqual(cache_dir, expected)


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

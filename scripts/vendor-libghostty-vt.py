#!/usr/bin/env python3
"""Downloads the libghostty-vt release tarballs with curl, verifies their sha256 and extracts them into vendor/.

The verified tarballs are kept in a cache directory of the machine and reused by other checkouts.
"""

import hashlib
import os
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile

sys.dont_write_bytecode = True

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), ".."))
LOCK_PATH = os.path.join(ROOT, "crates", "ghostty-vt-sys", "libghostty-vt.lock")
VENDOR_DIR = os.path.join(ROOT, "vendor")
BASE_URL = "https://release.files.ghostty.org/libghostty-vt"
LOCK_LINE = re.compile(r'^(\w+)\s*=\s*"([^"]*)"\s*$')
LOCK_KEYS = ("version", "source_sha256", "deps_sha256")
CHUNK_SIZE = 1 << 20
USER_AGENT = "vendor-libghostty-vt"


class VendorError(Exception):
    pass


def read_lock(lock_path):
    values = {}
    with open(lock_path, encoding="utf-8") as lock_file:
        for line in lock_file:
            if not line.strip():
                continue
            matched = LOCK_LINE.match(line)
            if matched is None:
                raise VendorError(
                    f"Cannot parse a line in {lock_path}: {line.strip()!r}. Rewrite it as `key = \"value\"`."
                )
            values[matched.group(1)] = matched.group(2)
    missing = [key for key in LOCK_KEYS if key not in values]
    if missing:
        raise VendorError(f"{lock_path} is missing {', '.join(missing)}. Add `key = \"value\"` lines.")
    return values


def default_cache_dir(platform=sys.platform, environ=os.environ):
    if platform == "darwin":
        base = os.path.expanduser("~/Library/Caches")
    else:
        base = environ.get("XDG_CACHE_HOME") or os.path.expanduser("~/.cache")
    return os.path.join(base, "specula-vendor")


def download(url, destination):
    # curl verifies certificates against the trust settings of the OS, including a CA added by an HTTPS proxy.
    command = [
        "curl",
        "--fail",
        "--silent",
        "--show-error",
        "--location",
        "--retry",
        "2",
        "--connect-timeout",
        "30",
        "--max-time",
        "600",
        "--user-agent",
        USER_AGENT,
        "--output",
        destination,
        url,
    ]
    try:
        result = subprocess.run(command, stderr=subprocess.PIPE, text=True, errors="replace")
    except FileNotFoundError as error:
        raise VendorError(f"Could not download {url} because curl was not found. Install curl and run again.") from error
    if result.returncode != 0:
        raise VendorError(
            f"Could not download {url} ({result.stderr.strip()}). Check the network and run again."
        )


def sha256_of(path):
    digest = hashlib.sha256()
    with open(path, "rb") as file:
        for chunk in iter(lambda: file.read(CHUNK_SIZE), b""):
            digest.update(chunk)
    return digest.hexdigest()


def remove(path):
    if os.path.isdir(path) and not os.path.islink(path):
        shutil.rmtree(path)
    elif os.path.lexists(path):
        os.remove(path)


def warn_cache(path, error):
    print(f"Warning: cannot use the cache at {path} ({error}). Continuing without it.", file=sys.stderr)


def is_cached(path, expected):
    """Returns True if path holds the expected contents. Removes a file with other contents."""
    if not os.path.isfile(path):
        return False
    try:
        if sha256_of(path) == expected:
            return True
        os.remove(path)
    except OSError as error:
        warn_cache(path, error)
    return False


def create_cache_temp(cache_dir):
    """Returns the path of a new empty file in cache_dir, or None if cache_dir cannot be written."""
    try:
        os.makedirs(cache_dir, exist_ok=True)
        handle, path = tempfile.mkstemp(prefix=".tmp-", suffix=".tar.gz", dir=cache_dir)
    except OSError as error:
        warn_cache(cache_dir, error)
        return None
    os.close(handle)
    return path


def download_and_verify(name, url, expected, archive, fetch):
    print(f"Downloading: {url}")
    fetch(url, archive)
    actual = sha256_of(archive)
    if actual != expected:
        raise VendorError(
            f"The sha256 of the {name} tarball does not match the lock.\n"
            f"  URL: {url}\n  Expected: {expected}\n  Actual: {actual}\n"
            "Check the lock values and the URL. When bumping the version, copy the values from the official SHA256SUMS into the lock."
        )


def fetch_and_verify(name, url, expected, work_dir, fetch, cache_dir):
    """Returns the path of a tarball with the expected sha256, in cache_dir if it can be used and in work_dir if not."""
    cached = None if cache_dir is None else os.path.join(cache_dir, f"{expected}.tar.gz")
    if cached is not None and is_cached(cached, expected):
        print(f"Using cached: {cached}")
        return cached

    archive = os.path.join(work_dir, f"{name}.tar.gz")
    temp = None if cache_dir is None else create_cache_temp(cache_dir)
    if temp is None:
        download_and_verify(name, url, expected, archive, fetch)
        return archive
    try:
        download_and_verify(name, url, expected, temp, fetch)
        try:
            os.replace(temp, cached)
        except OSError as error:
            warn_cache(cached, error)
            shutil.move(temp, archive)
            return archive
        return cached
    finally:
        remove(temp)


def extract(archive, directory_name, work_dir):
    extract_dir = os.path.join(work_dir, f"extract-{directory_name}")
    os.mkdir(extract_dir)
    with tarfile.open(archive) as tar:
        tar.extractall(extract_dir, filter="data")
    extracted = os.path.join(extract_dir, directory_name)
    if not os.path.isdir(extracted):
        raise VendorError(
            f"The tarball has no {directory_name}/. Check that the locked version matches the tarball contents."
        )
    return extracted


def marker_content(marker):
    try:
        with open(marker, encoding="utf-8") as marker_file:
            return marker_file.read()
    except OSError:
        return None


def vendor(lock_path=LOCK_PATH, vendor_dir=VENDOR_DIR, base_url=BASE_URL, fetch=download, cache_dir=None):
    """Returns True after vendoring, or False if it was already done and nothing was changed.

    Tarballs are not cached when cache_dir is None.
    """
    lock = read_lock(lock_path)
    version = lock["version"]
    source_name = f"libghostty-vt-{version}"
    deps_name = f"{source_name}-deps"
    targets = {
        source_name: os.path.join(vendor_dir, source_name),
        deps_name: os.path.join(vendor_dir, deps_name),
    }
    marker = os.path.join(vendor_dir, f"{source_name}.ok")
    expected_marker = f"{lock['source_sha256']}\n{lock['deps_sha256']}\n"
    if marker_content(marker) == expected_marker and all(os.path.isdir(path) for path in targets.values()):
        return False

    os.makedirs(vendor_dir, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix=".tmp-", dir=vendor_dir) as work_dir:
        archives = {
            name: fetch_and_verify(
                name, f"{base_url}/{version}/{name}.tar.gz", lock[key], work_dir, fetch, cache_dir
            )
            for name, key in ((source_name, "source_sha256"), (deps_name, "deps_sha256"))
        }
        extracted = {name: extract(archive, name, work_dir) for name, archive in archives.items()}
        remove(marker)
        for name, path in extracted.items():
            remove(targets[name])
            os.replace(path, targets[name])
        with open(marker, "w", encoding="utf-8") as marker_file:
            marker_file.write(expected_marker)
    return True


def main():
    try:
        vendored = vendor(cache_dir=default_cache_dir())
    except VendorError as error:
        print(f"Error: {error}", file=sys.stderr)
        return 1
    if vendored:
        print(f"Done: extracted into {VENDOR_DIR}.")
    else:
        print("Nothing to download: already vendored.")
    return 0


if __name__ == "__main__":
    sys.exit(main())

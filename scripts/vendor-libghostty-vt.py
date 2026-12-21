#!/usr/bin/env python3
"""Downloads the libghostty-vt release tarballs, verifies their sha256 and extracts them into vendor/."""

import hashlib
import os
import re
import shutil
import sys
import tarfile
import tempfile
import urllib.request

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


def download(url, destination):
    try:
        request = urllib.request.Request(url, headers={"User-Agent": USER_AGENT})
        with urllib.request.urlopen(request, timeout=60) as response, open(destination, "wb") as out:
            shutil.copyfileobj(response, out, CHUNK_SIZE)
    except OSError as error:
        raise VendorError(
            f"Could not download {url} ({error}). Check the network and run again."
        ) from error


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


def fetch_and_verify(name, url, expected, work_dir, fetch):
    archive = os.path.join(work_dir, f"{name}.tar.gz")
    print(f"Downloading: {url}")
    fetch(url, archive)
    actual = sha256_of(archive)
    if actual != expected:
        raise VendorError(
            f"The sha256 of the {name} tarball does not match the lock.\n"
            f"  URL: {url}\n  Expected: {expected}\n  Actual: {actual}\n"
            "Check the lock values and the URL. When bumping the version, copy the values from the official SHA256SUMS into the lock."
        )
    return archive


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


def vendor(lock_path=LOCK_PATH, vendor_dir=VENDOR_DIR, base_url=BASE_URL, fetch=download):
    """Returns True after vendoring, or False if it was already done and nothing was changed."""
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
            source_name: fetch_and_verify(
                source_name, f"{base_url}/{version}/{source_name}.tar.gz", lock["source_sha256"], work_dir, fetch
            ),
            deps_name: fetch_and_verify(
                deps_name, f"{base_url}/{version}/{deps_name}.tar.gz", lock["deps_sha256"], work_dir, fetch
            ),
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
        downloaded = vendor()
    except VendorError as error:
        print(f"Error: {error}", file=sys.stderr)
        return 1
    if downloaded:
        print(f"Done: extracted into {VENDOR_DIR}.")
    else:
        print("Nothing to download: already vendored.")
    return 0


if __name__ == "__main__":
    sys.exit(main())

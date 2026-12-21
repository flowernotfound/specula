#!/usr/bin/env python3
"""Builds Specula in release mode and bundles it into Specula.app with an icon and an ad-hoc signature."""

import os
import plistlib
import shutil
import subprocess
import sys
import tempfile
import tomllib

sys.dont_write_bytecode = True

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), ".."))
ICON_SOURCE = os.path.join(ROOT, "crates", "app", "assets", "icon.png")
DISPLAY_NAME = "Specula"
EXECUTABLE_NAME = "specula"
BUNDLE_IDENTIFIER = "io.github.flowernotfound.specula"
MIN_SYSTEM_VERSION = "11.0"
ICONSET_BASE_SIZES = (16, 32, 128, 256, 512)
LICENSES = (
    ("JetBrainsMono-OFL.txt", os.path.join(ROOT, "crates", "ui", "assets", "fonts", "OFL.txt")),
    ("Lucide-LICENSE.txt", os.path.join(ROOT, "crates", "ui", "assets", "icons", "LICENSE")),
)


class BundleError(Exception):
    pass


def read_version(cargo_toml_path):
    with open(cargo_toml_path, "rb") as cargo_toml:
        manifest = tomllib.load(cargo_toml)
    try:
        return manifest["workspace"]["package"]["version"]
    except KeyError as error:
        raise BundleError(
            f"{cargo_toml_path} has no version in [workspace.package]. Add a version."
        ) from error


def target_dir(environ):
    configured = environ.get("CARGO_TARGET_DIR")
    return os.path.abspath(os.path.join(ROOT, configured)) if configured else os.path.join(ROOT, "target")


def bundle_path(target):
    return os.path.join(target, "bundle", f"{DISPLAY_NAME}.app")


def iconset_entries():
    entries = []
    for size in ICONSET_BASE_SIZES:
        entries.append((f"icon_{size}x{size}.png", size))
        entries.append((f"icon_{size}x{size}@2x.png", size * 2))
    return entries


def info_plist(version):
    return {
        "CFBundleName": DISPLAY_NAME,
        "CFBundleDisplayName": DISPLAY_NAME,
        "CFBundleExecutable": EXECUTABLE_NAME,
        "CFBundleIdentifier": BUNDLE_IDENTIFIER,
        "CFBundleIconFile": EXECUTABLE_NAME,
        "CFBundlePackageType": "APPL",
        "CFBundleShortVersionString": version,
        "CFBundleVersion": version,
        "LSMinimumSystemVersion": MIN_SYSTEM_VERSION,
        "NSHighResolutionCapable": True,
    }


def run(command, quiet=False):
    try:
        subprocess.run(command, check=True, cwd=ROOT, stdout=subprocess.DEVNULL if quiet else None)
    except FileNotFoundError as error:
        raise BundleError(
            f"Command {command[0]} not found. Check that you are running through mise run."
        ) from error
    except subprocess.CalledProcessError as error:
        raise BundleError(f"{' '.join(command)} failed (exit code {error.returncode}).") from error


def build_icns(source, destination):
    with tempfile.TemporaryDirectory() as work:
        iconset = os.path.join(work, f"{EXECUTABLE_NAME}.iconset")
        os.mkdir(iconset)
        for name, pixels in iconset_entries():
            run(["sips", "-z", str(pixels), str(pixels), source, "--out", os.path.join(iconset, name)], quiet=True)
        run(["iconutil", "-c", "icns", iconset, "-o", destination])


def remove_previous_apps(app):
    bundle_dir, name = os.path.split(app)
    if not os.path.isdir(bundle_dir):
        return
    for entry in os.listdir(bundle_dir):
        if entry.lower() == name.lower():
            shutil.rmtree(os.path.join(bundle_dir, entry))


def assemble(target, cargo_toml_path=os.path.join(ROOT, "Cargo.toml")):
    executable = os.path.join(target, "release", EXECUTABLE_NAME)
    if not os.path.isfile(executable):
        raise BundleError(f"Executable {executable} not found. Check that the release build succeeded.")
    version = read_version(cargo_toml_path)
    app = bundle_path(target)
    remove_previous_apps(app)
    macos_dir = os.path.join(app, "Contents", "MacOS")
    resources_dir = os.path.join(app, "Contents", "Resources")
    os.makedirs(macos_dir)
    os.makedirs(resources_dir)
    shutil.copy2(executable, os.path.join(macos_dir, EXECUTABLE_NAME))
    build_icns(ICON_SOURCE, os.path.join(resources_dir, f"{EXECUTABLE_NAME}.icns"))
    licenses_dir = os.path.join(resources_dir, "licenses")
    os.makedirs(licenses_dir)
    for name, source in LICENSES:
        shutil.copy2(source, os.path.join(licenses_dir, name))
    plist_path = os.path.join(app, "Contents", "Info.plist")
    with open(plist_path, "wb") as plist_file:
        plistlib.dump(info_plist(version), plist_file)
    run(["codesign", "--force", "-s", "-", app])
    return app


def main():
    target = target_dir(os.environ)
    run(["cargo", "build", "--release", "-p", "app"])
    app = assemble(target)
    run(["codesign", "--verify", "--verbose", app])
    run(["plutil", "-lint", os.path.join(app, "Contents", "Info.plist")])
    print(app)


if __name__ == "__main__":
    try:
        main()
    except BundleError as error:
        print(f"Error: {error}", file=sys.stderr)
        sys.exit(1)

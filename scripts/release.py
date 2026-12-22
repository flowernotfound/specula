#!/usr/bin/env python3
"""Packages Specula.app into a dmg, signs it with minisign and writes the latest.json that the updater reads."""

import importlib.util
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile

sys.dont_write_bytecode = True

SCRIPTS_DIR = os.path.dirname(os.path.abspath(__file__))
_spec = importlib.util.spec_from_file_location("bundle_app", os.path.join(SCRIPTS_DIR, "bundle-app.py"))
assert _spec is not None and _spec.loader is not None
bundle = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(bundle)

ROOT = bundle.ROOT
CARGO_TOML = os.path.join(ROOT, "Cargo.toml")
REPOSITORY = "flowernotfound/specula"
ARCH = "aarch64"
PLATFORM = "darwin-aarch64"
MANIFEST_NAME = "latest.json"
ARTIFACTS_DIR_NAME = "release-artifacts"
APPLICATIONS_LINK_NAME = "Applications"


class ReleaseError(Exception):
    pass


def expected_tag(version):
    return f"v{version}"


TAG_PATTERN = re.compile(r"v([0-9]+\.[0-9]+\.[0-9]+)")


def version_from_tag(tag):
    matched = TAG_PATTERN.fullmatch(tag)
    if matched is None:
        raise ReleaseError(f"Tag {tag} is not v followed by MAJOR.MINOR.PATCH. Use a tag like v1.2.3.")
    return matched.group(1)


def check_version(tag, version):
    version_from_tag(tag)
    if tag != expected_tag(version):
        raise ReleaseError(
            f"Tag {tag} does not match the workspace version {version} (expected {expected_tag(version)}). "
            "Fix the version in Cargo.toml or the tag."
        )


def check_on_main(commit, main_ref):
    result = subprocess.run(["git", "merge-base", "--is-ancestor", commit, main_ref], capture_output=True, text=True)
    if result.returncode == 1:
        raise ReleaseError(f"Commit {commit} is not on {main_ref}. Tag a commit that has been merged to main.")
    if result.returncode != 0:
        raise ReleaseError(f"Could not compare {commit} with {main_ref}: {result.stderr.strip()}")


def dmg_name(version):
    return f"{bundle.DISPLAY_NAME}-{version}-{ARCH}.dmg"


def signature_path(dmg):
    return f"{dmg}.minisig"


def artifacts_dir(target):
    return os.path.join(target, ARTIFACTS_DIR_NAME)


def trusted_comment(version):
    return f"{bundle.EXECUTABLE_NAME} {version} {PLATFORM}"


def release_page_url(tag):
    return f"https://github.com/{REPOSITORY}/releases/tag/{tag}"


def download_url(tag, file_name):
    return f"https://github.com/{REPOSITORY}/releases/download/{tag}/{file_name}"


def build_manifest(tag, signature):
    version = version_from_tag(tag)
    return {
        "version": version,
        "notes_url": release_page_url(tag),
        "platforms": {
            PLATFORM: {
                "url": download_url(tag, dmg_name(version)),
                "signature": signature,
            }
        },
    }


def stage_dmg_source(app, staging):
    destination = os.path.join(staging, os.path.basename(app))
    shutil.copytree(app, destination, symlinks=True)
    os.symlink("/Applications", os.path.join(staging, APPLICATIONS_LINK_NAME))


def package(app, target, cargo_toml_path=CARGO_TOML):
    if not os.path.isdir(app):
        raise ReleaseError(f"App bundle {app} not found. Run mise run bundle first.")
    version = bundle.read_version(cargo_toml_path)
    output_dir = artifacts_dir(target)
    os.makedirs(output_dir, exist_ok=True)
    dmg = os.path.join(output_dir, dmg_name(version))
    if os.path.exists(dmg):
        os.remove(dmg)
    with tempfile.TemporaryDirectory() as staging:
        stage_dmg_source(app, staging)
        bundle.run(
            ["hdiutil", "create", "-volname", bundle.DISPLAY_NAME, "-srcfolder", staging, "-format", "UDZO", dmg],
            quiet=True,
        )
    return dmg


def sign(dmg, secret_key, version):
    signature = signature_path(dmg)
    bundle.run(
        ["minisign", "-S", "-s", secret_key, "-m", dmg, "-x", signature, "-t", trusted_comment(version)],
        quiet=True,
    )
    return signature


def verify(dmg, public_key):
    bundle.run(["minisign", "-V", "-p", public_key, "-m", dmg, "-x", signature_path(dmg)])


def write_manifest(dmg, signature_file, tag):
    version = version_from_tag(tag)
    if os.path.basename(dmg) != dmg_name(version):
        raise ReleaseError(f"File {dmg} is not named {dmg_name(version)}, which tag {tag} expects.")
    with open(signature_file, encoding="utf-8") as signature_stream:
        signature = signature_stream.read()
    manifest_path = os.path.join(os.path.dirname(os.path.abspath(dmg)), MANIFEST_NAME)
    with open(manifest_path, "w", encoding="utf-8") as manifest_file:
        json.dump(build_manifest(tag, signature), manifest_file, indent=2)
        manifest_file.write("\n")
    return manifest_path


def usage():
    return (
        "Usage: release.py check-version <tag>\n"
        "       release.py check-on-main <commit> <main-ref>\n"
        "       release.py tag\n"
        "       release.py package <app>\n"
        "       release.py sign <dmg> <secret-key-file>\n"
        "       release.py verify <dmg> <public-key-file>\n"
        "       release.py manifest <dmg> <minisig> <tag>"
    )


def run_command(argv, cargo_toml_path):
    arity = {"check-version": 1, "check-on-main": 2, "tag": 0, "package": 1, "sign": 2, "verify": 2, "manifest": 3}
    if not argv or argv[0] not in arity or len(argv) - 1 != arity[argv[0]]:
        raise ReleaseError(usage())
    command, args = argv[0], argv[1:]
    if command == "check-version":
        check_version(args[0], bundle.read_version(cargo_toml_path))
    elif command == "check-on-main":
        check_on_main(args[0], args[1])
    elif command == "tag":
        print(expected_tag(bundle.read_version(cargo_toml_path)))
    elif command == "package":
        print(package(os.path.abspath(args[0]), bundle.target_dir(os.environ), cargo_toml_path))
    elif command == "sign":
        print(sign(os.path.abspath(args[0]), os.path.abspath(args[1]), bundle.read_version(cargo_toml_path)))
    elif command == "verify":
        verify(os.path.abspath(args[0]), os.path.abspath(args[1]))
    else:
        print(write_manifest(os.path.abspath(args[0]), os.path.abspath(args[1]), args[2]))


def main(argv=None, cargo_toml_path=CARGO_TOML):
    try:
        run_command(sys.argv[1:] if argv is None else argv, cargo_toml_path)
    except (ReleaseError, bundle.BundleError) as error:
        print(f"Error: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())

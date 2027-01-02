#!/usr/bin/env python3
"""Check the direction of crate dependencies against the layer table in ADR-0007.

Usage: check-arch.py [<cargo metadata JSON file; - for standard input>]
Without an argument, it runs `cargo metadata --format-version 1 --no-deps` and reads the output.
It prints nothing and exits 0 when everything passes. On a violation or an unreadable input, it
prints the offending dependencies to standard error and exits 1.
With two or more arguments, it prints the usage and exits 2.

A dependency on a workspace crate counts only if it has a `path` and its name matches a workspace crate.
A dependency of the same name without a `path` (such as a crate from crates.io) is treated as an
external crate, and only the gpui and OS-dependency rules apply to it.
When you add a crate, add its layer to LAYERS.
`test_wait` (the test wait helper) must not go into production builds. Only dev and optional
dependencies on it are allowed; a required normal dependency is rejected.
"""

import json
import subprocess
import sys

sys.dont_write_bytecode = True

LEAF = "leaf"
FOUNDATION = "foundation"
VIEW = "view"
WINDOW = "window"
APP = "app"
RANK = {LEAF: 0, FOUNDATION: 1, VIEW: 2, WINDOW: 3, APP: 4}

LAYERS = {
    "ghostty-vt-sys": LEAF,
    "ghostty-vt": LEAF,
    "pty": LEAF,
    "session": LEAF,
    "highlight": LEAF,
    "markdown": LEAF,
    "project": LEAF,
    "watch": LEAF,
    "git": LEAF,
    "locale": LEAF,
    "specula-http": LEAF,
    "settings": LEAF,
    "launch": LEAF,
    "update": LEAF,
    "restore": LEAF,
    "architecture": LEAF,
    "test_wait": LEAF,
    "pdf": LEAF,
    "ui": FOUNDATION,
    "terminal_view": VIEW,
    "file_view": VIEW,
    "markdown_view": VIEW,
    "architecture_view": VIEW,
    "image_view": VIEW,
    "sidebar": VIEW,
    "workspace": WINDOW,
    "app": APP,
}
VIEW_EDGES = {("markdown_view", "file_view")}
GPUI_PREFIX = "gpui"
LEAF_GPUI_EDGES = {("specula-http", "gpui_http_client")}
OS_DEPENDENT_CRATES = {
    "libc",
    "notify",
    "objc2",
    "objc2-core-foundation",
    "objc2-core-graphics",
    "objc2-foundation",
}
TEST_ONLY_CRATES = {"test_wait"}

USAGE = "Usage: check-arch.py [<cargo metadata JSON file; - for standard input>]"
KIND_LABELS = {None: "", "dev": " (dev)", "build": " (build)"}


def edge_label(source, target, kind):
    return f"{source} → {target}{KIND_LABELS.get(kind, f' ({kind})')}"


def workspace_edges(metadata):
    packages = {package["name"]: package for package in metadata["packages"]}
    edges = []
    for name, package in packages.items():
        seen = set()
        for dependency in package["dependencies"]:
            target = dependency["name"]
            in_workspace = dependency.get("path") is not None and target in packages
            key = (target, dependency.get("kind"), in_workspace)
            if key not in seen:
                seen.add(key)
                edges.append((name, *key))
    return set(packages), edges


def required_test_only_edges(metadata):
    found = []
    for package in metadata["packages"]:
        for dependency in package["dependencies"]:
            if (
                dependency["name"] in TEST_ONLY_CRATES
                and dependency.get("path") is not None
                and dependency.get("kind") != "dev"
                and not dependency.get("optional")
            ):
                found.append((package["name"], dependency["name"], dependency.get("kind")))
    return found


def layer_problem(source, target):
    source_layer, target_layer = LAYERS[source], LAYERS[target]
    if source_layer == LEAF and target_layer == LEAF:
        return None
    if source_layer == VIEW and target_layer == VIEW:
        if (source, target) in VIEW_EDGES:
            return None
        return "a view cannot depend on another view. Remove the dependency or write an ADR that revises the layers"
    if RANK[target_layer] < RANK[source_layer]:
        return None
    return f"the {source_layer} layer cannot depend on the {target_layer} layer. Remove the dependency or write an ADR that revises the layers"


def find_cycle(edges):
    graph = {}
    for source, target, _ in edges:
        graph.setdefault(source, set()).add(target)
    done = set()

    def visit(node, path):
        if node in path:
            return path[path.index(node) :] + [node]
        if node in done:
            return None
        for next_node in sorted(graph.get(node, ())):
            cycle = visit(next_node, path + [node])
            if cycle:
                return cycle
        done.add(node)
        return None

    for node in sorted(graph):
        cycle = visit(node, [])
        if cycle:
            return cycle
    return None


def problems(metadata):
    names, all_edges = workspace_edges(metadata)
    found = []
    for name in sorted(names - set(LAYERS)):
        found.append(f"{name}: crate is not in the layer table (LAYERS in scripts/check-arch.py). Add its layer")
    for name in sorted(set(LAYERS) - names):
        found.append(f"{name}: listed in the layer table (LAYERS in scripts/check-arch.py) but not in the workspace. Remove it from the table")
    known = names & set(LAYERS)
    workspace_edge_list = []
    for source, target, kind, in_workspace in all_edges:
        if source not in known:
            continue
        label = edge_label(source, target, kind)
        if in_workspace:
            if target not in known:
                continue
            workspace_edge_list.append((source, target, kind))
            reason = layer_problem(source, target)
            if reason:
                found.append(f"{label}: {reason}")
        elif (
            LAYERS[source] == LEAF
            and target.startswith(GPUI_PREFIX)
            and (source, target) not in LEAF_GPUI_EDGES
        ):
            found.append(
                f"{label}: a leaf cannot depend on a gpui-family crate. Remove the dependency or move the GPUI code to a foundation or a view"
            )
        if not in_workspace and target in OS_DEPENDENT_CRATES and LAYERS[source] != LEAF:
            found.append(
                f"{label}: only a leaf may depend on an OS-dependent crate. Wrap it in a leaf crate and depend on that leaf"
            )
    for source, target, kind in required_test_only_edges(metadata):
        found.append(
            f"{edge_label(source, target, kind)}: a test-only crate may be used only as a dev or optional dependency. Keep it out of production builds"
        )
    cycle = find_cycle(workspace_edge_list)
    if cycle:
        found.append("dependency cycle: " + " → ".join(cycle) + ". Remove a dependency to break the cycle")
    return found


def load_metadata(argv):
    if len(argv) == 2:
        if argv[1] == "-":
            return json.load(sys.stdin)
        with open(argv[1], encoding="utf-8") as file:
            return json.load(file)
    result = subprocess.run(
        ["cargo", "metadata", "--format-version", "1", "--no-deps"],
        capture_output=True,
        text=True,
    )
    if result.returncode != 0:
        raise RuntimeError(f"cargo metadata failed: {result.stderr.strip()}")
    return json.loads(result.stdout)


def main(argv):
    if len(argv) > 2:
        print(USAGE, file=sys.stderr)
        return 2
    try:
        metadata = load_metadata(argv)
    except (OSError, ValueError, RuntimeError) as error:
        print(f"check-arch: cannot read the metadata: {error}", file=sys.stderr)
        return 1
    found = problems(metadata)
    if not found:
        return 0
    print("check-arch: crate dependencies violate the layer table in ADR-0007.", file=sys.stderr)
    for line in found:
        print(f"  {line}", file=sys.stderr)
    return 1


if __name__ == "__main__":
    sys.exit(main(sys.argv))

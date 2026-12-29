#!/usr/bin/env python3
"""Fail when a workspace crate is unreachable from the product roots.

Roots are the top-level package (if any) and every workspace member that
builds a binary (`[[bin]]`, `src/main.rs`, or `src/bin/*.rs` / `src/bin/*/main.rs`).
A workspace crate that no root can reach through normal `dependencies`
(including `[target.*.dependencies]`) is treated as an unreferenced prototype
crate and fails the check, keeping the workspace free of zero-reference crates.

Usage: python3 scripts/check_unused_crates.py [path/to/Cargo.toml]
"""

from __future__ import annotations

import sys
import tomllib
from collections import deque
from pathlib import Path


def load_manifest(path: Path) -> dict:
    with path.open("rb") as handle:
        return tomllib.load(handle)


def dep_names(manifest: dict) -> set[str]:
    names: set[str] = set()

    def add_table(table: dict) -> None:
        for key, value in table.items():
            package = value.get("package") if isinstance(value, dict) else None
            names.add(package or key)

    add_table(manifest.get("dependencies", {}))
    add_table(manifest.get("build-dependencies", {}))
    for target in manifest.get("target", {}).values():
        if isinstance(target, dict):
            add_table(target.get("dependencies", {}))
            add_table(target.get("build-dependencies", {}))
    return names


def is_binary_package(directory: Path, manifest: dict) -> bool:
    if manifest.get("bin"):
        return True
    if (directory / "src" / "main.rs").exists():
        return True
    bin_dir = directory / "src" / "bin"
    if not bin_dir.is_dir():
        return False
    return any(
        (entry.is_file() and entry.suffix == ".rs")
        or (entry.is_dir() and (entry / "main.rs").exists())
        for entry in bin_dir.iterdir()
    )


def member_directories(root_dir: Path, manifest: dict) -> list[Path]:
    members = manifest.get("workspace", {}).get("members", [])
    directories: list[Path] = []
    for member in members:
        if any(char in member for char in "*?["):
            matches = sorted(
                path for path in root_dir.glob(member) if (path / "Cargo.toml").is_file()
            )
            if not matches:
                raise ValueError(f"workspace member pattern `{member}` matched no crates")
            directories.extend(matches)
            continue
        directory = (root_dir / member).resolve()
        if not (directory / "Cargo.toml").is_file():
            raise ValueError(f"workspace member `{member}` is missing Cargo.toml")
        directories.append(directory)
    return directories


def check(manifest_path: Path) -> int:
    manifest_path = manifest_path.resolve()
    root_dir = manifest_path.parent
    root_manifest = load_manifest(manifest_path)

    # name -> (directory, manifest)
    crates: dict[str, tuple[Path, dict]] = {}
    for directory in member_directories(root_dir, root_manifest):
        manifest = load_manifest(directory / "Cargo.toml")
        name = manifest.get("package", {}).get("name")
        if not name:
            print(f"workspace member at {directory} has no [package].name", file=sys.stderr)
            return 2
        if name in crates:
            print(f"duplicate workspace package name: {name}", file=sys.stderr)
            return 2
        crates[name] = (directory, manifest)

    root_package = root_manifest.get("package", {})
    root_name = root_package.get("name")

    # The top-level package is itself a graph node even though it is not a member.
    nodes: dict[str, tuple[Path, dict]] = dict(crates)
    if root_name and root_name not in nodes:
        nodes[root_name] = (root_dir, root_manifest)

    roots: list[str] = []
    if root_name:
        roots.append(root_name)
    for name, (directory, manifest) in crates.items():
        if is_binary_package(directory, manifest) and name not in roots:
            roots.append(name)
    if not roots:
        print("no product roots found (no root package and no binary crates)", file=sys.stderr)
        return 2

    known = set(nodes)
    edges: dict[str, set[str]] = {}
    for name, (_, manifest) in nodes.items():
        edges[name] = dep_names(manifest) & known

    reachable: set[str] = set(roots)
    queue = deque(roots)
    while queue:
        current = queue.popleft()
        for dependency in edges.get(current, set()):
            if dependency not in reachable:
                reachable.add(dependency)
                queue.append(dependency)

    orphans = sorted(name for name in crates if name not in reachable)
    if orphans:
        print(
            "unreferenced workspace crates (not reachable from the root package or any binary crate):",
            file=sys.stderr,
        )
        for name in orphans:
            print(f"  - {name} ({crates[name][0]})", file=sys.stderr)
        return 1

    print(
        f"OK: {len(crates)} workspace crate(s) reachable from {len(roots)} root(s): "
        + ", ".join(sorted(roots))
    )
    return 0


def main() -> int:
    manifest = Path(sys.argv[1]) if len(sys.argv) > 1 else Path("Cargo.toml")
    try:
        return check(manifest)
    except (OSError, ValueError, tomllib.TOMLDecodeError) as error:
        print(f"check_unused_crates: {error}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main())

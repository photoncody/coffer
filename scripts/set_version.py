#!/usr/bin/env python3
"""Stamp a release version into the workspace before building.

Usage: python scripts/set_version.py v0.2.0 [repo-root]

The version in Cargo.toml on main is a placeholder; a release takes its
version from its tag. This writes it into the workspace Cargo.toml and the
workspace crates' entries in Cargo.lock (so `cargo build --locked` still
works), which the server, the client and the Windows installers all read.

Prints the version. In GitHub Actions it also sets the step outputs
`version` (0.2.0) and `minor` (0.2).
"""

import os
import pathlib
import re
import sys

WORKSPACE_CRATES = ("coffer-core", "coffer-server", "coffer-client")
# Windows Installer (MSI) only accepts plain numbers, so pre-release suffixes
# such as -beta.1 are refused rather than producing a broken installer.
VERSION = re.compile(r"(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)")


def parse(tag: str) -> str:
    version = tag.strip()
    if version.startswith("refs/tags/"):
        version = version[len("refs/tags/"):]
    if version.startswith("v"):
        version = version[1:]
    if not VERSION.fullmatch(version):
        raise ValueError(
            f"{tag!r} is not a release version: use a tag like v1.2.3 "
            "(numbers only; the Windows installer can't carry -beta and similar suffixes)"
        )
    return version


def stamp(root: pathlib.Path, version: str) -> None:
    cargo = root / "Cargo.toml"
    text = cargo.read_text(encoding="utf-8")
    text, count = re.subn(
        r'(\[workspace\.package\][^\[]*?\nversion = ")[^"]*(")', rf"\g<1>{version}\g<2>", text, count=1
    )
    if count != 1:
        raise ValueError("Cargo.toml has no [workspace.package] version")
    cargo.write_text(text, encoding="utf-8")

    lock = root / "Cargo.lock"
    text = lock.read_text(encoding="utf-8")
    found = 0
    for name in WORKSPACE_CRATES:
        text, count = re.subn(
            rf'(\[\[package\]\]\nname = "{re.escape(name)}"\nversion = ")[^"]*(")', rf"\g<1>{version}\g<2>", text
        )
        found += count
    if found != len(WORKSPACE_CRATES):
        raise ValueError(f"Cargo.lock: expected {len(WORKSPACE_CRATES)} workspace crates, found {found}")
    lock.write_text(text, encoding="utf-8")


def main(argv: list[str]) -> int:
    if len(argv) not in (2, 3):
        print(__doc__.strip().splitlines()[2], file=sys.stderr)
        return 2
    root = pathlib.Path(argv[2]) if len(argv) == 3 else pathlib.Path(__file__).resolve().parent.parent
    try:
        version = parse(argv[1])
        stamp(root, version)
    except ValueError as error:
        print(f"error: {error}", file=sys.stderr)
        return 1
    minor = ".".join(version.split(".")[:2])
    output = os.environ.get("GITHUB_OUTPUT")
    if output:
        with open(output, "a", encoding="utf-8") as f:
            f.write(f"version={version}\nminor={minor}\n")
    print(version)
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))

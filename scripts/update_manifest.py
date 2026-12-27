#!/usr/bin/env python3
"""Write latest.json, which tells installed clients about a release.

Usage: python scripts/update_manifest.py 0.2.0 release/

The folder holds the Windows files of the release, each with the .sig file
that `tauri signer sign` wrote next to it. The signatures go into
latest.json and the .sig files are deleted, as nothing else needs them.

Refuses to write it when a file or signature is missing, or when a file was
signed with another key than the one in tauri.conf.json: every installed
client would reject such an update.
"""

import base64
import datetime
import json
import os
import pathlib
import sys

CONFIG = pathlib.Path(__file__).resolve().parent.parent / "crates/coffer-client/tauri.conf.json"
REPOSITORY = "photoncody/coffer"
# Keys as in Kind::target in crates/coffer-client/src/updates.rs.
FILES = {
    "windows-x86_64-nsis": "Coffer_{version}_x64-user-setup.exe",
    "windows-x86_64-msi": "Coffer_{version}_x64-system-setup.msi",
    "windows-x86_64-standalone": "Coffer_{version}_x64-standalone.exe",
}


def key_id(encoded: str) -> bytes:
    """The id of the key in a public key or signature, as the Tauri CLI
    writes them: a minisign file (comment line, then data) in base64."""
    lines = base64.b64decode(encoded, validate=True).decode().splitlines()
    return base64.b64decode(lines[1], validate=True)[2:10]


def signed_version(signature: str) -> str | None:
    for line in base64.b64decode(signature).decode().splitlines():
        if line.startswith("trusted comment: "):
            for field in line.removeprefix("trusted comment: ").split("\t"):
                if field.startswith("version:"):
                    return field.removeprefix("version:")
    return None


def manifest(version: str, folder: pathlib.Path, public_key: str, repository: str) -> dict:
    if not public_key:
        raise ValueError("tauri.conf.json has no plugins.updater.pubkey")
    platforms = {}
    for target, pattern in FILES.items():
        name = pattern.format(version=version)
        if not (folder / name).is_file():
            raise ValueError(f"missing {name}")
        sig = folder / f"{name}.sig"
        if not sig.is_file():
            raise ValueError(f"{name} is not signed")
        signature = sig.read_text(encoding="utf-8").strip()
        if key_id(signature) != key_id(public_key):
            raise ValueError(f"{name} was signed with another key than the one in tauri.conf.json")
        if signed_version(signature) != version:
            raise ValueError(f"{name} was not signed for version {version}")
        platforms[target] = {
            "url": f"https://github.com/{repository}/releases/download/v{version}/{name}",
            "signature": signature,
        }
    return {
        "version": version,
        "pub_date": datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        "platforms": platforms,
    }


def main(argv: list[str]) -> int:
    if len(argv) != 3:
        print(__doc__.strip().splitlines()[2], file=sys.stderr)
        return 2
    version, folder = argv[1], pathlib.Path(argv[2])
    config = json.loads(CONFIG.read_text(encoding="utf-8"))
    try:
        result = manifest(
            version, folder, config["plugins"]["updater"]["pubkey"], os.environ.get("GITHUB_REPOSITORY", REPOSITORY)
        )
    except ValueError as error:
        print(f"error: {error}", file=sys.stderr)
        return 1
    (folder / "latest.json").write_text(json.dumps(result, indent=2) + "\n", encoding="utf-8")
    for pattern in FILES.values():
        (folder / f"{pattern.format(version=version)}.sig").unlink()
    print(f"wrote {folder / 'latest.json'}")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))

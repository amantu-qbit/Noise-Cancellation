#!/usr/bin/env python3
"""Collect the licences of everything that is compiled into the app.

    packaging/third-party.py apps/Cargo.toml apps/THIRD-PARTY.txt [FONT-LICENCE]

Those licences allow to pass a program on if their text comes with it.
"""

import json
import subprocess
import sys
from pathlib import Path

# What the releases are built for.
TARGETS = [
    f"{arch}-{system}"
    for arch in ("x86_64", "aarch64")
    for system in ("unknown-linux-gnu", "pc-windows-msvc", "apple-darwin")
]
NAMES = ("LICENSE", "LICENCE", "COPYING", "COPYRIGHT", "NOTICE", "UNLICENSE")


def texts(folder: Path) -> list[str]:
    files = [f for f in folder.iterdir() if f.is_file() and f.name.upper().startswith(NAMES)]
    return [f.read_text(errors="replace").strip() for f in sorted(files)]


def main() -> None:
    manifest, target, *more = sys.argv[1:]
    command = ["cargo", "metadata", "--format-version", "1", "--locked", "--manifest-path", manifest]
    for triple in TARGETS:
        command += ["--filter-platform", triple]
    packages = json.loads(subprocess.run(command, check=True, stdout=subprocess.PIPE).stdout)["packages"]
    foreign = [p for p in packages if p["source"]]

    # Many share the same text to the letter. It is printed once.
    users: dict[str, list[str]] = {}
    bare = []
    for package in foreign:
        name = f"{package['name']} {package['version']}"
        found = texts(Path(package["manifest_path"]).parent)
        for text in found:
            users.setdefault(text, []).append(name)
        if not found:
            bare.append(f"{name}: {package['license']}, {package['repository'] or 'no address'}")

    for file in more:
        users[Path(file).read_text().strip()] = ["The typeface of the window"]

    rule = "\n\n" + "-" * 78 + "\n\n"
    head = (
        "Quell contains the works below. Each is there under the terms that follow its\n"
        "name. Their source code is at https://crates.io/crates/NAME/VERSION, unchanged."
    )
    parts = [head]
    if bare:
        parts.append("These come without a text of their own:\n\n" + "\n".join(sorted(bare)))
    for text, names in sorted(users.items(), key=lambda item: min(item[1])):
        parts.append("\n".join(sorted(set(names))) + "\n\n" + text)
    Path(target).write_text(rule.join(parts) + "\n")
    print(f"{len(foreign)} works, {len(users)} different texts, {len(bare)} without one")


if __name__ == "__main__":
    main()

#!/usr/bin/env python3
"""Writes THIRD-PARTY-NOTICES.txt: the license of every crate the runtime
links into a Paco program, on any target.

    scripts/third_party_notices.py          rewrite the file
    scripts/third_party_notices.py --check  fail if it is out of date
"""

import json
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
OUTPUT = ROOT / "THIRD-PARTY-NOTICES.txt"
HEADER = """\
Programs built with Paco contain Paco's runtime, which contains the crates
below, each under its own license. A crate that offers a choice of licenses is
used under any of them. scripts/third_party_notices.py writes this file.
"""


def linked_packages():
    """The packages the runtime links, build scripts' and tests' own left out."""
    command = ["cargo", "metadata", "--format-version=1", "--locked", "--manifest-path", ROOT / "runtime/Cargo.toml"]
    metadata = json.loads(subprocess.run(command, check=True, stdout=subprocess.PIPE).stdout)
    packages = {package["id"]: package for package in metadata["packages"]}
    nodes = {node["id"]: node for node in metadata["resolve"]["nodes"]}
    pending = [id for id in metadata["workspace_members"]]
    seen = set(pending)
    while pending:
        for dependency in nodes[pending.pop()]["deps"]:
            linked = any(kind["kind"] is None for kind in dependency["dep_kinds"])
            if linked and dependency["pkg"] not in seen:
                seen.add(dependency["pkg"])
                pending.append(dependency["pkg"])
    linked = [packages[id] for id in seen if id not in metadata["workspace_members"]]
    return sorted(linked, key=lambda package: (package["name"], package["version"]))


def license_texts(package):
    directory = Path(package["manifest_path"]).parent
    names = ("license", "licence", "copying", "notice")
    files = [path for path in directory.rglob("*") if path.is_file() and path.name.lower().startswith(names)]
    for path in sorted(files, key=lambda path: path.relative_to(directory).as_posix()):
        text = path.read_text(encoding="utf-8", errors="replace").replace("\r\n", "\n").strip()
        yield path.relative_to(directory).as_posix(), "\n".join(line.rstrip() for line in text.split("\n"))


def notices():
    packages = linked_packages()
    # Many crates ship the same text: it is printed once, with their names.
    texts = {}
    index = []
    for package in packages:
        label = f"{package['name']} {package['version']}"
        index.append(f"{label}: {package['license'] or 'see its license file'} ({package['repository']})")
        for name, text in license_texts(package):
            texts.setdefault(text, []).append(f"{label}, {name}")
    parts = [HEADER, "\n".join(index) + "\n"]
    for text, users in texts.items():
        parts.append("=" * 78 + "\n" + "\n".join(users) + "\n" + "=" * 78 + "\n\n" + text + "\n")
    return "\n".join(parts)


def main():
    text = notices()
    if sys.argv[1:] == ["--check"]:
        if not OUTPUT.exists() or OUTPUT.read_text(encoding="utf-8") != text:
            sys.exit(f"{OUTPUT.name} is out of date: run scripts/third_party_notices.py")
        return
    OUTPUT.write_text(text, encoding="utf-8", newline="\n")


if __name__ == "__main__":
    main()

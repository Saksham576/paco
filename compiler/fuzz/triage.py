#!/usr/bin/env python3
"""Groups what a fuzz target found by where it failed.

    triage.py <target binary> <artifact directory> [--issues]

Runs the target on every artifact and prints, for each distinct failure, its
message and the smallest input that shows it. With `--issues` it opens an issue
for each one that has none yet, open or closed, through `gh`.
"""

import pathlib
import re
import subprocess
import sys

SECONDS = 10


def failure(target: str, artifact: pathlib.Path) -> str | None:
    """How `target` fails on `artifact`, as an issue's title; None when it passes."""
    command = [target, f"-timeout={SECONDS}", "-rss_limit_mb=2048", "-artifact_prefix=/dev/null", str(artifact)]
    try:
        run = subprocess.run(command, capture_output=True, timeout=SECONDS * 3)
    except subprocess.TimeoutExpired:
        return "The compiler hangs"
    if run.returncode == 0:
        return None
    log = run.stderr.decode(errors="replace")
    panic = re.search(r"panicked at (?:\S*/compiler/)?(\S+?):\d+:\d+:\n(.*)", log)
    if panic:
        # A message names the program's own types and values: keep what is common.
        message = re.sub(r"`[^`]*`|\"[^\"]*\"|\d+", "_", panic[2])[:120]
        return f"Compiler panic in {panic[1]}: {message}"
    if "timeout" in log:
        return "The compiler takes more than 10 seconds"
    if "out-of-memory" in log:
        return "The compiler takes more than 2 GiB of memory"
    return "The compiler overflows its stack or aborts"


def has_issue(title: str) -> bool:
    found = subprocess.run(
        ["gh", "issue", "list", "--state", "all", "--search", f'in:title "{title}"', "--json", "title", "--jq", ".[].title"],
        capture_output=True,
        text=True,
        check=True,
    )
    return title in found.stdout.splitlines()


def main() -> None:
    target, directory = sys.argv[1], pathlib.Path(sys.argv[2])
    smallest: dict[str, pathlib.Path] = {}
    for artifact in sorted(directory.iterdir(), key=lambda path: path.stat().st_size):
        title = failure(target, artifact)
        if title is not None:
            smallest.setdefault(title, artifact)
    for title, artifact in smallest.items():
        program = artifact.read_bytes().decode(errors="replace")
        print(f"== {title}\n   {artifact}\n{program}\n")
        if "--issues" in sys.argv[3:] and not has_issue(title):
            name = pathlib.Path(target).name
            body = f"The nightly fuzz run of `{name}` found a program that the compiler fails on instead of answering:\n\n~~~~paco\n{program[:20000]}\n~~~~\n"
            subprocess.run(["gh", "issue", "create", "--title", title, "--label", "bug", "--body", body], check=True)


if __name__ == "__main__":
    main()

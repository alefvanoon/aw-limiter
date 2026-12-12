#!/usr/bin/env python3
"""Validate the Keep a Changelog section before publishing a version tag."""

from __future__ import annotations

import re
import sys
from pathlib import Path


def validate(version: str, contents: str) -> None:
    lines = contents.splitlines()
    unreleased_positions = [
        index for index, line in enumerate(lines) if line == "## [Unreleased]"
    ]
    if len(unreleased_positions) != 1:
        raise ValueError("CHANGELOG.md must contain exactly one '## [Unreleased]' section")

    version_heading = re.compile(
        rf"^## \[{re.escape(version)}\] - \d{{4}}-\d{{2}}-\d{{2}}$"
    )
    version_positions = [
        index for index, line in enumerate(lines) if version_heading.fullmatch(line)
    ]
    if len(version_positions) != 1:
        raise ValueError(
            f"CHANGELOG.md must contain exactly one dated '## [{version}] - YYYY-MM-DD' section"
        )

    unreleased = unreleased_positions[0]
    release = version_positions[0]
    if release < unreleased:
        raise ValueError("the dated release section must follow '## [Unreleased]'")

    pending = [
        line.strip()
        for line in lines[unreleased + 1 : release]
        if line.strip() and not line.startswith("### ")
    ]
    if pending:
        raise ValueError("move all pending entries out of [Unreleased] before tagging")


def main(arguments: list[str]) -> int:
    if len(arguments) != 2:
        print("usage: check-release-changelog.py VERSION CHANGELOG", file=sys.stderr)
        return 2

    version, changelog_path = arguments
    try:
        validate(version, Path(changelog_path).read_text(encoding="utf-8"))
    except (OSError, ValueError) as error:
        print(f"release changelog check failed: {error}", file=sys.stderr)
        return 1

    print(f"release changelog validated for {version}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))

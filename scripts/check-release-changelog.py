#!/usr/bin/env python3
"""Validate the Keep a Changelog section before publishing a version tag."""

from __future__ import annotations

from datetime import date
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
        rf"^## \[{re.escape(version)}\] - (?P<date>\d{{4}}-\d{{2}}-\d{{2}})$"
    )
    version_entries = [
        (index, match)
        for index, line in enumerate(lines)
        if (match := version_heading.fullmatch(line)) is not None
    ]
    if len(version_entries) != 1:
        raise ValueError(
            f"CHANGELOG.md must contain exactly one dated '## [{version}] - YYYY-MM-DD' section"
        )

    try:
        date.fromisoformat(version_entries[0][1].group("date"))
    except ValueError:
        raise ValueError(f"release date for {version} must be a valid calendar date") from None

    unreleased = unreleased_positions[0]
    release = version_entries[0][0]
    if release < unreleased:
        raise ValueError("the dated release section must follow '## [Unreleased]'")

    pending = [
        line.strip()
        for line in lines[unreleased + 1 : release]
        if line.strip() and not line.startswith("### ")
    ]
    if pending:
        raise ValueError("move all pending entries out of [Unreleased] before tagging")


def notes(version: str, contents: str) -> str:
    validate(version, contents)
    section = contents.split(f"## [{version}] - ", 1)[1].partition("\n")[2]
    summary = section.split("\n## ", 1)[0].split("### ", 1)[0].strip()
    if not summary:
        raise ValueError("add a release summary before the first subsection")
    return summary


def main(arguments: list[str]) -> int:
    emit_notes = arguments[-1:] == ["--notes"]
    if emit_notes:
        arguments = arguments[:-1]
    if len(arguments) != 2:
        print("usage: check-release-changelog.py VERSION CHANGELOG", file=sys.stderr)
        return 2

    version, changelog_path = arguments
    try:
        contents = Path(changelog_path).read_text(encoding="utf-8")
        if emit_notes:
            print(notes(version, contents))
            return 0
        validate(version, contents)
    except (OSError, ValueError) as error:
        print(f"release changelog check failed: {error}", file=sys.stderr)
        return 1

    print(f"release changelog validated for {version}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))

#!/usr/bin/env python3
"""Tests for the release changelog gate."""

import importlib.util
import sys
import unittest
from pathlib import Path


sys.dont_write_bytecode = True
CHECKER_PATH = Path(__file__).with_name("check-release-changelog.py")
SPEC = importlib.util.spec_from_file_location("release_changelog", CHECKER_PATH)
assert SPEC is not None and SPEC.loader is not None
CHECKER = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(CHECKER)


class ReleaseChangelogTests(unittest.TestCase):
    def test_notes_only_include_current_release_summary(self) -> None:
        text = "## [Unreleased]\n## [0.1.0-rc.1] - 2026-12-13\nSummary\n### Added\n- Detail\n"
        self.assertEqual(CHECKER.notes("0.1.0-rc.1", text), "Summary")
        with self.assertRaisesRegex(ValueError, "summary"):
            CHECKER.notes("0.1.0-rc.1", text.replace("Summary", ""))

    def test_accepts_a_dated_release_with_an_empty_unreleased_section(self) -> None:
        CHECKER.validate(
            "1.2.3",
            """# Changelog

## [Unreleased]

### Added

## [1.2.3] - 2026-12-12

### Added

- Shipped feature.
""",
        )

    def test_rejects_a_missing_version_section(self) -> None:
        with self.assertRaisesRegex(ValueError, "exactly one dated"):
            CHECKER.validate("1.2.3", "## [Unreleased]\n")

    def test_rejects_an_impossible_release_date(self) -> None:
        for release_date in ("2026-02-29", "2026-04-31", "2026-13-01"):
            with self.subTest(release_date=release_date):
                with self.assertRaisesRegex(ValueError, "valid calendar date"):
                    CHECKER.validate(
                        "1.2.3",
                        f"## [Unreleased]\n\n## [1.2.3] - {release_date}\n",
                    )

    def test_rejects_pending_unreleased_bullets(self) -> None:
        with self.assertRaisesRegex(ValueError, "pending entries"):
            CHECKER.validate(
                "1.2.3",
                "## [Unreleased]\n\n- Still pending.\n\n## [1.2.3] - 2026-12-12\n",
            )

    def test_rejects_pending_unreleased_prose(self) -> None:
        with self.assertRaisesRegex(ValueError, "pending entries"):
            CHECKER.validate(
                "1.2.3",
                "## [Unreleased]\n\nPending notes.\n\n## [1.2.3] - 2026-12-12\n",
            )

    def test_rejects_release_section_before_unreleased(self) -> None:
        with self.assertRaisesRegex(ValueError, "must follow"):
            CHECKER.validate(
                "1.2.3",
                "## [1.2.3] - 2026-12-12\n\n## [Unreleased]\n",
            )


if __name__ == "__main__":
    unittest.main()

"""The advisor has a user page in the site navigation that names it a preview."""

from __future__ import annotations

from pathlib import Path
from typing import Final

REPO: Final[Path] = Path(__file__).resolve().parents[1]


def test_advisor_page_is_listed_says_preview_and_is_not_thin() -> None:
    """The advisor page is linked from the navigation, says preview and has 250 words or more."""
    nav = (REPO / "mkdocs.yml").read_text(encoding="utf-8")
    page = (REPO / "docs" / "terminal" / "advisor.md").read_text(encoding="utf-8")

    assert ": terminal/advisor.md\n" in nav
    assert page.startswith("# Advisor (preview)\n")
    assert len(page.split()) >= 250

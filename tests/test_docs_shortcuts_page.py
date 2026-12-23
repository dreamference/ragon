"""The keyboard shortcuts have a page in the site navigation."""

from __future__ import annotations

from pathlib import Path
from typing import Final

REPO: Final[Path] = Path(__file__).resolve().parents[1]


def test_shortcuts_page_is_listed_and_not_thin() -> None:
    """The shortcuts page is linked from the navigation and has 250 words or more."""
    nav = (REPO / "mkdocs.yml").read_text(encoding="utf-8")
    page = (REPO / "docs" / "terminal" / "shortcuts.md").read_text(encoding="utf-8")

    assert ": terminal/shortcuts.md\n" in nav
    assert len(page.split()) >= 250

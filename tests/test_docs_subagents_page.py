"""Subagents have a page in the site navigation."""

from __future__ import annotations

from pathlib import Path
from typing import Final

REPO: Final[Path] = Path(__file__).resolve().parents[1]


def test_subagents_page_is_listed_and_not_thin() -> None:
    """The subagents page is linked from the navigation and has 250 words or more."""
    nav = (REPO / "mkdocs.yml").read_text(encoding="utf-8")
    page = (REPO / "docs" / "extend" / "subagents.md").read_text(encoding="utf-8")

    assert ": extend/subagents.md\n" in nav
    assert len(page.split()) >= 250

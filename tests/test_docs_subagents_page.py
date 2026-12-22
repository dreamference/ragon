"""The pages about extending Ragon are in the site navigation."""

from __future__ import annotations

from pathlib import Path
from typing import Final

import pytest

REPO: Final[Path] = Path(__file__).resolve().parents[1]


@pytest.mark.parametrize("page", ["overview", "subagents", "mcp-and-plugins"])
def test_extend_page_is_listed_and_not_thin(page: str) -> None:
    """Each page is linked from the navigation and has 250 words or more."""
    nav = (REPO / "mkdocs.yml").read_text(encoding="utf-8")
    text = (REPO / "docs" / "extend" / f"{page}.md").read_text(encoding="utf-8")

    assert f": extend/{page}.md\n" in nav
    assert len(text.split()) >= 250

"""Permissions and hooks each have a page in the site navigation."""

from __future__ import annotations

from pathlib import Path
from typing import Final

import pytest

REPO: Final[Path] = Path(__file__).resolve().parents[1]


@pytest.mark.parametrize("page", ("terminal/permissions.md", "terminal/hooks.md"))
def test_control_page_is_listed_and_not_thin(page: str) -> None:
    """A control page is linked from the navigation and has 250 words or more."""
    nav = (REPO / "mkdocs.yml").read_text(encoding="utf-8")

    assert f": {page}\n" in nav
    assert len((REPO / "docs" / page).read_text(encoding="utf-8").split()) >= 250

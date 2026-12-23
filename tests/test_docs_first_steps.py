"""The first-steps pages are in the site navigation and long enough to help a newcomer."""

from __future__ import annotations

from pathlib import Path
from typing import Final

import pytest

REPO: Final[Path] = Path(__file__).resolve().parents[1]
PAGES: Final[tuple[str, ...]] = (
    "get-started/quickstart.md",
    "get-started/first-task.md",
    "get-started/will-it-run.md",
)


@pytest.mark.parametrize("page", PAGES)
def test_first_steps_page_is_listed_and_not_thin(page: str) -> None:
    """A first-steps page is linked from the navigation and has 250 words or more."""
    nav = (REPO / "mkdocs.yml").read_text(encoding="utf-8")

    assert f": {page}\n" in nav
    assert len((REPO / "docs" / page).read_text(encoding="utf-8").split()) >= 250

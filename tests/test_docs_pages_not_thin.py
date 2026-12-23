"""Pages that were once too short stay in the site navigation and long enough to help a newcomer."""

from __future__ import annotations

from pathlib import Path
from typing import Final

import pytest

REPO: Final[Path] = Path(__file__).resolve().parents[1]
PAGES: Final[tuple[str, ...]] = (
    "apps/desktop/automations.md",
    "apps/desktop/browser.md",
    "apps/desktop/desk.md",
    "apps/desktop/review.md",
    "compare/overview.md",
    "models/changing-models.md",
    "terminal/troubleshooting.md",
)
# A page about a feature that is off by default names its switch, and the app reads that switch.
SWITCHES: Final[tuple[tuple[str, str, str], ...]] = (
    ("apps/desktop/automations.md", "scheduled_view", "desktop/ui/src/automations.ts"),
    ("apps/desktop/desk.md", "desk_work", "desktop/ui/src/desk-approvals.ts"),
)


@pytest.mark.parametrize("page", PAGES)
def test_page_is_listed_and_not_thin(page: str) -> None:
    """A page is linked from the navigation and has 250 words or more."""
    nav = (REPO / "mkdocs.yml").read_text(encoding="utf-8")

    assert f": {page}\n" in nav
    assert len((REPO / "docs" / page).read_text(encoding="utf-8").split()) >= 250


@pytest.mark.parametrize(("page", "switch", "source"), SWITCHES)
def test_page_about_a_switched_feature_says_so(page: str, switch: str, source: str) -> None:
    """The page says the feature is off by default and shows the switch the app reads."""
    text = (REPO / "docs" / page).read_text(encoding="utf-8")

    assert "switched off by default" in text
    assert f"[features]\n{switch} = true\n" in text.replace("    ", "")
    assert f"{switch} === true" in (REPO / source).read_text(encoding="utf-8")

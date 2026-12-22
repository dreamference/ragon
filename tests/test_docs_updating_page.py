"""Updating and going back have a page in the site navigation."""

from __future__ import annotations

from pathlib import Path
from typing import Final

REPO: Final[Path] = Path(__file__).resolve().parents[1]


def test_updating_page_is_listed_and_not_thin() -> None:
    """The update page is linked from the navigation and has 250 words or more."""
    nav = (REPO / "mkdocs.yml").read_text(encoding="utf-8")
    page = (REPO / "docs" / "get-started" / "updating.md").read_text(encoding="utf-8")

    assert ": get-started/updating.md\n" in nav
    assert len(page.split()) >= 250


def test_updating_page_does_not_say_that_ragon_update_goes_back() -> None:
    """`ragon update` refuses an older release, so the page sends people to the installer."""
    page = (REPO / "docs" / "get-started" / "updating.md").read_text(encoding="utf-8")
    code = (REPO / "ragon-rs" / "src" / "update.rs").read_text(encoding="utf-8")

    assert (
        "(Some(current), Some(latest)) if current > latest => Decision::NewerThanRelease," in code
    )
    assert "`ragon update` never installs an older version" in page
    assert "installs that earlier one" not in page
    assert "bash -s -- --role client --version X.Y.Z" in page
    assert "Going back to an older node release is not a supported rollback yet." in page

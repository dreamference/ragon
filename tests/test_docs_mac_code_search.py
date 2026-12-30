"""Regression checks for the platform guidance on the published docs pages."""

from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[1]


@pytest.mark.xfail(strict=True, reason="bug #5693: explain where fresh code indexes are built")
def test_code_search_qualifies_where_a_fresh_index_can_be_built() -> None:
    page = (ROOT / "docs" / "terminal" / "code-search.md").read_text(encoding="utf-8")
    before_example = page.split("```bash", 1)[0].lower()
    assert "only builds indexes on linux" in before_example
    assert "macos and windows" in before_example
    assert "existing index" in before_example
    assert "file search" in before_example
    assert "on linux, give indexing time to finish" in page.lower()

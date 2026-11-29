"""The question pages of specs/DREAMFERENCE_AEO.md §3 (rows of plan-aeo's Q1 lane).

Each page carries the question's words in its title and h1, and its first paragraph
starts with the definition sentence of D3 (held in tests/test_aeo.py).
"""

import re
from pathlib import Path
from typing import Final

from test_aeo import DEFINITION

REPO: Final[Path] = Path(__file__).resolve().parent.parent
Q1_PAGE: Final[Path] = REPO / "docs" / "local-coding-agent.md"
Q1_TITLE: Final[str] = "A coding agent that runs fully on your own machine"
Q1_QUESTION: Final[str] = "best coding agent that runs fully on your own machine"


def test_q1_page_title_definition_and_no_best_claim():
    """aeo-03: title and h1 from §3, DEFINITION first, "best" only in the quoted question."""
    text = Q1_PAGE.read_text(encoding="utf-8")
    front, body = text.split("---\n", 2)[1:]
    assert f"title: {Q1_TITLE}" in front
    assert "description: " in front
    assert f"# {Q1_TITLE}" in body.splitlines()
    first_para = next(
        line.strip()
        for line in body.splitlines()
        if line.strip() and not line.strip().startswith(("<", "![", "|", "#"))
    )
    assert first_para.startswith(DEFINITION)
    assert f'"{Q1_QUESTION}"' in body
    unquoted = text.replace(f'"{Q1_QUESTION}"', "")
    assert not re.search(r"\bbest\b", unquoted, re.IGNORECASE)

"""The definition sentence of D3 (specs/DREAMFERENCE_AEO.md §1.2) is held as one constant.

The README's first paragraph must be that sentence, word for word.

The context size is worded as D9 (specs/DREAMFERENCE_AEO.md §1.2) wherever it is stated:
everywhere it names 262K it also names the default-setup figure, 196,608 tokens.
"""

import re
from pathlib import Path
from typing import Final

REPO: Final[Path] = Path(__file__).resolve().parent.parent
README: Final[Path] = REPO / "README.md"
MODELS: Final[Path] = REPO / "docs" / "models.md"

# The default-setup figure of D9, and its window around every 262K mention.
DEFAULT_SETUP: Final[str] = "196,608"
WINDOW: Final[int] = 200

# A mention of the full context size: "262K", "262,144" or "262K-token".
CONTEXT_SIZE: Final[re.Pattern[str]] = re.compile(r"262[K,]")

# D3: the one definition sentence, identical everywhere (site, README, docs, …).
DEFINITION: Final[str] = (
    "Ragon is an open-source coding agent that runs entirely on a desk-side "
    "NVIDIA GB10 machine, with no cloud."
)


def test_readme_definition():
    """The README's first paragraph is the D3 definition sentence."""
    lines = README.read_text(encoding="utf-8").splitlines()
    # The first paragraph is the first non-blank, non-markup line.
    first_para = next(
        line.strip()
        for line in lines
        if line.strip() and not line.strip().startswith(("<", "![", "|", "#"))
    )
    assert first_para == DEFINITION, (
        f"README first paragraph is:\n  {first_para!r}\nexpected:\n  {DEFINITION!r}"
    )


def test_docs_home():
    """site_description and the docs home open with D3; title and product link."""
    mkdocs = (REPO / "mkdocs.yml").read_text(encoding="utf-8")
    assert f"site_description: {DEFINITION}" in mkdocs
    text = (REPO / "docs" / "index.md").read_text(encoding="utf-8")
    front, body = text.split("---\n", 2)[1:]
    assert "title: What is Ragon?" in front
    first_para = next(
        line.strip()
        for line in body.splitlines()
        if line.strip() and not line.strip().startswith(("<", "![", "|", "#"))
    )
    assert first_para.startswith(DEFINITION)
    assert "](https://ragon.dreamference.ai/)" in body


def test_context_wording():
    """Every 262K mention carries the default-setup figure of 196,608 within WINDOW characters."""
    for path in (README, MODELS):
        text = path.read_text(encoding="utf-8")
        for match in CONTEXT_SIZE.finditer(text):
            window = text[max(0, match.start() - WINDOW) : match.end() + WINDOW]
            assert DEFAULT_SETUP in window, (
                f"{path.name}: 262K at {match.start()} without {DEFAULT_SETUP!r} "
                f"within {WINDOW} characters:\n{window}"
            )
